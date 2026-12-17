//! GPU-side profiling: timestamps, occlusion queries and pipeline statistics.
//!
//! # Responsibilities
//!
//! - Own the query sets, the resolve buffers and the readbacks that turn them
//!   into numbers, for a renderer built on wgpu.
//!
//! # Design
//!
//! Each query set is created once with a per-frame cap. A frame records its
//! queries into one slot of an eight-slot ring (`FRAMES_IN_FLIGHT`). A later
//! frame reads that slot back once the GPU has finished with it, so no frame
//! waits for a readback. A slot that is still waiting makes its frame record
//! no queries, rather than overwrite results nobody has read yet.
//!
//! Every capability is optional. A device without the timestamp or pipeline
//! statistics features gets `None` where a query set would be, and occlusion
//! queries need no feature at all.

// Standard library
use std::cell::{Cell, RefCell};

// External crates
use pill_core::capture::{Channel, LabelledMetric, Metric, Unit};
use pill_core::profiling::{GpuApi, GpuStatistics, GpuTimeline, GpuTimelineSpan};
use pill_core::telemetry::log_block;
use pill_core::telemetry::telemetry_target;
use pill_core::{info, warn};
use wgpu::{
    Buffer, BufferDescriptor, BufferUsages, CommandEncoder, Device, Features,
    PipelineStatisticsTypes, PollType, QuerySet, QuerySetDescriptor, QueryType, Queue,
    RenderPassTimestampWrites,
};

// Current crate
use crate::gpu::readback::{MapState, ReadbackOutcome};

// The three query kinds, and what each number answers:
//
// - Timestamps time a section of GPU work, such as a shadow pass or the main
//   pass. The ticks convert to milliseconds with `timestamp_ticks_to_ms`. A
//   section that takes too long is a GPU-side bottleneck.
// - Occlusion queries count the samples that passed the depth and stencil
//   tests while one query is open. The count over a pass is therefore its
//   visible coverage, not its drawn area, because fragments that fail the
//   depth test are never counted. A pass whose count is a steady 0 is fully
//   hidden by what was drawn before it.
// - Pipeline statistics count what the stages did: vertex shader invocations
//   (already reduced by the vertex cache), primitives out of the clipper, and
//   fragments that ran the fragment shader (per sample with MSAA).

// =============================================================================
// Constants
// =============================================================================

/// The device features GPU profiling asks for. Pass times need only
/// `TIMESTAMP_QUERY`, which every native backend has; pipeline statistics and
/// Tracy's clock alignment (a timestamp on the encoder) are added where the
/// adapter offers them.
pub(crate) const GPU_PROFILING_FEATURES: Features = Features::TIMESTAMP_QUERY
    .union(Features::TIMESTAMP_QUERY_INSIDE_ENCODERS)
    .union(Features::PIPELINE_STATISTICS_QUERY);

/// The metric each pass's GPU time is recorded under, one series per pass.
static GPU_PASS: LabelledMetric = Metric::histogram("renderer.gpu_pass_ms")
    .unit(Unit::Milliseconds)
    .channel(Channel::GPU_PASS_TIMES)
    .description("GPU time of one rendered pass")
    .label("pass");

/// The metric a frame's whole GPU time is recorded under.
static GPU_TOTAL: Metric = Metric::histogram("renderer.gpu_ms")
    .unit(Unit::Milliseconds)
    .channel(Channel::GPU_PASS_TIMES)
    .description("GPU time of the whole frame");

static PIPELINE_VERTEX_INVOCATIONS: LabelledMetric =
    Metric::histogram("renderer.pipeline.vertex_invocations")
        .unit(Unit::Count)
        .channel(Channel::GPU_PIPELINE_STATISTICS)
        .description("Vertex shader invocations in one rendered pass")
        .label("pass");
static PIPELINE_CLIPPER_INVOCATIONS: LabelledMetric =
    Metric::histogram("renderer.pipeline.clipper_invocations")
        .unit(Unit::Count)
        .channel(Channel::GPU_PIPELINE_STATISTICS)
        .description("Clipper invocations in one rendered pass")
        .label("pass");
static PIPELINE_CLIPPER_PRIMITIVES_OUT: LabelledMetric =
    Metric::histogram("renderer.pipeline.clipper_primitives_out")
        .unit(Unit::Count)
        .channel(Channel::GPU_PIPELINE_STATISTICS)
        .description("Clipper primitives out in one rendered pass")
        .label("pass");
static PIPELINE_FRAGMENT_INVOCATIONS: LabelledMetric =
    Metric::histogram("renderer.pipeline.fragment_invocations")
        .unit(Unit::Count)
        .channel(Channel::GPU_PIPELINE_STATISTICS)
        .description("Fragment shader invocations in one rendered pass")
        .label("pass");

/// How many frames can be waiting for their results at once.
///
/// The ring must be deeper than the GPU can fall behind the CPU. A frame whose
/// slot is still waiting records no queries, so a ring that is too shallow
/// loses those measurements whenever the GPU runs a few frames late. One slot
/// holds only resolved values, so the ring stays small.
const FRAMES_IN_FLIGHT: usize = 8;

// =============================================================================
// GpuProfiler
// =============================================================================

/// A timestamp pair reserved for one pass by
/// [`GpuProfiler::reserve_pass_timestamps`].
#[derive(Clone, Copy)]
pub struct PassTimestamps {
    first_index: u32,
}

/// GPU profiling through wgpu query sets.
///
/// Holds one query set per category (timestamps, occlusion and pipeline
/// statistics), plus a ring of resolve buffers per category. That lets a
/// readback map one slot while a later frame still records into another.
pub struct GpuProfiler {
    timestamp_query_set: Option<QuerySet>,
    // Whether a timestamp can be written on the encoder, which aligning
    // Tracy's GPU clock needs: an empty pass writes no timestamps on Metal.
    can_align_gpu_clock: bool,
    // One name per timestamp recorded this frame, in query index order.
    timestamp_query_names: Vec<String>,
    pipeline_statistics_query_set: Option<QuerySet>,
    pipeline_statistics_types: PipelineStatisticsTypes,
    // One pass name per pipeline statistics query recorded this frame, in
    // query index order.
    pipeline_statistics_query_names: RefCell<Vec<String>>,
    occlusion_query_set: Option<QuerySet>,

    // The per-frame caps from `Profiler::new`; the statistics and occlusion
    // caps are raised to at least 1.
    max_timestamp_queries: u32,
    max_pipeline_statistics_queries: u32,
    max_occlusion_queries: u32,

