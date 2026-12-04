//! Reading a material's slots by name.
//!
//! # Responsibilities
//!
//! - Return one named parameter or texture binding from a material, whatever
//!   type the shader declared the slot with ([`parameter`], [`texture`]).
//! - Read the three slots the lit shaders agree on: the base colour
//!   ([`base_colour`]), the map it multiplies ([`base_colour_texture`]) and the
//!   roughness factor ([`roughness`]).
//! - Read the two slots a processor renderer needs: whether to draw both sides
//!   ([`double_sided`]) and the cheapest shading tier the material still looks
//!   right at ([`softest_tier`]).
//!
//! # Design
//!
//! A game writes a material as slot names and values; a shader declares the
//! same names in its own vocabulary. `MaterialParameter` is what a material
//! stores, and the slot names used here are the ones the engine's lit shaders
//! declare (`pbr_base`, `base_color`, `pbr_roughness`), so a renderer without a
//! GPU can shade a material the same way the shaders do.
//!
//! A slot a material does not set keeps the value the shader's own defaults
//! describe: the neutral values a new `.material` starts from. The readers
//! return those, so a renderer never has to special-case a missing slot.

// External crates
use pill_engine::Handle;
use pill_renderer_api::frame::MaterialParameter;
use pill_rendering::assets::{Material, Texture};

// =============================================================================
// Constants
// =============================================================================

/// The slot the lit shaders read the base colour tint from.
pub const BASE_COLOUR_SLOT: &str = "pbr_base";

/// The slot the lit shaders read the base colour map from.
pub const BASE_COLOUR_TEXTURE_SLOT: &str = "base_color";

/// The slot the simple-lit shader reads its normal map from.
///
/// A normal map holds directions rather than colour, so a renderer that samples
/// it must not decode its texels as sRGB.
pub const NORMAL_TEXTURE_SLOT: &str = "normal";

/// The slot a material names the cheapest shading tier it still looks right at.
///
/// A processor renderer draws flat when it can and per pixel when it must, and
/// this is how a material says which it needs: the tier's index in
/// [`ShadingTier::ALL`](pill_software_renderer_profile::ShadingTier::ALL), as a scalar.
pub const SOFTWARE_TIER_SLOT: &str = "software_tier";

/// The slot the lit shaders read the roughness factor from.
pub const ROUGHNESS_SLOT: &str = "pbr_roughness";

/// The slot a material sets to have both of its sides drawn.
///
/// A renderer culls a triangle seen from behind unless the material says
/// otherwise: the closed-mesh posture. A mesh wound inward - which the
/// rasterizer's light turning the normal toward the camera otherwise hides -
/// sets this slot to `true`.
pub const DOUBLE_SIDED_SLOT: &str = "double_sided";

/// The colour a material draws with when it sets no base colour: white, which
/// leaves a bound map unchanged.
const NEUTRAL_COLOUR: [f32; 3] = [1.0, 1.0, 1.0];

/// The roughness a material draws with when it sets none.
const NEUTRAL_ROUGHNESS: f32 = 1.0;

// =============================================================================
// Free Functions
// =============================================================================

/// Returns the parameter stored under `slot`, or `None` when the material sets
/// none.
pub fn parameter<'a>(material: &'a Material, slot: &str) -> Option<&'a MaterialParameter> {
    material.parameters.get(slot)
}

/// Returns the texture bound to `slot`, or `None` when the slot is unbound.
pub fn texture(material: &Material, slot: &str) -> Option<Handle<Texture>> {
    material.textures.get(slot).map(|binding| binding.texture)
}

/// Returns the material's base colour: the `pbr_base` tint, or white when the
/// material sets none or sets it as another type.
pub fn base_colour(material: &Material) -> [f32; 3] {
    match material.parameters.get(BASE_COLOUR_SLOT) {
        Some(MaterialParameter::Color(colour)) => *colour,
        _ => NEUTRAL_COLOUR,
    }
}

/// Returns the texture bound to the material's base colour slot, when one is.
pub fn base_colour_texture(material: &Material) -> Option<Handle<Texture>> {
    texture(material, BASE_COLOUR_TEXTURE_SLOT)
}

/// Returns the material's roughness factor: the `pbr_roughness` scalar, or the
/// neutral value when the material sets none or sets it as another type.
pub fn roughness(material: &Material) -> f32 {
    match material.parameters.get(ROUGHNESS_SLOT) {
        Some(MaterialParameter::Scalar(roughness)) => *roughness,
        _ => NEUTRAL_ROUGHNESS,
    }
}

/// Whether the material asks for both of its sides to be drawn.
///
/// `false` unless the material sets [`DOUBLE_SIDED_SLOT`] to `true`, which is
/// the neutral value a material without the slot reads as: a renderer culls
/// back faces by default, so only a mesh that needs its inward-wound faces
/// visible sets the slot.
pub fn double_sided(material: &Material) -> bool {
    matches!(
        material.parameters.get(DOUBLE_SIDED_SLOT),
        Some(MaterialParameter::Bool(true))
    )
}

