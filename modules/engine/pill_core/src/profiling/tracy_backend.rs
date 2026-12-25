//! The Tracy backend of the profiling front.
//!
//! # Responsibilities
//!
//! - Own the shared Tracy client handle and the one place the profiler is
//!   started.
//! - Open and close CPU scopes, and add their detail text.
//! - Show GPU work as timeline scopes, and report whether a profiler is
//!   connected.
//! - Provide the plot, message and thread-name helpers that need the
//!   `profiling-tracy` feature.
//! - Compile every entry point away to a no-op when Tracy is not enabled.
//!
//! # Design
//!
//! Every call into Tracy's C API is made from a function in this crate marked
//! `#[inline(never)]`. The C functions exist only inside `pill_core.dll`,
//! which exports Rust symbols alone, so a call the compiler inlined into an
//! extension or project DLL would fail to link there. The scope value is
//! wrapped in `ManuallyDrop` for the same reason: its drop runs in the guard's
//! `Drop` here, never in drop code generated wherever a caller's scope ends.
//! Tracy's API and UI call a scope a zone.

// =============================================================================
// Tracy-Enabled Implementation (`profiling-tracy`)
// =============================================================================

#[cfg(feature = "profiling-tracy")]
mod enabled {
    // Standard library
    use std::collections::HashMap;
    use std::ffi::CString;
    use std::mem::ManuallyDrop;
    use std::sync::{Mutex, MutexGuard, OnceLock};

    // External crates
    use tracy_client::sys;
    use tracy_client::Client;

    // Current crate
    use super::super::call_site::CallSite;
    use super::super::scope_name::ScopeName;
    pub use super::super::{GpuApi, GpuStatistics};

    /// The shared Tracy client handle, created the first time it is asked for.
    pub(crate) fn client() -> Client {
        static CLIENT: OnceLock<Client> = OnceLock::new();
        CLIENT.get_or_init(Client::start).clone()
    }

    /// Creates the shared Tracy client handle.
    ///
    /// Safe to call more than once. Later calls reuse the handle made by the
    /// first.
    #[inline]
    pub fn init() {
        let _ = client();
    }

    /// An open Tracy CPU scope.
    ///
    /// The scope closes when this value drops; the drop runs in the guard's
    /// `Drop`, inside this crate.
    pub(crate) struct Scope {
        context: sys::___tracy_c_zone_context,
    }

    impl Scope {
        /// Opens a scope for `call_site` under `name`, drawn in `color`
        /// (`0xRRGGBB`, or `0` for the viewer's own choice), or `None` when
        /// Tracy is not running.
        #[inline(never)]
        pub(crate) fn open(
            call_site: &'static CallSite,
            name: ScopeName,
            color: u32,
        ) -> Option<Self> {
            Client::running()?;
            let record = location(call_site, name, color);
            // SAFETY: `record` is leaked for the process, so Tracy may read
            // it long after this call; the returned context is ended exactly
            // once, in `Drop` below, on the thread that began it.
            let context = unsafe { sys::___tracy_emit_zone_begin(record, 1) };
            Some(Self { context })
        }

        /// Appends `text` to the scope, shown in Tracy's zone detail view.
        #[inline(never)]
        pub(crate) fn text(&self, text: &str) {
            // SAFETY: the context is live until this scope drops, and the bytes
            // are read during the call alone.
            unsafe {
                sys::___tracy_emit_zone_text(self.context, text.as_ptr().cast(), text.len());
            }
        }
    }

    impl Drop for Scope {
        #[inline(never)]
        fn drop(&mut self) {
            // SAFETY: the context was begun on this thread and is ended once,
            // here, as this scope is dropped.
            unsafe { sys::___tracy_emit_zone_end(self.context) }
        }
    }

    // =========================================================================
    // Permanent Source Locations
    // =========================================================================

    /// One source location kept for the process, with the strings Tracy reads
    /// through it.
    pub(crate) struct OwnedLocation {
        _name: CString,
        _function: CString,
        _file: CString,
        data: sys::___tracy_source_location_data,
    }

    impl OwnedLocation {
        /// The record Tracy's scope entry point reads.
        pub(crate) fn data(&self) -> &sys::___tracy_source_location_data {
            &self.data
        }
    }

