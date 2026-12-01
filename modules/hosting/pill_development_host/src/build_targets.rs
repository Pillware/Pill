//! A project's `targets:` map: what each of its builds draws on.
//!
//! # Responsibilities
//!
//! - Read the top-level `targets:` section of `project_settings.yaml` and of
//!   its local override into one [`BuildTarget`] per name the project chose.
//! - Validate each target as it is read: it names a renderer, its profile is one
//!   this build knows and its fallbacks are ones the fallback table names.
//!
//! # Design
//!
//! `targets:` is not one of the scalar settings entries the host resolves, so
//! it is read on its own, beside them, the way the project's name and artifact
//! name already are. Every key inside a target belongs to this map, so an
//! unknown one is refused rather than ignored: a misspelt `profile` would
//! otherwise draw with another board's limits and say nothing.
//!
//! A target is keyed by a name the project chooses, not by its triple. Two
//! boards can share a triple - the ESP32-S3 with and without PSRAM both build
//! for `xtensa-esp32s3-espidf` - and a desktop could ask for the processor
//! renderer, so the name is the only stable key.
//!
//! The profile is kept by name and resolved on demand: a build writes the name
//! and the target's overrides into its bundle, and the renderer there resolves
//! them with [`BuildTarget::profile`], which is the same function the host
//! calls. A project with no `targets:` section gets an empty map, and the build
//! keeps the renderer its manifest already names.

// Standard library
use std::collections::BTreeMap;

// External crates
use pill_renderer_api::profile::{
    built_in, Fallback, ProfileOverride, RenderProfile, UnsupportedPolicy, BUILT_IN_PROFILE_NAMES,
};
use serde::Deserialize;

// =============================================================================
// BuildTarget
// =============================================================================

/// One entry of a project's `targets:` map.
///
/// The values are what the project declared, validated: the triple it builds
/// for, the renderer that draws on it, the profile it resolves to and the
/// fallbacks that target accepts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BuildTarget {
    /// The triple this target builds for, or `None` for the host.
    pub(crate) triple: Option<String>,
    /// The board folder under `modules/frontends/pill_embedded/res/board_configs/`
    /// whose settings an embedded build of this target reads, or `None` for the
    /// default board. A host target never names one.
    pub(crate) board: Option<String>,
    /// The renderer that draws on this target.
    pub(crate) renderer: String,
    /// The profile's name, or `None` for the renderer's own default.
    pub(crate) profile_name: Option<String>,
    /// The single limits this target changes on top of its profile.
    pub(crate) profile_overrides: ProfileOverride,
    /// The fallbacks this target accepts although they change the picture.
    pub(crate) accept_fallbacks: Vec<Fallback>,
    /// What this target does with a requirement its profile cannot meet.
    pub(crate) on_unsupported: UnsupportedPolicy,
}

impl BuildTarget {
    /// The profile this target draws with, its own limits applied.
    ///
    /// `None` when the target names no profile, which leaves the renderer to
    /// pick the one its hardware implies.
    pub(crate) fn profile(&self) -> Option<RenderProfile> {
        let name = self.profile_name.as_deref()?;
        built_in(name).map(|profile| profile.with_override(&self.profile_overrides))
    }
}

// =============================================================================
// Reading the map
// =============================================================================

/// The `targets:` section of one settings document, still as raw values, so a
/// broken entry can be reported with the name that holds it.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct TargetsSection {
    targets: BTreeMap<String, serde_norway::Value>,
}

/// One target as the file spells it, before validation.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawBuildTarget {
    #[serde(default)]
    triple: Option<String>,
    #[serde(default)]
    board: Option<String>,
    #[serde(default)]
    renderer: Option<String>,
    #[serde(default)]
    profile: Option<String>,
    #[serde(default)]
    profile_overrides: ProfileOverride,
    #[serde(default)]
    accept_fallbacks: Vec<String>,
    #[serde(default)]
    on_unsupported: UnsupportedPolicy,
}

/// Reads the `targets:` maps of a project's settings and of its local
/// override, the local one replacing an entry of the same name.
///
/// # Errors
///
/// Returns a message naming the target and the key that is wrong - an unknown
/// key, a missing renderer, a profile no built-in has, a fallback no fallback
/// has - because a project's settings are the only place these names are
/// written.
pub(crate) fn read_targets(
    project_text: &str,
    local_text: &str,
) -> Result<BTreeMap<String, BuildTarget>, String> {
    let mut targets = parse_section(project_text)?;
    for (name, target) in parse_section(local_text)? {
        targets.insert(name, target);
    }
    Ok(targets)
}