    // How many queries of each kind this frame recorded, reset at the start
    // of every frame.
    timestamp_query_count: Cell<u32>,
    pipeline_statistics_query_count: Cell<u32>,
    occlusion_query_count: Cell<u32>,

    // One resolve slot per in-flight frame, used for readback.
    timestamp_resolve_slots: Vec<Option<ResolveSlot>>,
    pipeline_statistics_resolve_slots: Vec<Option<ResolveSlot>>,
    occlusion_resolve_slots: Vec<Option<ResolveSlot>>,

    // Bytes per query result entry.
    timestamp_query_result_bytes: u64,
    pipeline_statistics_query_result_bytes: u64,

    // Index of the ring slot the frame being recorded uses.
    frame_slot_index: usize,

    // Nanoseconds per timestamp tick, used to turn ticks into milliseconds.
    timestamp_period_nanoseconds: f32,

    // Tracy's GPU timeline, which exists while a profiler is connected (see
    // `sync_gpu_timeline_with_profiler_connection`), and the API label it was
    // created with.
    gpu_timeline: Option<GpuTimeline>,
    gpu_timeline_api: Option<GpuApi>,
    // Counts the timelines created, one per profiler connection. A frame's
    // scopes are only uploaded to the timeline they began on.
    gpu_timeline_generation: u64,
    // What each ring slot's frame recorded, until it is read back.
    frame_records: Vec<FrameRecord>,
    // Whether this frame records no queries, because its ring slot still
    // waits for an earlier frame's results.
    skipping_frame: bool,
    // The most recent results read back, for `log_latest`.
    latest_section_timings: Vec<(String, f32)>,
    latest_statistics: Vec<GpuStatistics>,
    // One sample count per occlusion query read back, in pass order.
    latest_occlusion_samples: Vec<u64>,
    // The render frame sequence being recorded this frame.
    current_frame_sequence: u64,
    // The render frame sequence the latest read-back timings belong to.
    latest_timing_frame_sequence: Option<u64>,
}

impl GpuProfiler {
    /// Creates a profiler for `device` and `queue`.
    ///
    /// Each `max_*` argument is a per-frame cap. Recording past a cap is
    /// refused with a warning in the log instead of overwriting an earlier
    /// query of the same kind.
    ///
    /// A query set for a category that needs a device feature exists only
    /// when the device was created with that feature. An adapter that offers
    /// the feature is not enough, because the device has to request it (see
    /// [`GPU_PROFILING_FEATURES`]). On a device without the timestamp or
    /// pipeline statistics features, the matching readers always answer
    /// `None`. Occlusion queries need no feature in wgpu, so only the cap
    /// decides whether that set exists.
    pub fn new(
        device: &Device,
        queue: &Queue,
        max_timestamp_queries: u32, // Number of timestamp writes planned to record per frame (start/end of sections)
        max_pipeline_statistics_queries: u32, // Number of pipeline statistics queries per frame
        pipeline_statistics_types: PipelineStatisticsTypes, // Type of pipeline statistics to collect
        max_occlusion_queries: u32, // Number of occlusion queries per frame (one per geometry pass)
    ) -> Self {
        // Step 1: Check which profiling features the device was created with.
        // Passes write their own timestamps, which needs only the query feature.
        let features = device.features();
        let has_timestamp_queries = features.contains(Features::TIMESTAMP_QUERY);
        let can_align_gpu_clock = features.contains(Features::TIMESTAMP_QUERY_INSIDE_ENCODERS);
        let has_pipeline_statistics_queries =
            features.contains(Features::PIPELINE_STATISTICS_QUERY);

        // Step 2: Create one query set per category the device supports.
        let timestamp_query_set = if has_timestamp_queries && max_timestamp_queries > 0 {
            Some(device.create_query_set(&QuerySetDescriptor {
                label: Some("gpu_profiler.timestamp_query_set"),
                ty: QueryType::Timestamp,
                count: max_timestamp_queries,
            }))
        } else {
            None
        };

        let pipeline_statistics_query_set = if pipeline_statistics_query_set_wanted(
            has_pipeline_statistics_queries,
            pipeline_statistics_types,
            pipeline_statistics_requested(),
        ) {
            Some(device.create_query_set(&QuerySetDescriptor {
                label: Some("gpu_profiler.pipeline_statistics_query_set"),
                ty: QueryType::PipelineStatistics(pipeline_statistics_types),
                count: max_pipeline_statistics_queries,
            }))
        } else {
            None
        };

        // Occlusion queries are core in wgpu, so they need no feature. One
        // query per geometry pass counts the samples that survived its depth
        // and stencil tests, and only the cap can leave the set out.
        let occlusion_query_set = if max_occlusion_queries > 0 {
            Some(device.create_query_set(&QuerySetDescriptor {
                label: Some("gpu_profiler.occlusion_query_set"),
                ty: QueryType::Occlusion,
                count: max_occlusion_queries,
            }))
        } else {
            None
        };

        // Step 3: Size one result entry for each category.
        let timestamp_query_result_bytes = std::mem::size_of::<u64>() as u64;
        let pipeline_statistics_field_count = pipeline_statistics_types.bits().count_ones() as u64;
        let pipeline_statistics_query_result_bytes = if pipeline_statistics_field_count == 0 {
            0
        } else {
            pipeline_statistics_field_count * std::mem::size_of::<u64>() as u64
        };

        // Step 4: Start every ring slot empty and read the timestamp period.
        let timestamp_resolve_slots = (0..FRAMES_IN_FLIGHT).map(|_| None).collect();
        let pipeline_statistics_resolve_slots = (0..FRAMES_IN_FLIGHT).map(|_| None).collect();
        let occlusion_resolve_slots = (0..FRAMES_IN_FLIGHT).map(|_| None).collect();

        let timestamp_period_nanoseconds = if has_timestamp_queries {
            queue.get_timestamp_period()
        } else {
            0.0
        };

        Self {
            timestamp_query_set,
            can_align_gpu_clock,
            timestamp_query_names: Vec::new(),
            pipeline_statistics_query_set,
            pipeline_statistics_types,
            pipeline_statistics_query_names: RefCell::new(Vec::new()),
            occlusion_query_set,

            max_timestamp_queries,
            max_pipeline_statistics_queries: max_pipeline_statistics_queries.max(1),
            max_occlusion_queries: max_occlusion_queries.max(1),

            timestamp_query_count: Cell::new(0),
            pipeline_statistics_query_count: Cell::new(0),
            occlusion_query_count: Cell::new(0),

            timestamp_resolve_slots,
            pipeline_statistics_resolve_slots,
            occlusion_resolve_slots,

            timestamp_query_result_bytes,
            pipeline_statistics_query_result_bytes,

            frame_slot_index: 0,
            timestamp_period_nanoseconds,

            gpu_timeline: None,
            gpu_timeline_api: None,
            gpu_timeline_generation: 0,
            frame_records: (0..FRAMES_IN_FLIGHT)
                .map(|_| FrameRecord::default())
                .collect(),
            skipping_frame: false,
            latest_section_timings: Vec::new(),
            latest_statistics: Vec::new(),
            latest_occlusion_samples: Vec::new(),
            current_frame_sequence: 0,
            latest_timing_frame_sequence: None,
        }
    }