    // SAFETY: an owned location never changes once its box is built. Its
    // strings and record live for the process, and the raw pointers in the
    // record point into those strings, which are never moved or mutated. So a
    // shared reference may cross threads, and the table may hand one out.
    unsafe impl Sync for OwnedLocation {}
    // SAFETY: for the same reason - nothing reachable from a value is mutated
    // after construction - moving the value to another thread is sound.
    unsafe impl Send for OwnedLocation {}

    /// Returns the process-lifetime source location of one (call site, name).
    ///
    /// The first entry copies the name, function and file into memory this
    /// crate owns and leaks the record; every later entry reads it. The line
    /// is the call site's latest, so a hot patch that moves the scope updates
    /// the location it already has.
    pub(crate) fn location(
        call_site: &'static CallSite,
        name: ScopeName,
        color: u32,
    ) -> &'static sys::___tracy_source_location_data {
        let key = (call_site.id(), name.id());
        if let Some(found) = cached_location(key) {
            return found.data();
        }
        let record = intern_location(call_site, name, color);
        remember_location(key, record);
        record.data()
    }

    type LocationKey = (u32, u32);

    thread_local! {
        static LOCATION_CACHE: std::cell::RefCell<Vec<(LocationKey, &'static OwnedLocation)>> =
            const { std::cell::RefCell::new(Vec::new()) };
    }

    fn cached_location(key: LocationKey) -> Option<&'static OwnedLocation> {
        LOCATION_CACHE.with(|cache| {
            cache
                .borrow()
                .iter()
                .find(|(cached_key, _)| *cached_key == key)
                .map(|(_, record)| *record)
        })
    }

    fn remember_location(key: LocationKey, record: &'static OwnedLocation) {
        LOCATION_CACHE.with(|cache| cache.borrow_mut().push((key, record)));
    }

    static LOCATIONS: OnceLock<Mutex<HashMap<LocationKey, &'static OwnedLocation>>> =
        OnceLock::new();

    fn locations() -> MutexGuard<'static, HashMap<LocationKey, &'static OwnedLocation>> {
        LOCATIONS
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn intern_location(
        call_site: &'static CallSite,
        name: ScopeName,
        color: u32,
    ) -> &'static OwnedLocation {
        let mut locations = locations();
        let key = (call_site.id(), name.id());
        if let Some(&record) = locations.get(&key) {
            return record;
        }
        let name_text = nul_terminated(name.text());
        let function_text = nul_terminated(call_site.function());
        let file_text = nul_terminated(call_site.file());
        let record = Box::leak(Box::new(OwnedLocation {
            data: sys::___tracy_source_location_data {
                name: name_text.as_ptr(),
                function: function_text.as_ptr(),
                file: file_text.as_ptr(),
                line: call_site.line(),
                color,
            },
            _name: name_text,
            _function: function_text,
            _file: file_text,
        }));
        locations.insert(key, record);
        record
    }

    fn nul_terminated(text: &str) -> CString {
        CString::new(text).unwrap_or_default()
    }

    /// Whether a scope on the fine (`profile::fine`) or coarse
    /// (`profile::coarse`) lane would reach a connected profiler.
    ///
    /// The lanes are switched by the telemetry stack's `tracing` filter. The
    /// builder's Tracy layer turns `profile::coarse` on at `TRACE`, and fine
    /// profiling does the same for `profile::fine`. Both happen whatever the
    /// terminal's own verbosity is. The answer is checked before a dynamic
    /// name is formatted, so a run with no profiler connected allocates
    /// nothing.
    #[inline(never)]
    pub(crate) fn lane_wanted(fine_lane: bool) -> bool {
        if !Client::is_running() || !Client::is_connected() {
            return false;
        }
        if fine_lane {
            tracing::enabled!(target: crate::profiling::PROFILE_FINE_TARGET, tracing::Level::TRACE)
        } else {
            tracing::enabled!(target: crate::profiling::PROFILE_COARSE_TARGET, tracing::Level::TRACE)
        }
    }

    /// Shows GPU work as scopes on a track of its own in Tracy, beside the CPU
    /// threads.
    ///
    /// Every call into Tracy's C API happens in a function of this crate that
    /// is never inlined, for the reason given on [`Scope`]: those functions
    /// exist only inside `pill_core.dll`.
    pub struct GpuTimeline {
        context: ManuallyDrop<tracy_client::GpuContext>,
    }

    impl GpuTimeline {
        /// Creates a timeline whose clock reads `gpu_timestamp` now.
        ///
        /// One tick of that clock lasts `period_nanoseconds`. Returns `None`
        /// when Tracy is not running, or when the process has already created
        /// Tracy's 255 GPU contexts.
        #[inline(never)]
        pub fn new(
            name: &str,
            api: GpuApi,
            gpu_timestamp: i64,
            period_nanoseconds: f32,
        ) -> Option<Self> {
            let context_type = match api {
                GpuApi::Vulkan => tracy_client::GpuContextType::Vulkan,
                GpuApi::Direct3D12 => tracy_client::GpuContextType::Direct3D12,
                GpuApi::OpenGL => tracy_client::GpuContextType::OpenGL,
                GpuApi::Other => tracy_client::GpuContextType::Invalid,
            };
            let context = Client::running()?
                .new_gpu_context(Some(name), context_type, gpu_timestamp, period_nanoseconds)
                .ok()?;
            Some(Self {
                context: ManuallyDrop::new(context),
            })
        }

        /// Opens a GPU scope called `name`, recorded now on the calling thread.
        /// Its GPU start and end arrive later through
        /// [`GpuTimelineScope::upload`]. `None` when Tracy has too many scopes
        /// waiting for their timestamps.
        #[inline(never)]
        pub fn begin_scope(&self, name: &str, file: &str, line: u32) -> Option<GpuTimelineScope> {
            let gpu_scope = self.context.span_alloc(name, "", file, line).ok()?;
            Some(GpuTimelineScope {
                gpu_scope: ManuallyDrop::new(gpu_scope),
            })
        }
    }

    impl Drop for GpuTimeline {
        #[inline(never)]
        fn drop(&mut self) {
            // SAFETY: `context` is dropped exactly once, here, and never used
            // again: `self` is being dropped.
            unsafe { ManuallyDrop::drop(&mut self.context) }
        }
    }

    /// One GPU scope of a [`GpuTimeline`].
    ///
    /// It is begun and ended as its commands are recorded, and it is timed
    /// once the GPU's timestamps are read back. A scope dropped before its
    /// timestamps are uploaded is placed at the start of the timeline, so it
    /// does not overlap the real scopes.
    pub struct GpuTimelineScope {
        gpu_scope: ManuallyDrop<tracy_client::GpuSpan>,
    }

    impl GpuTimelineScope {
        /// Marks the end of the scope's commands, recorded now.
        #[inline(never)]
        pub fn end(&mut self) {
            self.gpu_scope.end_zone();
        }

        /// Gives the scope the GPU timestamps, in ticks, of its start and end.
        #[inline(never)]
        pub fn upload(&self, start_timestamp: i64, end_timestamp: i64) {
            self.gpu_scope.upload_timestamp_start(start_timestamp);
            self.gpu_scope.upload_timestamp_end(end_timestamp);
        }

        /// Drops the scope without reporting anything to Tracy.
        ///
        /// It is for a scope whose timeline the profiler no longer knows: a
        /// normal drop would send its end there.
        pub fn discard(self) {
            std::mem::forget(self);
        }
    }

    impl Drop for GpuTimelineScope {
        #[inline(never)]
        fn drop(&mut self) {
            // SAFETY: `gpu_scope` is dropped exactly once, here, and never
            // used again: `self` is being dropped.
            unsafe { ManuallyDrop::drop(&mut self.gpu_scope) }
        }
    }

    /// Whether a Tracy profiler is connected right now.
    ///
    /// Tracy records on demand: until a profiler connects, it drops every
    /// event. So a one-time setup event, such as a GPU timeline's context,
    /// has to wait for a connection and be sent again after a reconnect.
    /// Otherwise later events refer to something the profiler never saw, and
    /// `tracy-capture` crashes on GPU scopes of an unknown context.
    #[inline(never)]
    pub fn profiler_connected() -> bool {
        Client::is_running() && Client::is_connected()
    }

    /// Adds one frame's pipeline statistics to Tracy's plots.
    ///
    /// The plot names are this crate's statics. Tracy reads a plot's name
    /// through the pointer it is given, long after the call. A name in a DLL
    /// the host reloads would therefore leave Tracy reading unmapped memory.
    #[inline(never)]
    pub fn plot_gpu_statistics(statistics: GpuStatistics) {
        let Some(client) = Client::running() else {
            return;
        };
        client.plot(
            tracy_client::plot_name!("GPU vertex shader invocations"),
            statistics.vertex_invocations as f64,
        );
        client.plot(
            tracy_client::plot_name!("GPU primitives in"),
            statistics.clipper_invocations as f64,
        );
        client.plot(
            tracy_client::plot_name!("GPU primitives rasterized"),
            statistics.clipper_primitives_out as f64,
        );
        client.plot(
            tracy_client::plot_name!("GPU fragment shader invocations"),
            statistics.fragment_invocations as f64,
        );
    }

    /// Marks the end of a frame for Tracy's frame-time graphs.
    #[inline]
    pub fn frame_mark() {
        if Client::is_running() {
            tracy_client::frame_mark();
        }
    }

    /// Marks the end of a secondary (named) continuous frame.
    #[inline]
    pub fn secondary_frame_mark(name: tracy_client::FrameName) {
        if Client::is_running() {
            client().secondary_frame_mark(name);
        }
    }

    /// RAII guard for a non-continuous frame. The frame ends on drop.
    #[must_use = "non-continuous frame ends on drop - bind to a variable"]
    pub struct NonContinuousFrame {
        #[allow(dead_code)]
        tracy_frame: Option<tracy_client::Frame>,
    }

    /// Begins a non-continuous frame (a one-shot operation, not in a loop).
    #[inline]
    pub fn non_continuous_frame_begin(name: tracy_client::FrameName) -> NonContinuousFrame {
        let tracy_frame = Client::running().map(|client| client.non_continuous_frame(name));
        NonContinuousFrame { tracy_frame }
    }
}

