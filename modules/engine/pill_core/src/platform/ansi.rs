//! ANSI text styling for log lines and terminal messages.
//!
//! # Responsibilities
//!
//! - Apply a colour, bold or dim to a piece of text with the method names
//!   the engine's log lines already call (`.cyan()`, `.bold()`,
//!   `.dimmed()`, ...).
//! - Decide once per process whether style is written at all. A forced colour
//!   wins; otherwise a redirected stream, `NO_COLOR` and `CLICOLOR=0` all
//!   produce plain text.
//! - Give the terminal formatter a way to style a line unconditionally, because
//!   it already knows whether its writer accepts escapes.
//!
//! # Design
//!
//! The codes are written here rather than through a styling crate. The engine
//! needs only the basic colours, true colour, bold and dim, which is a handful
//! of `ESC [ ... m` sequences, and avoiding the crate keeps the shared
//! `pill_core` tree small.
//!
//! [`should_colour`] answers the process-wide question once and caches the
//! answer. A [`StyledText`] formats to the styled text when that answer is yes
//! and to the plain text otherwise, so a caller writes the style and never
//! asks about the terminal.

// Standard library
use std::fmt;
use std::sync::OnceLock;

// =============================================================================
// Constants
// =============================================================================

/// The sequence that ends every styled run.
const ANSI_RESET: &str = "\u{1b}[0m";

/// The sequence that turns on bold text.
const ANSI_BOLD: &str = "\u{1b}[1m";

/// The sequence that turns on dim (faint) text.
const ANSI_DIM: &str = "\u{1b}[2m";

// =============================================================================
// Types
// =============================================================================

/// A colour a log line or an error message can use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextColor {
    /// One of the sixteen base colours, by its ANSI index.
    Basic(u8),
    /// An exact colour, written as the `38;2;r;g;b` escape.
    Rgb { red: u8, green: u8, blue: u8 },
}

impl TextColor {
    /// Bright black, the grey a de-emphasised line uses.
    pub const BRIGHT_BLACK: Self = Self::Basic(90);
    /// Red, for an error.
    pub const RED: Self = Self::Basic(31);
    /// Green, for an informational marker.
    pub const GREEN: Self = Self::Basic(32);
    /// Yellow, for a warning.
    pub const YELLOW: Self = Self::Basic(33);
    /// Blue, for debug detail.
    pub const BLUE: Self = Self::Basic(34);
    /// Magenta, for trace detail.
    pub const MAGENTA: Self = Self::Basic(35);
    /// Cyan, for a target or an object name.
    pub const CYAN: Self = Self::Basic(36);

    /// The escape parameters that select this colour, without the `ESC [`
    /// introducer and the final `m`.
    fn escape_parameters(self) -> String {
        match self {
            Self::Basic(index) => index.to_string(),
            Self::Rgb { red, green, blue } => format!("38;2;{red};{green};{blue}"),
        }
    }
}

/// The style one piece of text carries.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct TextStyle {
    color: Option<TextColor>,
    bold: bool,
    dimmed: bool,
}

impl TextStyle {
    /// The escape prefix for this style, or an empty string when it carries
    /// nothing.
    fn prefix(self) -> String {
        let mut prefix = String::new();
        if let Some(color) = self.color {
            prefix.push_str("\u{1b}[");
            prefix.push_str(&color.escape_parameters());
            prefix.push('m');
        }
        if self.bold {
            prefix.push_str(ANSI_BOLD);
        }
        if self.dimmed {
            prefix.push_str(ANSI_DIM);
        }
        prefix
    }
}

/// Text with a style waiting to be written.
///
/// The style is applied when the value is formatted: styled on a terminal,
/// plain anywhere else. Each method adds to the style and returns the value,
/// so a caller chains `.cyan().bold()` the way the engine's log lines do.
#[derive(Debug, Clone)]
pub struct StyledText {
    text: String,
    style: TextStyle,
}

impl StyledText {
    /// Adds a colour.
    pub fn color(mut self, color: TextColor) -> Self {
        self.style.color = Some(color);
        self
    }

    /// Makes the text bold.
    pub fn bold(mut self) -> Self {
        self.style.bold = true;
        self
    }

    /// Makes the text dim.
    pub fn dimmed(mut self) -> Self {
        self.style.dimmed = true;
        self
    }

    /// Colours the text red.
    pub fn red(self) -> Self {
        self.color(TextColor::RED)
    }

    /// Colours the text green.
    pub fn green(self) -> Self {
        self.color(TextColor::GREEN)
    }

    /// Colours the text yellow.
    pub fn yellow(self) -> Self {
        self.color(TextColor::YELLOW)
    }

    /// Colours the text blue.
    pub fn blue(self) -> Self {
        self.color(TextColor::BLUE)
    }

    /// Colours the text magenta.
    pub fn magenta(self) -> Self {
        self.color(TextColor::MAGENTA)
    }

    /// Colours the text cyan.
    pub fn cyan(self) -> Self {
        self.color(TextColor::CYAN)
    }

    /// Colours the text bright black.
    pub fn bright_black(self) -> Self {
        self.color(TextColor::BRIGHT_BLACK)
    }

    /// The text with its escape codes, whatever the output stream is.
    ///
    /// The terminal formatter uses this because it decides per layer whether
    /// escapes belong there. The process-wide answer would be wrong for some
    /// layers.
    pub fn to_ansi_string(&self) -> String {
        let prefix = self.style.prefix();
        if prefix.is_empty() {
            return self.text.clone();
        }
        let mut styled = prefix;
        styled.push_str(&self.text);
        styled.push_str(ANSI_RESET);
        styled
    }
}