/// The cheapest shading tier the material still looks right at, when it names
/// one.
///
/// A material that needs a normal map or a ramp cannot be drawn flat, and one
/// that is a single colour needs nothing finer: the slot lets the material say
/// so instead of a renderer guessing from its shader. It is
/// [`SOFTWARE_TIER_SLOT`] as a scalar, the tier's index in
/// [`ShadingTier::ALL`](pill_software_renderer_profile::ShadingTier::ALL); a value outside
/// that range means the material said nothing.
pub fn softest_tier(material: &Material) -> Option<pill_software_renderer_profile::ShadingTier> {
    let Some(MaterialParameter::Scalar(value)) = material.parameters.get(SOFTWARE_TIER_SLOT) else {
        return None;
    };
    // A negative number truncates towards zero the way `as` does, which would
    // read as the first tier instead of as no answer.
    if !value.is_finite() || *value < 0.0 {
        return None;
    }
    pill_software_renderer_profile::ShadingTier::ALL
        .get(*value as usize)
        .copied()
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    use pill_rendering::assets::{MaterialBuilder, TextureType};

    fn material(name: &str) -> MaterialBuilder {
        Material::builder(name)
    }

    #[test]
    fn a_slot_the_material_sets_is_read_back() {
        let mut assets = pill_engine::AssetManager::new();
        let albedo = assets
            .add_named(
                "albedo",
                Texture::from_rgba("albedo", TextureType::Color, vec![1, 2, 3, 255], 1, 1)
                    .expect("a 1x1 RGBA tile"),
            )
            .expect("a free name");
        let material = material("painted")
            .color_parameter(BASE_COLOUR_SLOT, [0.2, 0.4, 0.6])
            .texture(BASE_COLOUR_TEXTURE_SLOT, &albedo)
            .scalar_parameter(ROUGHNESS_SLOT, 0.25)
            .build();

        assert_eq!(base_colour(&material), [0.2, 0.4, 0.6]);
        assert_eq!(base_colour_texture(&material), Some(albedo));
        assert_eq!(roughness(&material), 0.25);
        assert_eq!(
            parameter(&material, ROUGHNESS_SLOT),
            Some(&MaterialParameter::Scalar(0.25))
        );
        assert_eq!(texture(&material, BASE_COLOUR_TEXTURE_SLOT), Some(albedo));
    }

    /// A material that sets nothing draws with the neutral values a new
    /// `.material` starts from, so a renderer needs no special case for it.
    #[test]
    fn an_unset_slot_reads_as_its_neutral_value() {
        let material = material("plain").build();

        assert_eq!(base_colour(&material), NEUTRAL_COLOUR);
        assert_eq!(base_colour_texture(&material), None);
        assert_eq!(roughness(&material), NEUTRAL_ROUGHNESS);
        assert_eq!(parameter(&material, BASE_COLOUR_SLOT), None);
        assert_eq!(texture(&material, BASE_COLOUR_TEXTURE_SLOT), None);
    }

    /// A material draws both sides only when it asks to; an unset slot, a slot
    /// of another type and `false` all mean the closed-mesh default.
    #[test]
    fn a_material_draws_both_sides_only_when_its_slot_says_so() {
        let default = material("closed").build();
        assert!(!double_sided(&default));
        assert!(!double_sided(
            &material("off")
                .bool_parameter(DOUBLE_SIDED_SLOT, false)
                .build()
        ));
        assert!(!double_sided(
            &material("miswired")
                .scalar_parameter(DOUBLE_SIDED_SLOT, 1.0)
                .build()
        ));
        assert!(double_sided(
            &material("open")
                .bool_parameter(DOUBLE_SIDED_SLOT, true)
                .build()
        ));
    }

    /// A slot set with another type reads as unset rather than as a value of
    /// the wrong shape: a colour slot holding a scalar is a mistake in the
    /// material, not something to reinterpret.
    #[test]
    fn a_slot_of_another_type_reads_as_its_neutral_value() {
        let material = material("miswired")
            .scalar_parameter(BASE_COLOUR_SLOT, 0.5)
            .color_parameter(ROUGHNESS_SLOT, [0.1, 0.2, 0.3])
            .build();

        assert_eq!(base_colour(&material), NEUTRAL_COLOUR);
        assert_eq!(roughness(&material), NEUTRAL_ROUGHNESS);
    }

    /// A material names the cheapest tier it looks right at by the tier's
    /// position; anything else - unset, another type, a number no tier has -
    /// means it has no opinion.
    #[test]
    fn a_material_names_the_cheapest_tier_it_looks_right_at() {
        use pill_software_renderer_profile::ShadingTier;

        assert_eq!(softest_tier(&material("unstated").build()), None);
        for (position, tier) in ShadingTier::ALL.into_iter().enumerate() {
            let stated = material("stated")
                .scalar_parameter(SOFTWARE_TIER_SLOT, position as f32)
                .build();
            assert_eq!(softest_tier(&stated), Some(tier));
        }
        assert_eq!(
            softest_tier(
                &material("past-the-end")
                    .scalar_parameter(SOFTWARE_TIER_SLOT, 3.0)
                    .build()
            ),
            None
        );
        assert_eq!(
            softest_tier(
                &material("nowhere")
                    .scalar_parameter(SOFTWARE_TIER_SLOT, -1.0)
                    .build()
            ),
            None
        );
        assert_eq!(
            softest_tier(
                &material("miswired")
                    .bool_parameter(SOFTWARE_TIER_SLOT, true)
                    .build()
            ),
            None
        );
    }
}
