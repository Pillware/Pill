//! A board's render profile, as the file its board folder carries.
//!
//! # Responsibilities
//!
//! - Read `<board_configs>/<board>/render_profile.yaml` into a
//!   [`RenderProfile`].
//! - Name the folder shape and the file once, so a caller can report where a
//!   board's profile is expected and a missing one is a message rather than a
//!   silent default.
//!
//! # Design
//!
//! The file lists every field of the profile and nothing else, so it is parsed
//! straight into [`RenderProfile`]: that struct refuses a key it does not know
//! and a field that is missing, which makes the file the board's complete
//! answer with nothing inherited and nothing defaulted. A board that forgets a
//! limit is refused instead of being drawn with the vocabulary's default, which
//! would look like a working build.
//!
//! A profile belongs to a board, not to a chip: two boards of one chip carry
//! two files that start equal and may part once each has been measured on its
//! own panel. Nothing here compares them.
//!
//! The values are spelled as the profile's own serde form spells them: the
//! limits and the enums are `snake_case`, and a pass kind keeps the name the
//! renderer's asset vocabulary gives it (`Geometry`, `Fullscreen`, `Skybox`),
//! because that is the name an asset and a pass share.

// Standard library
use std::path::{Path, PathBuf};

// External crates
use pill_renderer_api::profile::RenderProfile;

// =============================================================================
// Constants
// =============================================================================

/// Where the board folders sit, relative to the engine workspace root
/// (`modules/`).
pub(crate) const BOARD_CONFIGS_DIRECTORY: &str = "frontends/pill_embedded/res/board_configs";

/// The file each board folder carries its render profile in.
pub(crate) const PROFILE_FILE_NAME: &str = "render_profile.yaml";

// =============================================================================
// Reading
// =============================================================================

/// The folder holding `board`'s settings, SDK config, flash layout and render
/// profile.
pub(crate) fn board_directory(workspace_root: &Path, board: &str) -> PathBuf {
    workspace_root.join(BOARD_CONFIGS_DIRECTORY).join(board)
}

