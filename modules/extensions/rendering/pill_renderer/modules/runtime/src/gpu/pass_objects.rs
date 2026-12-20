//! # Responsibilities
//! - Finds what an id stands for: a pass's own object, or the GPU copy of an asset.

// Standard library
use std::hash::{BuildHasher, Hasher, RandomState};
use std::num::NonZeroU32;

// External crates
use pill_core::slot_map::{KeyData, SlotKey, SlotMap};
use pill_renderer_api::gpu::{BindGroupId, BufferId, GpuScope, PipelineId, SamplerId, TextureId};

// Current crate
use crate::error::{RendererError, Result};
use crate::gpu::pass_pipelines::{PassPipelineHandle, PassPipelines, ReadyPipeline};
use crate::resources::{
    RendererMaterialHandle, RendererMeshHandle, RendererResourceStorage, RendererShaderHandle,
};

/// The table an id points into, kept in its two highest bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Table {
    /// What passes made themselves.
    Pass = 0,
    /// Mesh vertices, material values, or a shader asset's own pipeline.
    Asset = 1,
    /// Mesh indices, or material textures.
    AssetSecond = 2,
    /// The surface being drawn, or its depth buffer.
    Surface = 3,
}

const INDEX_BITS: u32 = 32;
const TABLE_SHIFT: u32 = 62;
const VERSION_MASK: u64 = (1 << (TABLE_SHIFT - INDEX_BITS)) - 1;

const fn surface_id(index: u64) -> TextureId {
    TextureId::from_raw(((Table::Surface as u64) << TABLE_SHIFT) | (1 << INDEX_BITS) | index)
}

/// The picture of the surface being drawn.
pub(crate) const SURFACE_COLOR: TextureId = surface_id(0);
/// The depth buffer of the surface being drawn.
pub(crate) const SURFACE_DEPTH: TextureId = surface_id(1);
/// Where the sky over the surface being drawn is, and how strong.
pub(crate) const SKY_VALUES: BufferId = BufferId::from_raw(surface_id(0).raw());
/// Reads the sky's light.
pub(crate) const SKY_SAMPLER: SamplerId = SamplerId::from_raw(surface_id(0).raw());

const SKY_DIFFUSE_INDEX: u64 = 2;

/// The light of the sky over the surface being drawn, gathered around each normal. Each new sky
/// of a surface has the next `generation`.
pub(crate) fn sky_diffuse_id(generation: u32) -> TextureId {
    let version = u64::from(generation) & VERSION_MASK;
    let table = (Table::Surface as u64) << TABLE_SHIFT;
    TextureId::from_raw(table | (version << INDEX_BITS) | SKY_DIFFUSE_INDEX)
}

pub(crate) fn is_sky_diffuse(texture: TextureId) -> bool {
    texture.raw() >> TABLE_SHIFT == Table::Surface as u64
        && texture.raw() & u64::from(u32::MAX) == SKY_DIFFUSE_INDEX
}

fn pack(table: Table, key: impl SlotKey) -> u64 {
    let KeyData { index, version } = key.data();
    let version = u64::from(version.get()) & VERSION_MASK;
    ((table as u64) << TABLE_SHIFT) | (version << INDEX_BITS) | u64::from(index)
}

fn unpack<K: SlotKey>(raw: u64) -> (Table, K) {
    let table = match raw >> TABLE_SHIFT {
        0 => Table::Pass,
        1 => Table::Asset,
        2 => Table::AssetSecond,
        _ => Table::Surface,
    };
    let version = NonZeroU32::new(((raw >> INDEX_BITS) & VERSION_MASK) as u32);
    (
        table,
        K::new(raw as u32, version.unwrap_or(NonZeroU32::MIN)),
    )
}

/// The id of a mesh's vertex buffer.
pub(crate) fn mesh_vertices_id(mesh: RendererMeshHandle) -> BufferId {
    BufferId::from_raw(pack(Table::Asset, mesh))
}

/// The id of a mesh's index buffer.
pub(crate) fn mesh_indices_id(mesh: RendererMeshHandle) -> BufferId {
    BufferId::from_raw(pack(Table::AssetSecond, mesh))
}

/// The id of the bind group with a material's values.
pub(crate) fn material_values_id(material: RendererMaterialHandle) -> BindGroupId {
    BindGroupId::from_raw(pack(Table::Asset, material))
}

/// The id of the bind group with a material's textures.
pub(crate) fn material_textures_id(material: RendererMaterialHandle) -> BindGroupId {
    BindGroupId::from_raw(pack(Table::AssetSecond, material))
}

