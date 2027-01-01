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
//!
//! # Design
//!
//! The layout is one descriptor for the interleaved
//! [`MeshVertex`](crate::assets::MeshVertex) type, not one per mesh. Its stride
//! is the size of that type, and its attribute offsets are listed one by one in
//! the same order as the type's fields, so a change to `MeshVertex` has to be
//! made in both places. A mesh pipeline pairs the descriptor with the
//! per-instance layout ([`Instance`](crate::Instance)). The two layouts fill
//! one set of shader locations: the mesh attributes take 0 and 4 through 7, the
//! instance attributes take 1 through 3.

// Standard library
use std::mem;

// External crates
use wgpu::util::DeviceExt;

// Current crate
use crate::{
    assets::{Mesh, MeshVertex},
    error::{RendererError, Result},
    gpu::texture_uploader::TextureUploader,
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
        Self::with_buffers(name, mesh, traces_rays, |label, contents, usage| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents,
                usage,
            })
        })
    }

    /// [`Self::new`] before its vertices and indices are written ([`Self::write`]).
    pub(crate) fn new_empty(
        device: &wgpu::Device,
        name: &str,
        mesh: &Mesh,
        traces_rays: bool,
    ) -> Result<Self> {
        Self::with_buffers(name, mesh, traces_rays, |label, contents, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: contents.len() as u64,
                usage,
                mapped_at_creation: false,
            })
        })
    }

    /// Writes at most `most` of `mesh`'s bytes, vertices then indices, from byte `start` of them.
    /// Returns how many it wrote; 0 once all are.
    pub(crate) fn write(
        &self,
        uploader: &TextureUploader,
        mesh: &Mesh,
        start: usize,
        most: usize,
    ) -> usize {
        let vertices: &[u8] = bytemuck::cast_slice(&mesh.vertices);
        let indices: &[u8] = bytemuck::cast_slice(&mesh.indices);
        let (buffer, bytes, at) = match start.checked_sub(vertices.len()) {
            None => (&self.vertex_buffer, vertices, start),
            Some(at) => (&self.index_buffer, indices, at),
        };
        // A buffer write is a multiple of four bytes long.
        let count = (bytes.len() - at).min((most & !3).max(4));
        if count > 0 {
            uploader.write_buffer(buffer, at as u64, &bytes[at..at + count]);
        }
        count
    }

    fn with_buffers(
        name: &str,
        mesh: &Mesh,
        traces_rays: bool,
        buffer: impl Fn(&str, &[u8], wgpu::BufferUsages) -> wgpu::Buffer,
    ) -> Result<Self> {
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
        if traces_rays {
            vertex_buffer_usage |= wgpu::BufferUsages::BLAS_INPUT;
            index_buffer_usage |= wgpu::BufferUsages::BLAS_INPUT;
        }
        // `COPY_DST` lets a same-sized update be written in place.
        let vertex_buffer = buffer(
            &format!("{:?}_vertex_buffer", name),
            bytemuck::cast_slice(&mesh.vertices),
            vertex_buffer_usage,
        );
        let index_buffer = buffer(
            &format!("{:?}_index_buffer", name),
            bytemuck::cast_slice(&mesh.indices),
            index_buffer_usage,
        );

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
        {
            return false;
        }
        queue.write_buffer(&self.vertex_buffer, 0, bytemuck::cast_slice(&mesh.vertices));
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
            array_stride: mem::size_of::<MeshVertex>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &[
                wgpu::VertexAttribute {
                    // Vertex position
                    offset: 0,
                    shader_location: 0,
                    format: wgpu::VertexFormat::Float32x3,
                },
                wgpu::VertexAttribute {
                    // Vertex texture coordinates
                    // slangc maps TEXCOORD0 → @location(4), not 1
                    offset: mem::size_of::<[f32; 3]>() as wgpu::BufferAddress,
                    shader_location: 4,
                    format: wgpu::VertexFormat::Float32x2,
                },
                wgpu::VertexAttribute {
                    // Vertex normal
                    // slangc maps NORMAL → @location(5)
                    offset: mem::size_of::<[f32; 5]>() as wgpu::BufferAddress,
                    shader_location: 5,
                    format: wgpu::VertexFormat::Float32x3,
                },
                wgpu::VertexAttribute {
                    // Vertex tangent
                    // slangc maps TANGENT → @location(6)
                    offset: mem::size_of::<[f32; 8]>() as wgpu::BufferAddress,
                    shader_location: 6,
                    format: wgpu::VertexFormat::Float32x3,
                },
                wgpu::VertexAttribute {
                    // Vertex bitangent
                    // slangc maps BINORMAL → @location(7)
                    offset: mem::size_of::<[f32; 11]>() as wgpu::BufferAddress,
                    shader_location: 7,
                    format: wgpu::VertexFormat::Float32x3,
                },
            ],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::{readback::read_buffers_blocking, windowless_device};

    #[test]
    fn write_slices_of_100_bytes_same_bytes_as_sent() {
        let Some((device, queue)) = windowless_device() else {
            return;
        };
        let uploader = TextureUploader::new(&device, &queue);
        let vertices = (0..5)
            .map(|index| MeshVertex {
                position: [index as f32; 3],
                ..bytemuck::Zeroable::zeroed()
            })
            .collect();
        let mesh = Mesh::from_data("mesh", vertices, vec![0, 1, 2, 2, 3, 4]);
        let sliced = RendererMesh::with_buffers("mesh", &mesh, false, |label, contents, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: contents.len() as u64,
                usage: usage | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            })
        })
        .expect("the buffers are made");
        let mut written = 0;
        loop {
            match sliced.write(&uploader, &mesh, written, 100) {
                0 => break,
                bytes => written += bytes,
            }
        }

        let (vertices, indices) = (&sliced.vertex_buffer, &sliced.index_buffer);
        let sources = [(vertices, vertices.size()), (indices, indices.size())];
        let read = read_buffers_blocking(&device, &queue, "mesh", &sources, |read| read.concat());
        let sent = [
            bytemuck::cast_slice::<_, u8>(&mesh.vertices),
            bytemuck::cast_slice(&mesh.indices),
        ]
        .concat();
        assert_eq!(read.expect("the buffers are read back"), sent);
    }
}