    /// Sets the API that Tracy labels the GPU timeline with.
    ///
    /// The timeline is created later, when a profiler connects. Tracy drops
    /// every event until one connects, so a timeline created earlier would
    /// never be announced. Tracy would then receive scopes for a timeline it
    /// does not know. [`Self::sync_gpu_timeline_with_profiler_connection`]
    /// creates it.
    ///
    /// Does nothing when the device has no timestamp queries.
    pub fn set_gpu_timeline_api(&mut self, gpu_api: GpuApi) {
        if self.timestamp_query_set.is_some() {
            self.gpu_timeline_api = Some(gpu_api);
        }
    }

    /// Creates the GPU timeline when a profiler connects, and drops it when
    /// the profiler disconnects, so every connection gets its own timeline.
    ///
    /// Tracy aligns GPU time with CPU time using one timestamp taken when the
    /// timeline is created. Creating it therefore records one timestamp,
    /// submits it and waits for it, which stalls once per connection.
    fn sync_gpu_timeline_with_profiler_connection(&mut self, device: &Device, queue: &Queue) {
        // Step 1: Drop the timeline once no profiler is connected any more.
        let is_profiler_connected = pill_core::profiling::profiler_connected();
        if !is_profiler_connected && self.gpu_timeline.is_some() {
            self.forget_pending_spans();
            self.gpu_timeline = None;
        }
        // Step 2: Create a timeline when a profiler connects and none exists.
        let (true, true, None, Some(gpu_api), Some(timestamp_query_set)) = (
            is_profiler_connected,
            self.can_align_gpu_clock,
            &self.gpu_timeline,
            self.gpu_timeline_api,
            &self.timestamp_query_set,
        ) else {
            return;
        };
        let Some(now_ticks) = read_current_timestamp(device, queue, timestamp_query_set) else {
            warn!(target: telemetry_target::RENDERING, "GPU profiler: could not read a starting timestamp, so Tracy shows no GPU timeline");
            self.gpu_timeline_api = None;
            return;
        };
        // Scopes still waiting belong to the previous connection.
        self.forget_pending_spans();
        self.gpu_timeline = GpuTimeline::new(
            "GPU",
            gpu_api,
            now_ticks as i64,
            self.timestamp_period_nanoseconds,
        );
        self.gpu_timeline_generation += 1;
    }

    /// Drops every scope that is still waiting for its timestamps, without
    /// telling Tracy. These scopes belong to a timeline the profiler no longer
    /// knows, so their end cannot be sent anywhere.
    fn forget_pending_spans(&mut self) {
        for record in &mut self.frame_records {
            for span in record.spans.drain(..).flatten() {
                span.discard();
            }
        }
    }

    /// Starts a frame: collects the results of earlier frames that are ready,
    /// then resets this frame's query counters.
    ///
    /// When this frame's ring slot is still waiting for its readback, the GPU
    /// is further behind than the ring is deep. The frame then records no
    /// queries, rather than overwrite results nobody has read yet.
    pub fn begin_frame(&mut self, device: &Device, queue: &Queue, frame_sequence: u64) {
        self.current_frame_sequence = frame_sequence;
        // Step 1: Run the map callbacks for whatever the GPU finished, without
        // waiting, and collect the results that are ready.
        let _ = device.poll(PollType::Poll);
        self.collect_finished_frames();
        // Step 2: Create or drop the Tracy timeline to match the connection.
        self.sync_gpu_timeline_with_profiler_connection(device, queue);
        // Step 3: Reset this frame's counters, and skip the frame when its ring
        // slot is still waiting.
        self.skipping_frame = self.frame_records[self.frame_slot_index].is_waiting_for_readback();
        self.timestamp_query_count.set(0);
        self.pipeline_statistics_query_count.set(0);
        self.occlusion_query_count.set(0);
        self.timestamp_query_names.clear();
        self.pipeline_statistics_query_names.borrow_mut().clear();
    }

    /// Ends the frame once it was submitted, and moves the ring on.
    ///
    /// When the frame recorded queries, this starts their readbacks without
    /// waiting for them. A later [`Self::begin_frame`] collects the results
    /// once the GPU is done. The ring then advances, so the next frame
    /// resolves into another slot.
    pub fn end_frame(&mut self) {
        // Step 1: Start a readback for each category the frame recorded.
        if !self.skipping_frame {
            let frame_slot_index = self.frame_slot_index;
            let timestamp_query_count = self.timestamp_query_count.get();
            let pipeline_statistics_query_count = self.pipeline_statistics_query_count.get();
            let occlusion_query_count = self.occlusion_query_count.get();
            let timestamp_buffer = self.timestamp_resolve_slots[frame_slot_index]
                .as_ref()
                .map(|resolve_slot| &resolve_slot.readback_buffer);
            let statistics_buffer = self.pipeline_statistics_resolve_slots[frame_slot_index]
                .as_ref()
                .map(|resolve_slot| &resolve_slot.readback_buffer);
            let occlusion_buffer = self.occlusion_resolve_slots[frame_slot_index]
                .as_ref()
                .map(|resolve_slot| &resolve_slot.readback_buffer);
            let record = &mut self.frame_records[frame_slot_index];
            record.frame_sequence = self.current_frame_sequence;
            record.timestamp_query_names = self.timestamp_query_names.clone();
            record.timestamp_query_count = timestamp_query_count;
            record.pipeline_statistics_query_names =
                self.pipeline_statistics_query_names.borrow().clone();
            record.pipeline_statistics_query_count = pipeline_statistics_query_count;
            record.occlusion_query_count = occlusion_query_count;
            record.timestamp_map = timestamp_buffer
                .filter(|_| timestamp_query_count > 0)
                .map(MapState::start_buffer_mapping);
            record.statistics_map = statistics_buffer
                .filter(|_| pipeline_statistics_query_count > 0)
                .map(MapState::start_buffer_mapping);
            record.occlusion_map = occlusion_buffer
                .filter(|_| occlusion_query_count > 0)
                .map(MapState::start_buffer_mapping);
        }
        // Step 2: Move the ring on, so the next frame uses another slot.
        self.frame_slot_index = (self.frame_slot_index + 1) % FRAMES_IN_FLIGHT;
    }

