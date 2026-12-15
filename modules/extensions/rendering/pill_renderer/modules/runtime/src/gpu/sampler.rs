//! The clamp-to-edge samplers the renderer creates for texture and frame
//! passes.
//!
//! # Responsibilities
//!
//! - Create a labelled sampler that clamps every axis to the edge, filters
//!   with one mode (linear or nearest) and reads level 0 only
//!   ([`clamp_sampler`]).
//!
//! # Design
//!
//! Every pass that samples a texture or an offscreen target at explicit uv
//! coordinates wants the same sampler shape: clamping keeps a neighbouring
//! edge from folding back into the picture, and no mip level exists to
//! choose. The repeating sampler a texture asset carries (address mode and
//! anisotropy from its import settings) is not this shape and stays in
//! `resources::renderer_texture`.

// =============================================================================
// Clamp Sampler
// =============================================================================

use wgpu::{AddressMode, Device, FilterMode, MipmapFilterMode, Sampler, SamplerDescriptor};

/// A clamp-to-edge sampler filtering with `filter`, reading level 0 only.
pub(crate) fn clamp_sampler(device: &Device, label: &str, filter: FilterMode) -> Sampler {
    device.create_sampler(&SamplerDescriptor {
        label: Some(label),
        address_mode_u: AddressMode::ClampToEdge,
        address_mode_v: AddressMode::ClampToEdge,
        address_mode_w: AddressMode::ClampToEdge,
        mag_filter: filter,
        min_filter: filter,
        mipmap_filter: MipmapFilterMode::Nearest,
        ..Default::default()
    })
}