// =============================================================================
// Disabled (No-Op) Implementation - Tracy Not Compiled In
// =============================================================================

#[cfg(not(feature = "profiling-tracy"))]
mod enabled {
    // Current crate
    pub use super::super::{GpuApi, GpuStatistics};

    /// Compile-time no-op guard for a non-continuous frame.
    ///
    /// Dropping it does nothing; the real Tracy frame lifecycle does not
    /// exist when no profiling feature is enabled.
    #[must_use = "non-continuous frame ends on drop - bind to a variable"]
    pub struct NonContinuousFrame;

    /// Opaque stand-in for `tracy_client::FrameName` when the crate isn't linked.
    #[doc(hidden)]
    pub struct OpaqueFrameName;

    /// Compile-time no-op GPU timeline: never created without Tracy.
    pub struct GpuTimeline;

    impl GpuTimeline {
        /// Compile-time no-op: there is no Tracy to show a timeline in.
        #[inline(always)]
        pub fn new(
            _name: &str,
            _api: GpuApi,
            _gpu_timestamp: i64,
            _period_nanoseconds: f32,
        ) -> Option<Self> {
            None
        }

        /// Compile-time no-op: opens no scope.
        #[inline(always)]
        pub fn begin_scope(
            &self,
            _name: &str,
            _file: &str,
            _line: u32,
        ) -> Option<GpuTimelineScope> {
            None
        }
    }