/// The render profile the board folder `directory` describes.
///
/// # Errors
///
/// Returns a message naming the file when it cannot be read, and the file with
/// the parser's own message when a key is unknown or a field is missing - the
/// two mistakes this file can make.
pub(crate) fn read(directory: &Path) -> Result<RenderProfile, String> {
    let path = directory.join(PROFILE_FILE_NAME);
    let text = std::fs::read_to_string(&path)
        .map_err(|error| format!("{} does not read: {error}", path.display()))?;
    serde_norway::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::ScratchDirectory;
    use pill_renderer_api::profile::{
        DoubleBuffering, Filtering, OffscreenFormat, OffscreenMemory, ShadingTier, SkyboxSupport,
    };

    /// Every board folder this repository ships a profile for.
    const BOARDS: [&str; 4] = [
        "esp32_c6_devkitc_1_n8",
        "xiao_esp32c6",
        "xiao_esp32s3",
        "xiao_esp32s3_psram",
    ];

    /// The engine workspace root (`modules/`), two folders above this crate.
    fn workspace_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    /// Reads one board's file from the real board folder.
    fn board_profile(board: &str) -> RenderProfile {
        read(&board_directory(&workspace_root(), board))
            .unwrap_or_else(|error| panic!("read board {board}: {error}"))
    }

    /// Writes `text` into a scratch folder as one board's profile.
    fn scratch_profile(label: &str, text: &str) -> ScratchDirectory {
        let directory = ScratchDirectory::new(label);
        directory.write(PROFILE_FILE_NAME, text);
        directory
    }

    /// The text of one real board file, for the tests that break a copy of it.
    fn board_text(board: &str) -> String {
        let path = board_directory(&workspace_root(), board).join(PROFILE_FILE_NAME);
        std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
    }

    /// The C6 files state the numbers that board measured: the capture minus the
    /// reserve, the texture slice and the contiguous run.
    #[test]
    fn the_c6_boards_state_their_measured_numbers() {
        for board in ["esp32_c6_devkitc_1_n8", "xiao_esp32c6"] {
            let profile = board_profile(board);
            assert_eq!(profile.name, "esp32c6", "board {board}");
            assert_eq!(
                profile.tiers,
                [ShadingTier::Flat, ShadingTier::Gouraud],
                "board {board}"
            );
            assert_eq!(profile.default_tier, ShadingTier::Flat);
            assert_eq!(
                profile.ram_budget_bytes,
                Some(16_544),
                "the 32 928-byte capture minus the 16 KiB reserve"
            );
            assert_eq!(profile.texture_ram_budget_bytes, Some(8_192));
            assert_eq!(
                profile.surface_budget_bytes,
                Some(284_672),
                "the 278 KB contiguous run the board reported"
            );
            assert_eq!(profile.filtering, Filtering::Nearest);
            assert_eq!(profile.double_buffering, DoubleBuffering::Unavailable);
            assert!(profile.offscreen_formats.is_empty());
            assert_eq!(profile.max_resolution, (240, 240));
            assert!(!profile.mipmaps && !profile.cubemaps && !profile.ray_tracing);
        }
    }

    /// The S3 files state what that chip can draw, with and without PSRAM, and
    /// carry no budgets because no S3 has reported a capture.
    #[test]
    fn the_s3_boards_state_what_they_can_draw() {
        let s3 = board_profile("xiao_esp32s3");
        assert_eq!(s3.name, "esp32s3");
        assert_eq!(s3.tiers, ShadingTier::ALL);
        assert_eq!(s3.default_tier, ShadingTier::Gouraud);
        assert_eq!(s3.filtering, Filtering::Bilinear);
        assert_eq!(s3.double_buffering, DoubleBuffering::InternalStrips);
        assert_eq!(s3.ram_budget_bytes, None, "no S3 reported a heap capture");
        assert!(s3.offscreen_formats.is_empty());

        let psram = board_profile("xiao_esp32s3_psram");
        assert_eq!(psram.name, "esp32s3_psram");
        assert_eq!(psram.offscreen_formats, [OffscreenFormat::Rgba8]);
        assert_eq!(psram.offscreen_memory, OffscreenMemory::Psram);
        assert_eq!(psram.double_buffering, DoubleBuffering::PsramFramebuffer);
        assert_eq!(psram.fullscreen_downscale_at_least, 2);
        assert_eq!(psram.max_extra_outputs, 2);
        assert_eq!(psram.skybox, SkyboxSupport::PerPixel);
        assert!(psram.mipmaps && psram.cubemaps);
        assert!(psram.shader_features.derivatives);
    }

    /// Every board lists its tiers cheapest first and names a default it allows,
    /// which is what makes capping a request a comparison rather than a table.
    #[test]
    fn every_board_lists_its_tiers_cheapest_first() {
        for board in BOARDS {
            let profile = board_profile(board);
            assert!(
                profile.tiers.windows(2).all(|pair| pair[0] < pair[1]),
                "{board} lists its tiers out of order"
            );
            assert!(
                profile.tiers.contains(&profile.default_tier),
                "{board} names a default tier it does not allow"
            );
        }
    }

    /// A key the profile has no field for is refused, and the message names it:
    /// a misspelt limit must not be dropped on the floor.
    #[test]
    fn an_unknown_key_is_refused_with_its_name() {
        let text = format!("{}colour_depth: 8\n", board_text("xiao_esp32s3"));
        let directory = scratch_profile("profile_unknown_key", &text);
        let error = read(directory.path()).expect_err("an unknown key");
        assert!(error.contains("colour_depth"), "{error}");
    }

    /// A field left out is refused, and the message names it: a board that
    /// forgets a limit has no business drawing.
    #[test]
    fn a_missing_field_is_refused_with_its_name() {
        let text = board_text("xiao_esp32s3")
            .lines()
            .filter(|line| !line.starts_with("depth_bits:"))
            .collect::<Vec<_>>()
            .join("\n");
        let directory = scratch_profile("profile_missing_field", &text);
        let error = read(directory.path()).expect_err("a missing field");
        assert!(error.contains("depth_bits"), "{error}");
    }

    /// A board folder with no profile in it is refused with the path that was
    /// tried, which is what a mistyped `board:` looks like.
    #[test]
    fn a_missing_file_is_refused_with_its_path() {
        let directory = ScratchDirectory::new("profile_missing_file");
        let error = read(directory.path()).expect_err("no profile file");
        let expected = directory.path().join(PROFILE_FILE_NAME);
        assert!(
            error.contains(&expected.display().to_string()),
            "the message names the file it tried: {error}"
        );
    }
}
