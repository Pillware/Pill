//! A project's `targets:` map: what each of its builds draws on.
//!
//! # Responsibilities
//!
//! - Read the top-level `targets:` section of `project_settings.yaml` and of
//!   its local override into one [`BuildTarget`] per name the project chose.
//! - Validate each target as it is read: it names a renderer, a target that
//!   builds for a device names the board it builds for, and its fallbacks are
//!   ones the fallback table names.
//! - Resolve the profile such a target draws with, out of that board folder's
//!   `render_profile.yaml`, with the target's own limits applied.
//!
//! # Design
//!
//! `targets:` is not one of the scalar settings entries the host resolves, so
//! it is read on its own, beside them, the way the project's name and artifact
//! name already are. Every key inside a target belongs to this map, so an
//! unknown one is refused rather than ignored: a misspelt `board` would
//! otherwise draw with another board's limits and say nothing.
//!
//! A target is keyed by a name the project chooses, not by its triple. Two
//! boards can share a triple - the ESP32-S3 with and without PSRAM both build
//! for `xtensa-esp32s3-espidf` - and a desktop could ask for the processor
//! renderer, so the name is the only stable key.
//!
//! The board decides the profile: a target that builds for a device names its
//! board, that board's folder holds its complete render profile, and the
//! target's `profile_overrides` are the only thing it may add. A target that
//! builds for the host names no board, so it resolves no profile and the
//! renderer keeps its own defaults, which is what a desktop build wants. A
//! project with no `targets:` section gets an empty map, and the build keeps
//! the renderer its manifest already names.

// Standard library
use std::collections::BTreeMap;
use std::path::Path;

// External crates
use pill_renderer_api::profile::{Fallback, ProfileOverride, RenderProfile, UnsupportedPolicy};
use serde::Deserialize;

// =============================================================================
// BuildTarget
// =============================================================================

/// One entry of a project's `targets:` map.
///
/// The values are what the project declared, validated: the triple it builds
/// for, the board it builds for, the renderer that draws on it, the profile it
/// resolved to and the fallbacks that target accepts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BuildTarget {
    /// The triple this target builds for, or `None` for the host.
    pub(crate) triple: Option<String>,
    /// The board folder under `modules/frontends/pill_embedded/res/board_configs/`
    /// whose settings, flash layout and render profile this target builds
    /// with, or `None` for a target that builds for the host.
    pub(crate) board: Option<String>,
    /// The renderer that draws on this target.
    pub(crate) renderer: String,
    /// The profile this target draws with, its own limits already applied, or
    /// `None` for a target that builds for the host and names no board.
    pub(crate) profile: Option<RenderProfile>,
    /// The fallbacks this target accepts although they change the picture.
    pub(crate) accept_fallbacks: Vec<Fallback>,
    /// What this target does with a requirement its profile cannot meet.
    pub(crate) on_unsupported: UnsupportedPolicy,
}

impl BuildTarget {
    /// The profile this target draws with, when it builds for a board.
    ///
    /// `None` for a host target, which leaves the renderer to its own defaults.
    pub(crate) fn profile(&self) -> Option<&RenderProfile> {
        self.profile.as_ref()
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
    /// One [`RawBuildTarget`] per build target, under a name the project
    /// chooses. `build_shipping.py --target <name>` builds one; no target is
    /// declared by default.
    targets: BTreeMap<String, serde_norway::Value>,
}

/// One target as the file spells it, before validation.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawBuildTarget {
    /// The target triple to build for, for example `riscv32imac-esp-espidf`.
    /// Left out, the build is for the machine it runs on; any other triple
    /// makes it an embedded build.
    #[serde(default)]
    triple: Option<String>,
    /// The board folder under `modules/frontends/pill_embedded/res/board_configs/`
    /// this target builds with: its ESP-IDF settings, its flash layout and its
    /// render profile. Required for an embedded target, which has no numbers
    /// without it; a host target names none.
    #[serde(default)]
    board: Option<String>,
    /// The renderer this target is meant for. Required.
    #[serde(default)]
    renderer: Option<String>,
    /// The single limits the target changes on top of its board's render
    /// profile.
    #[serde(default)]
    profile_overrides: ProfileOverride,
    /// The [`Fallback`]s the target accepts beyond the ones allowed by default.
    #[serde(default)]
    accept_fallbacks: Vec<String>,
    /// What the capability check does with something the render profile cannot
    /// draw.
    #[serde(default)]
    on_unsupported: UnsupportedPolicy,
}