impl fmt::Display for StyledText {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if should_colour() {
            formatter.write_str(&self.to_ansi_string())
        } else {
            formatter.write_str(&self.text)
        }
    }
}

/// The styling methods a string slice offers.
///
/// The method names are the ones the engine's log lines already use, so a
/// caller writes `.cyan()`, `.bold()` or `.dimmed()` on a `&str`. A `String`
/// gets the same methods through deref, so a borrowed value is never moved,
/// which matters when a caller logs a field of a borrowed struct.
pub trait Colorize {
    /// Starts a styled copy of this text with the given colour.
    fn color(self, color: TextColor) -> StyledText;
    /// Starts a bold styled copy of this text.
    fn bold(self) -> StyledText;
    /// Starts a dim styled copy of this text.
    fn dimmed(self) -> StyledText;
    /// Starts a red styled copy of this text.
    fn red(self) -> StyledText;
    /// Starts a green styled copy of this text.
    fn green(self) -> StyledText;
    /// Starts a yellow styled copy of this text.
    fn yellow(self) -> StyledText;
    /// Starts a blue styled copy of this text.
    fn blue(self) -> StyledText;
    /// Starts a magenta styled copy of this text.
    fn magenta(self) -> StyledText;
    /// Starts a cyan styled copy of this text.
    fn cyan(self) -> StyledText;
    /// Starts a bright-black styled copy of this text.
    fn bright_black(self) -> StyledText;
}

impl Colorize for &str {
    fn color(self, color: TextColor) -> StyledText {
        StyledText {
            text: self.to_string(),
            style: TextStyle::default(),
        }
        .color(color)
    }

    fn bold(self) -> StyledText {
        StyledText {
            text: self.to_string(),
            style: TextStyle::default(),
        }
        .bold()
    }

    fn dimmed(self) -> StyledText {
        StyledText {
            text: self.to_string(),
            style: TextStyle::default(),
        }
        .dimmed()
    }

    fn red(self) -> StyledText {
        self.color(TextColor::RED)
    }

    fn green(self) -> StyledText {
        self.color(TextColor::GREEN)
    }

    fn yellow(self) -> StyledText {
        self.color(TextColor::YELLOW)
    }

    fn blue(self) -> StyledText {
        self.color(TextColor::BLUE)
    }

    fn magenta(self) -> StyledText {
        self.color(TextColor::MAGENTA)
    }

    fn cyan(self) -> StyledText {
        self.color(TextColor::CYAN)
    }

    fn bright_black(self) -> StyledText {
        self.color(TextColor::BRIGHT_BLACK)
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Whether this process writes styled text, decided once and cached.
///
/// `FORCE_COLOR` and `CLICOLOR_FORCE` win over everything. Otherwise `NO_COLOR`
/// (with any value) and `CLICOLOR=0` turn style off. If none of them is set,
/// the answer is whether standard output is a terminal.
pub fn should_colour() -> bool {
    static DECIDED: OnceLock<bool> = OnceLock::new();
    *DECIDED.get_or_init(decide_should_colour)
}

/// Reads the environment and the output stream to answer [`should_colour`].
fn decide_should_colour() -> bool {
    // Step 1: An explicit force wins, because a caller asked for escapes in a
    // stream that is not a terminal.
    for variable_name in ["FORCE_COLOR", "CLICOLOR_FORCE"] {
        if let Ok(forced_value) = std::env::var(variable_name) {
            if !forced_value.is_empty() && forced_value != "0" {
                return true;
            }
        }
    }
    // Step 2: An explicit refusal wins over the terminal check.
    if std::env::var_os("NO_COLOR").is_some() {
        return false;
    }
    if std::env::var("CLICOLOR")
        .map(|clicolor_value| clicolor_value == "0")
        .unwrap_or(false)
    {
        return false;
    }
    // Step 3: Ask the output stream. The web has no terminal to ask.
    #[cfg(not(target_arch = "wasm32"))]
    {
        use std::io::IsTerminal;
        std::io::stdout().is_terminal()
    }
    #[cfg(target_arch = "wasm32")]
    {
        false
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// A styled run opens with the colour, keeps the text and always closes.
    #[test]
    fn styled_text_wraps_the_text_in_its_codes() {
        let styled = "pill".cyan().bold().to_ansi_string();
        assert!(styled.starts_with("\u{1b}[36m\u{1b}[1m"), "{styled:?}");
        assert!(styled.contains("pill"), "{styled:?}");
        assert!(styled.ends_with(ANSI_RESET), "{styled:?}");
    }

    /// An unstyled run adds no codes at all.
    #[test]
    fn plain_styled_text_carries_no_codes() {
        assert_eq!(
            StyledText {
                text: "pill".to_string(),
                style: TextStyle::default()
            }
            .to_ansi_string(),
            "pill"
        );
    }

    /// Chaining keeps every part of the style.
    #[test]
    fn chained_styles_accumulate() {
        let styled = "x".yellow().bold().to_ansi_string();
        assert!(styled.starts_with("\u{1b}[33m\u{1b}[1m"), "{styled:?}");
        let dimmed = "x".dimmed().to_ansi_string();
        assert!(dimmed.starts_with(ANSI_DIM), "{dimmed:?}");
    }

    /// An exact colour keeps its channel values.
    #[test]
    fn true_colour_keeps_its_channels() {
        let styled = "x"
            .color(TextColor::Rgb {
                red: 180,
                green: 25,
                blue: 100,
            })
            .to_ansi_string();
        assert!(styled.starts_with("\u{1b}[38;2;180;25;100m"), "{styled:?}");
    }

    /// The process-wide answer is the same on every call.
    #[test]
    fn should_colour_is_stable_across_calls() {
        assert_eq!(should_colour(), should_colour());
    }
}
