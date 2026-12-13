//! The bind groups a shader's declared slots resolve to, built when the
//! material or pass that reads them is built.
//!
//! # Responsibilities
//!
//! - Pack the parameter values of a material or a pass into the uniform buffer
//!   its shader reads ([`write_parameters`], sized by [`uniform_size`]).
//! - Resolve every texture slot the shader declares into one textures bind
//!   group ([`shader_bind_groups`]): a texture the material or pass names, a
//!   source the caller resolves, or the renderer's stand-in.
//!
//! # Design
//!
//! To a shader, a material and a pass look the same: a set of parameter values
//! and one texture per declared slot. They differ only in where an extra
//! texture can come from. A pass reads a frame an earlier pass wrote; a
//! material has nothing beyond the store. That one difference is the closure
//! the caller passes in. Everything else is shared here, so a change to the way
//! a slot binds is made once and serves both.
//!
//! Both groups follow the shader's declaration, not the maps the material or
//! pass carries. A value or texture named for a slot the shader never declares
//! is ignored, and a declared slot left unresolved gets the renderer's
//! stand-in for its type. A depth slot gets none: the renderer has no default
//! depth texture, so a slot that asks for depth has to name the source it
//! means.

// Standard library
use std::collections::BTreeMap;

// External crates
use indexmap::IndexMap;
use pill_renderer_api::frame::MaterialParameter;

// Current crate
use crate::{
    assets::{ShaderParameterSlot, ShaderParameterType, ShaderTextureSlot},
    error::{try_run_gpu_work_capturing_errors, ErrorContext, RendererError, Result},
    resources::{check_slot_shape, RendererResourceStorage, RendererShader, RendererTextureHandle},
};

// =============================================================================
// Free Functions
// =============================================================================

/// The byte size of the uniform buffer a shader's parameter slots need.
///
/// Each slot is one 16-byte region, aligned to `vec4` in WGSL, so the size is
/// the slot count times 16. A material and a pass both take their buffer size
/// from here, through [`shader_bind_groups`], so the two cannot disagree about
/// what the shader expects.
pub(crate) fn uniform_size(parameter_slots: &IndexMap<String, ShaderParameterSlot>) -> usize {
    parameter_slots.len() * 16
}

/// Packs the parameter values of a material or a pass into the uniform buffer
/// its shader reads.
///
/// Reads the shader's slots in declaration order and writes one 16-byte region
/// per slot, so each value is placed by the name the shader gave its uniform,
/// not by its position in the map. A slot with no value packs as zero, and so
/// does a value stored under that name with a different type, so a partly
/// filled material still draws.
pub(crate) fn write_parameters(
    queue: &wgpu::Queue,
    parameters_uniform_buffer: &wgpu::Buffer,
    parameter_slots: &IndexMap<String, ShaderParameterSlot>,
    parameters: &BTreeMap<String, MaterialParameter>,
) {
    let mut packed_uniform_bytes = Vec::new();

    // Step 1: Pack one 16-byte region per declared slot. The padding is part of
    // it because WGSL aligns every parameter to `vec4`. Packing by type would
    // use less space, but the fixed region is simpler and packs a material and
    // a pass the same way.
    for (slot_name, slot) in parameter_slots {
        match slot.parameter_type {
            ShaderParameterType::Color => {
                if let Some(MaterialParameter::Color(color)) = parameters.get(slot_name) {
                    packed_uniform_bytes.extend_from_slice(&color[0].to_le_bytes());
                    packed_uniform_bytes.extend_from_slice(&color[1].to_le_bytes());
                    packed_uniform_bytes.extend_from_slice(&color[2].to_le_bytes());
                    packed_uniform_bytes.extend_from_slice(&0.0f32.to_le_bytes());
                // Padding
                } else {
                    packed_uniform_bytes.extend_from_slice(&[0u8; 16]);
                }
            }
            ShaderParameterType::Scalar => {
                if let Some(MaterialParameter::Scalar(scalar)) = parameters.get(slot_name) {
                    packed_uniform_bytes.extend_from_slice(&scalar.to_le_bytes());
                    packed_uniform_bytes.extend_from_slice(&[0u8; 12]); // Padding to 16 bytes
                } else {
                    packed_uniform_bytes.extend_from_slice(&[0u8; 16]);
                }
            }
            ShaderParameterType::Bool => {
                if let Some(MaterialParameter::Bool(boolean)) = parameters.get(slot_name) {
                    let packed_flag: u32 = if *boolean { 1 } else { 0 };
                    packed_uniform_bytes.extend_from_slice(&packed_flag.to_le_bytes());
                    packed_uniform_bytes.extend_from_slice(&[0u8; 12]); // Padding to 16 bytes
                } else {
                    packed_uniform_bytes.extend_from_slice(&[0u8; 16]);
                }
            }
        }
    }

    // Step 2: Upload the packed block in one write. A shader with no slots
    // leaves nothing to send.
    if !packed_uniform_bytes.is_empty() {
        queue.write_buffer(parameters_uniform_buffer, 0, &packed_uniform_bytes);
    }
}

/// The bind groups one material or pass reads, and the buffer a value-only
/// update can rewrite.
///
/// The buffer is here beside the group because the group keeps it alive but
/// gives no way to write it. A caller that expects its values to change keeps
/// the buffer too, so an edit rewrites the same bytes instead of building a new
/// buffer and a new group.
pub(crate) struct ShaderBindGroups {
    /// The values group, `None` when the shader declares no parameter slots.
    pub(crate) parameters: Option<wgpu::BindGroup>,
    /// The textures group, `None` when the shader declares no texture slots.
    pub(crate) textures: Option<wgpu::BindGroup>,
    /// The uniform buffer behind [`Self::parameters`], when there is one.
    pub(crate) parameters_buffer: Option<wgpu::Buffer>,
}

