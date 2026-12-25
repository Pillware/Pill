//! The console frame breakdown: where one report window's frame time went.
//!
//! # Responsibilities
//!
//! - Builds one report window's [`FrameBreakdown`] from the captured frames it
//!   holds: the engine's own frame time, the time each frame step took, the
//!   sections a frontend adds for work outside the engine frame, and each
//!   system's run count and total time.
//! - Formats a finished window as the body of one console block: one line per
//!   row, the time per frame in one unit, each row's share of the frame, and
//!   the part nothing named.
//!
//! # Design
//!
//! The engine records every number as a capture metric while the breakdown is
//! on: `ecs.frame_time_ms`, `engine.frame_step_ms`,
//! `engine.frame_section_ms`, `engine.frame_subsection_ms` and
//! `ecs.system_time_ms`. [`FrameBreakdownState`] is only the switch that
//! decides whether those clocks are read; the window itself lives in the
//! capture, which the frontend reads and passes to [`FrameBreakdown::from_capture`].
//! Formatting needs neither the engine nor a clock, so the block's text can be
//! checked against a fixed window, and a frontend adds its own sections
//! without knowing how the block is laid out.
//!
//! The rows are not all parts of one whole: the steps add up to the engine
//! frame, the systems run inside those steps, and the sections cover time the
//! frontend spent outside the engine frame. The `other` row is what the
//! caller's frame period leaves after the engine frame and the sections, so it
//! is the one row that closes the sum.

// Standard library
use std::collections::HashMap;

// Current crate
use crate::scheduler::RunPhase;

// =============================================================================
// FrameStep
// =============================================================================

/// The frame steps the breakdown times, in the order the frame runs them.
///
/// These are the engine's own steps. Each system's time is a row of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameStep {
    /// The systems that run before the first command flush.
    PreProject,
    /// The first flush: the commands the pre-project systems queued.
    FirstFlush,
    /// The project phase: the game's own systems.
    Project,
    /// The script lifecycle and update passes.
    Scripts,
    /// The second flush: the commands the project phase and the scripts
    /// queued.
    SecondFlush,
    /// The post-project systems, which run on the calling thread.
    PostProject,
}

impl FrameStep {
    /// Every step, in the order the frame runs them.
    ///
    /// The array is also the accumulator's layout: a step's index is its
    /// position here.
    pub const ALL: [Self; 6] = [
        Self::PreProject,
        Self::FirstFlush,
        Self::Project,
        Self::Scripts,
        Self::SecondFlush,
        Self::PostProject,
    ];

    /// The step's name in the console block.
    pub const fn label(self) -> &'static str {
        match self {
            Self::PreProject => "pre-project phase",
            Self::FirstFlush => "first command flush",
            Self::Project => "project phase",
            Self::Scripts => "scripts",
            Self::SecondFlush => "second command flush",
            Self::PostProject => "post-project phase",
        }
    }

    /// The step's name as the value of the `engine.frame_step_ms` label.
    pub const fn metric_label(self) -> &'static str {
        match self {
            Self::PreProject => "pre_project",
            Self::FirstFlush => "first_flush",
            Self::Project => "project",
            Self::Scripts => "scripts",
            Self::SecondFlush => "second_flush",
            Self::PostProject => "post_project",
        }
    }

    /// The step a metric label names, or `None` for an unknown label.
    pub fn from_metric_label(label: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|step| step.metric_label() == label)
    }

    /// The step's position in [`FrameStep::ALL`].
    pub const fn index(self) -> usize {
        match self {
            Self::PreProject => 0,
            Self::FirstFlush => 1,
            Self::Project => 2,
            Self::Scripts => 3,
            Self::SecondFlush => 4,
            Self::PostProject => 5,
        }
    }

    /// The phase whose systems the step runs, or `None` for a step that runs
    /// no systems.
    pub const fn phase(self) -> Option<RunPhase> {
        match self {
            Self::PreProject => Some(RunPhase::PreProject),
            Self::Project => Some(RunPhase::Project),
            Self::PostProject => Some(RunPhase::PostProject),
            Self::FirstFlush | Self::Scripts | Self::SecondFlush => None,
        }
    }
}

// =============================================================================
// Rows
// =============================================================================