    /// Collects every ring slot whose readbacks are done. It uploads the
    /// slot's timestamps to their scopes, plots its statistics, and keeps
    /// the timings, statistics and occlusion counts for [`Self::log_latest_measurements`].
    fn collect_finished_frames(&mut self) {
        for frame_slot_index in 0..FRAMES_IN_FLIGHT {
            if !self.frame_records[frame_slot_index].has_finished_readbacks() {
                continue;
            }
            // Step 1: Take the finished record, and drop the scopes that belong
            // to an older timeline.
            let mut record = std::mem::take(&mut self.frame_records[frame_slot_index]);
            if record.gpu_timeline_generation != self.gpu_timeline_generation
                || self.gpu_timeline.is_none()
            {
                for span in record.spans.drain(..).flatten() {
                    span.discard();
                }
            }

            // Step 2: Give the timestamps to their scopes and keep the section
            // times.
            if let (Some(map_state), Some(resolve_slot)) = (
                &record.timestamp_map,
                &self.timestamp_resolve_slots[frame_slot_index],
            ) {
                let timestamp_ticks = match map_state.poll(&resolve_slot.readback_buffer, |bytes| {
                    read_first_u64_values(bytes, record.timestamp_query_count as usize)
                }) {
                    ReadbackOutcome::Done(timestamp_ticks) => timestamp_ticks,
                    ReadbackOutcome::Pending | ReadbackOutcome::Failed => Vec::new(),
                };
                if timestamp_ticks.is_empty() && record.timestamp_query_count > 0 {
                    warn_unreadable_readback("timestamps");
                }
                let mut section_timings = Vec::new();
                for (pair_index, pair) in timestamp_ticks.as_chunks::<2>().0.iter().enumerate() {
                    if let Some(Some(span)) = record.spans.get(pair_index) {
                        span.upload(pair[0] as i64, pair[1] as i64);
                    }
                    let section_name = record
                        .timestamp_query_names
                        .get(pair_index * 2)
                        .cloned()
                        .unwrap_or_else(|| format!("Section {pair_index}"));
                    section_timings.push((
                        section_name,
                        self.timestamp_ticks_to_milliseconds(pair[1].saturating_sub(pair[0])),
                    ));
                }
                if !section_timings.is_empty() {
                    self.latest_section_timings = section_timings;
                    self.latest_timing_frame_sequence = Some(record.frame_sequence);
                    // Every resolved frame records the series, not only the
                    // report frames the log line covers, so a capture charts
                    // each pass over the whole run.
                    self.record_pass_series();
                }
            }

            // Step 3: Read the pipeline statistics, plot the frame's total and
            // keep the numbers of each query.
            if let (Some(map_state), Some(resolve_slot)) = (
                &record.statistics_map,
                &self.pipeline_statistics_resolve_slots[frame_slot_index],
            ) {
                let statistics_per_query =
                    self.pipeline_statistics_types.bits().count_ones() as usize;
                let statistic_values =
                    match map_state.poll(&resolve_slot.readback_buffer, |bytes| {
                        read_first_u64_values(
                            bytes,
                            record.pipeline_statistics_query_count as usize * statistics_per_query,
                        )
                    }) {
                        ReadbackOutcome::Done(statistic_values) => statistic_values,
                        ReadbackOutcome::Pending | ReadbackOutcome::Failed => Vec::new(),
                    };
                if statistic_values.is_empty() && record.pipeline_statistics_query_count > 0 {
                    warn_unreadable_readback("pipeline statistics");
                }
                let statistics: Vec<GpuStatistics> = statistic_values
                    .chunks_exact(statistics_per_query.max(1))
                    .map(|query_values| {
                        pipeline_statistics_from_query_values(
                            self.pipeline_statistics_types,
                            query_values,
                        )
                    })
                    .collect();
                if !statistics.is_empty() {
                    // Plot the whole frame as one sample: every geometry pass
                    // added up.
                    let mut frame_total = GpuStatistics::default();
                    for query_statistics in &statistics {
                        frame_total.vertex_invocations += query_statistics.vertex_invocations;
                        frame_total.clipper_invocations += query_statistics.clipper_invocations;
                        frame_total.clipper_primitives_out +=
                            query_statistics.clipper_primitives_out;
                        frame_total.fragment_invocations += query_statistics.fragment_invocations;
                    }
                    pill_core::profiling::plot_gpu_statistics(frame_total);
                    // One series per pass on the pipeline statistics channel,
                    // attached to the frame the queries measured.
                    let capture_frame = capture_frame_for_render_sequence(record.frame_sequence);
                    for (query_index, query_statistics) in statistics.iter().enumerate() {
                        let pass_name = record
                            .pipeline_statistics_query_names
                            .get(query_index)
                            .cloned()
                            .unwrap_or_else(|| format!("query {query_index}"));
                        PIPELINE_VERTEX_INVOCATIONS.record_for_frame(
                            capture_frame,
                            &pass_name,
                            query_statistics.vertex_invocations as f64,
                        );
                        PIPELINE_CLIPPER_INVOCATIONS.record_for_frame(
                            capture_frame,
                            &pass_name,
                            query_statistics.clipper_invocations as f64,
                        );
                        PIPELINE_CLIPPER_PRIMITIVES_OUT.record_for_frame(
                            capture_frame,
                            &pass_name,
                            query_statistics.clipper_primitives_out as f64,
                        );
                        PIPELINE_FRAGMENT_INVOCATIONS.record_for_frame(
                            capture_frame,
                            &pass_name,
                            query_statistics.fragment_invocations as f64,
                        );
                    }
                    self.latest_statistics = statistics;
                }
            }

            // Step 4: Keep the occlusion sample counts.
            if let (Some(map_state), Some(resolve_slot)) = (
                &record.occlusion_map,
                &self.occlusion_resolve_slots[frame_slot_index],
            ) {
                let samples = match map_state.poll(&resolve_slot.readback_buffer, |bytes| {
                    read_first_u64_values(bytes, record.occlusion_query_count as usize)
                }) {
                    ReadbackOutcome::Done(samples) => samples,
                    ReadbackOutcome::Pending | ReadbackOutcome::Failed => Vec::new(),
                };
                if samples.is_empty() && record.occlusion_query_count > 0 {
                    warn_unreadable_readback("occlusion samples");
                }
                if !samples.is_empty() {
                    self.latest_occlusion_samples = samples;
                }
            }
            // The record drops at the end of this loop body, which hands the
            // spans it still holds to Tracy.
        }
    }

