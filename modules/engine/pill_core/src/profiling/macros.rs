//! The `profile_*` macros call sites use.
//!
//! # Responsibilities
//!
//! - Expand every scope form into a `static` call site plus one guard entry.
//! - Provide the `name = <ScopeName>` forms for names made once at
//!   registration, and the lazy form for a name built only when wanted.
//! - Keep the frame marks, plots, messages and thread-name macros, with their
//!   compile-time fallbacks.
//!
//! # Design
//!
//! A `macro_rules!` chooses its `#[cfg]` at the point it is defined, so the
//! features of `pill_core` decide what every DLL's scopes expand to. The
//! macros never name a backend: they build a call site (which carries the
//! lane, the colour and the source position) and enter the one guard. A build
//! with no backend compiles the guard to an empty inline stub, so the whole
//! expansion disappears.

// =============================================================================
// Scopes
// =============================================================================

/// Creates a CPU profiling scope on the `profile::coarse` lane.
///
/// Scope details (the `[...]` form) are recorded only under `profiling`.
///
/// The scope opens through the shared guard, which asks the lanes whether any
/// backend wants it before doing any work. A dynamic name is formatted only
/// when the scope is wanted.
///
/// ```ignore
/// let _scope = profile_scope!("movement");                        // static name
/// let _scope = profile_scope!("movement", [("entities: {}", n)]); // with details
/// let _scope = profile_scope!("system: {}", name);                // dynamic name
/// let _scope = profile_scope!(color = 0x2F6FDF, "system: {}", name; [("tick: {}", t)]);
/// let _scope = profile_scope!(color = 0x2F6FDF, name = system_name); // interned name
/// ```
///
/// The `color = ...` form draws the scope in that color (`0xRRGGBB`) instead
/// of the viewer's default, which colors scopes by thread. `DEFAULT_SCOPE_COLOR`
/// keeps the viewer's choice. The `name = ...` form takes a
/// [`ScopeName`](crate::profiling::ScopeName) made once at registration, so
/// nothing is formatted per entry.
#[macro_export]
macro_rules! profile_scope {
    (color = $color:expr, name = $name:expr ; [ $( $detail:tt ),* $(,)? ]) => {{
        static CALL_SITE: $crate::profiling::CallSite = $crate::profiling::CallSite::new(
            concat!(file!(), ":", line!(), ":", column!()),
            module_path!(),
            file!(),
            line!(),
            column!(),
            $crate::profiling::DEFAULT_SCOPE_COLOR,
            $crate::profiling::Lane::Coarse,
        );
        let scope = $crate::profiling::ScopeGuard::enter_named_colored(&CALL_SITE, $name, $color);
        $( $crate::profile_scope_detail!(scope, $detail); )*
        scope
    }};
    (color = $color:expr, name = $name:expr $(,)?) => {{
        static CALL_SITE: $crate::profiling::CallSite = $crate::profiling::CallSite::new(
            concat!(file!(), ":", line!(), ":", column!()),
            module_path!(),
            file!(),
            line!(),
            column!(),
            $crate::profiling::DEFAULT_SCOPE_COLOR,
            $crate::profiling::Lane::Coarse,
        );
        $crate::profiling::ScopeGuard::enter_named_colored(&CALL_SITE, $name, $color)
    }};
    (name = $name:expr ; [ $( $detail:tt ),* $(,)? ]) => {{
        static CALL_SITE: $crate::profiling::CallSite = $crate::profiling::CallSite::new(
            concat!(file!(), ":", line!(), ":", column!()),
            module_path!(),
            file!(),
            line!(),
            column!(),
            $crate::profiling::DEFAULT_SCOPE_COLOR,
            $crate::profiling::Lane::Coarse,
        );
        let scope = $crate::profiling::ScopeGuard::enter_named(&CALL_SITE, $name);
        $( $crate::profile_scope_detail!(scope, $detail); )*
        scope
    }};
    (name = $name:expr $(,)?) => {{
        static CALL_SITE: $crate::profiling::CallSite = $crate::profiling::CallSite::new(
            concat!(file!(), ":", line!(), ":", column!()),
            module_path!(),
            file!(),
            line!(),
            column!(),
            $crate::profiling::DEFAULT_SCOPE_COLOR,
            $crate::profiling::Lane::Coarse,
        );
        $crate::profiling::ScopeGuard::enter_named(&CALL_SITE, $name)
    }};
    (color = $color:expr, $fmt:literal $(, $fmt_arg:expr)* ; [ $( $detail:tt ),* $(,)? ]) => {{
        static CALL_SITE: $crate::profiling::CallSite = $crate::profiling::CallSite::new(
            $fmt,
            module_path!(),
            file!(),
            line!(),
            column!(),
            $crate::profiling::DEFAULT_SCOPE_COLOR,
            $crate::profiling::Lane::Coarse,
        );
        let scope = $crate::profiling::ScopeGuard::enter_lazy_colored(
            &CALL_SITE,
            $color,
            || format!($fmt, $($fmt_arg),*),
        );
        $( $crate::profile_scope_detail!(scope, $detail); )*
        scope
    }};
    (color = $color:expr, $fmt:literal $(, $fmt_arg:expr)* $(,)?) => {{
        static CALL_SITE: $crate::profiling::CallSite = $crate::profiling::CallSite::new(
            $fmt,
            module_path!(),
            file!(),
            line!(),
            column!(),
            $crate::profiling::DEFAULT_SCOPE_COLOR,
            $crate::profiling::Lane::Coarse,
        );
        $crate::profiling::ScopeGuard::enter_lazy_colored(
            &CALL_SITE,
            $color,
            || format!($fmt, $($fmt_arg),*),
        )
    }};
    ($name:literal) => {{
        static CALL_SITE: $crate::profiling::CallSite = $crate::profiling::CallSite::new(
            $name,
            module_path!(),
            file!(),
            line!(),
            column!(),
            $crate::profiling::DEFAULT_SCOPE_COLOR,
            $crate::profiling::Lane::Coarse,
        );
        $crate::profiling::ScopeGuard::enter(&CALL_SITE)
    }};
    ($name:literal, [ $( $detail:tt ),* $(,)? ]) => {{
        static CALL_SITE: $crate::profiling::CallSite = $crate::profiling::CallSite::new(
            $name,
            module_path!(),
            file!(),
            line!(),
            column!(),
            $crate::profiling::DEFAULT_SCOPE_COLOR,
            $crate::profiling::Lane::Coarse,
        );
        let scope = $crate::profiling::ScopeGuard::enter(&CALL_SITE);
        $( $crate::profile_scope_detail!(scope, $detail); )*
        scope
    }};
    ($fmt:literal $(, $fmt_arg:expr)* ; [ $( $detail:tt ),* $(,)? ]) => {{
        static CALL_SITE: $crate::profiling::CallSite = $crate::profiling::CallSite::new(
            $fmt,
            module_path!(),
            file!(),
            line!(),
            column!(),
            $crate::profiling::DEFAULT_SCOPE_COLOR,
            $crate::profiling::Lane::Coarse,
        );
        let scope = $crate::profiling::ScopeGuard::enter_lazy(&CALL_SITE, || format!($fmt, $($fmt_arg),*));
        $( $crate::profile_scope_detail!(scope, $detail); )*
        scope
    }};
    ($fmt:literal $(, $fmt_arg:expr)* $(,)?) => {{
        static CALL_SITE: $crate::profiling::CallSite = $crate::profiling::CallSite::new(
            $fmt,
            module_path!(),
            file!(),
            line!(),
            column!(),
            $crate::profiling::DEFAULT_SCOPE_COLOR,
            $crate::profiling::Lane::Coarse,
        );
        $crate::profiling::ScopeGuard::enter_lazy(&CALL_SITE, || format!($fmt, $($fmt_arg),*))
    }};
}

