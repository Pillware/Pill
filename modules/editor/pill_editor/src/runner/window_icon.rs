//! The editor window's icons: the Pill mark, decoded from the PNGs it embeds.
//!
//! # Responsibilities
//!
//! - [`window_icon`]: the small icon the main window is created with, which the
//!   title strip and Alt+Tab draw.
//! - [`taskbar_icon`]: the big icon the taskbar button draws, which Windows
//!   takes from the window's own `ICON_BIG` before it ever looks at the
//!   executable's resource.
//! - [`decode`]: one PNG in the shape winit takes - square, 8-bit RGBA.
//!
//! # Design
//!
//! The PNGs beside this crate are embedded in the binary, so the editor has its
//! icons wherever it runs: no asset store, no project and no file beside the
//! executable. They are rendered from the same mark the menu bar draws by
//! `devops/tools/generate_app_icons.py`, so the window's icons and the menu
//! bar's cannot disagree.
//!
//! The two sizes are not interchangeable. winit's `with_window_icon` sets only
//! `ICON_SMALL`; the taskbar's button is `ICON_BIG`, which only
//! `with_taskbar_icon` sets, and Windows scales that one image for every button
//! size - so it is the 256-pixel render rather than the 64-pixel window icon.
//!
//! An icon that will not decode is a broken build asset, not a reason to refuse
//! to open: the failure is logged and the window opens without one.

// Standard library
use std::io::Cursor;

// External crates
use winit::window::Icon;

// Current crate
use pill_core::telemetry::telemetry_target;
use pill_core::warn;

/// The window icon every editor build renders: 64 pixels square.
const WINDOW_ICON_PNG: &[u8] = include_bytes!("../../res/pill_editor_window_icon_black.png");

/// The taskbar icon every editor build renders: 256 pixels square, the ceiling
/// winit names for `ICON_BIG`.
const TASKBAR_ICON_PNG: &[u8] = include_bytes!("../../res/pill_editor_black.png");

// =============================================================================
// Free Functions
// =============================================================================

/// The icon the editor's main window is created with.
///
/// Returns `None` when the embedded PNG does not decode, having logged why: a
/// missing icon costs the window its picture, not the editor its window.
#[must_use]
pub(super) fn window_icon() -> Option<Icon> {
    load(WINDOW_ICON_PNG)
}

/// The icon the editor's taskbar button draws.
///
/// Returns `None` on the same terms as [`window_icon`]: the button then falls
/// back to the icon the build script links into the executable.
#[must_use]
pub(super) fn taskbar_icon() -> Option<Icon> {
    load(TASKBAR_ICON_PNG)
}

/// Decodes one embedded PNG, logging what it was when it will not do.
fn load(png: &[u8]) -> Option<Icon> {
    match decode(png) {
        Ok(icon) => Some(icon),
        Err(reason) => {
            warn!(
                target: telemetry_target::EDITOR,
                reason = %reason,
                "[editor] the window icon did not load"
            );
            None
        }
    }
}

/// Decodes one PNG into a window icon.
///
/// # Errors
///
/// Returns a message naming what the file was when it is not a square,
/// 8-bit-per-channel RGBA PNG, or when winit refuses the pixel data.
fn decode(bytes: &[u8]) -> Result<Icon, String> {
    let mut reader = png::Decoder::new(Cursor::new(bytes))
        .read_info()
        .map_err(|error| format!("the PNG header did not read: {error}"))?;
    let capacity = reader
        .output_buffer_size()
        .ok_or_else(|| "the PNG reports no decoded size".to_owned())?;
    let mut pixels = vec![0_u8; capacity];
    let frame = reader
        .next_frame(&mut pixels)
        .map_err(|error| format!("the PNG data did not decode: {error}"))?;
    pixels.truncate(frame.buffer_size());
    if frame.color_type != png::ColorType::Rgba || frame.bit_depth != png::BitDepth::Eight {
        return Err(format!(
            "the PNG is {:?} at {:?}, and a window icon is 8-bit RGBA",
            frame.color_type, frame.bit_depth
        ));
    }
    if frame.width != frame.height {
        return Err(format!(
            "the PNG is {}x{}, and a window icon is square",
            frame.width, frame.height
        ));
    }
    Icon::from_rgba(pixels, frame.width, frame.height)
        .map_err(|error| format!("winit refused the pixels: {error}"))
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// The pixel size one embedded PNG declares, read from its header.
    fn declared_size(png: &[u8]) -> (u32, u32) {
        let reader = png::Decoder::new(Cursor::new(png))
            .read_info()
            .expect("the embedded PNG has a readable header");
        (reader.info().width, reader.info().height)
    }

    /// Both slots take any square size, and Windows scales the taskbar's own
    /// image down for every button it draws - so a taskbar asset swapped for a
    /// small one would show as a blur rather than as a refusal.
    #[test]
    fn the_taskbar_icon_is_the_larger_square_windows_scales_from() {
        assert_eq!(declared_size(WINDOW_ICON_PNG), (64, 64));
        assert_eq!(declared_size(TASKBAR_ICON_PNG), (256, 256));
        assert!(
            decode(WINDOW_ICON_PNG).is_ok(),
            "the window icon decodes: {:?}",
            decode(WINDOW_ICON_PNG).err()
        );
        assert!(
            decode(TASKBAR_ICON_PNG).is_ok(),
            "the taskbar icon decodes: {:?}",
            decode(TASKBAR_ICON_PNG).err()
        );
    }
}