/// The id of the pipeline a shader asset was compiled to.
pub(crate) fn shader_pipeline_id(shader: RendererShaderHandle) -> PipelineId {
    PipelineId::from_raw(pack(Table::Asset, shader))
}

/// The mesh whose vertices these are; `None` for a buffer a pass made.
pub(crate) fn mesh_of(vertices: BufferId) -> Option<RendererMeshHandle> {
    let (table, mesh) = unpack(vertices.raw());
    (table == Table::Asset).then_some(mesh)
}

/// The shader asset whose own pipeline this is; `None` for one a pass made.
pub(crate) fn shader_of(pipeline: PipelineId) -> Option<RendererShaderHandle> {
    let (table, shader) = unpack(pipeline.raw());
    (table == Table::Asset).then_some(shader)
}

pill_core::define_slot_key!(PassBufferHandle);
pill_core::define_slot_key!(PassTextureHandle);
pill_core::define_slot_key!(PassSamplerHandle);
pill_core::define_slot_key!(PassBindGroupHandle);

/// The error of an id whose object is gone.
pub(crate) fn released(what: &str) -> RendererError {
    RendererError::Other {
        detail: format!("the {what} was released"),
    }
}

/// A texture a pass made, and its whole view.
pub(crate) struct PassTexture {
    pub(crate) texture: wgpu::Texture,
    pub(crate) view: wgpu::TextureView,
}

/// Every object passes made on one device.
pub(crate) struct PassObjects {
    pub(crate) device_id: u64,
    pub(crate) scope: GpuScope,
    pub(crate) pipelines: PassPipelines,
    buffers: SlotMap<PassBufferHandle, wgpu::Buffer>,
    textures: SlotMap<PassTextureHandle, PassTexture>,
    samplers: SlotMap<PassSamplerHandle, wgpu::Sampler>,
    bind_groups: SlotMap<PassBindGroupHandle, wgpu::BindGroup>,
}

impl PassObjects {
    /// The device id is random: a counter would start over in a reloaded renderer.
    pub(crate) fn new() -> Self {
        Self {
            device_id: RandomState::new().build_hasher().finish(),
            scope: GpuScope::default(),
            pipelines: PassPipelines::default(),
            buffers: SlotMap::default(),
            textures: SlotMap::default(),
            samplers: SlotMap::default(),
            bind_groups: SlotMap::default(),
        }
    }

    /// Keeps a buffer a pass made.
    pub(crate) fn add_buffer(&mut self, buffer: wgpu::Buffer) -> BufferId {
        BufferId::from_raw(pack(Table::Pass, self.buffers.insert(buffer)))
    }

    /// Keeps a texture a pass made.
    pub(crate) fn add_texture(&mut self, texture: PassTexture) -> TextureId {
        TextureId::from_raw(pack(Table::Pass, self.textures.insert(texture)))
    }

    /// Keeps a sampler a pass made.
    pub(crate) fn add_sampler(&mut self, sampler: wgpu::Sampler) -> SamplerId {
        SamplerId::from_raw(pack(Table::Pass, self.samplers.insert(sampler)))
    }

    /// Keeps a bind group a pass made.
    pub(crate) fn add_bind_group(&mut self, bind_group: wgpu::BindGroup) -> BindGroupId {
        BindGroupId::from_raw(pack(Table::Pass, self.bind_groups.insert(bind_group)))
    }

    /// The id of a pipeline compiled for a pass.
    pub(crate) fn pipeline_id(handle: PassPipelineHandle) -> PipelineId {
        PipelineId::from_raw(pack(Table::Pass, handle))
    }

    /// The handle of a pipeline a pass made; `None` for a shader asset's own.
    pub(crate) fn pipeline_handle(pipeline: PipelineId) -> Option<PassPipelineHandle> {
        match unpack(pipeline.raw()) {
            (Table::Pass, handle) => Some(handle),
            _ => None,
        }
    }

