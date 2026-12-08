//! Reading a material's slots by name.
//!
//! # Responsibilities
//!
//! - Return one named parameter ([`parameter`]) or the texture bound to one
//!   named slot ([`texture`]), whatever type the shader declared the slot with.
//! - Read the three slots the pbr shader declares: the base colour
//!   ([`base_colour`]), the map it multiplies ([`base_colour_texture`]) and the
//!   roughness factor ([`roughness`]).
//! - Read the two slots a processor renderer needs: whether to draw both sides
//!   ([`double_sided`]) and the cheapest shading method the material still looks
//!   right at ([`softest_shading_method`]).
//!
//! # Design
//!
//! A game writes a material as slot names and values, and a shader declares the
//! same names in its own vocabulary. `MaterialParameter` is what a material
//! stores. The names used here are the ones the pbr shader declares
//! (`pbr_base`, `base_color`, `pbr_roughness`), so a renderer without a GPU can
//! shade a material the same way that shader does.
//!
//! A slot a material does not set reads as its neutral value: white for a
//! colour and `1.0` for a scalar, the multipliers that leave a bound map
//! unchanged. Those are the values the shipped default material uses. The
//! readers return them, so a renderer never has to special-case a missing slot.

// External crates
use pill_engine::Handle;
use pill_renderer_api::frame::MaterialParameter;
use pill_rendering::assets::{Material, Texture};

// =============================================================================
// Constants
// =============================================================================

/// The slot the pbr shader reads the base colour tint from.
pub const BASE_COLOUR_SLOT: &str = "pbr_base";

/// The slot the pbr shader reads the base colour map from.
pub const BASE_COLOUR_TEXTURE_SLOT: &str = "base_color";

/// The slot the simple-lit shader reads its normal map from.
///
/// A normal map holds directions rather than colour, so a renderer that samples
/// it must not decode its texels as sRGB.
pub const NORMAL_TEXTURE_SLOT: &str = "normal";

/// The slot a material names the cheapest shading method it still looks right at.
///
/// A processor renderer draws flat where it can and per pixel where it must, so
/// a material says which it needs. The scalar it sets is the shading method's position in
/// [`ShadingMethod::ALL`](pill_software_renderer_config::ShadingMethod::ALL).
pub const SOFTWARE_SHADING_METHOD_SLOT: &str = "software_shading_method";

/// The slot the pbr shader reads the roughness factor from.
pub const ROUGHNESS_SLOT: &str = "pbr_roughness";

/// The slot a material sets to have both of its sides drawn.
///
/// By default a renderer drops a triangle seen from behind, which is right for
/// a closed mesh. A mesh wound inward needs this slot set to `true`: the
/// rasterizer turns its normals toward the camera, so the mesh still draws lit,
/// and culling is then all that hides it.
pub const DOUBLE_SIDED_SLOT: &str = "double_sided";

/// The colour a material draws with when it sets no base colour: white, which
/// leaves a bound map unchanged.
const NEUTRAL_COLOUR: [f32; 3] = [1.0, 1.0, 1.0];

/// The roughness a material draws with when it sets none.
const NEUTRAL_ROUGHNESS: f32 = 1.0;

// =============================================================================
// Free Functions
// =============================================================================

/// Returns the parameter stored under `slot_name`, or `None` when the material
/// sets none.
pub fn parameter<'a>(material: &'a Material, slot_name: &str) -> Option<&'a MaterialParameter> {
    material.parameters.get(slot_name)
}

/// Returns the texture bound to `slot_name`, or `None` when nothing is bound
/// there.
pub fn texture(material: &Material, slot_name: &str) -> Option<Handle<Texture>> {
    material
        .textures
        .get(slot_name)
        .map(|binding| binding.texture)
}

/// Returns the material's base colour, the `pbr_base` tint. A material that
/// sets no base colour, or sets it with another type, reads as white.
pub fn base_colour(material: &Material) -> [f32; 3] {
    match material.parameters.get(BASE_COLOUR_SLOT) {
        Some(MaterialParameter::Color(colour)) => *colour,
        _ => NEUTRAL_COLOUR,
    }
}

/// Returns the texture bound to the base colour slot, or `None` when nothing is
/// bound there.
pub fn base_colour_texture(material: &Material) -> Option<Handle<Texture>> {
    texture(material, BASE_COLOUR_TEXTURE_SLOT)
}

/// Returns the material's roughness factor, the `pbr_roughness` scalar. A
/// material that sets no roughness, or sets it with another type, reads as the
/// neutral value.
pub fn roughness(material: &Material) -> f32 {
    match material.parameters.get(ROUGHNESS_SLOT) {
        Some(MaterialParameter::Scalar(roughness)) => *roughness,
        _ => NEUTRAL_ROUGHNESS,
    }
}

/// Whether the material asks for both of its sides to be drawn.
///
/// A material without [`DOUBLE_SIDED_SLOT`], or with it set to anything but
/// `true`, reads as `false`: a renderer culls back faces by default. Only a
/// mesh that needs its inward-wound faces visible sets the slot.
pub fn double_sided(material: &Material) -> bool {
    matches!(
        material.parameters.get(DOUBLE_SIDED_SLOT),
        Some(MaterialParameter::Bool(true))
    )
}

