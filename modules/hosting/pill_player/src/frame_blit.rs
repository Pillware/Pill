//! Showing a processor renderer's frame in the frontend's window.
//!
//! # Responsibilities
//!
//! - Widen one RGB565 display frame into 32-bit colour pixels and stretch them
//!   over the window ([`FrameBlit::present`]).
//! - Keep the widened pixels between frames, so showing a frame of the same
//!   display size allocates nothing.
//!
//! # Design
//!
//! A renderer with no graphics device draws into its own pixel buffer and hands
//! it over through [`PillRenderer::display_frame`]. Showing those pixels is the
//! frontend's job, because the frontend owns the window. A windowing or graphics
//! *crate* added to a renderer module - or anywhere else the host's dependency
//! graph gains it - changes the dependencies that every module build resolves.
//! The engine's shared dylibs then differ between the host and the modules, and
//! a module can no longer load.
//!
//! So the blit calls the platform directly, through declarations written in this
//! file: GDI's `StretchDIBits` on Windows. That adds no crate to any dependency
//! graph, only a link to system libraries every Windows build already has. The
//! display keeps its resolution and the stretch fills the window, so a 240x240
//! frame appears as a crisp enlargement of what a device display would show.
//!
//! On a platform this module has no blit for, `new` returns `None`. The frames
//! are still drawn and logged as presented, but the window stays blank.
//!
//! [`PillRenderer::display_frame`]: pill_renderer_api::PillRenderer::display_frame

// External crates
use pill_renderer_api::DisplayFrame;

// =============================================================================
// Platform declarations
// =============================================================================

/// The Windows calls the blit makes, declared here instead of taken from a
/// crate. A crate would join the host's dependency graph, and every module build
/// has to match that graph.
#[cfg(windows)]
mod platform {
    use std::ffi::c_void;

    /// A window handle (`HWND`).
    pub type WindowHandle = *mut c_void;

    /// A device context (`HDC`).
    pub type DeviceContext = *mut c_void;

    /// The header of a device-independent bitmap, laid out as `BITMAPINFOHEADER`
    /// is.
    #[repr(C)]
    pub struct BitmapInfoHeader {
        pub size: u32,
        pub width: i32,
        pub height: i32,
        pub planes: u16,
        pub bit_count: u16,
        pub compression: u32,
        pub image_size: u32,
        pub x_pixels_per_meter: i32,
        pub y_pixels_per_meter: i32,
        pub colours_used: u32,
        pub colours_important: u32,
    }

    /// A device-independent bitmap's description (`BITMAPINFO`): the header and
    /// room for the colour table a 32-bit image does not use.
    #[repr(C)]
    pub struct BitmapInfo {
        pub header: BitmapInfoHeader,
        pub colours: [u32; 3],
    }

    /// Uncompressed colour.
    pub const BI_RGB: u32 = 0;

    /// A colour table of literal RGB values.
    pub const DIB_RGB_COLORS: u32 = 0;

    /// Copy the source pixels to the destination.
    pub const SRCCOPY: u32 = 0x00CC_0020;

    /// Stretch by dropping or doubling pixels, which keeps a scaled display crisp.
    pub const COLORONCOLOR: i32 = 3;

    #[link(name = "user32")]
    extern "system" {
        /// Borrows the window's device context.
        pub fn GetDC(window: WindowHandle) -> DeviceContext;
        /// Gives the borrowed device context back.
        pub fn ReleaseDC(window: WindowHandle, device_context: DeviceContext) -> i32;
    }

    #[link(name = "gdi32")]
    extern "system" {
        /// Sets how a stretch resamples.
        pub fn SetStretchBltMode(device_context: DeviceContext, mode: i32) -> i32;
        /// Copies a device-independent bitmap into a device context, scaling it.
        #[allow(clippy::too_many_arguments)]
        pub fn StretchDIBits(
            device_context: DeviceContext,
            destination_x: i32,
            destination_y: i32,
            destination_width: i32,
            destination_height: i32,
            source_x: i32,
            source_y: i32,
            source_width: i32,
            source_height: i32,
            pixels: *const c_void,
            bitmap_info: *const BitmapInfo,
            usage: u32,
            raster_operation: u32,
        ) -> i32;
    }
}

