//! The editor window's icons: the Pill mark, decoded from the files the
//! executable embeds, given to each platform in the form that platform reads.
//!
//! # Responsibilities
//!
//! - [`window_icon`]: the small icon the main window is created with, which
//!   Windows draws in the title strip and Alt+Tab, and an X11 window manager
//!   draws wherever it shows a window's icon.
//! - `taskbar_icon` (Windows): the big icon the taskbar button draws, which
//!   Windows takes from the window's own `ICON_BIG` before it ever looks at the
//!   executable's resource.
//! - `APPLICATION_ID` (Linux and the BSDs): the name the window is known by -
//!   its Wayland app id and its X11 class - which a desktop matches against the
//!   installed `pill_editor.desktop` entry to find the icon.
//! - [`install_platform_icon`]: the icons a platform takes only from a window
//!   that already exists - the Dock's on macOS (`macos_dock_icon`), the
//!   toplevel's on a native Wayland session (`wayland_icon`).
//! - [`decode_icon`]: one PNG in the shape winit takes - square, 8-bit RGBA.
//!
//! # Design
//!
//! The icon files beside this crate are embedded in the binary, so the editor
//! has its icons wherever it runs: no asset store, no project and no file
//! beside the executable. They are rendered by
//! `devops/tools/generate_app_icons.py` from the same mark the menu bar draws,
//! so the window's icons and the menu bar's cannot disagree.
//!
//! Each platform draws the mark from a different place:
//!
//! | Platform | Where the mark shows | What gives it |
//! |---|---|---|
//! | Windows | title strip, Alt+Tab, taskbar | `window_icon` and `taskbar_icon` |
//! | X11 | title strip, taskbar, switcher | `window_icon`, which winit writes as `_NET_WM_ICON` |
//! | Wayland | taskbar, switcher, overview | the `wayland_icon` module, when the compositor offers `xdg-toplevel-icon-v1`; the desktop entry `APPLICATION_ID` names otherwise |
//! | macOS | Dock, app switcher | the `macos_dock_icon` module, from the `.icns` the app bundle ships |
//!
//! winit's `with_window_icon` does nothing on Wayland and on macOS, which is
//! why those two need code of their own. On Linux the editor is usually an X11
//! client, through XWayland inside a Wayland session (`choose_display_backend`
//! in the runner), so the Wayland path serves the sessions that keep the native
//! backend.
//!
//! The two PNG sizes are not interchangeable. winit's `with_window_icon` sets
//! only `ICON_SMALL`; the taskbar's button is `ICON_BIG`, which only
//! `with_taskbar_icon` sets, and Windows scales that one image for every button
//! size - so it is the 256-pixel render rather than the 64-pixel window icon. A
//! Wayland toplevel icon takes both, and the compositor picks the size it
//! draws.
//!
//! An icon that will not decode is a broken build asset, not a reason to refuse
//! to open: the failure is logged and the window opens without one.

// Standard library
use std::io::Cursor;

// External crates
use winit::window::{Icon, Window};

// Current crate
use pill_core::telemetry::telemetry_target;
use pill_core::warn;

// =============================================================================
// Constants
// =============================================================================

/// The window icon every editor build renders: 64 pixels square.
const WINDOW_ICON_PNG: &[u8] = include_bytes!("../../res/pill_editor_window_icon_black.png");

/// The taskbar icon: 256 pixels square, the ceiling winit names for Windows'
/// `ICON_BIG`, and the large size a Wayland toplevel icon offers.
#[cfg(any(windows, all(unix, not(target_os = "macos"))))]
const TASKBAR_ICON_PNG: &[u8] = include_bytes!("../../res/pill_editor_black.png");

/// The Dock icon: the same `.icns` the app bundle names in its `Info.plist`,
/// carrying every size from 16 through 1024 pixels, so a bundled run and a
/// bare executable show one picture.
#[cfg(target_os = "macos")]
const DOCK_ICON_ICNS: &[u8] = include_bytes!("../../res/pill_editor_black.icns");

