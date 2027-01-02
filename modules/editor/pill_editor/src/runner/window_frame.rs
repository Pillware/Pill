//! The editor window's own frame: rounded corners and a one-pixel border.
//!
//! # Responsibilities
//!
//! - [`apply`]: round the window's corners and give it a border, through the
//!   desktop compositor.
//! - [`to_border_color`]: the border colour, taken from the theme's line colour.
//! - [`set_background`]: the colour the window shows before anything is drawn
//!   into it.
//! - [`conceal`] and [`reveal`]: keep a shown window off the screen until it is
//!   placed and painted.
//!
//! # Design
//!
//! The window starts with a system title bar while the splash shows; from the
//! editor's first frame on it has none (`system_frame`), so nothing draws its
//! frame unless this does. Windows 11's compositor draws both parts of the
//! frame. The corner preference rounds the window, including the composition
//! overlay above it, and the border colour paints the one-pixel line along its
//! edge, antialiased. The compositor draws the window's shadow too, and a
//! maximized window keeps square corners.
//!
//! The corner radius is the compositor's, not ours: `DwmSetWindowAttribute`
//! accepts only `DWMWCP_ROUND` (8px at 100% DPI) or `DWMWCP_ROUNDSMALL` (4px),
//! so an exact 6px would need a window region on the outside, which loses the
//! antialiasing, the shadow and this border in one go.
//!
//! The border follows the theme, so [`apply`] runs again whenever the editor's
//! theme resolves to something new.

// Current crate
use pill_editor_core::egui::Color32;
use pill_editor_core::style::Palette;
use winit::window::Window;

// =============================================================================
// Free Functions
// =============================================================================

/// Returns the colour of the window's one-pixel border.
///
/// The theme's line colour is what every separator and panel edge already
/// uses, so the window's own edge reads as one more of them: a step lighter
/// than the window's background without competing with the content.
#[must_use]
pub(super) fn to_border_color(palette: &Palette) -> Color32 {
    palette.line
}

/// Rounds the window's corners and draws its one-pixel border in `border`.
///
/// Both are the desktop compositor's work. On a Windows 11 desktop the window
/// gains the rounded corners every other window has, and the border is drawn
/// along that rounded edge. A platform or a Windows version without the
/// attributes keeps a square, borderless window. The look is cosmetic and
/// nothing else depends on it, so a refusal is logged at debug level only.
pub(super) fn apply(window: &Window, border: Color32) {
    #[cfg(windows)]
    platform::apply(window, border);
    #[cfg(not(windows))]
    {
        let _ = (window, border);
    }
}

/// Makes `window` paint itself in `background` wherever nothing is drawn yet.
///
/// Winit's windows have no background of their own, and Windows shows such a
/// window white until its first frame. Call this before the window is shown.
/// Elsewhere this does nothing.
pub(super) fn set_background(window: &Window, background: Color32) {
    #[cfg(windows)]
    platform::set_background(window, background);
    #[cfg(not(windows))]
    {
        let _ = (window, background);
    }
}

/// Keeps `window` off the screen while it counts as shown, until [`reveal`].
///
/// Elsewhere than on Windows this does nothing.
pub(super) fn conceal(window: &Window) {
    #[cfg(windows)]
    platform::set_cloaked(window, true);
    #[cfg(not(windows))]
    let _ = window;
}

/// Paints the background of `window` and puts the window on the screen.
pub(super) fn reveal(window: &Window) {
    #[cfg(windows)]
    {
        platform::paint_now(window);
        platform::set_cloaked(window, false);
    }
    #[cfg(not(windows))]
    let _ = window;
}

// =============================================================================
// Windows
// =============================================================================

/// The `DwmSetWindowAttribute` calls behind [`apply`], and the window procedure
/// behind [`set_background`].
#[cfg(windows)]
mod platform {
    // Standard library
    use std::mem::size_of;