/// Creates a fine-grained investigative CPU scope on the `profile::fine` lane.
///
/// Active under `profiling-fine`, and under `metrics` once the scope recorder
/// is compiled in. Fine scopes perturb the timing they measure and are meant
/// for detailed investigation, so they compile away completely otherwise.
///
/// A `profiling-fine` build records nothing here unless the telemetry builder
/// also turned the fine lane on (`with_fine_profiling`), because the scope asks
/// that filter first.
#[cfg(any(feature = "profiling-fine", feature = "metrics"))]
#[macro_export]
macro_rules! profile_scope_fine {
    (name = $name:expr ; [ $( $detail:tt ),* $(,)? ]) => {{
        static CALL_SITE: $crate::profiling::CallSite = $crate::profiling::CallSite::new(
            concat!(file!(), ":", line!(), ":", column!()),
            module_path!(),
            file!(),
            line!(),
            column!(),
            $crate::profiling::DEFAULT_SCOPE_COLOR,
            $crate::profiling::Lane::Fine,
        );
        let scope = $crate::profiling::ScopeGuard::enter_named(&CALL_SITE, $name);
        $( $crate::profile_scope_detail!(scope, $detail); )*
        scope
    }};
    (name = $name:expr $(,)?) => {{
        static CALL_SITE: $crate::profiling::CallSite = $crate::profiling::CallSite::new(
            concat!(file!(), ":", line!(), ":", column!()),
            module_path!(),
            file!(),
            line!(),
            column!(),
            $crate::profiling::DEFAULT_SCOPE_COLOR,
            $crate::profiling::Lane::Fine,
        );
        $crate::profiling::ScopeGuard::enter_named(&CALL_SITE, $name)
    }};
    ($name:literal) => {{
        static CALL_SITE: $crate::profiling::CallSite = $crate::profiling::CallSite::new(
            $name,
            module_path!(),
            file!(),
            line!(),
            column!(),
            $crate::profiling::DEFAULT_SCOPE_COLOR,
            $crate::profiling::Lane::Fine,
        );
        $crate::profiling::ScopeGuard::enter(&CALL_SITE)
    }};
    ($name:literal, [ $( $detail:tt ),* $(,)? ]) => {{
        static CALL_SITE: $crate::profiling::CallSite = $crate::profiling::CallSite::new(
            $name,
            module_path!(),
            file!(),
            line!(),
            column!(),
            $crate::profiling::DEFAULT_SCOPE_COLOR,
            $crate::profiling::Lane::Fine,
        );
        let scope = $crate::profiling::ScopeGuard::enter(&CALL_SITE);
        $( $crate::profile_scope_detail!(scope, $detail); )*
        scope
    }};
    ($fmt:literal $(, $arg:expr)* $(,)?) => {{
        static CALL_SITE: $crate::profiling::CallSite = $crate::profiling::CallSite::new(
            $fmt,
            module_path!(),
            file!(),
            line!(),
            column!(),
            $crate::profiling::DEFAULT_SCOPE_COLOR,
            $crate::profiling::Lane::Fine,
        );
        $crate::profiling::ScopeGuard::enter_lazy(&CALL_SITE, || format!($fmt, $($arg),*))
    }};
}