    /// Records the latest timings as per-frame series: one sample per pass
    /// under [`GPU_PASS`], and the frame's total under [`GPU_TOTAL`].
    ///
    /// The measured render frame is the renderer's one-based frame sequence
    /// minus one, matching the capture's zero-based frame number. The readback
    /// answers a few frames later, so the capture carries these as late values
    /// for that measured frame.
    fn record_pass_series(&self) {
        let capture_frame = self
            .latest_timing_frame_sequence
            .map(capture_frame_for_render_sequence);
        let mut total_milliseconds = 0.0_f64;
        for (label, milliseconds) in &self.latest_section_timings {
            let milliseconds = f64::from(*milliseconds);
            total_milliseconds += milliseconds;
            match capture_frame {
                Some(frame) => GPU_PASS.record_for_frame(frame, label, milliseconds),
                None => GPU_PASS.record(label, milliseconds),
            }
        }
        if !self.latest_section_timings.is_empty() {
            match capture_frame {
                Some(frame) => GPU_TOTAL.record_for_frame(frame, total_milliseconds),
                None => GPU_TOTAL.record(total_milliseconds),
            }
        }
    }

    /// Logs the latest timings, occlusion samples and pipeline statistics that
    /// were read back, without waiting for the GPU.
    ///
    /// `viewport_pixels` is the drawable area of the frame in pixels. The
    /// occlusion block reports its total visible samples as a share of it.
    /// Pass `0` to report raw counts without a percentage.
    pub fn log_latest_measurements(&self, viewport_pixels: u64) {
        // Step 1: Log how long each timed section took.
        if !self.latest_section_timings.is_empty() {
            let timestamp_lines = self
                .latest_section_timings
                .iter()
                .map(|(label, milliseconds)| format!("{label:<24}: {milliseconds:6.3} ms"));
            info!(target: telemetry_target::RENDERING, "{}", log_block("GPU timestamps", timestamp_lines));
        }
        // Step 2: Log the occlusion samples of each pass, and their total as a
        // share of the viewport.
        if !self.latest_occlusion_samples.is_empty() {
            let total_visible_samples: u64 = self.latest_occlusion_samples.iter().sum();
            let coverage_text = if viewport_pixels > 0 {
                format!(
                    "{:.1}% of {viewport_pixels} px",
                    total_visible_samples as f64 * 100.0 / viewport_pixels as f64
                )
            } else {
                "viewport unknown".to_string()
            };
            let mut occlusion_lines: Vec<String> = self
                .latest_occlusion_samples
                .iter()
                .enumerate()
                .map(|(pass_index, samples)| {
                    format!("{:<24}: {samples} samples", format!("pass {pass_index}"))
                })
                .collect();
            occlusion_lines.push(format!(
                "{:<24}: {total_visible_samples} samples ({coverage_text})",
                "visible"
            ));
            info!(target: telemetry_target::RENDERING, "{}", log_block("GPU occlusion", occlusion_lines));
        }
        // Step 3: Log what the pipeline stages did in each query.
        if !self.latest_statistics.is_empty() {
            let statistics_lines = self.latest_statistics.iter().enumerate().flat_map(
                |(query_index, query_statistics)| {
                    [
                        format!("query {query_index}:"),
                        format!(
                            "  {:>24}: {}",
                            "VS invocations", query_statistics.vertex_invocations
                        ),
                        format!(
                            "  {:>24}: {}",
                            "Clipper invocations", query_statistics.clipper_invocations
                        ),
                        format!(
                            "  {:>24}: {}",
                            "Clipper primitives out", query_statistics.clipper_primitives_out
                        ),
                        format!(
                            "  {:>24}: {}",
                            "FS invocations", query_statistics.fragment_invocations
                        ),
                    ]
                },
            );
            info!(target: telemetry_target::RENDERING, "{}", log_block("GPU pipeline statistics", statistics_lines));
        }
    }

    /// The most recently read-back GPU section timings, asynchronously
    /// collected from earlier frames.
    pub fn latest_section_timings(&self) -> &[(String, f32)] {
        &self.latest_section_timings
    }

    /// The most recently read-back pipeline statistics.
    pub fn latest_statistics(&self) -> &[GpuStatistics] {
        &self.latest_statistics
    }

    /// The render frame sequence the latest read-back timings belong to.
    pub fn latest_timing_frame_sequence(&self) -> Option<u64> {
        self.latest_timing_frame_sequence
    }

    // --- Timestamps ---

    /// Returns the timestamp query set, or `None` when the device was created
    /// without the timestamp feature or the cap was zero.
    pub fn timestamp_query_set(&self) -> Option<&QuerySet> {
        self.timestamp_query_set.as_ref()
    }

    /// Reserves the timestamp pair for one pass called `region_name`, which
    /// the pass writes at its start and end through
    /// [`Self::pass_timestamp_writes`]. The pair's ticks are the pass's GPU
    /// time.
    ///
    /// The pass must be opened right after, or the pair is resolved unwritten.
    /// `None` when the frame is skipped, the device has no timestamps, or the
    /// cap is full.
    pub fn reserve_pass_timestamps(&mut self, region_name: &str) -> Option<PassTimestamps> {
        if self.skipping_frame || self.timestamp_query_set.is_none() {
            return None;
        }
        let first_index = self.timestamp_query_count.get();
        if first_index + 2 > self.max_timestamp_queries {
            warn!(target: telemetry_target::RENDERING, "GPU profiler: timestamp queries are full for this frame");
            return None;
        }
        self.timestamp_query_count.set(first_index + 2);
        // Keep the names at the same indices as the timestamps.
        self.timestamp_query_names.push(region_name.to_string());
        self.timestamp_query_names.push(region_name.to_string());

        // The pair's Tracy zone opens and closes here on this thread; its GPU
        // times are uploaded once the pair is read back.
        let record = &mut self.frame_records[self.frame_slot_index];
        record.gpu_timeline_generation = self.gpu_timeline_generation;
        let mut span = self
            .gpu_timeline
            .as_ref()
            .and_then(|timeline| timeline.begin_span(region_name, file!(), line!()));
        if let Some(span) = &mut span {
            span.end();
        }
        record.spans.push(span);

        Some(PassTimestamps { first_index })
    }