/// The name the editor's window is known by on Linux and the BSDs: its Wayland
/// app id and both halves of its X11 class.
///
/// A desktop finds the window's desktop entry, and the icon that entry names,
/// by this name, so it must stay the entry's file name without `.desktop` -
/// `devops/tests/test_app_packaging.py` compares the two.
#[cfg(all(unix, not(target_os = "macos")))]
pub(super) const APPLICATION_ID: &str = "pill_editor";

// =============================================================================
// Types
// =============================================================================

/// One decoded icon: square, 8 bits per channel, straight (not premultiplied)
/// alpha, rows top to bottom.
struct SquareRgbaImage {
    /// The pixels, four bytes each in R, G, B, A order.
    pixels: Vec<u8>,
    /// The width and the height, in pixels.
    side_pixels: u32,
}

// =============================================================================
// Free Functions
// =============================================================================

/// The icon the editor's main window is created with.
///
/// Returns `None` when the embedded PNG does not decode, having logged why: a
/// missing icon costs the window its picture, not the editor its window.
#[must_use]
pub(super) fn window_icon() -> Option<Icon> {
    load_icon(WINDOW_ICON_PNG)
}

/// The icon the editor's taskbar button draws.
///
/// Returns `None` on the same terms as [`window_icon`]: the button then falls
/// back to the icon the build script links into the executable.
#[cfg(windows)]
#[must_use]
pub(super) fn taskbar_icon() -> Option<Icon> {
    load_icon(TASKBAR_ICON_PNG)
}

/// Gives the platform the icons it reads from a window that exists, or from
/// the running application, rather than from the window's attributes.
///
/// On macOS this sets the application's Dock icon; on a native Wayland window
/// it sets the toplevel's icon when the compositor supports that. Windows and
/// X11 take everything from the attributes, so there it does nothing. A
/// failure is logged and the window keeps whatever icon the platform gives it.
#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(unused_variables))]
pub(super) fn install_platform_icon(window: &Window) {
    #[cfg(target_os = "macos")]
    macos_dock_icon::install();
    #[cfg(all(unix, not(target_os = "macos")))]
    wayland_icon::install(window);
}

/// Decodes one embedded PNG, logging the reason at warning level when the
/// PNG will not do.
fn load_icon(png_bytes: &[u8]) -> Option<Icon> {
    match decode_icon(png_bytes) {
        Ok(icon) => Some(icon),
        Err(reason) => {
            warn!(
                target: telemetry_target::EDITOR,
                reason = %reason,
                "the window icon did not load"
            );
            None
        }
    }
}

/// Decodes one PNG into a window icon.
///
/// # Errors
///
/// Returns a message when the PNG does not decode - its header or data does
/// not read, or it is not a square, 8-bit-per-channel RGBA PNG - or when
/// winit refuses the pixel data.
fn decode_icon(png_bytes: &[u8]) -> Result<Icon, String> {
    let image = decode_square_rgba_image(png_bytes)?;
    Icon::from_rgba(image.pixels, image.side_pixels, image.side_pixels)
        .map_err(|error| format!("winit refused the pixels: {error}"))
}

/// Decodes one PNG into its pixels.
///
/// # Errors
///
/// Returns a message when the PNG's header or data does not read, when it
/// reports no decoded size, or when it is not a square, 8-bit-per-channel RGBA
/// PNG.
fn decode_square_rgba_image(png_bytes: &[u8]) -> Result<SquareRgbaImage, String> {
    let mut reader = png::Decoder::new(Cursor::new(png_bytes))
        .read_info()
        .map_err(|error| format!("the PNG header did not read: {error}"))?;
    let pixel_buffer_size = reader
        .output_buffer_size()
        .ok_or_else(|| "the PNG reports no decoded size".to_owned())?;
    let mut pixels = vec![0_u8; pixel_buffer_size];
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
    Ok(SquareRgbaImage {
        pixels,
        side_pixels: frame.width,
    })
}

// =============================================================================
// macOS: the Dock icon
// =============================================================================

