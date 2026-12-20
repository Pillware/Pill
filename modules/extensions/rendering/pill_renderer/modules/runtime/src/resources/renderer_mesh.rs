//! The GPU side of a mesh: the vertex and index buffers one uploaded mesh is
//! drawn from.
//!
//! # Responsibilities
//!
//! - State the vertex buffer layout contract each vertex type implements, so a
//!   pipeline can describe its buffers without touching the mesh data
//!   ([`Vertex`]).
//! - Upload a decoded [`Mesh`](crate::assets::Mesh) into the vertex and index
//!   buffers one draw needs, refusing a mesh that carries no geometry
//!   ([`RendererMesh`]).

// Standard library
use std::mem::{offset_of, size_of};

// External crates
use wgpu::util::DeviceExt;

// Current crate
use crate::{
    assets::{Mesh, PackedVertex},
    error::{RendererError, Result},
};

// =============================================================================
// Handle
// =============================================================================

pill_core::define_slot_key!(RendererMeshHandle);

// =============================================================================
// Vertex
// =============================================================================

/// A type that can be uploaded to a vertex buffer, together with the layout
/// the render pipeline uses to read it.
///
/// [`RendererMesh`] describes the buffer of a mesh's vertices and
/// [`Instance`](crate::Instance) the buffer of its instances. A geometry pass
/// takes both layouts, and each shader location belongs to exactly one of
/// them.
pub trait Vertex {
    /// Returns the buffer layout the render pipeline maps this type through.
    ///
    /// The descriptor gives the stride between vertices and where each
    /// attribute sits inside it. It has to match the bytes uploaded into the
    /// buffer and the shader locations the vertex shader declares.
    fn vertex_buffer_layout<'a>() -> wgpu::VertexBufferLayout<'a>;
}

// =============================================================================
// Mesh
// =============================================================================

/// One mesh's GPU buffers: the vertex data and the index list that draws it.
///
/// The renderer builds one while it syncs mesh assets, when a mesh asset first
/// arrives or its version changes, and keeps it in the resource storage beside
/// every other GPU resource. A draw looks the mesh up by handle every frame,
/// so a rebuilt mesh is used without invalidating any pipeline.
pub struct RendererMesh {
    /// The mesh's name from its asset, used in logs and error messages.
    pub name: String,
    /// The vertex data, bound at slot 0 by every pipeline that draws this mesh.
    pub vertex_buffer: wgpu::Buffer,
    /// The indices into the vertex data, stored as `Uint32`.
    pub index_buffer: wgpu::Buffer,
    /// How many indices a draw of this mesh uses, taken from the asset.
    pub index_count: u32,
    /// How many vertices the vertex buffer holds, so a same-sized update can
    /// be written into it instead of replacing it.
    pub vertex_count: u32,
    /// The mesh's positions and normals, packed for the reflection pass's pool.
    ///
    /// Two `float4`s per vertex - the object-space position, then the normal -
    /// in the order the mesh's vertices are. Empty unless `traces_rays` asked
    /// for it: a build without ray tracing keeps no second copy of the geometry.
    pub reflection_vertices: Vec<[f32; 4]>,
    /// The mesh's indices, kept beside the packed vertices for the same reason.
    pub reflection_indices: Vec<u32>,
}