    /// The `timestamp_writes` of the pass that `timestamps` was reserved for.
    pub fn pass_timestamp_writes(
        &self,
        timestamps: PassTimestamps,
    ) -> Option<RenderPassTimestampWrites<'_>> {
        self.timestamp_query_set
            .as_ref()
            .map(|query_set| RenderPassTimestampWrites {
                query_set,
                beginning_of_pass_write_index: Some(timestamps.first_index),
                end_of_pass_write_index: Some(timestamps.first_index + 1),
            })
    }

    /// Resolves the timestamps recorded this frame into the current ring slot.
    pub fn resolve_timestamp_queries(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
    ) {
        if let Some(query_set) = &self.timestamp_query_set {
            let recorded_query_count = self.timestamp_query_count.get();
            if recorded_query_count == 0 {
                return;
            }
            let byte_count = self.timestamp_query_result_bytes * recorded_query_count as u64;

            let frame_slot_index = self.frame_slot_index;
            let buffer_slot = &mut self.timestamp_resolve_slots[frame_slot_index];
            let resolve_slot = ensure_buffer_slot(
                device,
                buffer_slot,
                byte_count,
                "gpu_profiler.timestamp_queries.resolve",
            );

            encoder.resolve_query_set(
                query_set,
                0..recorded_query_count,
                &resolve_slot.resolve_buffer,
                0,
            );

            // Resolved results cannot be mapped, so they are copied into the
            // readback buffer.

            encoder.copy_buffer_to_buffer(
                &resolve_slot.resolve_buffer,
                0,
                &resolve_slot.readback_buffer,
                0,
                byte_count,
            );
        }
    }

    /// Converts a delta of timestamp ticks to milliseconds.
    pub fn timestamp_ticks_to_milliseconds(&self, delta_ticks: u64) -> f32 {
        (delta_ticks as f32 * self.timestamp_period_nanoseconds) / 1_000_000.0
    }

    // --- Pipeline statistics ---

    /// Returns the pipeline statistics query set together with the statistics
    /// types it was created for, for a caller that begins and ends the queries
    /// itself.
    pub fn pipeline_statistics_query_set(&self) -> Option<(&QuerySet, PipelineStatisticsTypes)> {
        self.pipeline_statistics_query_set
            .as_ref()
            .map(|query_set| (query_set, self.pipeline_statistics_types))
    }

    /// Begins a pipeline statistics query in `render_pass` for the pass named
    /// `pass_label` and returns its index.
    ///
    /// The name becomes the `pass` label of the recorded metrics; a query
    /// begun without a name is reported as `query <index>`.
    pub fn begin_pipeline_statistics_query(
        &self,
        render_pass: &mut wgpu::RenderPass<'_>,
        pass_label: &str,
    ) -> Option<u32> {
        if self.skipping_frame {
            return None;
        }
        if let Some(query_set) = &self.pipeline_statistics_query_set {
            // Refuse the query once this frame's cap is reached.
            if self.pipeline_statistics_query_count.get() >= self.max_pipeline_statistics_queries {
                warn!(target: telemetry_target::RENDERING, "GPU profiler: pipeline statistics queries are full for this frame");
                return None;
            }

            let query_index = self.pipeline_statistics_query_count.get();
            self.pipeline_statistics_query_count.set(query_index + 1);
            self.pipeline_statistics_query_names
                .borrow_mut()
                .push(pass_label.to_string());
            render_pass.begin_pipeline_statistics_query(query_set, query_index);
            Some(query_index)
        } else {
            None
        }
    }

    /// Ends the pipeline statistics query most recently begun in
    /// `render_pass`.
    ///
    /// Pairs with [`Self::begin_pipeline_statistics_query`]. The counters can
    /// be read once the frame's queries are resolved.
    pub fn end_pipeline_statistics_query(&self, render_pass: &mut wgpu::RenderPass<'_>) {
        render_pass.end_pipeline_statistics_query();
    }

    /// Resolves this frame's pipeline statistics queries into the current ring
    /// slot.
    ///
    /// Does nothing when the feature is unsupported or no query was begun this
    /// frame. In that case the slot keeps whatever the previous resolve put
    /// there.
    pub fn resolve_pipeline_statistics_queries(
        &mut self,
        device: &Device,
        encoder: &mut CommandEncoder,
    ) {
        if let Some(query_set) = &self.pipeline_statistics_query_set {
            let recorded_query_count = self.pipeline_statistics_query_count.get();
            if recorded_query_count == 0 {
                return;
            }
            let byte_count =
                self.pipeline_statistics_query_result_bytes * recorded_query_count as u64;

            let frame_slot_index = self.frame_slot_index;
            let buffer_slot = &mut self.pipeline_statistics_resolve_slots[frame_slot_index];
            let resolve_slot = ensure_buffer_slot(
                device,
                buffer_slot,
                byte_count,
                "gpu_profiler.pipeline_statistics_queries.resolve",
            );

            encoder.resolve_query_set(
                query_set,
                0..recorded_query_count,
                &resolve_slot.resolve_buffer,
                0,
            );

            // Resolved results cannot be mapped, so they are copied into the
            // readback buffer.

            encoder.copy_buffer_to_buffer(
                &resolve_slot.resolve_buffer,
                0,
                &resolve_slot.readback_buffer,
                0,
                byte_count,
            );
        }
    }

    // --- Occlusion ---

    /// Exposes the occlusion query set for a geometry pass's
    /// `RenderPassDescriptor.occlusion_query_set`.
    ///
    /// `None` when the cap was zero. A pass begins its queries through
    /// [`Self::begin_occlusion_query`], which also refuses during a skipped
    /// frame.
    pub fn occlusion_query_set(&self) -> Option<&QuerySet> {
        self.occlusion_query_set.as_ref()
    }

    /// Begins the next occlusion query in `render_pass` and returns its index.
    ///
    /// One query per geometry pass counts the samples that passed the depth
    /// and stencil tests while it was open, so the pass's visible coverage is
    /// read back as one number.
    pub fn begin_occlusion_query(&self, render_pass: &mut wgpu::RenderPass<'_>) -> Option<u32> {
        if self.skipping_frame || self.occlusion_query_set.is_none() {
            return None;
        }
        if self.occlusion_query_count.get() >= self.max_occlusion_queries {
            warn!(target: telemetry_target::RENDERING, "GPU profiler: occlusion queries are full for this frame");
            return None;
        }
        let query_index = self.occlusion_query_count.get();
        self.occlusion_query_count.set(query_index + 1);
        render_pass.begin_occlusion_query(query_index);
        Some(query_index)
    }

    /// Ends the occlusion query most recently begun in `render_pass`.
    ///
    /// Pairs with [`Self::begin_occlusion_query`]. The sample counts can be
    /// read once the frame's queries are resolved.
    pub fn end_occlusion_query(&self, render_pass: &mut wgpu::RenderPass<'_>) {
        render_pass.end_occlusion_query();
    }

    /// Resolves this frame's occlusion queries into the current ring slot.
    ///
    /// Does nothing when no query set exists or no query was begun this frame,
    /// like [`Self::resolve_pipeline_statistics_queries`].
    pub fn resolve_occlusion_queries(&mut self, device: &Device, encoder: &mut CommandEncoder) {
        if let Some(query_set) = &self.occlusion_query_set {
            let recorded_query_count = self.occlusion_query_count.get();
            if recorded_query_count == 0 {
                return;
            }
            // One u64 per occlusion query.
            let byte_count = std::mem::size_of::<u64>() as u64 * recorded_query_count as u64;

            let frame_slot_index = self.frame_slot_index;
            let buffer_slot = &mut self.occlusion_resolve_slots[frame_slot_index];
            let resolve_slot = ensure_buffer_slot(
                device,
                buffer_slot,
                byte_count,
                "gpu_profiler.occlusion_queries.resolve",
            );

            encoder.resolve_query_set(
                query_set,
                0..recorded_query_count,
                &resolve_slot.resolve_buffer,
                0,
            );

            // Resolved results cannot be mapped, so they are copied into the
            // readback buffer.

            encoder.copy_buffer_to_buffer(
                &resolve_slot.resolve_buffer,
                0,
                &resolve_slot.readback_buffer,
                0,
                byte_count,
            );
        }
    }
}

