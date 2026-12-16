//! The temporal accumulation's pure helpers: history sizes, reset reasons,
//! camera-cut and relight tests, and the R2 sampling sequence.
//!
//! # Responsibilities
//!
//! - Name the packed history sizes the temporal pass allocates and test their
//!   layout.
//! - Decide which reset reason wins when several apply in one frame
//!   ([`winning_reset_reason`]).
//! - Test camera cuts ([`is_camera_cut`]) and light-block changes
//!   ([`light_block_changed`]) against named thresholds.
//! - Decide the reflection history feedback and its roughness-scaled spatial
//!   filter radius ([`reflection_history_feedback`],
//!   [`reflection_spatial_radius`]).
//! - Provide the R2 sequence and the interleaved gradient rotation the bounce
//!   sampling uses ([`r2_sequence`], [`interleaved_gradient_rotation`]).
//!
//! # Design
//!
//! These are plain functions over plain data, so they are unit-tested without
//! a device or a shader. The temporal compute pass reads the same values; the
//! shader mirrors the sequence and the rotation.

#![cfg_attr(not(test), allow(dead_code))]

// Standard library
use core::f32::consts::TAU;

// External crates
use pill_renderer_api::LightBlock;

// =============================================================================
// Constants
// =============================================================================

/// Bytes per pixel of one shadow history buffer: four 16-bit visibilities.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) const SHADOW_HISTORY_BYTES_PER_PIXEL: u64 = 8;
/// Bytes per pixel of one indirect history buffer: bounced radiance and sky
/// visibility packed in 16-bit halves.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) const INDIRECT_HISTORY_BYTES_PER_PIXEL: u64 = 8;
/// Bytes per pixel of one reflection history buffer: reflected colour and
/// reached flag packed in 16-bit halves.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) const REFLECTION_HISTORY_BYTES_PER_PIXEL: u64 = 8;
/// Bytes per pixel of the ping-pong history lengths: one packed `u32` per
/// buffer, holding the three histories' lengths as 8-bit fields.
pub(crate) const HISTORY_LENGTHS_BYTES_PER_PIXEL: u64 = 8;
/// Bytes per pixel the histories add: two buffers per signal plus the lengths.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) const HISTORY_BYTES_PER_PIXEL: u64 = SHADOW_HISTORY_BYTES_PER_PIXEL * 2
    + INDIRECT_HISTORY_BYTES_PER_PIXEL * 2
    + REFLECTION_HISTORY_BYTES_PER_PIXEL * 2
    + HISTORY_LENGTHS_BYTES_PER_PIXEL;

/// How far the camera may turn before a camera cut fires, in degrees.
pub(crate) const CAMERA_CUT_ANGLE_DEGREES: f32 = 30.0;
/// How far the camera may move relative to its view distance before a camera
/// cut fires.
pub(crate) const CAMERA_CUT_TRANSLATION_FRACTION: f32 = 0.25;
/// How much the vertical field of view may change before a camera cut fires,
/// in degrees.
pub(crate) const CAMERA_CUT_FIELD_OF_VIEW_DEGREES: f32 = 2.0;

/// How far a directional light may turn before a relight fires, in degrees.
pub(crate) const RELIGHT_ANGLE_DEGREES: f32 = 5.0;
/// How much a light's intensity or colour channel may move before a relight
/// fires, as a fraction of its previous value.
pub(crate) const RELIGHT_FRACTION: f32 = 0.1;

/// The additive recurrence constant of the R2 sequence.
const R2_GOLDEN_RATIO: f64 = 1.324_717_957_244_746;

/// Roughness at and below which a reflection stays the exact mirror direction
/// and keeps no history.
pub(crate) const REFLECTION_MIRROR_ROUGHNESS: f32 = 0.03;
/// Roughness at and above which a reflection's spatial filter uses the full
/// `denoise_radius`.
pub(crate) const REFLECTION_ROUGH_ROUGHNESS: f32 = 0.6;

/// The weight of the new frame in a reflection history: 1 at and below the
/// mirror threshold, where the exact mirror ray keeps no history, and
/// `temporal_feedback` for every roughness that samples the GGX lobe.
pub(crate) fn reflection_history_feedback(roughness: f32, temporal_feedback: f32) -> f32 {
    let clamped_roughness = roughness.clamp(0.0, 1.0);
    if clamped_roughness <= REFLECTION_MIRROR_ROUGHNESS {
        return 1.0;
    }
    temporal_feedback.clamp(0.02, 1.0)
}