/// Compile-time no-op of [`profile_scope_fine!`].
///
/// It expands to an empty guard value, not to nothing, because call sites bind
/// the guard with `let _scope = ...` and may add detail text to it.
#[cfg(not(any(feature = "profiling-fine", feature = "metrics")))]
#[macro_export]
macro_rules! profile_scope_fine {
    ($($any:tt)*) => {
        $crate::profiling::NoScope
    };
}

/// Internal helper: dispatches a single detail element to `scope.text()`.
/// Only active under `profiling` (no-op under `profiling-minimal`).
#[cfg(feature = "profiling")]
#[doc(hidden)]
#[macro_export]
macro_rules! profile_scope_detail {
    ($scope:ident, ($fmt:literal $(, $arg:expr)* $(,)?)) => {
        $scope.text(format_args!($fmt, $($arg),*));
    };
    ($scope:ident, $text:literal) => {
        $scope.text(format_args!($text));
    };
}

/// Compile-time no-op of the detail helper in [`profile_scope!`] when the
/// `profiling` feature is off.
#[cfg(not(feature = "profiling"))]
#[doc(hidden)]
#[macro_export]
macro_rules! profile_scope_detail {
    ($scope:ident, ($fmt:literal $(, $arg:expr)* $(,)?)) => {};
    ($scope:ident, $text:literal) => {};
}

// =============================================================================
// Initialisation and Frames
// =============================================================================

/// Creates the shared Tracy client handle. Safe to call more than once.
/// Active under both `profiling` and `profiling-minimal`.
#[macro_export]
macro_rules! profile_init {
    () => {
        $crate::profiling::init();
    };
}

/// Marks the end of a frame. Call once per frame loop iteration.
/// Active under both `profiling` and `profiling-minimal`.
#[macro_export]
macro_rules! profile_frame_mark {
    () => {
        $crate::profiling::frame_mark();
    };
}

/// Marks the end of a secondary (named) continuous frame.
/// Active under both `profiling` and `profiling-minimal`.
#[cfg(any(feature = "profiling", feature = "profiling-minimal"))]
#[macro_export]
macro_rules! profile_secondary_frame_mark {
    ($name:literal) => {
        $crate::profiling::secondary_frame_mark($crate::tracy_client::frame_name!($name));
    };
}

/// Compile-time no-op of [`profile_secondary_frame_mark!`] when no profiling
/// feature is on.
#[cfg(not(any(feature = "profiling", feature = "profiling-minimal")))]
#[macro_export]
macro_rules! profile_secondary_frame_mark {
    ($name:literal) => {};
}

/// Begins a non-continuous frame (a one-shot operation, not in a loop).
/// Returns an RAII guard that ends the frame on drop.
/// Active under both `profiling` and `profiling-minimal`.
#[cfg(any(feature = "profiling", feature = "profiling-minimal"))]
#[macro_export]
macro_rules! profile_non_continuous_frame {
    ($name:literal) => {
        $crate::profiling::non_continuous_frame_begin($crate::tracy_client::frame_name!($name))
    };
}

