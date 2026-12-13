//! Terminal styling for `&str` on the native and web targets.
//!
//! # Responsibilities
//!
//! - Implement [`PillStyle`](crate::style::PillStyle) for `&str`, colored and
//!   bold through the crate's own ANSI styling on native targets.
//! - Provide the same methods on `wasm32` as plain text, with a name still put
//!   in quotation marks.
//! - Report whether the terminal layer may emit ANSI escapes
//!   ([`TERMINAL_ANSI`]).
//!
//! # Design
//!
//! Only one of the two implementations is compiled, so they sit here beside
//! the other modules that differ per target, not next to the trait. The
//! platform layer holds the crate's only `cfg(target_arch)` and `cfg(target_os)`
//! gates, so a reader looking for per-target behaviour finds all of it there.

// =============================================================================
// Constants
// =============================================================================

/// Whether the terminal layer styles its output with ANSI escapes.
///
/// The value is handed to the terminal layer only. The file layer is built
/// without ANSI, and the formatter still checks whether standard output is a
/// terminal before it writes an escape.
#[cfg(not(target_os = "espidf"))]
pub const TERMINAL_ANSI: bool = true;

/// Whether the terminal layer styles its output with ANSI escapes.
///
/// False here: the embedded device target writes to a UART, which prints the escape
/// codes themselves instead of interpreting them.
#[cfg(target_os = "espidf")]
pub const TERMINAL_ANSI: bool = false;

// =============================================================================
// PillStyle for &str (native, colored)
// =============================================================================

/// Applies ANSI styling on native targets through [`crate::platform::ansi`].
///
/// Each method colors the text for its role. Module objects, errors, warnings
/// and debug messages also become bold.
///
/// The styling writes escape codes only when the process decided the output is
/// a terminal, so text redirected to a file usually comes back plain.
#[cfg(not(target_arch = "wasm32"))]
impl crate::style::PillStyle for &str {
    /// Colors a large module object (Engine, Renderer, Window, and so on) and
    /// makes it bold.
    #[inline]
    fn module_object_style(self) -> String {
        use crate::platform::ansi::{Colorize, TextColor};
        self.color(TextColor::Rgb {
            red: 180,
            green: 25,
            blue: 100,
        })
        .bold()
        .to_string()
    }

    /// Colors a general object (Scene, Component, System, Resource, and so on).
    #[inline]
    fn general_object_style(self) -> String {
        use crate::platform::ansi::Colorize;
        self.cyan().to_string()
    }

    /// Colors a specific object (CameraComponent, Texture, Mesh, and so on).
    #[inline]
    fn specific_object_style(self) -> String {
        use crate::platform::ansi::{Colorize, TextColor};
        self.color(TextColor::Rgb {
            red: 95,
            green: 210,
            blue: 90,
        })
        .to_string()
    }

    /// Puts a name in quotation marks and colors the quoted text.
    #[inline]
    fn name_style(self) -> String {
        use crate::platform::ansi::{Colorize, TextColor};
        format!("\"{}\"", self)
            .color(TextColor::Rgb {
                red: 190,
                green: 220,
                blue: 160,
            })
            .to_string()
    }

    /// Colors an error message and makes it bold.
    #[inline]
    fn error_style(self) -> String {
        use crate::platform::ansi::Colorize;
        self.red().bold().to_string()
    }

    /// Colors a warning message and makes it bold.
    #[inline]
    fn warn_style(self) -> String {
        use crate::platform::ansi::Colorize;
        self.yellow().bold().to_string()
    }

    /// Colors a debug message and makes it bold.
    #[inline]
    fn debug_style(self) -> String {
        use crate::platform::ansi::Colorize;
        self.blue().bold().to_string()
    }
}

// =============================================================================
// PillStyle for &str (wasm32, plain)
// =============================================================================

/// Plain-text styling for `wasm32`, which has no terminal.
///
/// Every method returns the text unchanged, so code that styles terminal
/// output still compiles on the web. The one exception is a name, which still
/// gains quotation marks.
#[cfg(target_arch = "wasm32")]
impl crate::style::PillStyle for &str {
    /// Returns a large module object unchanged.
    #[inline]
    fn module_object_style(self) -> String {
        self.to_string()
    }

    /// Returns a general object unchanged.
    #[inline]
    fn general_object_style(self) -> String {
        self.to_string()
    }

    /// Returns a specific object unchanged.
    #[inline]
    fn specific_object_style(self) -> String {
        self.to_string()
    }

    /// Puts a name in quotation marks.
    #[inline]
    fn name_style(self) -> String {
        format!("\"{}\"", self)
    }

    /// Returns an error message unchanged.
    #[inline]
    fn error_style(self) -> String {
        self.to_string()
    }

    /// Returns a warning message unchanged.
    #[inline]
    fn warn_style(self) -> String {
        self.to_string()
    }

    /// Returns a debug message unchanged.
    #[inline]
    fn debug_style(self) -> String {
        self.to_string()
    }
}
