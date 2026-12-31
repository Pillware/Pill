//! The requests one shell pass raises for the editor executable.
//!
//! # Responsibilities
//!
//! - [`ShellRequests`]: the one-shot requests a pass raises for the
//!   executable - a Problems row to open, an undo or redo, a dock tab to
//!   show, a command a module should run, a window control and a source line
//!   to open - taken in one call at the frame boundary.
//! - [`HistoryRequest`]: which history walk, undo or redo, a request asks for.
//!
//! # Design
//!
//! The shell module and the executable are separate DLLs, so the requests
//! cross as plain data: a row index, a [`HistoryRequest`], a tab, a
//! [`WindowControl`] and a source location. The pass writes them while it
//! draws. `settle_pass` then moves the whole value onto
//! [`crate::boundary::EditorShellFrame`], and the executable takes it from
//! there. The frame already carries the shell's quit request and a
//! dragged-out asset, so these requests travel the same way.
//!
//! The caller takes the whole value in one call, and that is the contract:
//! [`ShellRequests::drain`] hands back every request and leaves the value
//! empty, so a caller cannot answer one and silently leave another behind.
//!
//! A request that must outlive the pass that raised it does not belong here.
//! The scripted channel's `panel window` request stays in the shell session
//! until the panel it names draws. A dock edit the pass cannot make while the
//! dock is borrowed goes into the shell module's `FrameRequests`, which
//! `settle_pass` applies after the pass.

// Current crate
use crate::commands::CommandInvocation;
use crate::layout::EditorPanel;
use crate::ui_debugger::SourceLocation;

/// The one-shot requests one shell pass raises for the editor executable.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShellRequests {
    /// The Problems row a click asked to open, held as an index into the
    /// editor's problem list. Only the executable can turn the row into a
    /// `file:line` and open it.
    pub problem_open_index: Option<usize>,
    /// The undo and redo steps the menu bar asked for, oldest first. Each
    /// entry undoes or redoes one recorded step, and the executable applies
    /// them in the order they sit here.
    pub history_requests: Vec<HistoryRequest>,
    /// The dock tab a menu item asked to show. A tab the dock no longer holds
    /// is re-docked by the executable rather than dropped.
    pub pending_panel: Option<EditorPanel>,
    /// The commands a click asked the owning modules to run, in click order.
    /// The executable moves them into [`crate::commands::CommandInbox`].
    pub invocations: Vec<CommandInvocation>,
    /// The window controls the caption strip asked for, in the order they were
    /// pressed. Only the executable owns the window, so a drag of the strip or
    /// a press of one of its buttons crosses as one of these.
    pub window_controls: Vec<WindowControl>,
    /// The source line the editor UI debugger's Ctrl+click asked to open in
    /// the code editor. Only the executable knows the configured editor
    /// command, so the shell hands over the line and it opens it.
    pub open_source: Option<SourceLocation>,
    /// Whether the person confirmed `Reset Factory Settings`. The executable
    /// owns the settings files, so it does the reset.
    pub factory_reset_requested: bool,
}

/// One window control the shell's caption strip asked the executable to run.
///
/// The shell draws the title strip itself: the editor has no system frame, so
/// the menu bar sits where a system window puts its icon and title. The window
/// belongs to the executable, so each press becomes one of these.
///
/// A drag or a resize is handed over while the pointer is still held. A drag
/// starts the platform's own move loop, which follows the pointer until the
/// button is released. A resize starts a drag that the executable's frame loop
/// steps instead, so the UI keeps drawing while the window changes size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowControl {
    /// Move the window while the pointer is held: the strip was dragged.
    Drag,
    /// Resize from one edge or corner while the pointer is held.
    Resize(WindowEdge),
    /// Minimize the window.
    Minimize,
    /// Maximize a restored window, or restore a maximized one.
    ToggleMaximize,
    /// Close the window, which is the editor's own quit.
    Close,
}

/// The edge or corner a resize starts from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowEdge {
    /// The left edge.
    West,
    /// The right edge.
    East,
    /// The top edge.
    North,
    /// The bottom edge.
    South,
    /// The top-left corner.
    NorthWest,
    /// The top-right corner.
    NorthEast,
    /// The bottom-left corner.
    SouthWest,
    /// The bottom-right corner.
    SouthEast,
}