/// One frame step's time in a finished window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameStepTiming {
    /// Which step this row describes.
    pub step: FrameStep,
    /// The step's total time over the window, in nanoseconds.
    pub total_nanos: u64,
    /// Whether the step's systems ran in parallel batches with more than one
    /// member, which lets their rows add up to more than the step took.
    pub batches_overlap: bool,
}

/// One section a frontend added for work outside the engine frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameSectionTiming {
    /// The section's name, as the frontend gave it.
    pub name: String,
    /// The section's total time over the window, in nanoseconds.
    pub total_nanos: u64,
    /// The section this one is a part of, for a frontend that splits a section
    /// it reported: a display's draw can name the clear, the scene, the UI and
    /// the debug lines inside it.
    ///
    /// A part is not counted again in the block's named work, because its
    /// parent already holds it. So a block whose rows came from split sections
    /// still adds up to the frame. Only one level of parts is supported. A part
    /// whose parent was never recorded is shown as a row of its own.
    pub parent: Option<String>,
}

/// One registered system's time in a finished window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SystemTiming {
    /// The name the system was registered under.
    pub name: String,
    /// What registered the system, spelled the way
    /// [`SystemOwner`](crate::SystemOwner) writes it.
    pub system_owner: String,
    /// The phase the system runs in.
    pub phase: RunPhase,
    /// How many times the system ran in the window.
    pub run_count: u32,
    /// The system's total time over the window, in nanoseconds.
    pub total_nanos: u64,
}

/// The engine's registration facts for one system, needed to name its row.
///
/// A capture sample carries only the system's name in its label, so the
/// engine passes these beside the frames when the breakdown is built.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameSystemRegistration {
    /// The name the system was registered under.
    pub name: String,
    /// What registered the system.
    pub system_owner: String,
    /// The phase the system runs in.
    pub phase: RunPhase,
}

// =============================================================================
// FrameBreakdown
// =============================================================================

/// One report window, ready to be formatted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameBreakdown {
    /// How many frames the window held.
    frame_count: u32,
    /// The engine's own frame time summed over the window, in nanoseconds.
    engine_total_nanos: u64,
    /// One row per frame step, in frame order.
    steps: [FrameStepTiming; 6],
    /// The frontend's sections, in the order they were recorded.
    sections: Vec<FrameSectionTiming>,
    /// One row per system that ran in the window.
    systems: Vec<SystemTiming>,
    /// How many systems were registered when the window was taken.
    registered_system_count: usize,
}

impl FrameBreakdown {
    /// How many frames the window held.
    pub fn frame_count(&self) -> u32 {
        self.frame_count
    }

    /// Whether the window holds no frame, so there is nothing to report.
    pub fn is_empty(&self) -> bool {
        self.frame_count == 0
    }

    /// The engine's own frame time summed over the window, in nanoseconds.
    pub fn engine_total_nanos(&self) -> u64 {
        self.engine_total_nanos
    }

    /// One row per frame step, in frame order.
    pub fn steps(&self) -> &[FrameStepTiming; 6] {
        &self.steps
    }

    /// The frontend sections recorded in the window.
    pub fn sections(&self) -> &[FrameSectionTiming] {
        &self.sections
    }

    /// One row per system that ran in the window, in registration order.
    pub fn systems(&self) -> &[SystemTiming] {
        &self.systems
    }

    /// How many registered systems did not run in the window.
    ///
    /// A system that never ran has no row; this count is what a reader needs
    /// to know it was skipped, not forgotten.
    pub fn idle_system_count(&self) -> usize {
        self.registered_system_count
            .saturating_sub(self.systems.len())
    }