/// Compile-time no-op of [`profile_non_continuous_frame!`] when no profiling
/// feature is on: the guard it returns ends nothing.
#[cfg(not(any(feature = "profiling", feature = "profiling-minimal")))]
#[macro_export]
macro_rules! profile_non_continuous_frame {
    ($name:literal) => {
        $crate::profiling::NonContinuousFrame
    };
}

// =============================================================================
// Plots, Messages and Thread Names
// =============================================================================

/// Emits a data point on a named time-series plot.
/// Only active under `profiling` (not `profiling-minimal`).
///
/// The plot name is a Rust identifier (not a string literal). Tracy draws each
/// plot as a graph in its UI.
///
/// ```ignore
/// profile_plot!(entity_count, world.entity_count() as f64);
/// profile_plot!(frame_time_us, elapsed.as_micros() as f64);
/// ```
#[cfg(feature = "profiling")]
#[macro_export]
macro_rules! profile_plot {
    ($name:ident, $value:expr) => {
        $crate::profiling::extras::plot(
            $crate::tracy_client::plot_name!(stringify!($name)),
            $value as f64,
        );
    };
}

/// Compile-time no-op of [`profile_plot!`] when the `profiling` feature is
/// off: no plot point is emitted.
#[cfg(not(feature = "profiling"))]
#[macro_export]
macro_rules! profile_plot {
    ($name:ident, $value:expr) => {};
}

/// Configures how a plot appears in the Tracy profiler UI.
/// Only active under `profiling`.
///
/// ```ignore
/// use tracy_client::{PlotConfiguration, PlotFormat};
/// profile_plot_config!(entity_count, PlotConfiguration::default()
///     .format(PlotFormat::Number));
/// ```
#[cfg(feature = "profiling")]
#[macro_export]
macro_rules! profile_plot_config {
    ($name:ident, $config:expr) => {
        $crate::profiling::extras::plot_config(
            $crate::tracy_client::plot_name!(stringify!($name)),
            $config,
        );
    };
}

/// Compile-time no-op of [`profile_plot_config!`] when the `profiling`
/// feature is off: no plot is configured.
#[cfg(not(feature = "profiling"))]
#[macro_export]
macro_rules! profile_plot_config {
    ($name:ident, $config:expr) => {};
}

/// Emits a diagnostic message (white) at the current point in the trace.
/// Only active under `profiling` (not `profiling-minimal`).
#[cfg(feature = "profiling")]
#[macro_export]
macro_rules! profile_message {
    ($($arg:tt)*) => {
        $crate::profiling::extras::message(format_args!($($arg)*));
    };
}

/// Compile-time no-op of [`profile_message!`] when the `profiling` feature is
/// off: no message is emitted.
#[cfg(not(feature = "profiling"))]
#[macro_export]
macro_rules! profile_message {
    ($($arg:tt)*) => {};
}

/// Emits a warning message (orange) at the current point in the trace.
/// Only active under `profiling`.
#[cfg(feature = "profiling")]
#[macro_export]
macro_rules! profile_warn {
    ($($arg:tt)*) => {
        $crate::profiling::extras::warn(format_args!($($arg)*));
    };
}

/// Compile-time no-op of [`profile_warn!`] when the `profiling` feature is
/// off: no warning is emitted.
#[cfg(not(feature = "profiling"))]
#[macro_export]
macro_rules! profile_warn {
    ($($arg:tt)*) => {};
}

/// Emits an error message (red) at the current point in the trace.
/// Only active under `profiling`.
#[cfg(feature = "profiling")]
#[macro_export]
macro_rules! profile_error {
    ($($arg:tt)*) => {
        $crate::profiling::extras::error(format_args!($($arg)*));
    };
}

/// Compile-time no-op of [`profile_error!`] when the `profiling` feature is
/// off: no error message is emitted.
#[cfg(not(feature = "profiling"))]
#[macro_export]
macro_rules! profile_error {
    ($($arg:tt)*) => {};
}

/// Sets the display name of the current thread in Tracy.
/// Only active under `profiling`.
#[cfg(feature = "profiling")]
#[macro_export]
macro_rules! profile_thread {
    ($name:expr) => {
        $crate::profiling::extras::set_thread_name($name);
    };
}

/// Compile-time no-op of [`profile_thread!`] when the `profiling` feature is
/// off: the thread keeps its default name.
#[cfg(not(feature = "profiling"))]
#[macro_export]
macro_rules! profile_thread {
    ($name:expr) => {};
}