/// Builds the parameters and textures bind groups a shader reads, for one
/// material or pass.
///
/// `slot_owner_label` names the material or pass being built. It appears in
/// the debug labels and in every message that names a slot, so a refused slot
/// says what asked for it.
///
/// `resolve_extra_texture` is the caller's own source of textures: a pass's
/// inputs, and nothing for a material. It runs before the textures the material
/// or pass names, so an input a pass names wins over a texture of the same slot
/// name.
///
/// # Errors
///
/// Returns [`RendererError`](crate::RendererError) when a slot cannot be
/// resolved: a source the caller could not produce, a depth slot with no
/// source, a texture that is not loaded, or a texture whose view shape does not
/// match its slot. It also returns it when a shader declares slots but has no
/// layout for them, and when wgpu refuses a group. Group creation runs under
/// [`try_run_gpu_work_capturing_errors`], so a refusal becomes an error instead of reaching
/// wgpu's uncaptured-error handler; a build that cannot capture errors gets
/// the handler's log instead.
#[allow(clippy::too_many_arguments)]
pub(crate) fn shader_bind_groups<'views>(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    rendering_resource_storage: &RendererResourceStorage,
    slot_owner_label: &str,
    shader: &RendererShader,
    parameters: &BTreeMap<String, MaterialParameter>,
    textures: &[(String, RendererTextureHandle)],
    resolve_extra_texture: impl Fn(
        &str,
        &ShaderTextureSlot,
    )
        -> Result<Option<(&'views wgpu::TextureView, &'views wgpu::Sampler)>>,
) -> Result<ShaderBindGroups> {
    // Step 1: The parameters group, when the shader declares parameter slots.
    let mut parameters_buffer = None;
    let parameters_bind_group = if shader.parameter_slots.is_empty() {
        None
    } else {
        // The buffer is not kept anywhere else. A bind group keeps the
        // resources it references alive, so the buffer lives as long as the
        // group that reads it.
        let parameters_uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(&format!("{slot_owner_label}_parameters_buffer")),
            size: uniform_size(&shader.parameter_slots) as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        write_parameters(
            queue,
            &parameters_uniform_buffer,
            &shader.parameter_slots,
            parameters,
        );
        let parameters_bind_group_layout = shader
            .parameters_bind_group_layout
            .as_ref()
            .context("a shader with parameter slots has a parameters layout")?;
        let created_parameters_bind_group = try_run_gpu_work_capturing_errors(device, || {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(&format!("{slot_owner_label}_parameters_bind_group")),
                layout: parameters_bind_group_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0, // (set = 2, binding = 0)
                    resource: parameters_uniform_buffer.as_entire_binding(),
                }],
            })
        })
        .map_err(|detail| RendererError::Other { detail })?;
        parameters_buffer = Some(parameters_uniform_buffer);
        Some(created_parameters_bind_group)
    };

    // Step 2: The textures group, when the shader declares texture slots.
    let textures_bind_group = if shader.texture_slots.is_empty() {
        None
    } else {
        let mut bind_group_entries = Vec::new();
        for (slot_name, slot) in &shader.texture_slots {
            let resolved_texture_binding = match resolve_extra_texture(slot_name, slot)? {
                Some(caller_texture) => Some(caller_texture),
                None => match textures.iter().find(|(name, _)| name == slot_name) {
                    Some((_, committed_handle)) => {
                        let committed_texture = rendering_resource_storage
                            .textures
                            .get(*committed_handle)
                            .context(format!(
                                "{slot_owner_label} binds `{slot_name}` to a texture that is not loaded"
                            ))?;
                        check_slot_shape(
                            slot_owner_label,
                            slot_name,
                            slot.kind,
                            committed_texture,
                        )?;
                        Some((&committed_texture.texture_view, &committed_texture.sampler))
                    }
                    // The shader declares the slot and the material or pass
                    // names nothing for it, so it gets the renderer's stand-in
                    // texture for that kind of map. A depth slot has no
                    // stand-in, so the group is refused: only the pass that
                    // owns a depth buffer knows which one it means.
                    None => {
                        let default_texture_handle = rendering_resource_storage
                            .default_texture_for(slot.kind)
                            .ok_or_else(|| RendererError::Other {
                                detail: format!(
                                    "{slot_owner_label} declares texture slot `{slot_name}` as depth, which has no stand-in"
                                ),
                            })?;
                        let stand_in_texture = rendering_resource_storage
                            .textures
                            .get(default_texture_handle)
                            .context("the renderer's default textures exist")?;
                        Some((&stand_in_texture.texture_view, &stand_in_texture.sampler))
                    }
                },
            };
            let Some((view, sampler)) = resolved_texture_binding else {
                continue;
            };
            bind_group_entries.push(wgpu::BindGroupEntry {
                binding: slot.texture_binding,
                resource: wgpu::BindingResource::TextureView(view),
            });
            bind_group_entries.push(wgpu::BindGroupEntry {
                binding: slot.sampler_binding,
                resource: wgpu::BindingResource::Sampler(sampler),
            });
        }
        let textures_bind_group_layout = shader
            .textures_bind_group_layout
            .as_ref()
            .context("a shader with texture slots has a textures layout")?;
        let created_textures_bind_group = try_run_gpu_work_capturing_errors(device, || {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(&format!("{slot_owner_label}_textures_bind_group")),
                layout: textures_bind_group_layout,
                entries: &bind_group_entries,
            })
        })
        .map_err(|detail| RendererError::Other { detail })?;
        Some(created_textures_bind_group)
    };

    Ok(ShaderBindGroups {
        parameters: parameters_bind_group,
        textures: textures_bind_group,
        parameters_buffer,
    })
}