    // External crates
    use pill_core::{debug, telemetry::telemetry_target};
    use pill_editor_core::egui::Color32;
    use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::Graphics::Dwm::{
        DwmFlush, DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_CLOAK,
        DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DWM_WINDOW_CORNER_PREFERENCE,
    };
    use windows::Win32::Graphics::Gdi::{
        CreateSolidBrush, DeleteObject, FillRect, RedrawWindow, HDC, RDW_ERASE, RDW_ERASENOW,
        RDW_INVALIDATE,
    };
    use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, WM_ERASEBKGND, WM_NCDESTROY};
    use winit::window::Window;

    /// Tells this subclass apart from any other on the same window.
    const BACKGROUND_SUBCLASS_ID: usize = 3;

    /// The corner the compositor rounds the window to.
    ///
    /// `DWMWCP_ROUND` is the 8px radius every Windows 11 window has;
    /// `DWMWCP_ROUNDSMALL` is the 4px one. There is nothing between them and no
    /// attribute takes a radius of the app's own.
    const CORNER_PREFERENCE: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND;

    /// Rounds the window's corners and draws its border in `border`.
    pub(super) fn apply(window: &Window, border: Color32) {
        let Some(hwnd) = super::hwnd(window) else {
            debug!(
                target: telemetry_target::EDITOR,
                "the window's frame was skipped: it has no HWND"
            );
            return;
        };
        // Step 1: the rounded corners. A maximized window squares them itself,
        // which is what the platform's own windows do.
        let corner_preference = CORNER_PREFERENCE;
        if let Err(error) = set_dwm_attribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner_preference as *const DWM_WINDOW_CORNER_PREFERENCE,
            size_of::<DWM_WINDOW_CORNER_PREFERENCE>(),
        ) {
            debug!(
                target: telemetry_target::EDITOR,
                error = %error,
                "the window's corners stay square"
            );
        }
        // Step 2: the one-pixel border, in the theme's own line colour.
        let border_color_ref = to_color_ref(border);
        if let Err(error) = set_dwm_attribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &border_color_ref,
            size_of::<u32>(),
        ) {
            debug!(
                target: telemetry_target::EDITOR,
                error = %error,
                "the window keeps no border"
            );
        }
        debug!(
            target: telemetry_target::EDITOR,
            border = %format!("#{:02x}{:02x}{:02x}", border.r(), border.g(), border.b()),
            "window frame applied"
        );
    }

    /// Paints the empty window in `background` from now on.
    pub(super) fn set_background(window: &Window, background: Color32) {
        let is_installed = super::hwnd(window)
            .is_some_and(|window_handle| install_background(window_handle, background));
        if !is_installed {
            debug!(
                target: telemetry_target::EDITOR,
                "the window keeps the system's background"
            );
        }
    }

    /// Tells the compositor whether to leave `window` out of the picture.
    pub(super) fn set_cloaked(window: &Window, is_cloaked: bool) {
        let Some(window_handle) = super::hwnd(window) else {
            return;
        };
        let attribute_value = i32::from(is_cloaked);
        if let Err(error) = set_dwm_attribute(
            window_handle,
            DWMWA_CLOAK,
            &attribute_value,
            size_of::<i32>(),
        ) {
            debug!(
                target: telemetry_target::EDITOR,
                error = %error,
                is_cloaked,
                "the window's cloak was refused"
            );
        }
    }

    /// Paints the background of `window` and waits until the compositor has it.
    pub(super) fn paint_now(window: &Window) {
        let Some(window_handle) = super::hwnd(window) else {
            return;
        };
        // SAFETY: the calls take a live window and no pointers. A refusal only
        // means that the window appears before it is painted.
        unsafe {
            let _ = RedrawWindow(
                Some(window_handle),
                None,
                None,
                RDW_INVALIDATE | RDW_ERASE | RDW_ERASENOW,
            );
            let _ = DwmFlush();
        }
    }

    /// Puts [`paint_background`] in front of the window's own procedure. Must be
    /// called on the window's own thread.
    pub(super) fn install_background(window_handle: HWND, background: Color32) -> bool {
        // SAFETY: the callback has the signature a subclass procedure needs,
        // its data is a plain number, and it removes itself with the window.
        unsafe {
            SetWindowSubclass(
                window_handle,
                Some(paint_background),
                BACKGROUND_SUBCLASS_ID,
                to_color_ref(background) as usize,
            )
        }
        .as_bool()
    }

    /// Fills the window with `background_color` when Windows asks for its
    /// background, and passes every other message on.
    unsafe extern "system" fn paint_background(
        window_handle: HWND,
        message: u32,
        word_parameter: WPARAM,
        long_parameter: LPARAM,
        _subclass_id: usize,
        background_color: usize,
    ) -> LRESULT {
        if message == WM_ERASEBKGND {
            let mut client_rectangle = RECT::default();
            // SAFETY: this message's first parameter is the device context to
            // paint into, and the brush is deleted after its only use.
            unsafe {
                if GetClientRect(window_handle, &mut client_rectangle).is_ok() {
                    let background_brush = CreateSolidBrush(COLORREF(background_color as u32));
                    FillRect(
                        HDC(word_parameter.0 as *mut _),
                        &client_rectangle,
                        background_brush,
                    );
                    let _ = DeleteObject(background_brush.into());
                }
            }
            // Any value but zero tells Windows that the background is painted.
            return LRESULT(1);
        }
        if message == WM_NCDESTROY {
            // SAFETY: this removes the subclass from the window it is running
            // for, on the window's own thread.
            unsafe {
                let _ = RemoveWindowSubclass(
                    window_handle,
                    Some(paint_background),
                    BACKGROUND_SUBCLASS_ID,
                );
            }
        }
        // SAFETY: the message's own parameters, passed on unchanged.
        unsafe { DefSubclassProc(window_handle, message, word_parameter, long_parameter) }
    }

    /// Sets one DWM attribute to the value `attribute_value` points at, which
    /// is `attribute_value_size_bytes` bytes long.
    fn set_dwm_attribute<T>(
        hwnd: HWND,
        attribute: windows::Win32::Graphics::Dwm::DWMWINDOWATTRIBUTE,
        attribute_value: *const T,
        attribute_value_size_bytes: usize,
    ) -> windows::core::Result<()> {
        // SAFETY: `attribute_value` points at a live value of
        // `attribute_value_size_bytes` bytes that outlives the call, and the
        // attribute expects exactly that type and size.
        unsafe {
            DwmSetWindowAttribute(
                hwnd,
                attribute,
                attribute_value.cast(),
                attribute_value_size_bytes as u32,
            )?;
        }
        Ok(())
    }

    /// Returns `colour` as the `COLORREF` a DWM attribute takes: `0x00BBGGRR`.
    pub(super) fn to_color_ref(colour: Color32) -> u32 {
        u32::from(colour.b()) << 16 | u32::from(colour.g()) << 8 | u32::from(colour.r())
    }
}

