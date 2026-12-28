//! What the host and the editor did, as plain data for the egui shell:
//! notifications and problems.
//!
//! # Responsibilities
//!
//! - Define [`Notification`]: one popup notification - its type
//!   ([`NoticeLevel`]: success, info, warning or failure), its title, its
//!   smaller detail line, how many seconds it stays up and whether it is also
//!   printed in the Console. Every producer - the executable, the editor API's
//!   callbacks, the shell itself - builds one the same way.
//! - Define [`EditorNotices`]: the resource the executable writes before the
//!   shell's pass. It holds the notifications ([`Notice`], each with its
//!   session-wide id) and the Problems rows the executable fills it with.
//! - Define [`ProblemRow`]: owned strings only.
//! - Name a type the way the notification log lines do, which the suites
//!   match ([`level_name`]).
//!
//! # Design
//!
//! `pill_development_host::HostNotice` says what the host did: a module
//! reloaded or failed, a patch went live or failed, a function rolled back.
//! The executable turns each notice into a notification, and a failure also
//! into a Problems row for the module or function that failed. The shell only
//! reads this data. The host owns the notice queue, the executable owns this
//! resource, and the shell draws from it. That is why the resource lives in
//! this shared `dylib` rather than in the reloadable shell module: its identity
//! survives a shell reload, and no field may point into a module image that the
//! reload unmaps.
//!
//! A notification asks to be printed in the Console with
//! [`Notification::print_in_console`]; [`EditorNotices::push`] and the shell's
//! own toasts print it through [`Notification::print_to_console`], so the
//! Console shows it at the log level its type maps to.

// External crates
use pill_core::telemetry::telemetry_target;
use pill_engine::Resource;

// Current crate
use crate::problems::Problem;

// =============================================================================
// Constants
// =============================================================================

/// How long a success notification stays up when its producer sets no
/// duration, in seconds.
pub const SUCCESS_SECONDS: f32 = 3.0;

/// How long an info notification stays up when its producer sets no duration,
/// in seconds.
pub const INFO_SECONDS: f32 = 4.0;

/// How long a warning notification stays up when its producer sets no
/// duration, in seconds.
pub const WARNING_SECONDS: f32 = 6.0;

/// How long a failure notification stays up when its producer sets no
/// duration, in seconds.
pub const FAILURE_SECONDS: f32 = 8.0;

// =============================================================================
// Types
// =============================================================================

/// What kind of notification one is: its icon, its colour and how long it
/// stays up by default.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum NoticeLevel {
    /// Something finished well: a green tick.
    Success,
    /// A plain notice - a reload finished, a patch went live: a white `i`.
    Info,
    /// Something worth a second look - a rollback, a refused drop: a yellow
    /// warning triangle.
    Warning,
    /// Something failed - a build, a patch; the previous generation keeps
    /// running: a red cross.
    Failure,
}

impl NoticeLevel {
    /// The type's wire name, as the notification log lines print it.
    pub fn name(self) -> &'static str {
        level_name(self)
    }

    /// How many seconds a notification of this type stays up when its
    /// producer sets no duration: the more serious, the longer.
    pub fn default_duration_seconds(self) -> f32 {
        match self {
            NoticeLevel::Success => SUCCESS_SECONDS,
            NoticeLevel::Info => INFO_SECONDS,
            NoticeLevel::Warning => WARNING_SECONDS,
            NoticeLevel::Failure => FAILURE_SECONDS,
        }
    }
}

/// One popup notification: built with [`Notification::success`],
/// [`Notification::info`], [`Notification::warning`] or
/// [`Notification::failure`] and the `with_*` setters, then handed to
/// [`EditorNotices::push`], to a callback's context or to the shell's toasts.
#[derive(Clone, Debug, PartialEq)]
pub struct Notification {
    /// The notification's type.
    pub level: NoticeLevel,
    /// The top line, in the stronger text.
    pub title: String,
    /// The smaller line under the title; empty draws none.
    pub detail: String,
    /// How long it stays up, in seconds, not counting the time the pointer
    /// rests on it.
    pub duration_seconds: f32,
    /// Whether it is also printed in the Console, at the log level its type
    /// maps to.
    pub print_in_console: bool,
}

impl Notification {
    /// Creates a notification of `level` titled `title`, with no detail, the
    /// type's default duration and no Console line.
    pub fn new(level: NoticeLevel, title: impl Into<String>) -> Self {
        Self {
            level,
            title: title.into(),
            detail: String::new(),
            duration_seconds: level.default_duration_seconds(),
            print_in_console: false,
        }
    }

    /// Creates a success notification titled `title`.
    pub fn success(title: impl Into<String>) -> Self {
        Self::new(NoticeLevel::Success, title)
    }

    /// Creates an info notification titled `title`.
    pub fn info(title: impl Into<String>) -> Self {
        Self::new(NoticeLevel::Info, title)
    }

    /// Creates a warning notification titled `title`.
    pub fn warning(title: impl Into<String>) -> Self {
        Self::new(NoticeLevel::Warning, title)
    }

    /// Creates a failure notification titled `title`.
    pub fn failure(title: impl Into<String>) -> Self {
        Self::new(NoticeLevel::Failure, title)
    }