// =============================================================================
// Frame Record
// =============================================================================

/// What one ring slot's frame recorded. It is kept until its results are
/// collected, which never blocks the frame.
#[derive(Default)]
struct FrameRecord {
    /// The render frame sequence this record belongs to.
    frame_sequence: u64,
    /// The scope for each timestamp pair, or `None` when there was no
    /// timeline, or Tracy had no room for the scope, when the pair began.
    spans: Vec<Option<GpuTimelineSpan>>,
    /// The timeline generation the scopes began on.
    gpu_timeline_generation: u64,
    timestamp_query_names: Vec<String>,
    timestamp_query_count: u32,
    pipeline_statistics_query_names: Vec<String>,
    pipeline_statistics_query_count: u32,
    occlusion_query_count: u32,
    /// The timestamp, statistics and occlusion readbacks in flight.
    timestamp_map: Option<MapState>,
    statistics_map: Option<MapState>,
    occlusion_map: Option<MapState>,
}

impl FrameRecord {
    /// Whether at least one readback was asked for, and all of them finished.
    fn has_finished_readbacks(&self) -> bool {
        let is_map_finished =
            |map_state: &Option<MapState>| map_state.as_ref().is_none_or(MapState::finished);
        self.is_waiting_for_readback()
            && is_map_finished(&self.timestamp_map)
            && is_map_finished(&self.statistics_map)
            && is_map_finished(&self.occlusion_map)
    }

    /// Whether this slot still waits for a readback.
    fn is_waiting_for_readback(&self) -> bool {
        self.timestamp_map.is_some()
            || self.statistics_map.is_some()
            || self.occlusion_map.is_some()
    }
}

// =============================================================================
// Resolve Slot
// =============================================================================

/// One ring slot's buffers. Queries resolve into `resolve_buffer`, which is then
/// copied into `readback_buffer` for the CPU to map. wgpu only allows a mappable
/// buffer as a copy destination, so a query cannot resolve into one directly.
struct ResolveSlot {
    resolve_buffer: Buffer,
    readback_buffer: Buffer,
}

// =============================================================================
// Free Functions
// =============================================================================

/// Whether the project's `engine.gpu_profiling` asks for GPU profiling. Off
/// by default: the queries cost GPU time on every frame that records them.
pub(crate) fn gpu_profiling_requested() -> bool {
    pill_core::profiling::gpu_profiling_requested()
        || pill_core::capture::explicitly_requests_channel(Channel::GPU_PASS_TIMES.as_str())
        || pipeline_statistics_requested()
}

/// Whether a capture sink explicitly named the pipeline statistics channel,
/// which is what switches its queries on.
pub(crate) fn pipeline_statistics_requested() -> bool {
    pill_core::capture::explicitly_requests_channel(Channel::GPU_PIPELINE_STATISTICS.as_str())
}

/// The first `value_count` 64-bit values of a mapped readback's bytes.
fn read_first_u64_values(bytes: &[u8], value_count: usize) -> Vec<u64> {
    let mapped_u64_values: &[u64] = bytemuck::cast_slice(bytes);
    mapped_u64_values[..value_count.min(mapped_u64_values.len())].to_vec()
}

/// Reports that one kind of measurement could not be read, so a profiling run
/// says why it has no numbers instead of printing nothing.
fn warn_unreadable_readback(measurement: &str) {
    warn!(
        target: telemetry_target::RENDERING,
        "GPU profiling: the {measurement} readback could not be read, so this frame reports none"
    );
}

/// Returns the slot's buffers, creating them when they cannot hold
/// `size_bytes` bytes.
///
/// A slot only grows. Once a frame with many queries has asked for a large
/// buffer, later smaller frames reuse that allocation instead of shrinking it.
#[inline]
fn ensure_buffer_slot<'a>(
    device: &wgpu::Device,
    buffer_slot: &'a mut Option<ResolveSlot>,
    size_bytes: u64,
    buffer_label: &str,
) -> &'a ResolveSlot {
    let needs_new_buffer = buffer_slot
        .as_ref()
        .map(|resolve_slot| resolve_slot.resolve_buffer.size() < size_bytes)
        .unwrap_or(true);
    if needs_new_buffer {
        let create_buffer = |usage: BufferUsages| {
            device.create_buffer(&BufferDescriptor {
                label: Some(buffer_label),
                size: size_bytes,
                usage,
                mapped_at_creation: false,
            })
        };
        *buffer_slot = Some(ResolveSlot {
            resolve_buffer: create_buffer(BufferUsages::QUERY_RESOLVE | BufferUsages::COPY_SRC),
            readback_buffer: create_buffer(BufferUsages::MAP_READ | BufferUsages::COPY_DST),
        });
    }
    buffer_slot.as_ref().unwrap()
}

