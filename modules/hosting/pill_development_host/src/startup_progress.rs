//! The start-up and quit progress a frontend can poll: one entry per module,
//! and which of them is being built, loaded or released.
//!
//! # Responsibilities
//!
//! - [`publish_plan`]: record the modules a start will work through. Each one
//!   is a section of the splash screen's progress bar.
//! - [`mark_building`], [`mark_loading`], [`mark_loaded`] and
//!   [`mark_unloading`]: move one module through those states.
//! - [`mark_batch_building`] and [`finish_batch_building`]: say that every
//!   module is being compiled in one cargo invocation, which names no single
//!   module as active.
//! - [`report_batch_crate_total`] and [`report_batch_crate_settled`]: the
//!   crates the startup batch is compiling, counted against a total the host
//!   precalculated.
//! - [`finish_unloading`]: end the release, so the last section empties too.
//! - [`snapshot`]: hand a frontend a plain copy it can draw from.
//! - [`with_tick`], [`tick`] and [`run_while_ticking`]: let a frontend draw
//!   frames while the start waits on a build or a load.
//!
//! # Design
//!
//! The host already knows this and logs it; this module keeps the same
//! knowledge in a form a window can poll. It is a process-global behind a
//! `Mutex` because the plan is recorded during `setup`, while the builds and
//! loads that report against it run in the build runner and the extension
//! slots.
//!
//! The snapshot holds owned `String`s and plain enums only - no module type, no
//! pointer into an image - so a frontend can read it across a DLL boundary and
//! keep it while an image is released. It holds only what the start has
//! reported so far, so a reader draws whatever it finds.

// Standard library
use std::cell::RefCell;
use std::sync::Mutex;

// External crates
use pill_core::debug;
use pill_core::telemetry::{log_block, telemetry_target};

// =============================================================================
// Constants
// =============================================================================

/// The progress of the current start or quit, shared by every thread that
/// reports to it.
static PROGRESS: Mutex<LiveProgress> = Mutex::new(LiveProgress::new());

// =============================================================================
// Types
// =============================================================================

/// How far one module has got in the start (or the quit) it belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupModuleState {
    /// Planned, and nothing has happened to it yet.
    Pending,
    /// Its sources are being compiled.
    Building,
    /// Its artifact is being loaded into the process.
    Loading,
    /// Loaded, so its section of the bar is filled.
    Loaded,
    /// Being released on quit.
    Unloading,
    /// Released on quit.
    Released,
}

/// What is being done to the module the progress is working on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupStep {
    /// The module is being built.
    Building,
    /// The artifact is being loaded.
    Loading,
}

/// One module a start will build, as `setup` announces it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PlannedBuild {
    /// The module's name, as its build reports it.
    pub(crate) module: String,
    /// Which kind of module it is: `extension`, `project`, `renderer` or
    /// `editor`.
    pub(crate) kind: &'static str,
}

/// One module of the start, and how far it has got.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupModule {
    /// The module's name, as its build and load report it.
    pub name: String,
    /// What kind of module it is: `extension`, `project`, `renderer` or
    /// `editor`.
    pub kind: String,
    /// How far it has got.
    pub state: StartupModuleState,
}

/// How many crates the startup batch compiles, and how many of them cargo has
/// reported so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StartupBatchCrates {
    /// The crate count the host precalculated for the batch.
    pub total: usize,
    /// How many distinct crates cargo has reported as `Compiling` or `Fresh`.
    pub settled: usize,
}

/// A copy of the progress, for a frontend to draw.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StartupProgress {
    /// One entry per planned module, in the order the start works through
    /// them.
    pub modules: Vec<StartupModule>,
    /// The index of the module being worked on, if any.
    pub active: Option<usize>,
    /// What is being done to it.
    pub step: Option<StartupStep>,
    /// Whether the host has started releasing modules.
    pub closing: bool,
    /// How many modules the start is compiling in one startup batch, while
    /// that batch runs. The batch has no active module, so a frontend names
    /// the batch from this count.
    pub batch: Option<usize>,
    /// The crates the startup batch is compiling, once the host has
    /// precalculated the total. Set only while [`Self::batch`] is.
    pub batch_crates: Option<StartupBatchCrates>,
}