/// Reads the `targets:` maps of a project's settings and of its local
/// override, the local one replacing an entry of the same name.
///
/// `workspace_root` is the engine workspace (`modules/`), where the board
/// folders sit under `frontends/pill_embedded/res/board_configs/`.
///
/// # Errors
///
/// Returns a message naming the target and the key that is wrong - an unknown
/// key, a missing renderer, an embedded target with no board, a board folder
/// with no readable profile, a fallback no fallback has - because a project's
/// settings are the only place these names are written.
pub(crate) fn read_targets(
    workspace_root: &Path,
    project_text: &str,
    local_text: &str,
) -> Result<BTreeMap<String, BuildTarget>, String> {
    let mut targets = parse_section(workspace_root, project_text)?;
    for (name, target) in parse_section(workspace_root, local_text)? {
        targets.insert(name, target);
    }
    Ok(targets)
}

/// Reads and validates one document's `targets:` map.
fn parse_section(
    workspace_root: &Path,
    text: &str,
) -> Result<BTreeMap<String, BuildTarget>, String> {
    if text.trim().is_empty() {
        return Ok(BTreeMap::new());
    }
    let section: TargetsSection =
        serde_norway::from_str(text).map_err(|error| format!("targets: {error}"))?;
    let mut targets = BTreeMap::new();
    for (name, value) in section.targets {
        let target = validate(workspace_root, &name, value)?;
        targets.insert(name, target);
    }
    Ok(targets)
}