/// Reads one query's pipeline statistics in the order wgpu writes them: one
/// value per statistic in `statistic_types`, lowest flag first.
fn pipeline_statistics_from_query_values(
    statistic_types: PipelineStatisticsTypes,
    query_values: &[u64],
) -> GpuStatistics {
    let mut statistics = GpuStatistics::default();
    let mut remaining_values = query_values.iter().copied();
    for statistic_type in statistic_types.iter() {
        let statistic_value = remaining_values.next().unwrap_or(0);
        if statistic_type == PipelineStatisticsTypes::VERTEX_SHADER_INVOCATIONS {
            statistics.vertex_invocations = statistic_value;
        } else if statistic_type == PipelineStatisticsTypes::CLIPPER_INVOCATIONS {
            statistics.clipper_invocations = statistic_value;
        } else if statistic_type == PipelineStatisticsTypes::CLIPPER_PRIMITIVES_OUT {
            statistics.clipper_primitives_out = statistic_value;
        } else if statistic_type == PipelineStatisticsTypes::FRAGMENT_SHADER_INVOCATIONS {
            statistics.fragment_invocations = statistic_value;
        }
    }
    statistics
}

/// Reads the GPU's clock now, in timestamp ticks.
///
/// This writes one timestamp, submits it and waits for its readback, so the
/// caller stalls. Returns `None` when the device poll or the readback fails.
fn read_current_timestamp(
    device: &Device,
    queue: &Queue,
    timestamp_query_set: &QuerySet,
) -> Option<u64> {
    let readback_bytes = std::mem::size_of::<u64>() as u64;
    let create_buffer = |usage: BufferUsages| {
        device.create_buffer(&BufferDescriptor {
            label: Some("gpu_profiler.calibration"),
            size: readback_bytes,
            usage,
            mapped_at_creation: false,
        })
    };
    let resolve_buffer = create_buffer(BufferUsages::QUERY_RESOLVE | BufferUsages::COPY_SRC);
    let readback_buffer = create_buffer(BufferUsages::MAP_READ | BufferUsages::COPY_DST);

    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("gpu_profiler.calibration"),
    });
    encoder.write_timestamp(timestamp_query_set, 0);
    encoder.resolve_query_set(timestamp_query_set, 0..1, &resolve_buffer, 0);
    encoder.copy_buffer_to_buffer(&resolve_buffer, 0, &readback_buffer, 0, readback_bytes);
    queue.submit(std::iter::once(encoder.finish()));

    let map_state = MapState::start_buffer_mapping(&readback_buffer);
    device
        .poll(PollType::Wait {
            submission_index: None,
            timeout: None,
        })
        .ok()?;
    match map_state.poll(&readback_buffer, |bytes| read_first_u64_values(bytes, 1)) {
        ReadbackOutcome::Done(readback_values) => readback_values.first().copied(),
        ReadbackOutcome::Pending | ReadbackOutcome::Failed => None,
    }
}

/// Maps the renderer's one-based frame sequence to the capture's zero-based
/// frame number, so GPU timing read back later lands on the frame it measured.
fn capture_frame_for_render_sequence(sequence: u64) -> u64 {
    sequence.saturating_sub(1)
}

/// Whether the device can answer pipeline statistics queries, the caller
/// asked for any, and a capture sink explicitly named the channel that wants
/// them.
fn pipeline_statistics_query_set_wanted(
    has_feature: bool,
    statistics_types: PipelineStatisticsTypes,
    requested: bool,
) -> bool {
    has_feature && !statistics_types.is_empty() && requested
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::readback::MapOutcome;

    #[test]
    fn pipeline_statistics_queries_need_the_named_channel() {
        let types = PipelineStatisticsTypes::VERTEX_SHADER_INVOCATIONS;
        assert!(pipeline_statistics_query_set_wanted(true, types, true));
        assert!(
            !pipeline_statistics_query_set_wanted(true, types, false),
            "a device with the feature still creates no query set unless the channel is named"
        );
        assert!(!pipeline_statistics_query_set_wanted(false, types, true));
        assert!(!pipeline_statistics_query_set_wanted(
            true,
            PipelineStatisticsTypes::empty(),
            true
        ));
    }

    #[test]
    fn statistics_are_read_in_flag_order() {
        let statistic_types = PipelineStatisticsTypes::VERTEX_SHADER_INVOCATIONS
            | PipelineStatisticsTypes::CLIPPER_PRIMITIVES_OUT
            | PipelineStatisticsTypes::FRAGMENT_SHADER_INVOCATIONS;

        let statistics = pipeline_statistics_from_query_values(statistic_types, &[10, 20, 30]);

        assert_eq!(statistics.vertex_invocations, 10);
        assert_eq!(statistics.clipper_invocations, 0);
        assert_eq!(statistics.clipper_primitives_out, 20);
        assert_eq!(statistics.fragment_invocations, 30);
    }

    #[test]
    fn a_slot_is_ready_only_once_every_readback_it_asked_for_finished() {
        let mut record = FrameRecord {
            timestamp_map: Some(MapState::from_outcome(MapOutcome::Pending)),
            statistics_map: Some(MapState::from_outcome(MapOutcome::Mapped)),
            ..FrameRecord::default()
        };
        assert!(record.is_waiting_for_readback() && !record.has_finished_readbacks());

        record.timestamp_map = Some(MapState::from_outcome(MapOutcome::Failed));
        assert!(
            record.has_finished_readbacks(),
            "a failed map still finishes the slot"
        );

        record.timestamp_map = None;
        record.statistics_map = None;
        assert!(!record.is_waiting_for_readback() && !record.has_finished_readbacks());
    }

    #[test]
    fn a_render_sequence_maps_to_the_capture_frame_it_measured() {
        assert_eq!(capture_frame_for_render_sequence(1), 0);
        assert_eq!(capture_frame_for_render_sequence(4), 3);
        assert_eq!(capture_frame_for_render_sequence(0), 0);
    }
}