/// The editor's Dock icon on macOS: the Pill mark on the running application.
///
/// A macOS window has no icon of its own - winit's `set_window_icon` does
/// nothing there - so the picture the system shows for the editor is the
/// application's. A packaged `Pill.app` names its `.icns` in `Info.plist`, but
/// a bare executable (`cargo run`, every suite) has no bundle, and the Dock
/// would draw it as a generic executable. Setting the application's icon image
/// at start covers both, from the same `.icns` the bundle ships, so a bundled
/// run and a bare one cannot show different pictures.
///
/// The image lasts as long as the process: AppKit keeps it, and the Dock goes
/// back to the bundle's own icon once the editor quits.
#[cfg(target_os = "macos")]
mod macos_dock_icon {
    // External crates
    use objc2::ClassType;
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::{MainThreadMarker, NSData};

    // Current crate
    use pill_core::telemetry::telemetry_target;
    use pill_core::{debug, warn};

    use super::DOCK_ICON_ICNS;

    /// Sets the running application's icon to the embedded Pill mark, which
    /// the Dock, the app switcher and the Force Quit list draw for the editor.
    ///
    /// Must run on the main thread, where winit runs its event loop. Off it, or
    /// when AppKit cannot read the embedded `.icns`, the failure is logged and
    /// the application keeps the icon it had.
    pub(super) fn install() {
        // Step 1: AppKit's application object is only reachable from the main
        // thread, and the marker is the proof the call is there.
        let Some(main_thread_marker) = MainThreadMarker::new() else {
            warn!(
                target: telemetry_target::EDITOR,
                "the dock icon was not set: the call is off the main thread"
            );
            return;
        };
        // Step 2: the image, read by AppKit from the `.icns` bytes, every size
        // the file carries included.
        let dock_icon_data = NSData::with_bytes(DOCK_ICON_ICNS);
        let Some(icon_image) = NSImage::initWithData(NSImage::alloc(), &dock_icon_data) else {
            warn!(
                target: telemetry_target::EDITOR,
                "the dock icon was not set: AppKit could not read the embedded icns"
            );
            return;
        };
        // Step 3: the application's icon image, which AppKit keeps.
        let application = NSApplication::sharedApplication(main_thread_marker);
        // SAFETY: `application` is the shared NSApplication, reached through
        // the main-thread marker, so the message is sent on the thread AppKit
        // requires; `icon_image` is a live, retained NSImage that AppKit
        // retains in turn.
        unsafe { application.setApplicationIconImage(Some(&icon_image)) };
        debug!(
            target: telemetry_target::EDITOR,
            "dock icon set"
        );
    }
}

// =============================================================================
// Wayland: the toplevel icon
// =============================================================================

/// The editor window's icon on a native Wayland session, through the
/// `xdg-toplevel-icon-v1` protocol, at the 64- and 256-pixel sizes the
/// executable embeds.
///
/// winit has no Wayland window icon: its `set_window_icon` does nothing there.
/// A compositor that implements `xdg-toplevel-icon-v1` (KDE Plasma, for one)
/// takes pixel buffers for a toplevel instead, so this module speaks that
/// protocol on winit's own connection: a guest `Backend` over winit's
/// `wl_display`, a private event queue, and winit's `xdg_toplevel` wrapped as a
/// proxy of that connection. A compositor that does not advertise the protocol
/// (GNOME, for one) takes the icon from the desktop entry the window's app id
/// names, so that case is logged at debug level and the editor goes on.
///
/// A protocol mistake ends the whole connection, winit's windows included, so
/// the icon follows every rule the protocol states: each buffer is `wl_shm`
/// memory, square, `argb8888`, never written after it is added, and alive for
/// as long as the icon object is.
///
/// What this module creates is kept for the rest of the process on purpose.
/// The main window lives for the whole run and the compositor reads the icon
/// from the toplevel's next commit, and the guest connection must outlive
/// every object made on it: dropped, it would stop routing what the compositor
/// sends to them. The cost is one small queue and 272 KiB of shared memory.
#[cfg(all(unix, not(target_os = "macos")))]
mod wayland_icon {
    // Standard library
    use std::ffi::c_void;
    use std::fs::{File, OpenOptions};
    use std::io::Write;
    use std::os::fd::AsFd;
    use std::os::unix::fs::OpenOptionsExt;
    use std::path::PathBuf;
    use std::ptr::NonNull;

