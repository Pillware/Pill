//! Show and hide a docked view's child window on macOS without making it key.
//!
//! # Responsibilities
//!
//! - [`to_appkit_window`]: the AppKit window behind a winit window.
//! - [`show_child`] and [`hide_child`]: order the child in above its parent,
//!   or detach it and order it out.
//!
//! # Design
//!
//! winit's `Window::set_visible` makes a child window key and detaches it from
//! its parent, so a docked view would take focus and stop moving with the
//! editor. These calls order the child the way AppKit expects instead:
//! attached, above its parent, and never key.
//!
//! The editor creates each docked view as a child of the main window, so the
//! parent it is attached to is the window it was created under. Every call
//! runs on the main thread that owns the windows, which is what makes the
//! AppKit messages safe.

// External crates
use objc2::rc::Retained;
use objc2_app_kit::{NSView, NSWindow, NSWindowOrderingMode};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

/// Returns the AppKit window behind a winit window, or `None` when the window
/// has no AppKit handle.
pub(super) fn to_appkit_window(window: &Window) -> Option<Retained<NSWindow>> {
    let RawWindowHandle::AppKit(handle) = window.window_handle().ok()?.as_raw() else {
        return None;
    };
    // SAFETY: winit's AppKit handle points at the window's live content view,
    // and this runs on the main thread that owns it.
    let content_view = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
    content_view.window()
}

/// Orders the child in and attaches it above `parent`, so the child moves
/// with its parent.
pub(super) fn show_child(parent: &NSWindow, child: &NSWindow) {
    child.orderFront(None);
    // SAFETY: both windows are alive and used on the main thread.
    unsafe { parent.addChildWindow_ordered(child, NSWindowOrderingMode::NSWindowAbove) };
}

/// Detaches the child from `parent` and orders it out.
pub(super) fn hide_child(parent: &NSWindow, child: &NSWindow) {
    // SAFETY: both windows are alive and used on the main thread.
    unsafe { parent.removeChildWindow(child) };
    child.orderOut(None);
}