/// The spatial filter radius in pixels for a reflection pixel: none at or
/// below the mirror threshold, widening with roughness to `denoise_radius`
/// at and above [`REFLECTION_ROUGH_ROUGHNESS`], and to the widened radius
/// while the history is short.
pub(crate) fn reflection_spatial_radius(
    roughness: f32,
    denoise_radius: u32,
    history_length: u32,
) -> i32 {
    if roughness <= REFLECTION_MIRROR_ROUGHNESS {
        return 0;
    }
    let base_radius = denoise_radius as i32;
    if base_radius <= 0 {
        return 0;
    }
    let widened_radius = if history_length < 8 {
        (base_radius * 2 + 1).min(6)
    } else {
        base_radius
    };
    let roughness_fraction = ((roughness - REFLECTION_MIRROR_ROUGHNESS)
        / (REFLECTION_ROUGH_ROUGHNESS - REFLECTION_MIRROR_ROUGHNESS))
        .clamp(0.0, 1.0)
        .sqrt();
    ((widened_radius as f32 * roughness_fraction).ceil() as i32).max(1)
}

// =============================================================================
// Reset reasons
// =============================================================================

/// Why a surface's history was reset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HistoryResetReason {
    /// A renderer rebuild, such as a module or data reload.
    Start,
    /// The surface's size changed.
    Resize,
    /// The camera cut.
    Cut,
    /// Stop moved the world's restore epoch.
    Restore,
    /// A role was turned back on.
    Switch,
    /// The light block changed; the history length is capped low instead of
    /// reset to zero.
    Relight,
}

impl HistoryResetReason {
    /// The name the `traced history` log line prints.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Resize => "resize",
            Self::Cut => "cut",
            Self::Restore => "restore",
            Self::Switch => "switch",
            Self::Relight => "relight",
        }
    }

    /// Whether this reset is partial: the history is capped low rather than
    /// cleared.
    pub(crate) fn is_partial(self) -> bool {
        matches!(self, Self::Relight)
    }
}

/// Which reset conditions apply in one frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ResetFlags {
    /// A renderer rebuild happened.
    pub(crate) renderer_rebuilt: bool,
    /// The surface's size changed.
    pub(crate) surface_resized: bool,
    /// The camera cut.
    pub(crate) camera_cut: bool,
    /// The restore epoch moved.
    pub(crate) restore_epoch_moved: bool,
    /// A role was turned back on.
    pub(crate) role_switched: bool,
    /// The light block changed.
    pub(crate) light_block_changed: bool,
}

/// The one reset reason this frame uses, or `None` when history stays.
///
/// A structural reset beats a partial one, and a rebuild beats everything:
/// start, resize, restore, switch, cut, relight.
pub(crate) fn winning_reset_reason(reset_flags: ResetFlags) -> Option<HistoryResetReason> {
    if reset_flags.renderer_rebuilt {
        Some(HistoryResetReason::Start)
    } else if reset_flags.surface_resized {
        Some(HistoryResetReason::Resize)
    } else if reset_flags.restore_epoch_moved {
        Some(HistoryResetReason::Restore)
    } else if reset_flags.role_switched {
        Some(HistoryResetReason::Switch)
    } else if reset_flags.camera_cut {
        Some(HistoryResetReason::Cut)
    } else if reset_flags.light_block_changed {
        Some(HistoryResetReason::Relight)
    } else {
        None
    }
}

// =============================================================================
// Camera cuts and relights
// =============================================================================

/// How a camera projects the scene.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CameraProjection {
    /// Perspective projection, with a vertical field of view.
    Perspective,
    /// Orthographic projection.
    Orthographic,
}

/// The camera values a cut test reads.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CameraCutState {
    /// Camera position in world space.
    pub(crate) position: [f32; 3],
    /// Unit vector the camera looks along.
    pub(crate) forward: [f32; 3],
    /// The projection kind.
    pub(crate) projection: CameraProjection,
    /// Vertical field of view in degrees.
    pub(crate) vertical_field_of_view_degrees: f32,
    /// The distance the view reaches, which the jump threshold scales with.
    pub(crate) view_distance: f32,
}