    /// Builds a window's breakdown from the captured frames it holds.
    ///
    /// Every number comes from the capture: `ecs.frame_time_ms` sums the
    /// engine's own frame time, `engine.frame_step_ms` the six step rows,
    /// `ecs.system_time_ms` the system rows, and `engine.frame_section_ms` /
    /// `engine.frame_subsection_ms` the frontend sections and their parts.
    /// `systems` supplies the owner and phase of each registered system, in
    /// registration order; a captured name with no registration keeps an
    /// `unknown` owner and the project phase instead of being dropped.
    pub fn from_capture(
        frames: &[pill_core::capture::CapturedFrame],
        systems: &[FrameSystemRegistration],
    ) -> Self {
        let frame_count = u32::try_from(frames.len()).unwrap_or(u32::MAX);
        let mut engine_total_nanos: u64 = 0;
        let mut step_totals = [0u64; 6];
        let mut sections: Vec<FrameSectionTiming> = Vec::new();
        let mut system_totals: HashMap<String, (u32, u64)> = HashMap::new();
        let definitions: HashMap<u32, String> = pill_core::capture::metric_definitions()
            .into_iter()
            .map(|definition| (definition.id, definition.name))
            .collect();
        let to_nanos = |milliseconds: f64| -> u64 { (milliseconds.max(0.0) * 1_000_000.0) as u64 };
        for frame in frames {
            for value in &frame.values {
                let Some(name) = definitions.get(&value.metric_id) else {
                    continue;
                };
                match name.as_str() {
                    "ecs.frame_time_ms" => {
                        engine_total_nanos =
                            engine_total_nanos.saturating_add(to_nanos(value.value));
                    }
                    "engine.frame_step_ms" => {
                        let Some(label) = value.label.as_deref() else {
                            continue;
                        };
                        let Some(step) = FrameStep::from_metric_label(label) else {
                            continue;
                        };
                        let total = &mut step_totals[step.index()];
                        *total = total.saturating_add(to_nanos(value.value));
                    }
                    "ecs.system_time_ms" => {
                        let Some(label) = value.label.as_ref() else {
                            continue;
                        };
                        let entry = system_totals.entry(label.clone()).or_insert((0, 0));
                        entry.0 = entry.0.saturating_add(1);
                        entry.1 = entry.1.saturating_add(to_nanos(value.value));
                    }
                    "engine.frame_section_ms" => {
                        if let Some(label) = value.label.as_deref() {
                            add_section(&mut sections, None, label, to_nanos(value.value));
                        }
                    }
                    "engine.frame_subsection_ms" => {
                        if let Some(label) = value.label.as_deref() {
                            if let Some((parent, name)) = label.split_once("::") {
                                add_section(
                                    &mut sections,
                                    Some(parent),
                                    name,
                                    to_nanos(value.value),
                                );
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        let steps = FrameStep::ALL.map(|step| FrameStepTiming {
            step,
            total_nanos: step_totals[step.index()],
            batches_overlap: false,
        });
        let mut system_rows = Vec::with_capacity(system_totals.len());
        for registration in systems {
            if let Some((run_count, total_nanos)) = system_totals.remove(&registration.name) {
                system_rows.push(SystemTiming {
                    name: registration.name.clone(),
                    system_owner: registration.system_owner.clone(),
                    phase: registration.phase,
                    run_count,
                    total_nanos,
                });
            }
        }
        let mut unregistered: Vec<(String, (u32, u64))> = system_totals.into_iter().collect();
        unregistered.sort_by(|left, right| left.0.cmp(&right.0));
        for (name, (run_count, total_nanos)) in unregistered {
            system_rows.push(SystemTiming {
                name,
                system_owner: "unknown".to_string(),
                phase: RunPhase::Project,
                run_count,
                total_nanos,
            });
        }

        Self {
            frame_count,
            engine_total_nanos,
            steps,
            sections,
            systems: system_rows,
            registered_system_count: systems.len(),
        }
    }

    /// Marks the rows of the phase's systems as overlapping.
    ///
    /// A phase that dispatched batches with more than one member ran systems
    /// at the same time, so their times add up to more than the phase took.
    pub(crate) fn mark_phase_batches_overlapping(&mut self, phase: RunPhase) {
        for step_timing in &mut self.steps {
            if step_timing.step.phase() == Some(phase) {
                step_timing.batches_overlap = true;
            }
        }
    }

    /// The window as the body of one console block: one line per row.
    ///
    /// `frame_period_nanos` is the frame period the caller measured for the
    /// window - the time from one frame's start to the next - and every row's
    /// share is a share of it. A caller that knows no period of its own passes
    /// [`Self::engine_total_nanos`] divided by [`Self::frame_count`].
    ///
    /// The rows are ordered the way a reader explains a frame: the engine's
    /// frame with its steps under it, then the frontend's sections slowest
    /// first, then the time nothing named, then the systems slowest first.
    /// Every time is written in one unit for the whole block, chosen from the
    /// frame period. A loop that runs faster than a millisecond therefore
    /// still shows its rows as something other than zeros.
    pub fn lines(&self, frame_period_nanos: u64) -> Vec<String> {
        // Step 1: An empty window has nothing to describe.
        if self.frame_count == 0 {
            return Vec::new();
        }
        let frame_count = u64::from(self.frame_count);
        let per_frame_nanos = |window_total_nanos: u64| window_total_nanos / frame_count;

        // Step 2: Sort the two row groups, each slowest first. Ties keep the
        // order they were recorded in.
        //
        // A section whose parent is in the window is a part of it and is
        // printed under it. Everything else is a row of its own, including a
        // part whose parent was never recorded.
        let has_recorded_parent = |section: &FrameSectionTiming| {
            section
                .parent
                .as_deref()
                .is_some_and(|parent| self.sections.iter().any(|recorded| recorded.name == parent))
        };
        let mut top_level_section_rows: Vec<&FrameSectionTiming> = self
            .sections
            .iter()
            .filter(|section| !has_recorded_parent(section))
            .collect();
        top_level_section_rows.sort_by_key(|section| std::cmp::Reverse(section.total_nanos));
        let all_section_rows: Vec<&FrameSectionTiming> = self.sections.iter().collect();
        let mut system_rows: Vec<&SystemTiming> = self.systems.iter().collect();
        system_rows.sort_by_key(|system| std::cmp::Reverse(system.total_nanos));

        // Step 3: One layout for the whole block, so the columns line up and
        // every row is written in one unit.
        let layout = RowLayout::of(
            &self.steps,
            &all_section_rows,
            &system_rows,
            frame_period_nanos,
        );

        // Step 4: The engine's frame and its steps.
        let engine_nanos_per_frame = per_frame_nanos(self.engine_total_nanos);
        let mut lines = vec![layout.row(
            RowBranch::TopLevelMiddle,
            "engine frame",
            engine_nanos_per_frame,
        )];
        let last_step_index = FrameStep::ALL.len() - 1;
        for (step_index, step_timing) in self.steps.iter().enumerate() {
            let branch = if step_index == last_step_index {
                RowBranch::EngineStepLast
            } else {
                RowBranch::EngineStep
            };
            let mut line = layout.row(
                branch,
                step_timing.step.label(),
                per_frame_nanos(step_timing.total_nanos),
            );
            if step_timing.batches_overlap {
                line.push_str("  (parallel batches: these rows add up to more than the phase)");
            }
            lines.push(line);
        }

        // Step 5: The frontend's own sections, slowest first. Each one is
        // followed by the parts recorded inside it, then comes the time
        // nothing named. A part is not added to the named work, because its
        // parent holds it.
        let mut section_nanos_per_frame: u64 = 0;
        for section in &top_level_section_rows {
            let section_nanos = per_frame_nanos(section.total_nanos);
            section_nanos_per_frame += section_nanos;
            lines.push(layout.row(RowBranch::TopLevelMiddle, &section.name, section_nanos));
            let mut parts: Vec<&FrameSectionTiming> = self
                .sections
                .iter()
                .filter(|part| part.parent.as_deref() == Some(section.name.as_str()))
                .collect();
            parts.sort_by_key(|part| std::cmp::Reverse(part.total_nanos));
            let last_part_index = parts.len().saturating_sub(1);
            for (part_index, part) in parts.iter().enumerate() {
                let branch = if part_index == last_part_index {
                    RowBranch::SectionPartLast
                } else {
                    RowBranch::SectionPart
                };
                lines.push(layout.row(branch, &part.name, per_frame_nanos(part.total_nanos)));
            }
        }
        let named_nanos_per_frame = engine_nanos_per_frame + section_nanos_per_frame;
        let unaccounted_nanos_per_frame = frame_period_nanos.saturating_sub(named_nanos_per_frame);
        let systems_follow = !system_rows.is_empty();
        lines.push(layout.row(
            if systems_follow {
                RowBranch::TopLevelMiddle
            } else {
                RowBranch::TopLevelLast
            },
            "other",
            unaccounted_nanos_per_frame,
        ));

        // Step 6: The systems, slowest first, each with its owner, phase and
        // run count.
        if system_rows.is_empty() {
            let idle_system_count = self.idle_system_count();
            if idle_system_count > 0 {
                lines.push(format!(
                    "└─ systems: none of the {idle_system_count} registered systems ran"
                ));
            }
        } else {
            lines.push(format!(
                "└─ systems: {} ran, {} did not run, slowest first",
                system_rows.len(),
                self.idle_system_count()
            ));
            let last_system_index = system_rows.len() - 1;
            for (system_index, system) in system_rows.iter().enumerate() {
                let branch = if system_index == last_system_index {
                    RowBranch::SystemLast
                } else {
                    RowBranch::System
                };
                let mut line =
                    layout.system_row(branch, &system.name, per_frame_nanos(system.total_nanos));
                line.push_str(&format!(
                    "  {} runs  {}, {}",
                    system.run_count,
                    system.system_owner,
                    system.phase.label()
                ));
                lines.push(line);
            }
        }

        // Step 7: Say so when the named work cannot fit the frame. Otherwise a
        // share above 100% in one row and a zero `other` would read as a quiet
        // frame.
        if named_nanos_per_frame > frame_period_nanos {
            lines.push(format!(
                "   the named work adds up to {} per frame, more than the frame's {}",
                layout.written_time(named_nanos_per_frame),
                layout.written_time(frame_period_nanos)
            ));
        }

        lines
    }
}

// =============================================================================
// FrameBreakdownState
// =============================================================================

/// The engine's switch for timing the breakdown's own metrics.
///
/// Recording costs nothing while it is off: [`Self::step_started_at`] answers
/// `None`, so no clock is read for a step that is not measured. The window
/// itself is not kept here; the frame metrics travel through the capture.
#[derive(Debug, Default)]
pub struct FrameBreakdownState {
    /// Whether the breakdown's per-step and section metrics are being
    /// recorded.
    enabled: bool,
}

impl FrameBreakdownState {
    /// A breakdown that records nothing until [`Self::set_enabled`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the breakdown is recording.
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Turns recording on or off.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    /// The instant a step began, or `None` while nothing is recorded.
    pub fn step_started_at(&self) -> Option<pill_core::platform::Instant> {
        self.enabled.then(pill_core::platform::Instant::now)
    }
}

/// Adds one section's time to the window, merging with a row of the same
/// name and parent.
fn add_section(
    sections: &mut Vec<FrameSectionTiming>,
    parent: Option<&str>,
    name: &str,
    elapsed_nanos: u64,
) {
    if let Some(section) = sections
        .iter_mut()
        .find(|recorded| recorded.name == name && recorded.parent.as_deref() == parent)
    {
        section.total_nanos = section.total_nanos.saturating_add(elapsed_nanos);
        return;
    }
    sections.push(FrameSectionTiming {
        name: name.to_string(),
        total_nanos: elapsed_nanos,
        parent: parent.map(str::to_string),
    });
}

// =============================================================================
// Formatting
// =============================================================================

/// The spaces a system row's branch adds in front of the name column.
///
/// The group's rows sit one level deeper than the rows above them, so their
/// name column starts that many characters further right.
const SYSTEM_ROW_INDENT: usize = 3;

/// Where a row sits in the block's tree. The position decides the glyphs and
/// the indent the row opens with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowBranch {
    /// A top-level row with more rows under it.
    TopLevelMiddle,
    /// A top-level row that ends the block.
    TopLevelLast,
    /// A step row under the engine frame, with a sibling after it.
    EngineStep,
    /// The last step row under the engine frame.
    EngineStepLast,
    /// A part of a section row, with a sibling after it.
    SectionPart,
    /// The last part of a section row.
    SectionPartLast,
    /// A system row with a sibling after it.
    System,
    /// The last system row.
    SystemLast,
}

impl RowBranch {
    /// The glyphs and spaces a row of this kind opens with.
    const fn prefix(self) -> &'static str {
        match self {
            Self::TopLevelMiddle => "├─ ",
            Self::TopLevelLast => "└─ ",
            Self::EngineStep => "│  ├─ ",
            Self::EngineStepLast => "│  └─ ",
            Self::SectionPart => "│  ├─ ",
            Self::SectionPartLast => "│  └─ ",
            Self::System => "   ├─ ",
            Self::SystemLast => "   └─ ",
        }
    }
}

/// The unit a block writes its times in.
///
/// One unit covers a whole block, and it is chosen from the frame period. A
/// frame a person waits for is read in milliseconds. A loop that runs faster
/// than a millisecond would report every row as `0.0 ms`, which says nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TimeUnit {
    /// Milliseconds, with one decimal.
    Millis,
    /// Microseconds, with one decimal.
    Micros,
}

impl TimeUnit {
    /// The unit a window of this frame period is written in.
    const fn of_frame_period(frame_period_nanos: u64) -> Self {
        if frame_period_nanos < 1_000_000 {
            Self::Micros
        } else {
            Self::Millis
        }
    }

    /// The unit's symbol, as the block prints it.
    const fn symbol(self) -> &'static str {
        match self {
            Self::Millis => "ms",
            Self::Micros => "µs",
        }
    }

    /// `nanos` written in this unit.
    fn of_nanos(self, nanos: u64) -> f64 {
        match self {
            Self::Millis => nanos as f64 / 1_000_000.0,
            Self::Micros => nanos as f64 / 1_000.0,
        }
    }
}

/// The fixed parts of one window's block: the frame period, the unit and the
/// name width.
struct RowLayout {
    /// The period every row's share is a share of, in nanoseconds.
    frame_period_nanos: u64,
    /// The unit every row is written in.
    unit: TimeUnit,
    /// The width of the name column.
    name_width: usize,
}

impl RowLayout {
    /// Lays out one window's block.
    fn of(
        steps: &[FrameStepTiming; 6],
        section_rows: &[&FrameSectionTiming],
        system_rows: &[&SystemTiming],
        frame_period_nanos: u64,
    ) -> Self {
        let mut name_width = "engine frame".len().max("other".len());
        for step_timing in steps {
            name_width = name_width.max(step_timing.step.label().len());
        }
        for section in section_rows {
            name_width = name_width.max(section.name.chars().count());
        }
        for system in system_rows {
            name_width = name_width.max(system.name.chars().count());
        }
        Self {
            frame_period_nanos,
            unit: TimeUnit::of_frame_period(frame_period_nanos),
            name_width,
        }
    }

    /// One row: the branch, the name, the time per frame and the share.
    fn row(&self, branch: RowBranch, name: &str, nanos_per_frame: u64) -> String {
        self.row_with_name_width(branch, name, nanos_per_frame, self.name_width)
    }

    /// One system row, whose branch adds [`SYSTEM_ROW_INDENT`] before the
    /// name column.
    fn system_row(&self, branch: RowBranch, name: &str, nanos_per_frame: u64) -> String {
        self.row_with_name_width(
            branch,
            name,
            nanos_per_frame,
            self.name_width + SYSTEM_ROW_INDENT,
        )
    }

    /// `nanos` with the block's unit, for a sentence rather than a row.
    fn written_time(&self, nanos: u64) -> String {
        format!("{:.1} {}", self.unit.of_nanos(nanos), self.unit.symbol())
    }

    /// One row with the name column at a given width.
    fn row_with_name_width(
        &self,
        branch: RowBranch,
        name: &str,
        nanos_per_frame: u64,
        name_width: usize,
    ) -> String {
        format!(
            "{}{name:<name_width$} {:>7.1} {} {:>5.1}%",
            branch.prefix(),
            self.unit.of_nanos(nanos_per_frame),
            self.unit.symbol(),
            share_percent(nanos_per_frame, self.frame_period_nanos),
        )
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Whether the rows of a batched phase can add up to more than the phase took.
///
/// They can only add up past it when one batch holds more than one system and
/// more than one thread can run those systems at once. A single-core target
/// dispatches the same batch as one task after another. There the rows stay
/// inside the phase's time, and saying they overlap would be wrong.
pub fn phase_rows_overlap(batches: &[Vec<usize>], thread_count: usize) -> bool {
    thread_count > 1 && batches.iter().any(|batch| batch.len() > 1)
}

/// `part_nanos` as a percentage of `whole_nanos`, or `0.0` when the whole is
/// zero.
fn share_percent(part_nanos: u64, whole_nanos: u64) -> f64 {
    if whole_nanos == 0 {
        return 0.0;
    }
    part_nanos as f64 * 100.0 / whole_nanos as f64
}

#[cfg(test)]
mod frame_breakdown_tests;
