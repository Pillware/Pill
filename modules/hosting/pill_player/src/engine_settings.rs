//! The `engine` settings a frontend applies itself, because no module owns
//! them: how the window presents, the size a processor renderer draws at,
//! whether the renderer times its passes, and the slice size of a parallel
//! query.
//!
//! # Responsibilities
//!
//! - Read the four values from a project's resolved settings
//!   ([`EngineSettings::from_resolved`]), and warn about one that does not
//!   read.
//! - Apply the two that hold for the whole process, before a renderer attaches
//!   or a frame runs ([`EngineSettings::apply_process_wide`]).
//!
//! # Design
//!
//! A renderer module may register no data of its own, so the present mode and
//! the display size reach it through the renderer contract, which
//! [`crate::AttachedRenderer`] repeats to a backend that replaces this one.
//! GPU profiling decides which features the renderer asks its device for, so
//! it has to be known before the attach: it is a process-wide switch in
//! `pill_core`. The slice size belongs to the engine core, which holds it the
//! same way. The development host reads the values from its own resolution,
//! and a shipped build from the one it baked, so both go through this reader.

// External crates
use pill_core::telemetry::telemetry_target;
use pill_core::warn;
use pill_engine::{ResolvedSettings, SettingsValue};
use pill_renderer_api::PresentPreference;

// =============================================================================
// EngineSettings
// =============================================================================

/// The `engine` values a frontend applies, read from the project's settings.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EngineSettings {
    /// How the window presents its frames: `engine.present_mode`.
    pub present: PresentPreference,
    /// The width and height a processor renderer draws at when a window shows
    /// its frames: `engine.display_size`. `None` keeps the renderer's own.
    pub display_frame_size: Option<(u32, u32)>,
    /// Whether the renderer times each pass on the graphics device:
    /// `engine.gpu_profiling`.
    pub gpu_profiling: bool,
    /// How many entities one parallel slice holds: `engine.parallel_slice_size`.
    /// `0` sizes each slice from the query's components.
    pub parallel_slice_size: usize,
    ecs_threads: usize,
    job_threads: usize,
}

impl EngineSettings {
    /// Reads the values from a project's resolved settings. A value that does
    /// not read is logged and replaced by its default.
    pub fn from_resolved(resolved_settings: &ResolvedSettings) -> Self {
        let parallel_slice_size = resolved_settings.integer("engine", "parallel_slice_size", 0);
        Self {
            present: present_preference(resolved_settings.text("engine", "present_mode", "vsync")),
            display_frame_size: display_frame_size(
                resolved_settings.list("engine", "display_size"),
            ),
            gpu_profiling: resolved_settings.boolean("engine", "gpu_profiling", false),
            parallel_slice_size: usize::try_from(parallel_slice_size).unwrap_or(0),
            ecs_threads: thread_count(resolved_settings, "ecs_threads"),
            job_threads: thread_count(resolved_settings, "job_threads"),
        }
    }

    /// Starts the ECS and job pools with `engine.ecs_threads` and `engine.job_threads`. A host
    /// calls it before `Runtime::new`, which otherwise starts them with the default split.
    pub fn start_thread_pools(&self) {
        pill_core::platform::start_thread_pools(self.ecs_threads, self.job_threads);
    }

    /// Applies the values that hold for the whole process: the parallel slice
    /// size, and whether a renderer built from now on times its passes.
    ///
    /// A frontend calls it once, before its renderer attaches.
    pub fn apply_process_wide(&self) {
        pill_engine::config::set_entities_per_slice_override(self.parallel_slice_size);
        pill_core::profiling::set_gpu_profiling_requested(self.gpu_profiling);
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// The thread count `engine.<key>` sets, or 0 (the default split) when it is not a count.
fn thread_count(resolved_settings: &ResolvedSettings, key: &str) -> usize {
    usize::try_from(resolved_settings.integer("engine", key, 0)).unwrap_or(0)
}

/// The present preference `engine.present_mode` names, or vsync when the name
/// is not one of the three.
fn present_preference(present_mode: &str) -> PresentPreference {
    match present_mode.trim() {
        "" | "vsync" => PresentPreference::Vsync,
        "low_latency" => PresentPreference::LowLatency,
        "immediate" => PresentPreference::Immediate,
        unknown_mode => {
            warn!(
                target: telemetry_target::ENGINE,
                setting = "engine.present_mode",
                value = unknown_mode,
                "not a present mode (vsync, low_latency or immediate); presenting with vsync"
            );
            PresentPreference::Vsync
        }
    }
}

/// The width and height `engine.display_size` names, or `None` when the list
/// is empty or does not hold two positive whole numbers.
///
/// A value from the settings file holds numbers, and one from an environment
/// variable holds text (`240,320`), so both are read.
fn display_frame_size(values: &[SettingsValue]) -> Option<(u32, u32)> {
    // Step 1: An empty list keeps the renderer's own size.
    if values.is_empty() {
        return None;
    }
    // Step 2: Read each dimension as a positive whole number.
    let dimension = |value: &SettingsValue| -> Option<u32> {
        let number = match value {
            SettingsValue::Integer(integer) => u32::try_from(*integer).ok(),
            SettingsValue::Text(text) => text.trim().parse::<u32>().ok(),
            _ => None,
        };
        number.filter(|number| *number > 0)
    };
    if let [width, height] = values {
        if let (Some(width), Some(height)) = (dimension(width), dimension(height)) {
            return Some((width, height));
        }
    }
    warn!(
        target: telemetry_target::ENGINE,
        setting = "engine.display_size",
        "not two positive whole numbers ([width, height]); the renderer keeps its own size"
    );
    None
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// Each of the three names reads as its preference, and anything else as
    /// vsync.
    #[test]
    fn a_present_mode_name_reads_as_its_preference() {
        assert_eq!(present_preference("vsync"), PresentPreference::Vsync);
        assert_eq!(
            present_preference("low_latency"),
            PresentPreference::LowLatency
        );
        assert_eq!(
            present_preference(" immediate "),
            PresentPreference::Immediate
        );
        assert_eq!(present_preference("mailbox"), PresentPreference::Vsync);
    }

    /// A display size reads from numbers or from text, and anything but two
    /// positive whole numbers keeps the renderer's own size.
    #[test]
    fn a_display_size_reads_two_positive_whole_numbers() {
        assert_eq!(display_frame_size(&[]), None);
        assert_eq!(
            display_frame_size(&[SettingsValue::Integer(240), SettingsValue::Integer(320)]),
            Some((240, 320))
        );
        assert_eq!(
            display_frame_size(&[
                SettingsValue::Text("320".to_string()),
                SettingsValue::Text("240".to_string()),
            ]),
            Some((320, 240))
        );
        assert_eq!(
            display_frame_size(&[SettingsValue::Integer(0), SettingsValue::Integer(320)]),
            None
        );
        assert_eq!(display_frame_size(&[SettingsValue::Integer(240)]), None);
    }
}