// =============================================================================
// FrameBlit
// =============================================================================

/// Shows a processor renderer's frames in the frontend's window.
///
/// It keeps the window handle and the widened pixels, so the next frame writes
/// into the same buffer instead of allocating another one.
pub(crate) struct FrameBlit {
    /// The window's platform handle, as the frontend handed it over: an `HWND`
    /// on Windows.
    #[cfg(windows)]
    window_handle: u64,
    /// The display frame widened to 32-bit colour, kept between frames.
    #[cfg(windows)]
    pixels: Vec<u32>,
    /// The display size the widened pixels were built for.
    display_size: (u32, u32),
}

impl FrameBlit {
    /// Builds a blit for the window whose platform handle is `window_handle`.
    ///
    /// Returns `None` when the handle is zero, and on a platform this module has
    /// no blit for. In both cases the window stays blank.
    pub(crate) fn new(window_handle: u64) -> Option<Self> {
        if window_handle == 0 {
            return None;
        }
        #[cfg(windows)]
        {
            Some(Self {
                window_handle,
                pixels: Vec::new(),
                display_size: (0, 0),
            })
        }
        #[cfg(not(windows))]
        {
            None
        }
    }

    /// Shows `frame` stretched over the window, whose drawing area is
    /// `window_size` physical pixels.
    ///
    /// A zero-sized window or frame is skipped, so nothing is drawn.
    pub(crate) fn present(&mut self, frame: DisplayFrame<'_>, window_size: (u32, u32)) {
        if window_size.0 == 0 || window_size.1 == 0 || frame.width == 0 || frame.height == 0 {
            return;
        }
        self.widen(frame);
        #[cfg(windows)]
        // SAFETY: `self.window_handle` is the live window handle the frontend
        // attached the renderer with. It keeps that window alive while this blit
        // exists, and the pixel buffer and bitmap description outlive the call.
        unsafe {
            self.stretch_to_window(window_size);
        }
    }

    /// Widens the display's RGB565 pixels into the 32-bit buffer, reusing it when
    /// the display's size did not change.
    ///
    /// Each pixel is converted from the frame's byte order first, so a frame
    /// stored for a display that reads the high byte first shows the same
    /// colours in the window.
    fn widen(&mut self, frame: DisplayFrame<'_>) {
        let display_size = (frame.width, frame.height);
        #[cfg(windows)]
        {
            let pixel_count = frame.width as usize * frame.height as usize;
            if self.display_size != display_size || self.pixels.len() != pixel_count {
                self.pixels.clear();
                self.pixels.resize(pixel_count, 0);
            }
            let byte_order = frame.byte_order;
            for (destination, pixel) in self.pixels.iter_mut().zip(frame.pixels.iter().copied()) {
                *destination = widen_pixel(byte_order.from_stored(pixel));
            }
        }
        #[cfg(not(windows))]
        let _ = frame;
        self.display_size = display_size;
    }