/// The cheapest shading method the material still looks right at, when it names
/// one.
///
/// A material that needs a normal map or a ramp cannot be drawn flat, and one
/// that is a single colour needs nothing finer. The slot lets the material say
/// which it needs instead of a renderer guessing from its shader. The value is
/// [`SOFTWARE_SHADING_METHOD_SLOT`] as a scalar, holding the shading method's position in
/// [`ShadingMethod::ALL`](pill_software_renderer_config::ShadingMethod::ALL). A
/// number outside that range means the material named no shading method.
pub fn softest_shading_method(
    material: &Material,
) -> Option<pill_software_renderer_config::ShadingMethod> {
    let Some(MaterialParameter::Scalar(shading_method_index)) =
        material.parameters.get(SOFTWARE_SHADING_METHOD_SLOT)
    else {
        return None;
    };
    // A negative number truncates towards zero the way `as` does, which would
    // read as the first shading method instead of as no answer.
    if !shading_method_index.is_finite() || *shading_method_index < 0.0 {
        return None;
    }
    pill_software_renderer_config::ShadingMethod::ALL
        .get(*shading_method_index as usize)
        .copied()
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    use pill_rendering::assets::{MaterialBuilder, TextureType};

    fn material_builder(material_name: &str) -> MaterialBuilder {
        Material::builder(material_name)
    }

    #[test]
    fn a_slot_the_material_sets_is_read_back() {
        let mut assets = pill_engine::AssetManager::new();
        let albedo_handle = assets
            .add_named(
                "albedo",
                Texture::from_rgba("albedo", TextureType::Color, vec![1, 2, 3, 255], 1, 1)
                    .expect("a 1x1 RGBA tile"),
            )
            .expect("a free name");
        let material = material_builder("painted")
            .color_parameter(BASE_COLOUR_SLOT, [0.2, 0.4, 0.6])
            .texture(BASE_COLOUR_TEXTURE_SLOT, &albedo_handle)
            .scalar_parameter(ROUGHNESS_SLOT, 0.25)
            .build();

        assert_eq!(base_colour(&material), [0.2, 0.4, 0.6]);
        assert_eq!(base_colour_texture(&material), Some(albedo_handle));
        assert_eq!(roughness(&material), 0.25);
        assert_eq!(
            parameter(&material, ROUGHNESS_SLOT),
            Some(&MaterialParameter::Scalar(0.25))
        );
        assert_eq!(
            texture(&material, BASE_COLOUR_TEXTURE_SLOT),
            Some(albedo_handle)
        );
    }

    /// A material that sets nothing draws with the neutral values the shipped
    /// default material uses, so a renderer needs no special case for it.
    #[test]
    fn an_unset_slot_reads_as_its_neutral_value() {
        let material = material_builder("plain").build();

        assert_eq!(base_colour(&material), NEUTRAL_COLOUR);
        assert_eq!(base_colour_texture(&material), None);
        assert_eq!(roughness(&material), NEUTRAL_ROUGHNESS);
        assert_eq!(parameter(&material, BASE_COLOUR_SLOT), None);
        assert_eq!(texture(&material, BASE_COLOUR_TEXTURE_SLOT), None);
    }

    /// A material draws both sides only when it asks to. An unset slot, a slot
    /// of another type and `false` all keep the closed-mesh default.
    #[test]
    fn a_material_draws_both_sides_only_when_its_slot_says_so() {
        let default = material_builder("closed").build();
        assert!(!double_sided(&default));
        assert!(!double_sided(
            &material_builder("off")
                .bool_parameter(DOUBLE_SIDED_SLOT, false)
                .build()
        ));
        assert!(!double_sided(
            &material_builder("miswired")
                .scalar_parameter(DOUBLE_SIDED_SLOT, 1.0)
                .build()
        ));
        assert!(double_sided(
            &material_builder("open")
                .bool_parameter(DOUBLE_SIDED_SLOT, true)
                .build()
        ));
    }

    /// A slot set with another type reads as unset, not as a value of another
    /// shape. A colour slot holding a scalar is a mistake in the material, so
    /// nothing reinterprets it.
    #[test]
    fn a_slot_of_another_type_reads_as_its_neutral_value() {
        let material = material_builder("miswired")
            .scalar_parameter(BASE_COLOUR_SLOT, 0.5)
            .color_parameter(ROUGHNESS_SLOT, [0.1, 0.2, 0.3])
            .build();

        assert_eq!(base_colour(&material), NEUTRAL_COLOUR);
        assert_eq!(roughness(&material), NEUTRAL_ROUGHNESS);
    }

    /// A material names the cheapest shading method it looks right at by the shading method's
    /// position in the list. An unset slot, a slot of another type and a number
    /// no shading method has all mean it names no shading method.
    #[test]
    fn a_material_names_the_cheapest_shading_method_it_looks_right_at() {
        use pill_software_renderer_config::ShadingMethod;

        assert_eq!(
            softest_shading_method(&material_builder("unstated").build()),
            None
        );
        for (position, shading_method) in ShadingMethod::ALL.into_iter().enumerate() {
            let stated = material_builder("stated")
                .scalar_parameter(SOFTWARE_SHADING_METHOD_SLOT, position as f32)
                .build();
            assert_eq!(softest_shading_method(&stated), Some(shading_method));
        }
        assert_eq!(
            softest_shading_method(
                &material_builder("past-the-end")
                    .scalar_parameter(SOFTWARE_SHADING_METHOD_SLOT, 3.0)
                    .build()
            ),
            None
        );
        assert_eq!(
            softest_shading_method(
                &material_builder("nowhere")
                    .scalar_parameter(SOFTWARE_SHADING_METHOD_SLOT, -1.0)
                    .build()
            ),
            None
        );
        assert_eq!(
            softest_shading_method(
                &material_builder("miswired")
                    .bool_parameter(SOFTWARE_SHADING_METHOD_SLOT, true)
                    .build()
            ),
            None
        );
    }
}