    /// Compile-time no-op GPU scope.
    pub struct GpuTimelineScope;

    impl GpuTimelineScope {
        /// Compile-time no-op: ends nothing.
        #[inline(always)]
        pub fn end(&mut self) {}

        /// Compile-time no-op: uploads nothing.
        #[inline(always)]
        pub fn upload(&self, _start_timestamp: i64, _end_timestamp: i64) {}

        /// Compile-time no-op: there is nothing to let go of.
        #[inline(always)]
        pub fn discard(self) {}
    }

    /// Compile-time no-op: no profiler can connect without Tracy.
    #[inline(always)]
    pub fn profiler_connected() -> bool {
        false
    }

    /// Compile-time no-op: there are no plots without Tracy.
    #[inline(always)]
    pub fn plot_gpu_statistics(_statistics: GpuStatistics) {}

    /// Compile-time no-op: Tracy is never initialized.
    #[inline(always)]
    pub fn init() {}

    /// Compile-time no-op: no frame is ever marked.
    #[inline(always)]
    pub fn frame_mark() {}

    /// Compile-time no-op: no secondary frame is ever marked.
    #[inline(always)]
    pub fn secondary_frame_mark(_name: OpaqueFrameName) {}

    /// Compile-time no-op: returns a guard that ends nothing.
    #[inline(always)]
    pub fn non_continuous_frame_begin(_name: OpaqueFrameName) -> NonContinuousFrame {
        NonContinuousFrame
    }
}

