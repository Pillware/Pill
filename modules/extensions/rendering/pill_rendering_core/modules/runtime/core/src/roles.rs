//! Where each role sits in the camera bind group, which is the one place a
//! provider's value reaches the lit shaders.
//!
//! # Responsibilities
//!
//! - Name the binding each role's parameters and value occupy in the camera
//!   bind group ([`slot`], [`bound_roles`]), and the binding the camera's own
//!   values keep ([`CAMERA_VALUES_BINDING`]).
//!
//! # Design
//!
//! The indices are an ABI, not an implementation detail: a shader source states
//! them as `[[vk::binding(n, 1)]]`, so moving one without moving the source
//! breaks the picture at pipeline creation rather than at compile time. Keeping
//! them in one table means the renderer's bind group and the shader sources are
//! checked against the same numbers, and adding a role is one row here plus the
//! bindings that row names.
//!
//! A role's parameters say whether the provider ran and at what size; its value is
//! the buffer the shader reads, or the provider's stand-in when it did not run.
//! Every bound role follows that pair, which is what lets a renderer build the
//! group from this table instead of from one hard-coded entry per feature.

// External crates
use pill_renderer_api::Role;

// =============================================================================
// Constants
// =============================================================================

/// The binding the camera's own values occupy: position, view-projection and
/// its inverse.
pub const CAMERA_VALUES_BINDING: u32 = 0;

/// The binding the scene's sky block occupies: exposure, tint, the panorama's
/// size, its rotation, and the average radiance the ambient term already
/// carries.
///
/// The sky is not a provider's role: no game fills it, and a scene without one
/// still draws. It sits beside the roles because the numbers are the same ABI.
pub const SKY_PARAMETERS_BINDING: u32 = 6;

/// The binding the sky's diffuse light occupies, a panorama read along the normal.
pub const ENVIRONMENT_DIFFUSE_BINDING: u32 = 11;

/// The binding the sky's specular light occupies, a panorama read along the reflected
/// direction at the level of the surface's roughness.
pub const ENVIRONMENT_SPECULAR_BINDING: u32 = 12;

/// The binding the sampler of both light panoramas occupies.
pub const ENVIRONMENT_SAMPLER_BINDING: u32 = 13;

/// The bindings of the sun's shadow map: how to read it, the map and its comparison sampler.
pub const SUN_SHADOW_PARAMETERS_BINDING: u32 = 14;
/// See [`SUN_SHADOW_PARAMETERS_BINDING`].
pub const SUN_SHADOW_MAP_BINDING: u32 = 15;
/// See [`SUN_SHADOW_PARAMETERS_BINDING`].
pub const SUN_SHADOW_SAMPLER_BINDING: u32 = 16;

/// The bindings of the point and spot lights: the grid's values, the lights, the grid's cells and
/// the indices of the lights that reach them.
pub const CLUSTERED_LIGHT_BINDINGS: [u32; 4] = [17, 18, 19, 20];

/// The bindings of the shadow maps of those lights: how to read each, and the texture they are
/// tiles of. Its sampler is the sun shadow's.
pub const LAMP_SHADOW_VALUES_BINDING: u32 = 21;
/// See [`LAMP_SHADOW_VALUES_BINDING`].
pub const LAMP_SHADOW_ATLAS_BINDING: u32 = 22;

/// The roles this contract binds in the camera group, each with the two
/// bindings it occupies, in binding order.
///
/// A role that no shader reads yet has no row: a row is a promise that the
/// shader sources read those bindings.
pub const BOUND_ROLES: [(Role, RoleSlot); 4] = [
    (
        Role::ShadowVisibility,
        RoleSlot {
            parameters_binding: 1,
            value_binding: 2,
        },
    ),
    (
        Role::ReflectionColour,
        RoleSlot {
            parameters_binding: 3,
            value_binding: 4,
        },
    ),
    (
        Role::AmbientOcclusion,
        RoleSlot {
            parameters_binding: 7,
            value_binding: 8,
        },
    ),
    (
        Role::IndirectDiffuse,
        RoleSlot {
            parameters_binding: 9,
            value_binding: 10,
        },
    ),
];

// =============================================================================
// RoleSlot
// =============================================================================

/// The two bindings one role occupies in the camera bind group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoleSlot {
    /// The uniform block saying whether the provider ran, and at what size.
    pub parameters_binding: u32,
    /// The buffer the shader reads: the provider's value, or its stand-in.
    pub value_binding: u32,
}

// =============================================================================
// Free Functions
// =============================================================================

/// The bindings `role` occupies, or `None` when no shader reads it.
pub fn slot(role: Role) -> Option<RoleSlot> {
    BOUND_ROLES
        .iter()
        .find(|(bound_role, _)| *bound_role == role)
        .map(|(_, role_slot)| *role_slot)
}