/// Returns the window's `HWND`, when it has one.
#[cfg(windows)]
fn hwnd(window: &Window) -> Option<windows::Win32::Foundation::HWND> {
    crate::overlay::to_hwnd(window)
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// The border is a step lighter than the window's background, which is what
    /// makes it read as an edge rather than a seam.
    #[test]
    fn the_border_is_lighter_than_the_window_background() {
        let palette = pill_editor_core::style::palette();
        let border = to_border_color(&palette);
        let background = palette.frame;
        let luminance =
            |colour: Color32| u32::from(colour.r()) + u32::from(colour.g()) + u32::from(colour.b());
        assert!(
            luminance(border) > luminance(background),
            "the border {border:?} is not lighter than the frame {background:?}"
        );
    }

    /// An empty window fills itself with the given colour, its far corner
    /// included.
    #[cfg(windows)]
    #[test]
    fn an_empty_window_is_painted_in_the_given_colour() {
        use windows::core::w;
        use windows::Win32::Foundation::{COLORREF, LRESULT, WPARAM};
        use windows::Win32::Graphics::Gdi::{
            CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetPixel,
            ReleaseDC, SelectObject,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, SendMessageW, WINDOW_EX_STYLE, WM_ERASEBKGND, WS_POPUP,
        };

        let background = pill_editor_core::style::panel();
        // SAFETY: a plain window of a system class and a bitmap, both owned
        // by this thread and released at the end of the test.
        unsafe {
            let window_handle = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("STATIC"),
                w!("window background test"),
                WS_POPUP,
                0,
                0,
                64,
                32,
                None,
                None,
                None,
                None,
            )
            .expect("the test window is created");
            assert!(platform::install_background(window_handle, background));

            let screen_context = GetDC(None);
            let memory_context = CreateCompatibleDC(Some(screen_context));
            let bitmap = CreateCompatibleBitmap(screen_context, 64, 32);
            let previous_bitmap = SelectObject(memory_context, bitmap.into());
            let answer = SendMessageW(
                window_handle,
                WM_ERASEBKGND,
                Some(WPARAM(memory_context.0 as usize)),
                None,
            );
            let corner_colors = [
                GetPixel(memory_context, 0, 0),
                GetPixel(memory_context, 63, 31),
            ];

            SelectObject(memory_context, previous_bitmap);
            let _ = DeleteObject(bitmap.into());
            let _ = DeleteDC(memory_context);
            ReleaseDC(None, screen_context);
            DestroyWindow(window_handle).expect("the test window is destroyed");

            assert_eq!(answer, LRESULT(1), "Windows is told it is painted");
            assert_eq!(
                corner_colors,
                [COLORREF(platform::to_color_ref(background)); 2]
            );
        }
    }
}