/// Reads and validates one document's `targets:` map.
fn parse_section(text: &str) -> Result<BTreeMap<String, BuildTarget>, String> {
    if text.trim().is_empty() {
        return Ok(BTreeMap::new());
    }
    let section: TargetsSection =
        serde_norway::from_str(text).map_err(|error| format!("targets: {error}"))?;
    let mut targets = BTreeMap::new();
    for (name, value) in section.targets {
        let target = validate(&name, value)?;
        targets.insert(name, target);
    }
    Ok(targets)
}

/// Validates one target's raw values.
fn validate(name: &str, value: serde_norway::Value) -> Result<BuildTarget, String> {
    let raw: RawBuildTarget =
        serde_norway::from_value(value).map_err(|error| format!("target '{name}': {error}"))?;
    let renderer = match raw.renderer {
        Some(renderer) if !renderer.trim().is_empty() => renderer,
        _ => return Err(format!("target '{name}': names no renderer")),
    };
    if let Some(triple) = &raw.triple {
        if triple.trim().is_empty() {
            return Err(format!("target '{name}': names an empty triple"));
        }
    }
    if let Some(board) = &raw.board {
        if board.trim().is_empty() {
            return Err(format!("target '{name}': names an empty board"));
        }
        if raw.triple.is_none() {
            return Err(format!(
                "target '{name}': names board '{board}' but builds for the host, \
                 which reads no board settings"
            ));
        }
    }
    let profile_name = match raw.profile {
        Some(profile) => {
            if built_in(&profile).is_none() {
                return Err(format!(
                    "target '{name}': profile '{profile}' is not one of {}",
                    BUILT_IN_PROFILE_NAMES.join(", ")
                ));
            }
            Some(profile)
        }
        None => None,
    };
    let accept_fallbacks = Fallback::parse_names(&raw.accept_fallbacks)
        .map_err(|error| format!("target '{name}': {error}"))?;
    Ok(BuildTarget {
        triple: raw.triple,
        board: raw.board,
        renderer,
        profile_name,
        profile_overrides: raw.profile_overrides,
        accept_fallbacks,
        on_unsupported: raw.on_unsupported,
    })
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// Two boards that share one triple are two targets.
    #[test]
    fn two_targets_may_share_one_triple() {
        let targets = read_targets(
            r#"
targets:
  board_s3:
    triple: xtensa-esp32s3-espidf
    renderer: pill_software_renderer
    profile: esp32s3
  board_s3_psram:
    triple: xtensa-esp32s3-espidf
    renderer: pill_software_renderer
    profile: esp32s3_psram
  desktop:
    renderer: pill_renderer
"#,
            "",
        )
        .expect("three targets");
        assert_eq!(targets.len(), 3);
        assert_eq!(
            targets["board_s3"].triple.as_deref(),
            Some("xtensa-esp32s3-espidf")
        );
        assert_eq!(targets["board_s3"].renderer, "pill_software_renderer");
        assert_eq!(targets["board_s3"].profile_name.as_deref(), Some("esp32s3"));
        assert_eq!(targets["desktop"].triple, None);
        assert_eq!(targets["desktop"].profile(), None);
    }

    /// A device target may name the board whose settings it is built with, and a
    /// host target that names one is refused: a host build reads no flash layout
    /// and no console pins.
    #[test]
    fn a_board_is_read_only_by_a_target_that_builds_for_a_device() {
        let targets = read_targets(
            r#"
targets:
  c6_xiao:
    triple: riscv32imac-esp-espidf
    board: xiao_esp32c6
    renderer: pill_software_renderer
    profile: esp32c6
  desktop:
    renderer: pill_renderer
"#,
            "",
        )
        .expect("two targets");
        assert_eq!(targets["c6_xiao"].board.as_deref(), Some("xiao_esp32c6"));
        assert_eq!(targets["desktop"].board, None);

        let error = read_targets(
            r#"
targets:
  desktop:
    board: xiao_esp32c6
    renderer: pill_renderer
"#,
            "",
        )
        .expect_err("a host target with a board");
        assert!(error.contains("desktop"), "{error}");
        assert!(error.contains("host"), "{error}");
    }

    /// A profile resolves with the target's own limits applied.
    #[test]
    fn a_target_resolves_its_profile_with_its_own_limits() {
        let targets = read_targets(
            r#"
targets:
  board_c6:
    triple: riscv32imac-esp-espidf
    renderer: pill_software_renderer
    profile: esp32c6
    profile_overrides:
      default_tier: gouraud
"#,
            "",
        )
        .expect("one target");
        let profile = targets["board_c6"].profile().expect("a resolved profile");
        assert_eq!(profile.name, "esp32c6");
        assert_eq!(
            profile.default_tier,
            pill_renderer_api::profile::ShadingTier::Gouraud
        );
        assert!(profile.offscreen_formats.is_empty());
    }

    /// A key inside a target that the map does not have is refused, naming the
    /// target and the key.
    #[test]
    fn an_unknown_key_is_refused_with_its_target_and_key() {
        let error = read_targets(
            r#"
targets:
  board_c6:
    renderer: pill_software_renderer
    rendrer: pill_renderer
"#,
            "",
        )
        .expect_err("an unknown key");
        assert!(error.contains("board_c6"), "{error}");
        assert!(error.contains("rendrer"), "{error}");
    }

    /// A profile no built-in has is refused with its name.
    #[test]
    fn an_unknown_profile_is_refused_with_its_name() {
        let error = read_targets(
            r#"
targets:
  board_c3:
    renderer: pill_software_renderer
    profile: esp32c3
"#,
            "",
        )
        .expect_err("an unknown profile");
        assert!(error.contains("board_c3"), "{error}");
        assert!(error.contains("esp32c3"), "{error}");
        assert!(error.contains("esp32c6"), "{error}");
    }

    /// A fallback the table does not name is refused with its name.
    #[test]
    fn an_unknown_fallback_is_refused_with_its_name() {
        let error = read_targets(
            r#"
targets:
  board_c6:
    renderer: pill_software_renderer
    accept_fallbacks: [hdr_to_ldr, bloom]
"#,
            "",
        )
        .expect_err("an unknown fallback");
        assert!(error.contains("board_c6"), "{error}");
        assert!(error.contains("bloom"), "{error}");
    }

    /// A target with no renderer says so.
    #[test]
    fn a_target_without_a_renderer_is_refused() {
        let error = read_targets(
            r#"
targets:
  board_c6:
    profile: esp32c6
"#,
            "",
        )
        .expect_err("no renderer");
        assert!(error.contains("board_c6"), "{error}");
        assert!(error.contains("renderer"), "{error}");
    }

    /// The local override replaces a target of the same name and leaves the
    /// others alone.
    #[test]
    fn the_local_file_replaces_a_target_of_the_same_name() {
        let targets = read_targets(
            r#"
targets:
  board_c6:
    renderer: pill_software_renderer
    profile: esp32c6
  desktop:
    renderer: pill_renderer
"#,
            r#"
targets:
  board_c6:
    renderer: pill_software_renderer
    profile: esp32c6
    profile_overrides:
      default_tier: gouraud
"#,
        )
        .expect("merged targets");
        assert_eq!(targets.len(), 2);
        let profile = targets["board_c6"].profile().expect("a resolved profile");
        assert_eq!(
            profile.default_tier,
            pill_renderer_api::profile::ShadingTier::Gouraud
        );
        assert_eq!(targets["desktop"].renderer, "pill_renderer");
    }

    /// A file with no `targets:` section, or an empty file, has no targets.
    #[test]
    fn a_project_without_the_section_has_no_targets() {
        assert!(read_targets("host:\n  logging:\n    level: info\n", "")
            .expect("no section")
            .is_empty());
        assert!(read_targets("", "").expect("an empty file").is_empty());
    }

    /// The target keeps the policy it declares and the ones it accepts.
    #[test]
    fn a_target_keeps_its_policy_and_accepted_fallbacks() {
        let targets = read_targets(
            r#"
targets:
  board_s3:
    renderer: pill_software_renderer
    profile: esp32s3_psram
    accept_fallbacks: [skip_fullscreen_pass]
    on_unsupported: refuse
"#,
            "",
        )
        .expect("one target");
        let target = &targets["board_s3"];
        assert_eq!(target.on_unsupported, UnsupportedPolicy::Refuse);
        assert_eq!(target.accept_fallbacks, [Fallback::SkipFullscreenPass]);
    }
}