pub use enabled::*;

// =============================================================================
// `profiling-tracy` Feature - Plots, Messages, Thread Names
// =============================================================================

/// Helpers that need the Tracy backend: plots, messages and thread names.
#[cfg(feature = "profiling-tracy")]
pub mod profiling_extras {
    // Standard library
    use std::collections::HashMap;
    use std::fmt::Arguments;
    use std::sync::{Mutex, OnceLock};

    // External crates
    use tracy_client::Client;

    // Current crate
    use super::enabled::{client, profiler_connected};

    /// Adds one value to a named time-series plot.
    ///
    /// The plots are Tracy's own, so the profiler draws them as a graph. The
    /// call does nothing while no profiler is connected.
    #[inline]
    pub fn plot(name: tracy_client::PlotName, value: f64) {
        if Client::is_running() && Client::is_connected() {
            client().plot(name, value);
        }
    }

    /// Configures how a plot appears in the Tracy profiler UI.
    #[inline]
    pub fn plot_config(
        name: tracy_client::PlotName,
        configuration: tracy_client::PlotConfiguration,
    ) {
        if Client::is_running() {
            client().plot_config(name, configuration);
        }
    }

    /// Emits a diagnostic message, shown in white.
    ///
    /// The text is built only when a profiler is connected.
    #[inline]
    pub fn message(message_text: Arguments<'_>) {
        if Client::is_running() && Client::is_connected() {
            let text = format!("{}", message_text);
            client().message(&text, 0);
        }
    }

    /// Emits a warning message, shown in orange (RGBA 0xFF8800FF).
    #[inline]
    pub fn warn(message_text: Arguments<'_>) {
        if Client::is_running() && Client::is_connected() {
            let text = format!("{}", message_text);
            client().color_message(&text, 0xFF8800FF, 0);
        }
    }

    /// Emits an error message, shown in red (RGBA 0xFF0000FF).
    #[inline]
    pub fn error(message_text: Arguments<'_>) {
        if Client::is_running() && Client::is_connected() {
            let text = format!("{}", message_text);
            client().color_message(&text, 0xFF0000FF, 0);
        }
    }

    /// Sets the display name of the current thread in Tracy.
    #[inline]
    pub fn set_thread_name(name: &str) {
        if Client::is_running() {
            client().set_thread_name(name);
        }
    }

    /// Sends one recorded capture metric value to a named Tracy plot.
    ///
    /// The plot name is interned once per resolved metric name and owned by
    /// this crate, so a reloaded module never leaves Tracy reading its image.
    #[inline]
    pub fn plot_metric(metric_name: &str, value: f64) {
        if !profiler_connected() {
            return;
        }
        static PLOT_NAMES: OnceLock<Mutex<HashMap<String, tracy_client::PlotName>>> =
            OnceLock::new();
        let mut plot_names = PLOT_NAMES
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let plot_name = match plot_names.get(metric_name) {
            Some(existing) => *existing,
            None => {
                let created = tracy_client::PlotName::new_leak(sanitize_plot_name(metric_name));
                plot_names.insert(metric_name.to_owned(), created);
                created
            }
        };
        client().plot(plot_name, value);
    }

    /// Turns a metric name into the identifier Tracy plot names use.
    fn sanitize_plot_name(metric_name: &str) -> String {
        metric_name
            .chars()
            .map(|character| {
                if character.is_ascii_alphanumeric() || character == '_' {
                    character
                } else {
                    '_'
                }
            })
            .collect()
    }
}

#[cfg(all(test, feature = "profiling-tracy"))]
mod tracy_backend_tests;