/// Validates one target's raw values and resolves the profile it draws with.
fn validate(
    workspace_root: &Path,
    name: &str,
    value: serde_norway::Value,
) -> Result<BuildTarget, String> {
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
    }
    let profile = match (&raw.triple, &raw.board) {
        (Some(_), Some(board)) => {
            let directory = crate::render_profile_file::board_directory(workspace_root, board);
            let profile = crate::render_profile_file::read(&directory)
                .map_err(|error| format!("target '{name}': board '{board}': {error}"))?;
            Some(profile.with_override(&raw.profile_overrides))
        }
        (Some(_), None) => {
            return Err(format!(
                "target '{name}': builds for a device but names no board, so it has no \
                 render profile; name the board folder it is built for"
            ));
        }
        (None, Some(board)) => {
            return Err(format!(
                "target '{name}': names board '{board}' but builds for the host, \
                 which reads no board settings"
            ));
        }
        (None, None) => {
            if raw.profile_overrides != ProfileOverride::default() {
                return Err(format!(
                    "target '{name}': names no board, so its `profile_overrides` would \
                     change nothing"
                ));
            }
            None
        }
    };
    let accept_fallbacks = Fallback::parse_names(&raw.accept_fallbacks)
        .map_err(|error| format!("target '{name}': {error}"))?;
    Ok(BuildTarget {
        triple: raw.triple,
        board: raw.board,
        renderer,
        profile,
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
    use pill_renderer_api::profile::DoubleBuffering;
    use std::path::PathBuf;

    /// The engine workspace root (`modules/`), where the board folders sit.
    fn workspace_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    /// Reads a project's targets against the real board folders.
    fn read(project_text: &str, local_text: &str) -> Result<BTreeMap<String, BuildTarget>, String> {
        read_targets(&workspace_root(), project_text, local_text)
    }

    /// Two boards that share one triple are two targets.
    #[test]
    fn two_targets_may_share_one_triple() {
        let targets = read(
            r#"
targets:
  board_s3:
    triple: xtensa-esp32s3-espidf
    board: xiao_esp32s3
    renderer: pill_software_renderer
  board_s3_psram:
    triple: xtensa-esp32s3-espidf
    board: xiao_esp32s3_psram
    renderer: pill_software_renderer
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
        assert_eq!(
            targets["board_s3"].profile().expect("a profile").name,
            "esp32s3"
        );
        assert_eq!(
            targets["board_s3_psram"]
                .profile()
                .expect("a profile")
                .double_buffering,
            DoubleBuffering::PsramFramebuffer,
            "the two boards of one triple resolved two different profiles"
        );
        assert_eq!(
            targets["board_s3"]
                .profile()
                .expect("a profile")
                .double_buffering,
            DoubleBuffering::InternalStrips
        );
        assert_eq!(targets["desktop"].triple, None);
        assert_eq!(targets["desktop"].profile(), None);
    }

    /// A device target may name the board whose settings it is built with, and a
    /// host target that names one is refused: a host build reads no flash layout
    /// and no console pins.
    #[test]
    fn a_board_is_read_only_by_a_target_that_builds_for_a_device() {
        let targets = read(
            r#"
targets:
  c6_xiao:
    triple: riscv32imac-esp-espidf
    board: xiao_esp32c6
    renderer: pill_software_renderer
  desktop:
    renderer: pill_renderer
"#,
            "",
        )
        .expect("two targets");
        assert_eq!(targets["c6_xiao"].board.as_deref(), Some("xiao_esp32c6"));
        assert_eq!(targets["desktop"].board, None);

        let error = read(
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

    /// A profile resolves from the target's board, with its own limits applied.
    #[test]
    fn a_target_resolves_its_profile_with_its_own_limits() {
        let targets = read(
            r#"
targets:
  board_c6:
    triple: riscv32imac-esp-espidf
    board: xiao_esp32c6
    renderer: pill_software_renderer
    profile_overrides:
      default_tier: gouraud
      max_resolution: [240, 280]
"#,
            "",
        )
        .expect("one target");
        let profile = targets["board_c6"].profile().expect("a resolved profile");
        assert_eq!(profile.name, "esp32c6");
        assert_eq!(
            profile.default_tier,
            pill_renderer_api::profile::ShadingTier::Gouraud,
            "the target's own tier replaced the board's flat default"
        );
        assert_eq!(
            profile.max_resolution,
            (240, 280),
            "the target's own panel size replaced the board's"
        );
        assert!(profile.offscreen_formats.is_empty());
    }

    /// A key inside a target that the map does not have is refused, naming the
    /// target and the key.
    #[test]
    fn an_unknown_key_is_refused_with_its_target_and_key() {
        let error = read(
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

    /// The `profile` key is gone: a target that still writes it is refused as an
    /// unknown key rather than read, because the board decides the numbers now.
    #[test]
    fn the_profile_key_is_refused() {
        let error = read(
            r#"
targets:
  board_c6:
    triple: riscv32imac-esp-espidf
    board: xiao_esp32c6
    renderer: pill_software_renderer
    profile: esp32c6
"#,
            "",
        )
        .expect_err("the removed profile key");
        assert!(error.contains("board_c6"), "{error}");
        assert!(error.contains("profile"), "{error}");
    }

    /// A target that builds for a device must name its board: with `profile`
    /// gone, the board is the only thing that decides its numbers.
    #[test]
    fn a_device_target_must_name_its_board() {
        let error = read(
            r#"
targets:
  board_c3:
    triple: riscv32imac-esp-espidf
    renderer: pill_software_renderer
"#,
            "",
        )
        .expect_err("a device target with no board");
        assert!(error.contains("board_c3"), "{error}");
        assert!(error.contains("board"), "{error}");
        assert!(error.contains("render profile"), "{error}");
    }

    /// A board folder that is not there, or has no profile in it, is refused
    /// with the board's name: a mistyped board must not draw another one's
    /// numbers.
    #[test]
    fn an_unknown_board_is_refused_with_its_name() {
        let error = read(
            r#"
targets:
  board_c3:
    triple: riscv32imac-esp-espidf
    board: xiao_esp32c3
    renderer: pill_software_renderer
"#,
            "",
        )
        .expect_err("an unknown board");
        assert!(error.contains("board_c3"), "{error}");
        assert!(error.contains("xiao_esp32c3"), "{error}");
        assert!(error.contains("render_profile.yaml"), "{error}");
    }

    /// Overrides without a board are refused: a host target has no profile for
    /// them to change, so they would be a setting that does nothing.
    #[test]
    fn overrides_without_a_board_are_refused() {
        let error = read(
            r#"
targets:
  desktop:
    renderer: pill_renderer
    profile_overrides:
      default_tier: gouraud
"#,
            "",
        )
        .expect_err("overrides with no profile");
        assert!(error.contains("desktop"), "{error}");
        assert!(error.contains("profile_overrides"), "{error}");
    }

    /// A fallback the table does not name is refused with its name.
    #[test]
    fn an_unknown_fallback_is_refused_with_its_name() {
        let error = read(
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
        let error = read(
            r#"
targets:
  board_c6:
    triple: riscv32imac-esp-espidf
    board: xiao_esp32c6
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
        let targets = read(
            r#"
targets:
  board_c6:
    triple: riscv32imac-esp-espidf
    board: xiao_esp32c6
    renderer: pill_software_renderer
  desktop:
    renderer: pill_renderer
"#,
            r#"
targets:
  board_c6:
    triple: riscv32imac-esp-espidf
    board: xiao_esp32c6
    renderer: pill_software_renderer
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
        assert!(read("host:\n  logging:\n    level: info\n", "")
            .expect("no section")
            .is_empty());
        assert!(read("", "").expect("an empty file").is_empty());
    }

    /// The target keeps the policy it declares and the ones it accepts.
    #[test]
    fn a_target_keeps_its_policy_and_accepted_fallbacks() {
        let targets = read(
            r#"
targets:
  board_s3:
    triple: xtensa-esp32s3-espidf
    board: xiao_esp32s3_psram
    renderer: pill_software_renderer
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