    /// Sets the smaller line under the title.
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = detail.into();
        self
    }

    /// Sets how many seconds the notification stays up. A value that is not
    /// a positive number keeps the type's default.
    pub fn with_duration_seconds(mut self, duration_seconds: f32) -> Self {
        if duration_seconds.is_finite() && duration_seconds > 0.0 {
            self.duration_seconds = duration_seconds;
        }
        self
    }

    /// Sets whether the notification is also printed in the Console.
    pub fn with_print_in_console(mut self, print_in_console: bool) -> Self {
        self.print_in_console = print_in_console;
        self
    }

    /// Prints the notification as one `notification` log line with its type,
    /// title and detail as fields, which the Console shows: an error for a
    /// failure, a warning for a warning and an info line otherwise. It prints
    /// whether or not [`Notification::print_in_console`] is set; the callers
    /// check it.
    pub fn print_to_console(&self) {
        let level = self.level.name();
        let title = self.title.as_str();
        let detail = self.detail.as_str();
        match self.level {
            NoticeLevel::Failure => pill_core::error!(
                target: telemetry_target::EDITOR,
                level,
                title,
                detail,
                "notification"
            ),
            NoticeLevel::Warning => pill_core::warn!(
                target: telemetry_target::EDITOR,
                level,
                title,
                detail,
                "notification"
            ),
            NoticeLevel::Success | NoticeLevel::Info => pill_core::info!(
                target: telemetry_target::EDITOR,
                level,
                title,
                detail,
                "notification"
            ),
        }
    }
}

/// One notification the executable published, with the id the shell keys it
/// on.
#[derive(Clone, Debug, PartialEq)]
pub struct Notice {
    /// An id that increases for the life of the session. The shell's toast
    /// list keys on it, so a redrawn frame never queues a notification it
    /// shows.
    pub seq: u64,
    /// What to show.
    pub notification: Notification,
}

/// One Problems row: the module or function whose build, load or patch
/// reported it, and the diagnostic itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProblemRow {
    /// The module or function that reported it.
    pub module: String,
    /// The diagnostic, with the location when the compiler printed one.
    pub problem: Problem,
}

/// The notices the executable publishes for the shell when the host or the
/// editor has something to say.
#[derive(Clone, Debug, Default)]
pub struct EditorNotices {
    /// How many times the executable has republished this resource; it only
    /// moves when `problems` or `events` changed.
    pub revision: u64,
    /// The current problems, one row per diagnostic, unsorted: `module` names
    /// what reported the row. A module that reloads cleanly drops its rows.
    pub problems: Vec<ProblemRow>,
    /// The notifications; the shell reads them in order and skips the ones it
    /// has already shown, keyed by [`Notice::seq`].
    pub events: Vec<Notice>,
    /// The id the next entry added to `events` takes.
    pub next_event_seq: u64,
}

impl Resource for EditorNotices {
    /// Infrastructure, not game state: Play leaves this value alone and
    /// Stop does not restore it.
    fn play_state() -> pill_engine::resource::PlayState {
        pill_engine::resource::PlayState::Keep
    }
}

impl EditorNotices {
    /// Adds one notification, prints it in the Console when it asks to be,
    /// and returns its id.
    ///
    /// The id is unique for the life of the session, which is what lets the
    /// shell show each notification once without storing its text.
    pub fn push(&mut self, notification: Notification) -> u64 {
        if notification.print_in_console {
            notification.print_to_console();
        }
        let seq = self.next_event_seq;
        self.next_event_seq = seq.wrapping_add(1);
        self.events.push(Notice { seq, notification });
        seq
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// The wire name of a type: `success`, `info`, `warning` or `failure`.
pub fn level_name(level: NoticeLevel) -> &'static str {
    match level {
        NoticeLevel::Success => "success",
        NoticeLevel::Info => "info",
        NoticeLevel::Warning => "warning",
        NoticeLevel::Failure => "failure",
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_name_themselves_for_the_log() {
        assert_eq!(NoticeLevel::Success.name(), "success");
        assert_eq!(NoticeLevel::Info.name(), "info");
        assert_eq!(NoticeLevel::Warning.name(), "warning");
        assert_eq!(NoticeLevel::Failure.name(), "failure");
        // The method delegates to the free function, so the two can never
        // name a level differently.
        assert_eq!(level_name(NoticeLevel::Info), NoticeLevel::Info.name());
    }

    #[test]
    fn a_notification_takes_its_types_defaults_and_its_setters() {
        let plain = Notification::warning("drop refused");
        assert_eq!(plain.level, NoticeLevel::Warning);
        assert_eq!(plain.detail, "");
        assert_eq!(plain.duration_seconds, WARNING_SECONDS);
        assert!(!plain.print_in_console);

        let built = Notification::failure("reload failed")
            .with_detail("the previous generation still runs")
            .with_duration_seconds(12.0)
            .with_print_in_console(true);
        assert_eq!(built.title, "reload failed");
        assert_eq!(built.detail, "the previous generation still runs");
        assert_eq!(built.duration_seconds, 12.0);
        assert!(built.print_in_console);
    }

    #[test]
    fn a_duration_that_is_not_positive_keeps_the_default() {
        for refused_seconds in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            assert_eq!(
                Notification::success("saved")
                    .with_duration_seconds(refused_seconds)
                    .duration_seconds,
                SUCCESS_SECONDS
            );
        }
    }

    #[test]
    fn pushed_notifications_take_increasing_ids() {
        let mut notices = EditorNotices::default();
        let first_seq = notices.push(Notification::info("one"));
        let second_seq = notices.push(Notification::info("two"));
        assert_eq!((first_seq, second_seq), (0, 1));
        assert_eq!(notices.events[1].notification.title, "two");
        assert_eq!(notices.next_event_seq, 2);
    }
}