impl StartupProgress {
    /// The module being worked on, if any.
    #[must_use]
    pub fn active_module(&self) -> Option<&StartupModule> {
        self.active.and_then(|index| self.modules.get(index))
    }
}

/// The live progress that [`snapshot`] copies.
struct LiveProgress {
    modules: Vec<StartupModule>,
    active: Option<usize>,
    step: Option<StartupStep>,
    closing: bool,
    batch: Option<usize>,
    batch_crates: Option<StartupBatchCrates>,
    /// How many builds of this start have begun. A new build adds one to it
    /// and uses the result as its step number.
    started_build_count: usize,
}

impl LiveProgress {
    const fn new() -> Self {
        Self {
            modules: Vec::new(),
            active: None,
            step: None,
            closing: false,
            batch: None,
            batch_crates: None,
            started_build_count: 0,
        }
    }

    /// The index of `module`, if this start planned it.
    fn index_of(&self, module: &str) -> Option<usize> {
        self.modules.iter().position(|entry| entry.name == module)
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Records the modules a start will work through, and logs them as one
/// multi-line entry.
///
/// `project_name` is the project's display name. An earlier plan is replaced,
/// and its build count starts again from zero.
pub(crate) fn publish_plan(project_name: &str, planned_builds: Vec<PlannedBuild>) {
    debug!(target: telemetry_target::HOT_RELOAD, "{}", render_plan(project_name, &planned_builds));
    let mut progress = lock();
    progress.modules = planned_builds
        .into_iter()
        .map(|build| StartupModule {
            name: build.module,
            kind: build.kind.to_owned(),
            state: StartupModuleState::Pending,
        })
        .collect();
    progress.active = None;
    progress.step = None;
    progress.closing = false;
    progress.batch = None;
    progress.batch_crates = None;
    progress.started_build_count = 0;
}

/// Builds the message that [`publish_plan`] logs: a heading and one numbered
/// line per module.
fn render_plan(project_name: &str, planned_builds: &[PlannedBuild]) -> String {
    let module_name_width = planned_builds
        .iter()
        .map(|build| build.module.len())
        .max()
        .unwrap_or(0);
    // Each line is numbered `n/total`. `n` is padded to the width of the
    // total so every module name starts in the same column, and each name is
    // padded so the kinds line up.
    let total_build_count = planned_builds.len();
    let build_number_width = total_build_count.to_string().len();
    let lines = planned_builds.iter().enumerate().map(|(index, build)| {
        format!(
            "[{:>build_number_width$}/{total_build_count}] {:<module_name_width$}  {}",
            index + 1,
            build.module,
            build.kind
        )
    });
    log_block(
        &format!("Hot reloading of {project_name} is starting. Modules to build:"),
        lines,
    )
}

/// Reports that `module`'s build has started.
///
/// Returns `true` when the start planned this module and its build had not
/// started yet, and logs `module build started` with this build's `step` and
/// the `steps` in the plan. Only the plan knows how many builds a start owes.
/// Every other build - a reload, or a second build of the same module -
/// returns `false`, and the caller logs it in its own words.
pub(crate) fn mark_building(module: &str) -> bool {
    crate::analytics::record_startup_build_phase_once();
    crate::analytics::begin_module_prepare(module);
    let build_position = {
        let mut progress = lock();
        let planned = progress
            .index_of(module)
            .is_some_and(|index| progress.modules[index].state == StartupModuleState::Pending);
        if !planned {
            None
        } else {
            progress.started_build_count += 1;
            Some((progress.started_build_count, progress.modules.len()))
        }
    };
    mark_module_state(
        module,
        StartupModuleState::Building,
        Some(StartupStep::Building),
    );
    let Some((build_number, build_total)) = build_position else {
        return false;
    };
    debug!(
        target: telemetry_target::HOT_RELOAD,
        step = build_number,
        steps = build_total,
        module,
        "module build started"
    );
    true
}

/// Reports that `module`'s artifact is being loaded, and draws one frame so
/// the splash shows the new line before the load starts.
pub(crate) fn mark_loading(module: &str) {
    mark_module_state(
        module,
        StartupModuleState::Loading,
        Some(StartupStep::Loading),
    );
    tick();
}

/// Reports that `module` has loaded; its section of the bar is filled now.
pub(crate) fn mark_loaded(module: &str) {
    mark_module_state(module, StartupModuleState::Loaded, None);
    tick();
}

/// Reports that the start is compiling `module_count` modules in one cargo
/// invocation.
///
/// The batch has no active module: no planned module is moved, so each one
/// still reports its own build step after the batch. A frontend reads the
/// count from [`StartupProgress::batch`] until [`finish_batch_building`].
pub(crate) fn mark_batch_building(module_count: usize) {
    {
        let mut progress = lock();
        progress.batch = Some(module_count);
        progress.batch_crates = None;
        progress.active = None;
        progress.step = None;
    }
    tick();
}

/// Reports that the startup batch plans `total` crates, so a frontend can fill
/// a bar by them, and draws one frame so the count shows before cargo spawns.
///
/// Ignored unless a batch is running, and a total of zero is no plan at all.
/// The settled count starts again from zero.
pub(crate) fn report_batch_crate_total(total: usize) {
    if total == 0 {
        return;
    }
    {
        let mut progress = lock();
        if progress.batch.is_none() {
            return;
        }
        progress.batch_crates = Some(StartupBatchCrates { total, settled: 0 });
    }
    debug!(
        target: telemetry_target::HOT_RELOAD,
        total,
        settled = 0,
        "startup batch crates"
    );
    tick();
}

/// Reports that cargo has reached `settled` crates of the startup batch.
///
/// Ignored unless a batch with a precalculated total is running, and the count
/// clamps at that total. Nothing is drawn here: the build loop ticks on every
/// poll while it waits for cargo.
pub(crate) fn report_batch_crate_settled(settled: usize) {
    let mut progress = lock();
    if progress.batch.is_none() {
        return;
    }
    let Some(batch_crates) = progress.batch_crates.as_mut() else {
        return;
    };
    batch_crates.settled = settled.min(batch_crates.total);
}

/// Reports that the startup batch is over, whether it built the modules or
/// failed; each module's own step reports against the plan again.
pub(crate) fn finish_batch_building() {
    let finished_crates = {
        let mut progress = lock();
        if progress.batch.is_none() {
            return;
        }
        progress.batch = None;
        progress.batch_crates.take()
    };
    if let Some(batch_crates) = finished_crates {
        debug!(
            target: telemetry_target::HOT_RELOAD,
            total = batch_crates.total,
            settled = batch_crates.settled,
            "startup batch crates"
        );
    }
    tick();
}

/// Reports that `module` is being released; this is the progress of the quit.
///
/// Any module that was still [`StartupModuleState::Unloading`] is marked
/// [`StartupModuleState::Released`] first, so the bar empties one section per
/// module as the quit releases them. No module waits for its own release: an
/// extension slot reports this from its destructor, before its library handles
/// are dropped.
pub(crate) fn mark_unloading(module: &str) {
    {
        let mut progress = lock();
        progress.closing = true;
        progress.step = None;
        for module_entry in &mut progress.modules {
            if module_entry.state == StartupModuleState::Unloading {
                module_entry.state = StartupModuleState::Released;
            }
        }
        if let Some(index) = progress.index_of(module) {
            progress.modules[index].state = StartupModuleState::Unloading;
            progress.active = Some(index);
        }
    }
    tick();
}

/// Reports that the release is over, so the last section empties too.
///
/// A module is marked released only when the next one starts, which leaves the
/// last section full. The host calls this once every module is gone, so the bar
/// the splash is left with is empty instead of one section short.
pub fn finish_unloading() {
    {
        let mut progress = lock();
        progress.step = None;
        for module_entry in &mut progress.modules {
            if module_entry.state == StartupModuleState::Unloading {
                module_entry.state = StartupModuleState::Released;
            }
        }
    }
    tick();
}

/// A copy of the progress, for a frontend to draw.
#[must_use]
pub fn snapshot() -> StartupProgress {
    let progress = lock();
    StartupProgress {
        modules: progress.modules.clone(),
        active: progress.active,
        step: progress.step,
        closing: progress.closing,
        batch: progress.batch,
        batch_crates: progress.batch_crates,
    }
}

thread_local! {
    /// The frontend's tick, installed for the length of a start. It is called
    /// from the build loop while it waits for the compiler, so a window can
    /// draw.
    static TICK: RefCell<Option<Box<dyn FnMut()>>> = const { RefCell::new(None) };
}

/// Runs `start` with `tick` installed, and removes the tick afterwards.
///
/// The tick runs on the thread that calls this, which is also the thread that
/// runs `start`: from the build loop's poll loop, after each module loads, and
/// as each module starts being released. So the frontend's closure may own the
/// window and the GPU device it draws with, and neither it nor the host it is
/// drawing over has to be `Send`.
pub fn with_tick<R>(tick: Box<dyn FnMut()>, start: impl FnOnce() -> R) -> R {
    TICK.with(|slot| *slot.borrow_mut() = Some(tick));
    let outcome = start();
    TICK.with(|slot| *slot.borrow_mut() = None);
    outcome
}

/// Calls the installed tick, if a start installed one.
pub(crate) fn tick() {
    TICK.with(|slot| {
        // The tick draws a frame and returns, so it never calls back into this
        // function.
        if let Some(tick) = slot.borrow_mut().as_mut() {
            tick();
        }
    });
}

/// How long [`run_while_ticking`] waits before it draws the next frame. It
/// matches the build loop's own poll, so a wait and a build animate the same
/// way.
const WORK_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(10);

/// Runs `work` on its own thread and returns its result, drawing a frame every
/// [`WORK_POLL_INTERVAL`] while it waits.
///
/// The tick draws on the thread that started the host, so any call that blocks
/// that thread - a compiler, a DLL being staged and mapped - stops the splash
/// animating for as long as the call runs, however the call is split up.
/// Running the call on another thread turns that wait into the same poll the
/// build loop uses: the drawing thread ticks, and only the work waits.
///
/// So `work` has to own everything it touches.
///
/// # Panics
///
/// Panics if the worker thread cannot be started, if `work` panics (the panic
/// is raised again on the calling thread), or if the worker ends without
/// sending a result.
pub(crate) fn run_while_ticking<T, F>(work: F) -> T
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    // Step 1: Run the work on its own thread, so this thread stays free to
    // draw.
    let (sender, receiver) = std::sync::mpsc::channel();
    let worker = std::thread::Builder::new()
        .name("pill-startup-work".to_owned())
        .spawn(move || {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work));
            let _ = sender.send(outcome);
        })
        .expect("a startup worker thread starts");
    // Step 2: Draw a frame on every poll until the work answers.
    loop {
        match receiver.recv_timeout(WORK_POLL_INTERVAL) {
            Ok(Ok(value)) => {
                let _ = worker.join();
                return value;
            }
            Ok(Err(panic)) => {
                let _ = worker.join();
                std::panic::resume_unwind(panic);
            }
            // Still running, so draw one frame and wait again.
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => tick(),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                let _ = worker.join();
                panic!("a startup worker ended without answering");
            }
        }
    }
}