    // External crates
    use wayland_client::backend::{Backend, ObjectId};
    use wayland_client::globals::{registry_queue_init, BindError, GlobalListContents};
    use wayland_client::protocol::wl_buffer::WlBuffer;
    use wayland_client::protocol::wl_registry::{self, WlRegistry};
    use wayland_client::protocol::wl_shm::{self, WlShm};
    use wayland_client::protocol::wl_shm_pool::WlShmPool;
    use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};
    use wayland_protocols::xdg::shell::client::xdg_toplevel::XdgToplevel;
    use wayland_protocols::xdg::toplevel_icon::v1::client::xdg_toplevel_icon_manager_v1::XdgToplevelIconManagerV1;
    use wayland_protocols::xdg::toplevel_icon::v1::client::xdg_toplevel_icon_v1::XdgToplevelIconV1;
    use winit::platform::wayland::WindowExtWayland;
    use winit::raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
    use winit::window::Window;

    // Current crate
    use pill_core::telemetry::telemetry_target;
    use pill_core::{debug, warn};

    use super::{
        decode_square_rgba_image, SquareRgbaImage, APPLICATION_ID, TASKBAR_ICON_PNG,
        WINDOW_ICON_PNG,
    };

    /// The bytes one `argb8888` pixel takes.
    pub(super) const BYTES_PER_PIXEL: usize = 4;

    /// The buffer scale every icon image is offered at: the PNGs are drawn at
    /// one pixel per surface unit, and the compositor scales whichever size it
    /// picks.
    const ICON_BUFFER_SCALE: i32 = 1;

    /// The dispatch target of the icon's private event queue. Nothing the
    /// compositor sends on it changes what this module does, so every event is
    /// ignored.
    struct IgnoredIconEvents;

    impl Dispatch<WlRegistry, GlobalListContents> for IgnoredIconEvents {
        fn event(
            _: &mut Self,
            _: &WlRegistry,
            _: wl_registry::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    wayland_client::delegate_noop!(IgnoredIconEvents: ignore WlShm);
    wayland_client::delegate_noop!(IgnoredIconEvents: ignore WlShmPool);
    wayland_client::delegate_noop!(IgnoredIconEvents: ignore WlBuffer);
    wayland_client::delegate_noop!(IgnoredIconEvents: ignore XdgToplevelIconManagerV1);
    wayland_client::delegate_noop!(IgnoredIconEvents: ignore XdgToplevelIconV1);

    /// What became of one toplevel icon request.
    enum ToplevelIconOutcome {
        /// The icon was sent: the toplevel shows it from its next commit.
        Sent,
        /// The compositor does not advertise `xdg-toplevel-icon-v1`.
        NotOffered,
    }

    /// Sets the Pill mark as the toplevel icon of `window`, when it is a native
    /// Wayland window and the compositor offers the protocol.
    ///
    /// An X11 window has nothing to do here: winit gave it the window icon from
    /// its attributes, and the call returns without logging. Every other
    /// outcome is logged, and a failure leaves the window with the icon the
    /// compositor would have shown anyway.
    pub(super) fn install(window: &Window) {
        // Step 1: only a native Wayland window has a toplevel and a display of
        // its own to send the icon on.
        let Some(toplevel_pointer) = window.xdg_toplevel() else {
            return;
        };
        let Ok(display_handle) = window.display_handle() else {
            return;
        };
        let RawDisplayHandle::Wayland(wayland_display) = display_handle.as_raw() else {
            return;
        };
        // Step 2: the request, and what became of it.
        match send_toplevel_icon(wayland_display.display, toplevel_pointer) {
            Ok(ToplevelIconOutcome::Sent) => debug!(
                target: telemetry_target::EDITOR,
                "wayland toplevel icon set"
            ),
            Ok(ToplevelIconOutcome::NotOffered) => debug!(
                target: telemetry_target::EDITOR,
                app_id = APPLICATION_ID,
                "the compositor offers no toplevel icons; the desktop entry for the app id names the icon"
            ),
            Err(reason) => warn!(
                target: telemetry_target::EDITOR,
                reason = %reason,
                "the wayland toplevel icon was not set"
            ),
        }
    }

    /// Sends the icon for the toplevel at `toplevel_pointer`, on the connection
    /// behind `display_pointer`.
    ///
    /// # Errors
    ///
    /// Returns a message when the registry does not answer, when the icon
    /// manager does not bind, when the compositor offers the icon manager but
    /// not `wl_shm`, when the toplevel pointer is not an `xdg_toplevel` or does
    /// not wrap on the guest connection, when an icon image does not decode or
    /// its shared memory cannot be written, when a pool or an image is too
    /// large for a Wayland size, or when the requests cannot be flushed.
    fn send_toplevel_icon(
        display_pointer: NonNull<c_void>,
        toplevel_pointer: NonNull<c_void>,
    ) -> Result<ToplevelIconOutcome, String> {
        // Step 1: a guest connection over winit's display, and its registry.
        // SAFETY: the pointer is the live `wl_display` winit's window was
        // created on. winit keeps it open for the rest of the run, and this
        // connection, kept just as long (Step 5), never closes it: a guest
        // backend leaves the display to its owner.
        let wayland_backend =
            unsafe { Backend::from_foreign_display(display_pointer.as_ptr().cast()) };
        let connection = Connection::from_backend(wayland_backend);
        let (globals, icon_queue) = registry_queue_init::<IgnoredIconEvents>(&connection)
            .map_err(|error| format!("the registry did not answer: {error}"))?;
        let queue_handle = icon_queue.handle();
        // Step 2: the icon manager, which only some compositors advertise, and
        // the shared memory every compositor offers.
        let icon_manager: XdgToplevelIconManagerV1 = match globals.bind(&queue_handle, 1..=1, ()) {
            Ok(icon_manager) => icon_manager,
            Err(BindError::NotPresent) => return Ok(ToplevelIconOutcome::NotOffered),
            Err(error) => return Err(format!("the toplevel icon manager did not bind: {error}")),
        };
        let shared_memory: WlShm = globals
            .bind(&queue_handle, 1..=1, ())
            .map_err(|error| format!("wl_shm did not bind: {error}"))?;
        // Step 3: winit's toplevel, as a proxy this connection can name in a
        // request.
        // SAFETY: the pointer is winit's live `xdg_toplevel` proxy for the main
        // window, which exists for the whole run; `from_ptr` checks that its
        // interface is `xdg_toplevel` before trusting it.
        let toplevel_id = unsafe {
            ObjectId::from_ptr(XdgToplevel::interface(), toplevel_pointer.as_ptr().cast())
        }
        .map_err(|error| format!("the window's toplevel is not an xdg_toplevel: {error}"))?;
        let toplevel = XdgToplevel::from_id(&connection, toplevel_id)
            .map_err(|error| format!("the window's toplevel did not wrap: {error}"))?;
        // Step 4: the icon, assigned to the toplevel and sent.
        let icon = build_icon(&shared_memory, &icon_manager, &queue_handle)?;
        icon_manager.set_icon(&toplevel, Some(&icon));
        connection
            .flush()
            .map_err(|error| format!("the icon requests did not flush: {error}"))?;
        // Step 5: kept, with the connection it holds, for the rest of the run,
        // as the module's documentation explains.
        std::mem::forget(icon_queue);
        Ok(ToplevelIconOutcome::Sent)
    }

    /// Builds one icon carrying both embedded sizes, each in a buffer of one
    /// shared memory pool.
    ///
    /// # Errors
    ///
    /// Returns a message when an embedded PNG does not decode, when the shared
    /// memory file cannot be written, or when the pool or an image side would
    /// be larger than a Wayland size can say.
    fn build_icon(
        shared_memory: &WlShm,
        icon_manager: &XdgToplevelIconManagerV1,
        queue_handle: &QueueHandle<IgnoredIconEvents>,
    ) -> Result<XdgToplevelIconV1, String> {
        // Step 1: both images, one after the other in one block of memory.
        let images = [
            decode_square_rgba_image(WINDOW_ICON_PNG)?,
            decode_square_rgba_image(TASKBAR_ICON_PNG)?,
        ];
        let pool_bytes: Vec<u8> = images.iter().flat_map(to_premultiplied_argb8888).collect();
        let pool_size_bytes = i32::try_from(pool_bytes.len())
            .map_err(|_| format!("a {}-byte pool is too large for wl_shm", pool_bytes.len()))?;
        let pool_file = create_shared_memory_file(&pool_bytes)?;
        // Step 2: the pool over that memory, one buffer per image, and the
        // icon that carries them. The pool's memory is never written again,
        // which the protocol requires of a buffer once it is added.
        let pool = shared_memory.create_pool(pool_file.as_fd(), pool_size_bytes, queue_handle, ());
        let icon = icon_manager.create_icon(queue_handle, ());
        let mut pool_offset_bytes = 0_i32;
        for image in &images {
            let side_pixels = i32::try_from(image.side_pixels).map_err(|_| {
                format!("a {}-pixel icon is too large for wl_shm", image.side_pixels)
            })?;
            let stride_bytes = side_pixels * BYTES_PER_PIXEL as i32;
            let buffer = pool.create_buffer(
                pool_offset_bytes,
                side_pixels,
                side_pixels,
                stride_bytes,
                wl_shm::Format::Argb8888,
                queue_handle,
                (),
            );
            icon.add_buffer(&buffer, ICON_BUFFER_SCALE);
            pool_offset_bytes += stride_bytes * side_pixels;
        }
        Ok(icon)
    }

    /// One image's pixels in `wl_shm`'s `argb8888` layout. Each pixel is a
    /// little-endian `0xAARRGGBB` word - so B, G, R, A in memory - and the
    /// colour is premultiplied by alpha, which is how Wayland composites a
    /// buffer.
    pub(super) fn to_premultiplied_argb8888(
        image: &SquareRgbaImage,
    ) -> impl Iterator<Item = u8> + '_ {
        let (whole_pixels, _) = image.pixels.as_chunks::<BYTES_PER_PIXEL>();
        whole_pixels.iter().flat_map(|&[red, green, blue, alpha]| {
            // Rounded to the nearest step, so an opaque channel keeps its value.
            let premultiply =
                |channel: u8| ((u16::from(channel) * u16::from(alpha) + 127) / 255) as u8;
            [
                premultiply(blue),
                premultiply(green),
                premultiply(red),
                alpha,
            ]
        })
    }

    /// Writes `pool_bytes` to a file the compositor can map, which only this user
    /// can open and which is unlinked at once, so nothing is left on disk
    /// however the process ends.
    ///
    /// The file goes in `XDG_RUNTIME_DIR`, the per-session directory a Wayland
    /// session keeps its socket in, or in the temporary directory without one.
    ///
    /// # Errors
    ///
    /// Returns a message naming the file when it cannot be created or written.
    fn create_shared_memory_file(pool_bytes: &[u8]) -> Result<File, String> {
        // Step 1: a new file, private to this user, named for this process.
        let runtime_directory = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let file_path = runtime_directory.join(format!("pill_editor_icon_{}", std::process::id()));
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&file_path)
            .map_err(|error| format!("{} did not open: {error}", file_path.display()))?;
        // Step 2: unlinked before it is written, so a failed write leaves
        // nothing behind. A file that cannot be unlinked still works, and the
        // session's runtime directory is emptied at logout.
        if let Err(error) = std::fs::remove_file(&file_path) {
            debug!(
                target: telemetry_target::EDITOR,
                path = %file_path.display(),
                error = %error,
                "the icon's shared memory file stays until the session ends"
            );
        }
        // Step 3: the pixels, which the compositor maps from the descriptor.
        file.write_all(pool_bytes)
            .map_err(|error| format!("{} did not take the icon: {error}", file_path.display()))?;
        Ok(file)
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// The pixel size one embedded PNG declares, read from its header.
    fn read_declared_pixel_size(png_bytes: &[u8]) -> (u32, u32) {
        let reader = png::Decoder::new(Cursor::new(png_bytes))
            .read_info()
            .expect("the embedded PNG has a readable header");
        (reader.info().width, reader.info().height)
    }

    /// The window icon is the small square every platform's title strip draws.
    #[test]
    fn the_window_icon_is_a_small_square_that_decodes() {
        assert_eq!(read_declared_pixel_size(WINDOW_ICON_PNG), (64, 64));
        assert!(
            decode_icon(WINDOW_ICON_PNG).is_ok(),
            "the window icon decodes: {:?}",
            decode_icon(WINDOW_ICON_PNG).err()
        );
    }

    /// Both slots take any square size, and Windows scales the taskbar's own
    /// image down for every button it draws - so a taskbar asset swapped for a
    /// small one would show as a blur rather than as a refusal.
    #[cfg(any(windows, all(unix, not(target_os = "macos"))))]
    #[test]
    fn the_taskbar_icon_is_the_larger_square_windows_scales_from() {
        assert_eq!(read_declared_pixel_size(TASKBAR_ICON_PNG), (256, 256));
        assert!(
            decode_icon(TASKBAR_ICON_PNG).is_ok(),
            "the taskbar icon decodes: {:?}",
            decode_icon(TASKBAR_ICON_PNG).err()
        );
    }

    /// AppKit reads an `.icns` by its own header: the `icns` magic, then the
    /// whole file's length as a big-endian word. A file that fails either is
    /// refused at run time, so the build catches it here instead.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_dock_icon_is_a_whole_icns_file() {
        assert_eq!(&DOCK_ICON_ICNS[0..4], b"icns");
        let declared_length = u32::from_be_bytes([
            DOCK_ICON_ICNS[4],
            DOCK_ICON_ICNS[5],
            DOCK_ICON_ICNS[6],
            DOCK_ICON_ICNS[7],
        ]);
        assert_eq!(declared_length as usize, DOCK_ICON_ICNS.len());
    }

    /// A one-pixel image, so a conversion's bytes can be read off directly.
    #[cfg(all(unix, not(target_os = "macos")))]
    fn build_one_pixel_image(rgba: [u8; 4]) -> SquareRgbaImage {
        SquareRgbaImage {
            pixels: rgba.to_vec(),
            side_pixels: 1,
        }
    }

    /// `argb8888` is stored blue first, and an opaque pixel keeps its colour.
    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn an_opaque_wayland_pixel_is_stored_blue_green_red_alpha() {
        let bytes: Vec<u8> =
            wayland_icon::to_premultiplied_argb8888(&build_one_pixel_image([10, 20, 30, 255]))
                .collect();
        assert_eq!(bytes, [30, 20, 10, 255]);
    }

    /// Wayland composites premultiplied colour: a half-covered pixel carries
    /// half its colour, and a transparent one none.
    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn a_translucent_wayland_pixel_is_premultiplied() {
        let half: Vec<u8> =
            wayland_icon::to_premultiplied_argb8888(&build_one_pixel_image([255, 0, 200, 128]))
                .collect();
        assert_eq!(half, [100, 0, 128, 128]);
        let clear: Vec<u8> =
            wayland_icon::to_premultiplied_argb8888(&build_one_pixel_image([255, 255, 255, 0]))
                .collect();
        assert_eq!(clear, [0, 0, 0, 0]);
    }

    /// Both embedded images convert to whole pixels at the size the Wayland
    /// buffers declare, so a pool never ends mid-buffer.
    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn the_embedded_images_fill_their_wayland_buffers_exactly() {
        for png_bytes in [WINDOW_ICON_PNG, TASKBAR_ICON_PNG] {
            let image = decode_square_rgba_image(png_bytes).expect("the embedded PNG decodes");
            let side_pixels = image.side_pixels as usize;
            assert_eq!(
                wayland_icon::to_premultiplied_argb8888(&image).count(),
                side_pixels * side_pixels * wayland_icon::BYTES_PER_PIXEL
            );
        }
    }
}