/// Whether the change between two frames is a camera cut.
///
/// A cut fires on a projection change, a field-of-view change past the named
/// threshold, a turn past [`CAMERA_CUT_ANGLE_DEGREES`], or a jump farther than
/// [`CAMERA_CUT_TRANSLATION_FRACTION`] of the previous view distance.
pub(crate) fn is_camera_cut(
    previous_camera_state: &CameraCutState,
    current_camera_state: &CameraCutState,
) -> bool {
    if previous_camera_state.projection != current_camera_state.projection {
        return true;
    }
    if (previous_camera_state.vertical_field_of_view_degrees
        - current_camera_state.vertical_field_of_view_degrees)
        .abs()
        > CAMERA_CUT_FIELD_OF_VIEW_DEGREES
    {
        return true;
    }
    let turn_radians = angle_between(previous_camera_state.forward, current_camera_state.forward);
    if turn_radians > CAMERA_CUT_ANGLE_DEGREES.to_radians() {
        return true;
    }
    let position_change = [
        current_camera_state.position[0] - previous_camera_state.position[0],
        current_camera_state.position[1] - previous_camera_state.position[1],
        current_camera_state.position[2] - previous_camera_state.position[2],
    ];
    let jump_distance = (position_change[0] * position_change[0]
        + position_change[1] * position_change[1]
        + position_change[2] * position_change[2])
        .sqrt();
    let jump_threshold =
        previous_camera_state.view_distance.abs().max(1e-4) * CAMERA_CUT_TRANSLATION_FRACTION;
    jump_distance > jump_threshold
}

/// Whether the light block changed enough to cap the history low.
///
/// Fires when a live light's direction turns past [`RELIGHT_ANGLE_DEGREES`], or
/// its intensity or a colour channel moves past [`RELIGHT_FRACTION`] of the
/// previous value. A changed light count or ambient colour also fires.
pub(crate) fn light_block_changed(
    previous_light_block: &LightBlock,
    current_light_block: &LightBlock,
) -> bool {
    if previous_light_block.directional_count() != current_light_block.directional_count() {
        return true;
    }
    for channel_index in 0..3 {
        if fraction_changed(
            previous_light_block.ambient[channel_index],
            current_light_block.ambient[channel_index],
        ) {
            return true;
        }
    }
    if fraction_changed(
        previous_light_block.ambient[3],
        current_light_block.ambient[3],
    ) {
        return true;
    }
    for light_index in 0..previous_light_block.directional_count() {
        let previous_light = previous_light_block.directional[light_index];
        let current_light = current_light_block.directional[light_index];
        if angle_between(previous_light.direction, current_light.direction)
            > RELIGHT_ANGLE_DEGREES.to_radians()
        {
            return true;
        }
        if fraction_changed(previous_light.intensity, current_light.intensity) {
            return true;
        }
        for channel_index in 0..3 {
            if fraction_changed(
                previous_light.colour[channel_index],
                current_light.colour[channel_index],
            ) {
                return true;
            }
        }
        if (previous_light.casts_shadows - current_light.casts_shadows).abs() > 0.5 {
            return true;
        }
    }
    false
}

/// Whether `current` differs from `previous` by more than [`RELIGHT_FRACTION`]
/// of the larger magnitude.
fn fraction_changed(previous: f32, current: f32) -> bool {
    let magnitude_scale = previous.abs().max(current.abs()).max(1e-4);
    (current - previous).abs() > magnitude_scale * RELIGHT_FRACTION
}

/// The angle between two vectors, in radians.
fn angle_between(first_vector: [f32; 3], second_vector: [f32; 3]) -> f32 {
    let first_vector_length = (first_vector[0] * first_vector[0]
        + first_vector[1] * first_vector[1]
        + first_vector[2] * first_vector[2])
        .sqrt();
    let second_vector_length = (second_vector[0] * second_vector[0]
        + second_vector[1] * second_vector[1]
        + second_vector[2] * second_vector[2])
        .sqrt();
    if first_vector_length <= 0.0 || second_vector_length <= 0.0 {
        return 0.0;
    }
    let dot_product = (first_vector[0] * second_vector[0]
        + first_vector[1] * second_vector[1]
        + first_vector[2] * second_vector[2])
        / (first_vector_length * second_vector_length);
    dot_product.clamp(-1.0, 1.0).acos()
}

// =============================================================================
// Sampling sequence
// =============================================================================

/// The `index`-th point of the R2 low-discrepancy sequence in the unit square.
pub(crate) fn r2_sequence(index: u32) -> [f32; 2] {
    let first_coordinate_step = 1.0 / R2_GOLDEN_RATIO;
    let second_coordinate_step = first_coordinate_step * first_coordinate_step;
    let index_as_f64 = f64::from(index);
    [
        (0.5 + index_as_f64 * first_coordinate_step).fract() as f32,
        (0.5 + index_as_f64 * second_coordinate_step).fract() as f32,
    ]
}