/// Every role the camera bind group carries, in binding order.
pub fn bound_roles() -> impl Iterator<Item = (Role, RoleSlot)> {
    BOUND_ROLES.into_iter()
}

// =============================================================================
// RoleFill
// =============================================================================

/// Whether a role received a value for a view this frame, and at what size.
///
/// The renderers turn this into the provider's parameter block and pick what to
/// bind: a filled role binds its provider's buffer, an unfilled one binds the
/// stand-in. A filled role never reports a zero size, because the shaders divide
/// a pixel coordinate by it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoleFill {
    /// No provider filled the role, so the provider is off for this view.
    StandIn,
    /// A provider filled the role at this size.
    Filled { width: u32, height: u32 },
}

impl RoleFill {
    /// Reads the fill from the size a provider reports, where `None` means no
    /// provider filled the role.
    pub fn from_size(size: Option<(u32, u32)>) -> Self {
        match size {
            Some((width, height)) => RoleFill::Filled {
                width: width.max(1),
                height: height.max(1),
            },
            None => RoleFill::StandIn,
        }
    }

    /// Whether a provider filled the role, which is what its parameter block's
    /// enabled flag carries.
    pub fn is_filled(self) -> bool {
        matches!(self, RoleFill::Filled { .. })
    }

    /// The size to report to the shaders; a stand-in reports the single value
    /// it binds.
    pub fn size(self) -> (u32, u32) {
        match self {
            RoleFill::Filled { width, height } => (width, height),
            RoleFill::StandIn => (1, 1),
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// The two roles bound today keep the indices the shader sources state, and
    /// no binding is claimed twice.
    #[test]
    fn the_slots_are_the_indices_the_shaders_state() {
        assert_eq!(CAMERA_VALUES_BINDING, 0);
        assert_eq!(
            slot(Role::ShadowVisibility),
            Some(RoleSlot {
                parameters_binding: 1,
                value_binding: 2
            })
        );
        assert_eq!(
            slot(Role::ReflectionColour),
            Some(RoleSlot {
                parameters_binding: 3,
                value_binding: 4
            })
        );
        assert_eq!(
            slot(Role::AmbientOcclusion),
            Some(RoleSlot {
                parameters_binding: 7,
                value_binding: 8
            })
        );
        assert_eq!(
            slot(Role::IndirectDiffuse),
            Some(RoleSlot {
                parameters_binding: 9,
                value_binding: 10
            })
        );

        let mut claimed_bindings: Vec<u32> = vec![CAMERA_VALUES_BINDING];
        for (_, slot) in bound_roles() {
            claimed_bindings.push(slot.parameters_binding);
            claimed_bindings.push(slot.value_binding);
        }
        claimed_bindings.extend([
            SKY_PARAMETERS_BINDING,
            ENVIRONMENT_DIFFUSE_BINDING,
            ENVIRONMENT_SPECULAR_BINDING,
            ENVIRONMENT_SAMPLER_BINDING,
            SUN_SHADOW_PARAMETERS_BINDING,
            SUN_SHADOW_MAP_BINDING,
            SUN_SHADOW_SAMPLER_BINDING,
            LAMP_SHADOW_VALUES_BINDING,
            LAMP_SHADOW_ATLAS_BINDING,
        ]);
        claimed_bindings.extend(CLUSTERED_LIGHT_BINDINGS);
        let mut sorted_bindings = claimed_bindings.clone();
        sorted_bindings.sort_unstable();
        sorted_bindings.dedup();
        assert_eq!(
            sorted_bindings.len(),
            claimed_bindings.len(),
            "a binding is claimed twice"
        );
    }

    /// A role with no row is one no shader reads, and asking for it says so
    /// rather than inventing an index.
    #[test]
    fn a_role_no_shader_reads_has_no_slot() {
        assert_eq!(slot(Role::UpscaledColour), None);
        assert_eq!(slot(Role::IndirectSpecular), None);
        assert_eq!(bound_roles().count(), 4);
    }

    /// A role nobody filled is off and reads its stand-in; a filled one reports
    /// the size the shaders index with, never a zero one.
    #[test]
    fn a_fill_is_off_with_no_provider_and_sized_with_one() {
        let fill_without_provider = RoleFill::from_size(None);
        assert!(!fill_without_provider.is_filled());
        assert_eq!(fill_without_provider.size(), (1, 1));

        let fill_with_provider = RoleFill::from_size(Some((320, 180)));
        assert!(fill_with_provider.is_filled());
        assert_eq!(fill_with_provider.size(), (320, 180));

        let fill_with_zero_size = RoleFill::from_size(Some((0, 0)));
        assert!(fill_with_zero_size.is_filled());
        assert_eq!(fill_with_zero_size.size(), (1, 1));
    }
}