    /// Stretches the widened display over the window with GDI.
    ///
    /// # Safety
    ///
    /// `self.window_handle` must be a live window handle, which the caller
    /// keeps alive.
    #[cfg(windows)]
    unsafe fn stretch_to_window(&self, window_size: (u32, u32)) {
        use platform::{
            BitmapInfo, BitmapInfoHeader, BI_RGB, COLORONCOLOR, DIB_RGB_COLORS, SRCCOPY,
        };

        let (display_width, display_height) = self.display_size;
        if self.pixels.len() != display_width as usize * display_height as usize {
            return;
        }
        let window_handle = self.window_handle as platform::WindowHandle;
        // SAFETY: the caller promises a live handle, as `# Safety` says. `GetDC`
        // only borrows the window's device context, and it is released below.
        let device_context = unsafe { platform::GetDC(window_handle) };
        if device_context.is_null() {
            return;
        }
        // A top-down 32-bit bitmap whose rows are already in 0x00RRGGBB order.
        let bitmap_info = BitmapInfo {
            header: BitmapInfoHeader {
                size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                width: display_width as i32,
                height: -(display_height as i32),
                planes: 1,
                bit_count: 32,
                compression: BI_RGB,
                image_size: 0,
                x_pixels_per_meter: 0,
                y_pixels_per_meter: 0,
                colours_used: 0,
                colours_important: 0,
            },
            colours: [0; 3],
        };
        // SAFETY: the buffer holds `display_width * display_height` pixels, the
        // description matches that image exactly, and both outlive the call.
        unsafe {
            platform::SetStretchBltMode(device_context, COLORONCOLOR);
            platform::StretchDIBits(
                device_context,
                0,
                0,
                window_size.0 as i32,
                window_size.1 as i32,
                0,
                0,
                display_width as i32,
                display_height as i32,
                self.pixels.as_ptr().cast(),
                &bitmap_info,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
            platform::ReleaseDC(window_handle, device_context);
        }
    }
}

/// Converts one packed RGB565 pixel into the window's 32-bit pixel.
#[cfg(windows)]
fn widen_pixel(pixel: u16) -> u32 {
    let widen = |value: u32, max: u32| value * 255 / max;
    let red = widen(u32::from((pixel >> 11) & 0x1F), 31);
    let green = widen(u32::from((pixel >> 5) & 0x3F), 63);
    let blue = widen(u32::from(pixel & 0x1F), 31);
    (red << 16) | (green << 8) | blue
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// A packed RGB565 pixel widens to a 32-bit pixel in 0x00RRGGBB order.
    #[test]
    fn a_packed_pixel_widens_into_the_window_pixel() {
        assert_eq!(widen_pixel(0x0000), 0x00_00_00);
        assert_eq!(widen_pixel(0xF800), 0x00_FF_00_00);
        assert_eq!(widen_pixel(0x07E0), 0x00_00_FF_00);
        assert_eq!(widen_pixel(0x001F), 0x00_00_00_FF);
        assert_eq!(widen_pixel(0xFFFF), 0x00_FF_FF_FF);
    }

    /// Widening fills the blit's buffer and records the display's size.
    #[test]
    fn widening_fills_the_buffer_at_the_display_size() {
        let pixels = [0xF800u16, 0x001F];
        let frame = DisplayFrame {
            width: 2,
            height: 1,
            pixels: &pixels,
            byte_order: pill_renderer_api::PixelByteOrder::native(),
            first_row: 0,
        };
        let mut frame_blit = FrameBlit {
            window_handle: 0,
            pixels: Vec::new(),
            display_size: (0, 0),
        };

        frame_blit.widen(frame);

        assert_eq!(frame_blit.pixels, [0x00_FF_00_00, 0x00_00_00_FF]);
        assert_eq!(frame_blit.display_size, (2, 1));
    }

    /// A frame stored high byte first shows the same colours as one stored in
    /// the processor's own order.
    #[test]
    fn a_high_byte_first_frame_shows_the_same_colours() {
        use pill_renderer_api::PixelByteOrder;

        let byte_order = PixelByteOrder::HighByteFirst;
        let pixels = [byte_order.to_stored(0xF800), byte_order.to_stored(0x001F)];
        let mut frame_blit = FrameBlit {
            window_handle: 0,
            pixels: Vec::new(),
            display_size: (0, 0),
        };

        frame_blit.widen(DisplayFrame {
            width: 2,
            height: 1,
            pixels: &pixels,
            byte_order,
            first_row: 0,
        });

        assert_eq!(frame_blit.pixels, [0x00_FF_00_00, 0x00_00_00_FF]);
    }
}