/// The per-pixel rotation in radians: interleaved gradient noise of the pixel
/// shifted by the frame index, turned into a full turn.
#[allow(clippy::approx_constant)]
pub(crate) fn interleaved_gradient_rotation(pixel: [u32; 2], frame_index: u32) -> f32 {
    let x = pixel[0] as f32 + (frame_index % 64) as f32 * 5.588_238;
    let y = pixel[1] as f32 + (frame_index % 64) as f32 * 3.141_593;
    let noise = (52.982_918 * (0.067_110_56 * x + 0.005_837_15 * y).fract()).fract();
    noise * TAU
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn camera() -> CameraCutState {
        CameraCutState {
            position: [0.0, 0.0, 0.0],
            forward: [0.0, 0.0, -1.0],
            projection: CameraProjection::Perspective,
            vertical_field_of_view_degrees: 60.0,
            view_distance: 10.0,
        }
    }

    fn light(intensity: f32) -> LightBlock {
        let mut block = LightBlock::new();
        block.push_directional(pill_renderer_api::DirectionalLightBlock {
            direction: [0.0, 1.0, 0.0],
            intensity,
            colour: [1.0, 1.0, 1.0],
            casts_shadows: 1.0,
        });
        block
    }

    /// The packed histories add up to 56 bytes per pixel: two buffers of eight
    /// for each of the three signals and eight for the two lengths.
    #[test]
    fn the_packed_history_sizes_add_up() {
        assert_eq!(SHADOW_HISTORY_BYTES_PER_PIXEL, 8);
        assert_eq!(INDIRECT_HISTORY_BYTES_PER_PIXEL, 8);
        assert_eq!(REFLECTION_HISTORY_BYTES_PER_PIXEL, 8);
        assert_eq!(HISTORY_LENGTHS_BYTES_PER_PIXEL, 8);
        assert_eq!(HISTORY_BYTES_PER_PIXEL, 56);
    }

    /// The structural reset wins when several conditions apply in one frame.
    #[test]
    fn the_structural_reset_wins_over_a_partial_one() {
        let relight_only = ResetFlags {
            light_block_changed: true,
            ..Default::default()
        };
        assert_eq!(
            winning_reset_reason(relight_only),
            Some(HistoryResetReason::Relight)
        );
        let cut_and_relight = ResetFlags {
            camera_cut: true,
            light_block_changed: true,
            ..Default::default()
        };
        assert_eq!(
            winning_reset_reason(cut_and_relight),
            Some(HistoryResetReason::Cut)
        );
        let all_reset_flags = ResetFlags {
            renderer_rebuilt: true,
            surface_resized: true,
            camera_cut: true,
            restore_epoch_moved: true,
            role_switched: true,
            light_block_changed: true,
        };
        assert_eq!(
            winning_reset_reason(all_reset_flags),
            Some(HistoryResetReason::Start)
        );
        let start_only = ResetFlags {
            renderer_rebuilt: true,
            ..Default::default()
        };
        assert_eq!(
            winning_reset_reason(start_only),
            Some(HistoryResetReason::Start)
        );
        assert_eq!(winning_reset_reason(ResetFlags::default()), None);
    }

    /// A small orbit step is not a cut; a teleport, a field-of-view change and
    /// an orthographic toggle are.
    #[test]
    fn a_small_step_is_not_a_cut_and_a_teleport_field_of_view_or_projection_change_is() {
        let base_camera_state = camera();
        let small_step = CameraCutState {
            position: [0.5, 0.0, 0.0],
            forward: [0.0, 0.0, -1.0],
            ..base_camera_state
        };
        assert!(!is_camera_cut(&base_camera_state, &small_step));
        let teleport = CameraCutState {
            position: [5.0, 0.0, 0.0],
            ..base_camera_state
        };
        assert!(is_camera_cut(&base_camera_state, &teleport));
        let field_of_view_change = CameraCutState {
            vertical_field_of_view_degrees: 75.0,
            ..base_camera_state
        };
        assert!(is_camera_cut(&base_camera_state, &field_of_view_change));
        let orthographic = CameraCutState {
            projection: CameraProjection::Orthographic,
            ..base_camera_state
        };
        assert!(is_camera_cut(&base_camera_state, &orthographic));
    }

    /// A tiny drift is not a relight; a turn past the angle and an intensity
    /// step are.
    #[test]
    fn a_tiny_drift_is_not_a_relight_and_a_turn_or_intensity_step_is() {
        let base_light_block = light(1.0);
        let drifted = light(1.02);
        assert!(!light_block_changed(&base_light_block, &drifted));
        let stepped = light(1.5);
        assert!(light_block_changed(&base_light_block, &stepped));
        let mut turned = base_light_block;
        let rotation_radians = RELIGHT_ANGLE_DEGREES.to_radians() * 2.0;
        turned.directional[0].direction = [rotation_radians.sin(), rotation_radians.cos(), 0.0];
        assert!(light_block_changed(&base_light_block, &turned));
    }

    /// The first R2 values are the published sequence, and each point lies in
    /// the unit square.
    #[test]
    fn the_r2_sequence_starts_with_the_published_values() {
        let first_point = r2_sequence(0);
        assert!((first_point[0] - 0.5).abs() < 1e-5);
        assert!((first_point[1] - 0.5).abs() < 1e-5);
        let second_point = r2_sequence(1);
        assert!((second_point[0] - 0.254_877_7).abs() < 1e-4);
        assert!((second_point[1] - 0.069_840_3).abs() < 1e-4);
        let third_point = r2_sequence(2);
        assert!((third_point[0] - 0.009_755_3).abs() < 1e-4);
        assert!((third_point[1] - 0.639_680_6).abs() < 1e-4);
        for index in 0..64 {
            let point = r2_sequence(index);
            assert!(point[0] >= 0.0 && point[0] < 1.0);
            assert!(point[1] >= 0.0 && point[1] < 1.0);
        }
    }

    /// Only the exact mirror path keeps no history; every GGX lobe path
    /// accumulates with the configured temporal feedback.
    #[test]
    fn reflection_feedback_accumulates_every_ggx_roughness() {
        let temporal_feedback = 0.1;
        assert_eq!(
            reflection_history_feedback(0.0, temporal_feedback),
            1.0,
            "a mirror keeps no history"
        );
        assert_eq!(
            reflection_history_feedback(REFLECTION_MIRROR_ROUGHNESS, temporal_feedback),
            1.0
        );
        for roughness in [0.031, 0.05, 0.1, 0.3, 0.35, 0.6, 0.9] {
            assert_eq!(
                reflection_history_feedback(roughness, temporal_feedback),
                temporal_feedback,
                "roughness {roughness} should accumulate at the temporal feedback"
            );
        }
        assert_eq!(reflection_history_feedback(0.3, 0.02), 0.02);
        assert_eq!(reflection_history_feedback(0.3, 1.0), 1.0);
    }

    /// The reflection spatial radius is none for a mirror, grows with
    /// roughness to the configured radius, and widens on a short history.
    #[test]
    fn reflection_spatial_radius_scales_from_mirror_to_rough() {
        let denoise_radius = 2;
        assert_eq!(reflection_spatial_radius(0.0, denoise_radius, 64), 0);
        assert_eq!(
            reflection_spatial_radius(REFLECTION_MIRROR_ROUGHNESS, denoise_radius, 64),
            0
        );
        assert_eq!(reflection_spatial_radius(0.05, denoise_radius, 64), 1);
        assert_eq!(reflection_spatial_radius(0.3, denoise_radius, 64), 2);
        assert_eq!(
            reflection_spatial_radius(REFLECTION_ROUGH_ROUGHNESS, denoise_radius, 64),
            2
        );
        assert_eq!(reflection_spatial_radius(0.6, denoise_radius, 0), 5);
        assert_eq!(reflection_spatial_radius(0.6, 0, 64), 0);
        let mut previous_radius = 0;
        for roughness in [0.03, 0.05, 0.1, 0.2, 0.35, 0.5, 0.6, 0.9] {
            let current_radius = reflection_spatial_radius(roughness, denoise_radius, 64);
            assert!(
                current_radius >= previous_radius,
                "radius fell at roughness {roughness}"
            );
            previous_radius = current_radius;
        }
    }

    /// The interleaved gradient rotation stays inside one turn and moves with
    /// the pixel and the frame.
    #[test]
    fn the_gradient_rotation_is_a_full_turn_and_changes_with_pixel_and_frame() {
        let rotation = interleaved_gradient_rotation([3, 7], 1);
        assert!((0.0..=TAU).contains(&rotation));
        assert_ne!(rotation, interleaved_gradient_rotation([4, 7], 1));
        assert_ne!(rotation, interleaved_gradient_rotation([3, 7], 2));
    }
}