impl WindowEdge {
    /// Every edge and corner, in the order the caption registers their resize
    /// strips: the four edges first, then the four corners.
    pub const ALL: [Self; 8] = [
        Self::North,
        Self::South,
        Self::West,
        Self::East,
        Self::NorthWest,
        Self::NorthEast,
        Self::SouthWest,
        Self::SouthEast,
    ];

    /// Returns the wire name of this edge, for log lines and widget ids.
    pub fn wire_name(self) -> &'static str {
        match self {
            Self::West => "west",
            Self::East => "east",
            Self::North => "north",
            Self::South => "south",
            Self::NorthWest => "north_west",
            Self::NorthEast => "north_east",
            Self::SouthWest => "south_west",
            Self::SouthEast => "south_east",
        }
    }
}

impl ShellRequests {
    /// Takes every request at once and leaves the value empty.
    ///
    /// One call, one boundary: the caller sees every request the pass raised
    /// and answers them all in one phase.
    #[must_use]
    pub fn drain(&mut self) -> Self {
        std::mem::take(self)
    }

    /// Queues one command the person asked a module to run.
    pub fn queue_invocation(&mut self, invocation: CommandInvocation) {
        self.invocations.push(invocation);
    }

    /// Returns `true` when the pass raised no request.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.problem_open_index.is_none()
            && self.history_requests.is_empty()
            && self.pending_panel.is_none()
            && self.invocations.is_empty()
            && self.window_controls.is_empty()
            && self.open_source.is_none()
            && !self.factory_reset_requested
    }

    /// Queues one window control for the executable.
    pub fn queue_window_control(&mut self, control: WindowControl) {
        self.window_controls.push(control);
    }
}

/// One undo or redo the menu bar asked for, applied by the executable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryRequest {
    /// Undoes the newest recorded step.
    Undo,
    /// Redoes the newest undone step.
    Redo,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drain_returns_every_request_and_clears_them_all() {
        let mut requests = ShellRequests {
            problem_open_index: Some(3),
            history_requests: vec![HistoryRequest::Undo, HistoryRequest::Redo],
            pending_panel: Some(EditorPanel::Assets),
            invocations: vec![CommandInvocation::without_target("test.run")],
            window_controls: vec![WindowControl::Close],
            open_source: Some(SourceLocation {
                file: "shell/common/rows.rs".to_string(),
                line: 165,
            }),
            factory_reset_requested: true,
        };
        let drained_requests = requests.drain();
        assert_eq!(drained_requests.problem_open_index, Some(3));
        assert_eq!(
            drained_requests.history_requests,
            vec![HistoryRequest::Undo, HistoryRequest::Redo]
        );
        assert_eq!(drained_requests.pending_panel, Some(EditorPanel::Assets));
        assert_eq!(
            drained_requests.invocations,
            vec![CommandInvocation::without_target("test.run")]
        );
        assert_eq!(drained_requests.window_controls, vec![WindowControl::Close]);
        assert_eq!(
            drained_requests.open_source,
            Some(SourceLocation {
                file: "shell/common/rows.rs".to_string(),
                line: 165,
            })
        );
        assert!(drained_requests.factory_reset_requested);
        assert!(requests.is_empty());
        assert_eq!(requests, ShellRequests::default());
    }

    #[test]
    fn an_open_source_line_alone_keeps_the_requests_from_reading_empty() {
        let requests = ShellRequests {
            open_source: Some(SourceLocation {
                file: "shell/common/rows.rs".to_string(),
                line: 165,
            }),
            ..ShellRequests::default()
        };
        assert!(!requests.is_empty());
    }

    #[test]
    fn a_window_control_alone_keeps_the_requests_from_reading_empty() {
        let mut requests = ShellRequests::default();
        assert!(requests.is_empty());
        requests.queue_window_control(WindowControl::Resize(WindowEdge::SouthEast));
        assert!(!requests.is_empty());
        assert_eq!(
            requests.window_controls,
            vec![WindowControl::Resize(WindowEdge::SouthEast)]
        );
    }

    #[test]
    fn an_empty_value_is_empty() {
        assert!(ShellRequests::default().is_empty());
    }

    #[test]
    fn an_invocation_is_a_request_of_its_own() {
        let mut requests = ShellRequests::default();
        requests.queue_invocation(CommandInvocation::without_target("test.run"));
        assert!(!requests.is_empty());
    }
}