impl RendererMesh {
    /// Uploads a mesh's vertices and indices, ready to draw.
    ///
    /// `name` is the mesh's name. It labels the GPU buffers and the error
    /// message. `traces_rays` adds the usage an acceleration-structure build
    /// needs to read them, which only the ray tracing path asks for.
    ///
    /// # Errors
    ///
    /// Returns [`RendererError::Other`] naming the mesh when it carries no
    /// vertices or no indices. wgpu will not create a zero-sized buffer, so the
    /// empty case has to be refused here. A mesh with nothing in it is a
    /// mistake in the asset, and naming it helps more than an upload failure
    /// buried in the log.
    pub fn new(device: &wgpu::Device, name: &str, mesh: &Mesh, traces_rays: bool) -> Result<Self> {
        // Step 1: Refuse a mesh that has nothing to upload.
        if mesh.vertices.is_empty() || mesh.indices.is_empty() {
            return Err(RendererError::Other {
                detail: format!("mesh `{name}` has no vertices or no indices"),
            });
        }

        // Step 2: Upload the vertices and the indices into their own buffers.
        // A mesh that the ray tracing path builds an acceleration structure
        // from needs `BLAS_INPUT` as well, which is the one usage wgpu does not
        // add on its own.
        let mut vertex_buffer_usage = wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST;
        let mut index_buffer_usage = wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST;
        if mesh.skin.is_some() {
            vertex_buffer_usage |= wgpu::BufferUsages::STORAGE;
        }
        if traces_rays {
            vertex_buffer_usage |= wgpu::BufferUsages::BLAS_INPUT;
            index_buffer_usage |= wgpu::BufferUsages::BLAS_INPUT;
        }
        let vertex_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(&format!("{:?}_vertex_buffer", name)),
            contents: bytemuck::cast_slice(&packed(mesh)),
            // `COPY_DST` lets a same-sized update be written in place.
            usage: vertex_buffer_usage,
        });

        let index_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(&format!("{:?}_index_buffer", name)),
            contents: bytemuck::cast_slice(&mesh.indices),
            usage: index_buffer_usage,
        });

        // Step 3: Keep the buffers, the name and the index count for the draw.
        // A ray tracing build also keeps the positions and normals, packed for
        // the reflection pass's pool. Its closest-hit shader shades a hit
        // triangle, and it cannot read a per-mesh vertex buffer inside a
        // dispatch.
        let (reflection_vertices, reflection_indices) = if traces_rays {
            let mut packed_positions_and_normals = Vec::with_capacity(mesh.vertices.len() * 2);
            for vertex in mesh.vertices.iter() {
                packed_positions_and_normals.push([
                    vertex.position[0],
                    vertex.position[1],
                    vertex.position[2],
                    1.0,
                ]);
                packed_positions_and_normals.push([
                    vertex.normal[0],
                    vertex.normal[1],
                    vertex.normal[2],
                    0.0,
                ]);
            }
            (packed_positions_and_normals, mesh.indices.to_vec())
        } else {
            (Vec::new(), Vec::new())
        };
        let renderer_mesh = Self {
            name: name.to_string(),
            vertex_buffer,
            index_buffer,
            index_count: mesh.indices.len() as u32,
            vertex_count: mesh.vertices.len() as u32,
            reflection_vertices,
            reflection_indices,
        };

        Ok(renderer_mesh)
    }

    fn can_be_skinned(&self) -> bool {
        let usage = self.vertex_buffer.usage();
        usage.contains(wgpu::BufferUsages::STORAGE)
    }

    /// Writes a changed mesh into the existing buffers when it has exactly as
    /// many vertices and indices as they hold, and returns `true` when it did.
    /// A mesh of another size needs [`Self::new`].
    ///
    /// A mesh edited live - a vertex dragged in a modelling tool - keeps its
    /// size on every update, so this spares the allocation of two buffers per
    /// frame. The queue orders the writes before the next submitted draw.
    ///
    /// A ray tracing build also repacks the reflection pool's copy. The caller
    /// marks the mesh changed, so the next frame uploads the pools again.
    pub fn update_in_place(&mut self, queue: &wgpu::Queue, mesh: &Mesh) -> bool {
        if mesh.vertices.len() as u32 != self.vertex_count
            || mesh.indices.len() as u32 != self.index_count
            || mesh.vertices.is_empty()
            || (mesh.skin.is_some() && !self.can_be_skinned())
        {
            return false;
        }
        queue.write_buffer(&self.vertex_buffer, 0, bytemuck::cast_slice(&packed(mesh)));
        queue.write_buffer(&self.index_buffer, 0, bytemuck::cast_slice(&mesh.indices));
        if !self.reflection_vertices.is_empty() {
            self.reflection_vertices.clear();
            for vertex in mesh.vertices.iter() {
                self.reflection_vertices.push([
                    vertex.position[0],
                    vertex.position[1],
                    vertex.position[2],
                    1.0,
                ]);
                self.reflection_vertices.push([
                    vertex.normal[0],
                    vertex.normal[1],
                    vertex.normal[2],
                    0.0,
                ]);
            }
            self.reflection_indices.clear();
            self.reflection_indices.extend_from_slice(&mesh.indices);
        }
        true
    }
}

impl Vertex for RendererMesh {
    fn vertex_buffer_layout<'a>() -> wgpu::VertexBufferLayout<'a> {
        wgpu::VertexBufferLayout {
            array_stride: size_of::<PackedVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &ATTRIBUTES,
        }
    }
}

/// `slangc` gives TEXCOORD0, NORMAL, TANGENT and BINORMAL the locations from 4 on, as TEXCOORD1 to
/// TEXCOORD3, the instance's matrix, take 1 to 3.
const ATTRIBUTES: [wgpu::VertexAttribute; 5] = {
    use wgpu::VertexFormat::{Float16x2, Float32x3, Snorm16x4, Snorm8x4};
    [
        attribute(0, offset_of!(PackedVertex, position), Float32x3),
        attribute(4, offset_of!(PackedVertex, texture_coordinates), Float16x2),
        attribute(5, offset_of!(PackedVertex, normal), Snorm16x4),
        attribute(6, offset_of!(PackedVertex, tangent), Snorm8x4),
        attribute(7, offset_of!(PackedVertex, bitangent), Snorm8x4),
    ]
};

const fn attribute(
    shader_location: u32,
    offset: usize,
    format: wgpu::VertexFormat,
) -> wgpu::VertexAttribute {
    wgpu::VertexAttribute {
        format,
        offset: offset as u64,
        shader_location,
    }
}

fn packed(mesh: &Mesh) -> Vec<PackedVertex> {
    mesh.vertices.iter().map(PackedVertex::from).collect()
}
