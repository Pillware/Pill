//! One-line bind group layout entries for the binding kinds the renderer's
//! pipelines repeat.
//!
//! # Responsibilities
//!
//! - Build a [`wgpu::BindGroupLayoutEntry`] for a uniform buffer
//!   ([`uniform_buffer_entry`]), a storage buffer ([`storage_buffer_entry`]),
//!   a texture ([`texture_entry`], [`float_texture_entry`]) and a sampler
//!   ([`sampler_entry`], [`sampler_entry_of_type`]).
//!
//! # Design
//!
//! Every builder fixes the parts the renderer never varies: buffers are static
//! (no dynamic offset) with no minimum binding size, textures are single
//! sampled, and no entry carries an array count. A layout that needs anything
//! else writes its entry out by hand.

// =============================================================================
// Layout Entries
// =============================================================================

use wgpu::{
    BindGroupLayoutEntry, BindingType, BufferBindingType, SamplerBindingType, ShaderStages,
    TextureSampleType, TextureViewDimension,
};

/// A static uniform-buffer entry with no minimum binding size.
pub(crate) fn uniform_buffer_entry(binding: u32, visibility: ShaderStages) -> BindGroupLayoutEntry {
    buffer_entry(binding, visibility, BufferBindingType::Uniform)
}

/// A static storage-buffer entry, read-only or read-write.
pub(crate) fn storage_buffer_entry(
    binding: u32,
    visibility: ShaderStages,
    read_only: bool,
) -> BindGroupLayoutEntry {
    buffer_entry(
        binding,
        visibility,
        BufferBindingType::Storage { read_only },
    )
}

/// A single-sampled texture entry of the given sample type and view
/// dimension.
pub(crate) fn texture_entry(
    binding: u32,
    visibility: ShaderStages,
    sample_type: TextureSampleType,
    view_dimension: TextureViewDimension,
) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility,
        ty: BindingType::Texture {
            sample_type,
            view_dimension,
            multisampled: false,
        },
        count: None,
    }
}

/// A single-sampled 2D float texture entry, filterable or not.
pub(crate) fn float_texture_entry(
    binding: u32,
    visibility: ShaderStages,
    filterable: bool,
) -> BindGroupLayoutEntry {
    texture_entry(
        binding,
        visibility,
        TextureSampleType::Float { filterable },
        TextureViewDimension::D2,
    )
}

/// A sampler entry, filtering or not.
pub(crate) fn sampler_entry(
    binding: u32,
    visibility: ShaderStages,
    filtering: bool,
) -> BindGroupLayoutEntry {
    sampler_entry_of_type(
        binding,
        visibility,
        if filtering {
            SamplerBindingType::Filtering
        } else {
            SamplerBindingType::NonFiltering
        },
    )
}

/// A sampler entry of a binding type the caller already holds.
pub(crate) fn sampler_entry_of_type(
    binding: u32,
    visibility: ShaderStages,
    sampler_type: SamplerBindingType,
) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility,
        ty: BindingType::Sampler(sampler_type),
        count: None,
    }
}

/// A buffer entry with `binding_type`, static and with no minimum size.
fn buffer_entry(
    binding: u32,
    visibility: ShaderStages,
    binding_type: BufferBindingType,
) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility,
        ty: BindingType::Buffer {
            ty: binding_type,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}