    /// A buffer a pass made, or a mesh's.
    pub(crate) fn buffer<'a>(
        &'a self,
        storage: &'a RendererResourceStorage,
        buffer: BufferId,
    ) -> Result<&'a wgpu::Buffer> {
        let found = match unpack::<PassBufferHandle>(buffer.raw()) {
            (Table::Pass, handle) => self.buffers.get(handle),
            (Table::Asset, _) => {
                let (_, mesh) = unpack::<RendererMeshHandle>(buffer.raw());
                storage.meshes.get(mesh).map(|mesh| &mesh.vertex_buffer)
            }
            (Table::AssetSecond, _) => {
                let (_, mesh) = unpack::<RendererMeshHandle>(buffer.raw());
                storage.meshes.get(mesh).map(|mesh| &mesh.index_buffer)
            }
            (Table::Surface, _) => None,
        };
        found.ok_or_else(|| released("buffer"))
    }

    /// A texture a pass made; the surface's own are not here.
    pub(crate) fn texture(&self, texture: TextureId) -> Option<&PassTexture> {
        match unpack(texture.raw()) {
            (Table::Pass, handle) => self.textures.get(handle),
            _ => None,
        }
    }

    pub(crate) fn sampler(&self, sampler: SamplerId) -> Option<&wgpu::Sampler> {
        self.samplers.get(unpack(sampler.raw()).1)
    }

    pub(crate) fn bind_group<'a>(
        &'a self,
        storage: &'a RendererResourceStorage,
        bind_group: BindGroupId,
    ) -> Option<&'a wgpu::BindGroup> {
        match unpack::<PassBindGroupHandle>(bind_group.raw()) {
            (Table::Pass, handle) => self.bind_groups.get(handle),
            (Table::Asset, _) => {
                let (_, material) = unpack::<RendererMaterialHandle>(bind_group.raw());
                storage
                    .materials
                    .get(material)?
                    .parameters_bind_group
                    .as_ref()
            }
            (Table::AssetSecond, _) => {
                let (_, material) = unpack::<RendererMaterialHandle>(bind_group.raw());
                storage
                    .materials
                    .get(material)?
                    .textures_bind_group
                    .as_ref()
            }
            (Table::Surface, _) => None,
        }
    }

    /// The render pipeline behind an id, once it is compiled.
    pub(crate) fn render_pipeline<'a>(
        &'a self,
        storage: &'a RendererResourceStorage,
        pipeline: PipelineId,
    ) -> Option<&'a wgpu::RenderPipeline> {
        match Self::pipeline_handle(pipeline) {
            Some(handle) => match self.pipelines.ready(handle)? {
                ReadyPipeline::Render(pipeline) => Some(pipeline),
                ReadyPipeline::Compute(_) => None,
            },
            None => {
                let (_, shader) = unpack::<RendererShaderHandle>(pipeline.raw());
                storage
                    .shaders
                    .get(shader)
                    .map(|shader| &shader.render_pipeline)
            }
        }
    }

    /// Drops a pass's buffer. An asset's stays.
    pub(crate) fn remove_buffer(&mut self, buffer: BufferId) {
        if let (Table::Pass, handle) = unpack(buffer.raw()) {
            self.buffers.remove(handle);
        }
    }

    /// Drops a pass's texture. An asset's stays.
    pub(crate) fn remove_texture(&mut self, texture: TextureId) {
        if let (Table::Pass, handle) = unpack(texture.raw()) {
            self.textures.remove(handle);
        }
    }

    /// Drops a sampler.
    pub(crate) fn remove_sampler(&mut self, sampler: SamplerId) {
        self.samplers.remove(unpack(sampler.raw()).1);
    }

    /// Drops a pass's bind group. A material's stays.
    pub(crate) fn remove_bind_group(&mut self, bind_group: BindGroupId) {
        if let (Table::Pass, handle) = unpack(bind_group.raw()) {
            self.bind_groups.remove(handle);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_keeps_its_table_slot_and_version() {
        let mesh = RendererMeshHandle::new(70_000, NonZeroU32::new(9).unwrap());
        assert_eq!(
            unpack::<RendererMeshHandle>(mesh_vertices_id(mesh).raw()),
            (Table::Asset, mesh)
        );
        assert_eq!(
            unpack::<RendererMeshHandle>(mesh_indices_id(mesh).raw()),
            (Table::AssetSecond, mesh)
        );
        assert_ne!(SURFACE_COLOR, SURFACE_DEPTH);
        let skies = [0, 1, u32::MAX].map(sky_diffuse_id);
        assert!(skies.into_iter().all(is_sky_diffuse) && skies[0] != skies[1]);
        assert!(![SURFACE_COLOR, SURFACE_DEPTH]
            .into_iter()
            .any(is_sky_diffuse));
        assert_eq!(
            unpack::<PassTextureHandle>(SURFACE_DEPTH.raw()).0,
            Table::Surface
        );
    }
}