/// Records one module's state. When a step is given, that module also becomes
/// the active one.
fn mark_module_state(
    module: &str,
    module_state: StartupModuleState,
    active_step: Option<StartupStep>,
) {
    let mut progress = lock();
    progress.closing = false;
    progress.step = active_step;
    let Some(module_index) = progress.index_of(module) else {
        // A build the start did not plan (a reload) is not shown in the
        // splash.
        return;
    };
    progress.modules[module_index].state = module_state;
    progress.active = active_step.map(|_| module_index);
}

/// Locks the progress, ignoring a panic that poisoned the lock.
///
/// The guarded value is plain data (names and enums), so an interrupted update
/// leaves nothing that cannot be read, and losing the whole of the start's
/// progress would cost more than reading a value a panicking thread left
/// behind.
fn lock() -> std::sync::MutexGuard<'static, LiveProgress> {
    PROGRESS
        .lock()
        .unwrap_or_else(|poison_error| poison_error.into_inner())
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, MutexGuard, OnceLock};

    /// The progress is one process-global, so the tests take turns.
    fn take_test_turn() -> MutexGuard<'static, ()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|poison_error| poison_error.into_inner())
    }

    /// One start's plan, as `setup` records it.
    fn plan() -> Vec<PlannedBuild> {
        vec![
            planned_build("pill_rendering", "extension"),
            planned_build("pill_renderer", "renderer"),
            planned_build("scene", "project"),
        ]
    }

    fn planned_build(module: &str, kind: &'static str) -> PlannedBuild {
        PlannedBuild {
            module: module.to_owned(),
            kind,
        }
    }

    /// The name and state of each module, in plan order.
    fn states() -> Vec<(String, StartupModuleState)> {
        snapshot()
            .modules
            .into_iter()
            .map(|module| (module.name, module.state))
            .collect()
    }

    #[test]
    fn a_plan_is_one_pending_section_per_module() {
        let _turn = take_test_turn();
        publish_plan("Test", plan());
        let progress = snapshot();
        assert_eq!(progress.modules.len(), 3);
        assert!(progress
            .modules
            .iter()
            .all(|module| module.state == StartupModuleState::Pending));
        assert_eq!(progress.active, None);
        assert!(!progress.closing);
        assert_eq!(progress.modules[1].kind, "renderer");
    }

    #[test]
    fn building_then_loading_then_loaded_moves_one_module_forward() {
        let _turn = take_test_turn();
        publish_plan("Test", plan());
        mark_building("scene");
        let progress = snapshot();
        assert_eq!(progress.modules[2].state, StartupModuleState::Building);
        assert_eq!(progress.step, Some(StartupStep::Building));
        assert_eq!(
            progress.active_module().map(|module| module.name.as_str()),
            Some("scene")
        );

        mark_loading("scene");
        assert_eq!(snapshot().modules[2].state, StartupModuleState::Loading);
        assert_eq!(snapshot().step, Some(StartupStep::Loading));

        mark_loaded("scene");
        let loaded_progress = snapshot();
        assert_eq!(loaded_progress.modules[2].state, StartupModuleState::Loaded);
        assert_eq!(
            loaded_progress.active, None,
            "a loaded module is not being worked on"
        );
    }

    /// The startup batch is a count of its own; it does not move a planned
    /// module or take an active index, and finishing it leaves each module's
    /// own build step free to report.
    #[test]
    fn a_batch_names_its_module_count_until_it_finishes() {
        let _turn = take_test_turn();
        publish_plan("Test", plan());
        mark_batch_building(3);
        let progress = snapshot();
        assert_eq!(progress.batch, Some(3));
        assert_eq!(progress.active, None);
        assert_eq!(
            progress.modules[2].state,
            StartupModuleState::Pending,
            "the batch moves no planned module"
        );

        finish_batch_building();
        assert_eq!(snapshot().batch, None);
        assert!(
            mark_building("scene"),
            "the module's own build still reports"
        );
        assert_eq!(snapshot().modules[2].state, StartupModuleState::Building);
    }

    #[test]
    fn a_new_plan_clears_the_batch() {
        let _turn = take_test_turn();
        publish_plan("Test", plan());
        mark_batch_building(3);
        publish_plan("Test", vec![planned_build("other", "extension")]);
        assert_eq!(snapshot().batch, None);
    }

    /// The batch's crate plan is published as the total and the settled count
    /// as cargo reports crates; the settled count never passes the total.
    #[test]
    fn a_batch_reports_its_crate_total_and_settled_count() {
        let _turn = take_test_turn();
        publish_plan("Test", plan());
        mark_batch_building(2);
        report_batch_crate_total(53);
        assert_eq!(snapshot().batch, Some(2));
        assert_eq!(
            snapshot().batch_crates,
            Some(StartupBatchCrates {
                total: 53,
                settled: 0,
            })
        );

        report_batch_crate_settled(12);
        assert_eq!(
            snapshot().batch_crates.map(|crates| crates.settled),
            Some(12)
        );
        report_batch_crate_settled(70);
        assert_eq!(
            snapshot().batch_crates.map(|crates| crates.settled),
            Some(53),
            "the settled count clamps at the total"
        );
    }

    #[test]
    fn crate_reports_need_a_running_batch_with_a_total() {
        let _turn = take_test_turn();
        publish_plan("Test", plan());
        report_batch_crate_total(53);
        assert_eq!(
            snapshot().batch_crates,
            None,
            "no batch is running to take a crate plan"
        );
        mark_batch_building(2);
        report_batch_crate_settled(12);
        assert_eq!(
            snapshot().batch_crates,
            None,
            "no crate counts are kept before a total is known"
        );
        report_batch_crate_total(0);
        assert_eq!(snapshot().batch_crates, None, "a zero plan is no plan");
    }

    #[test]
    fn finishing_or_replanning_clears_the_batch_crates() {
        let _turn = take_test_turn();
        publish_plan("Test", plan());
        mark_batch_building(2);
        report_batch_crate_total(53);
        report_batch_crate_settled(12);
        finish_batch_building();
        assert_eq!(snapshot().batch_crates, None);

        mark_batch_building(2);
        report_batch_crate_total(53);
        publish_plan("Test", plan());
        assert_eq!(snapshot().batch_crates, None);

        mark_batch_building(2);
        report_batch_crate_total(53);
        mark_batch_building(2);
        assert_eq!(
            snapshot().batch_crates,
            None,
            "a second batch starts without the first batch's total"
        );
    }

    #[test]
    fn an_unplanned_build_is_left_out() {
        let _turn = take_test_turn();
        publish_plan("Test", plan());
        mark_building("some_other_module");
        assert!(snapshot()
            .modules
            .iter()
            .all(|module| module.state == StartupModuleState::Pending));
        assert_eq!(snapshot().active, None);
    }

    #[test]
    fn the_quit_runs_the_bar_down_in_reverse() {
        let _turn = take_test_turn();
        publish_plan("Test", plan());
        for name in ["pill_rendering", "pill_renderer", "scene"] {
            mark_loaded(name);
        }
        mark_unloading("pill_renderer");
        let progress = snapshot();
        assert!(progress.closing);
        assert_eq!(progress.modules[1].state, StartupModuleState::Unloading);
        assert_eq!(
            progress.active_module().map(|module| module.name.as_str()),
            Some("pill_renderer")
        );
        // The next module's release is what clears the previous one's section.
        mark_unloading("scene");
        assert_eq!(snapshot().modules[1].state, StartupModuleState::Released);
        assert_eq!(snapshot().modules[2].state, StartupModuleState::Unloading);
    }

    #[test]
    fn a_second_plan_replaces_the_first() {
        let _turn = take_test_turn();
        publish_plan("Test", plan());
        mark_loaded("scene");
        publish_plan("Test", vec![planned_build("other", "extension")]);
        assert_eq!(
            states(),
            vec![("other".to_owned(), StartupModuleState::Pending)]
        );
    }

    /// The message names the project and lists every module, numbered in build
    /// order.
    #[test]
    fn the_plan_lists_every_module_in_order() {
        let _turn = take_test_turn();
        let rendered_plan = render_plan(
            "Bouncing Balls",
            &[
                planned_build("pill_spline", "extension"),
                planned_build("project", "project"),
            ],
        );

        assert!(
            rendered_plan.contains("Hot reloading of Bouncing Balls is starting"),
            "{rendered_plan}"
        );
        let spline_index = rendered_plan
            .find("[1/2] pill_spline")
            .expect("first module numbered 1");
        let project_index = rendered_plan
            .find("[2/2] project")
            .expect("second module numbered 2");
        assert!(spline_index < project_index, "{rendered_plan}");
    }

    /// Each planned build is announced once, in the order it starts. Any other
    /// build, including a second build of the same module, is left to the
    /// caller.
    #[test]
    fn planned_builds_are_announced_once() {
        let _turn = take_test_turn();
        publish_plan(
            "Test",
            vec![
                planned_build("module_a", "extension"),
                planned_build("module_b", "project"),
            ],
        );

        assert!(!mark_building("not_planned"));
        assert!(mark_building("module_b"));
        assert!(!mark_building("module_b"), "a reload of the same module");
        assert!(mark_building("module_a"));
        assert!(
            !mark_building("module_a"),
            "a build is announced once per start"
        );
    }
}
