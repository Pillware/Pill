//! Off-frame loads: `work` decodes on the engine's job pool without the world, `apply` moves it in.
//! # Responsibilities: spawn loads (also after a future), slice `apply` within [`APPLY_BUDGET`] per frame, load state

// Standard library
use std::collections::VecDeque;
use std::future::Future;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

// External crates
use pill_core::jobs::{self, InlineTurn, Job};
use pill_core::platform::Instant;
use pill_core::telemetry::telemetry_target;

// Internal crates
use crate::ecs::resource::{PlayState, Resource};
use crate::ecs::world::World;

/// The frame time all loads together may spend in `apply`.
pub const APPLY_BUDGET: Duration = Duration::from_millis(2);

/// How many finished loads keep their outcome. Every asset reimport is a load,
/// so keeping them all would grow with every save of a session.
const FINISHED_KEPT: usize = 64;

/// A load started by [`World::spawn_load`] or [`World::spawn_load_after`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LoadId(u64);

/// Where a load is.
#[derive(Clone, Debug, PartialEq)]
pub enum LoadState {
    /// `work` is running or waiting for its input; the value is the fraction it reported, 0 to 1.
    Pending(f32),
    /// `work` is done and `apply` is moving its result into the world.
    Applying,
    Ready,
    Failed(String),
}

/// What `work` reports its progress through.
#[derive(Clone, Default)]
pub struct Progress(Arc<AtomicU32>);

impl Progress {
    /// Sets the fraction done, clamped to 0..=1.
    pub fn set(&self, fraction: f32) {
        self.0
            .store(fraction.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }
}

/// The loads in flight and the outcomes of the last 64 finished ones.
#[derive(Default)]
pub struct Loads {
    next_id: u64,
    active: Vec<ActiveLoad>,
    finished: VecDeque<(LoadId, LoadState)>,
    turn: InlineTurn,
}

impl Resource for Loads {
    /// Infrastructure, not game state: Play leaves loads alone.
    fn play_state() -> PlayState {
        PlayState::Keep
    }
}

impl Loads {
    /// Whether any load is still waiting for its input or running `work` or `apply`. A reload of the library that started
    /// them waits while this is true, since the closures are that library's code.
    pub fn in_flight(&self) -> bool {
        !self.active.is_empty()
    }

    /// Whether a load's `work` is done and the next frame has more of it to `apply`.
    pub fn applying(&self) -> bool {
        self.active
            .iter()
            .any(|load| matches!(load.work, Work::Done(_)))
    }

    fn state(&self, id: LoadId) -> Option<LoadState> {
        if let Some(load) = self.active.iter().find(|load| load.id == id) {
            return Some(match load.work {
                Work::Waiting(_) | Work::Running(_) => LoadState::Pending(load.progress.get()),
                Work::Done(_) => LoadState::Applying,
            });
        }
        self.finished
            .iter()
            .find(|(finished_id, _)| *finished_id == id)
            .map(|(_, state)| state.clone())
    }
}

/// One load in flight. The result type is erased behind `apply_slice`.
struct ActiveLoad {
    id: LoadId,
    name: String,
    started_at: Instant,
    progress: Progress,
    work: Work,
}

enum Work {
    /// The future of [`World::spawn_load_after`] has not given its value yet.
    Waiting(Arc<Mutex<Option<Run>>>),
    Running(Job<Box<dyn ApplySlice>>),
    Done(Box<dyn ApplySlice>),
}

/// `work` bound to its input, ready for the job pool.
type Run = Box<dyn FnOnce() -> Box<dyn ApplySlice> + Send>;

/// `apply` bound to the result of `work`.
trait ApplySlice: Send + Sync {
    /// Runs one slice; `Ok(true)` when the load is in the world.
    fn apply_slice(&mut self, world: &mut World) -> Result<bool, String>;
}

struct Applying<T, A> {
    result: Result<T, String>,
    apply: A,
}

impl<T, A> ApplySlice for Applying<T, A>
where
    T: Send + Sync + 'static,
    A: FnMut(&mut World, &mut T) -> Result<bool, String> + Send + Sync + 'static,
{
    fn apply_slice(&mut self, world: &mut World) -> Result<bool, String> {
        match &mut self.result {
            Ok(value) => (self.apply)(world, value),
            Err(reason) => Err(reason.clone()),
        }
    }
}

impl World {
    /// Starts `work` as a job on the engine's pool, then calls `apply` on the frame thread until
    /// `Ok(true)` or an error; keep each call small, it repeats until [`APPLY_BUDGET`] is spent.
    pub fn spawn_load<T, W, A>(&mut self, name: &str, work: W, apply: A) -> LoadId
    where
        T: Send + Sync + 'static,
        W: FnOnce(&Progress) -> Result<T, String> + Send + 'static,
        A: FnMut(&mut World, &mut T) -> Result<bool, String> + Send + Sync + 'static,
    {
        let progress = Progress::default();
        let thread_progress = progress.clone();
        let run = move || -> Box<dyn ApplySlice> {
            Box::new(Applying {
                result: work(&thread_progress),
                apply,
            })
        };
        self.push_load(name, progress, Work::Running(jobs::spawn("load", run)))
    }

    /// [`Self::spawn_load`] whose `work` takes the value `future` gives, such as downloaded bytes;
    /// an error from `future` fails the load. On native `future` runs to its end before this returns.
    pub fn spawn_load_after<V, T, F, W, A>(
        &mut self,
        name: &str,
        future: F,
        work: W,
        apply: A,
    ) -> LoadId
    where
        V: Send + 'static,
        T: Send + Sync + 'static,
        F: Future<Output = Result<V, String>> + 'static,
        W: FnOnce(V, &Progress) -> Result<T, String> + Send + 'static,
        A: FnMut(&mut World, &mut T) -> Result<bool, String> + Send + Sync + 'static,
    {
        let progress = Progress::default();
        let thread_progress = progress.clone();
        let slot = Arc::new(Mutex::new(None));
        let future_slot = Arc::clone(&slot);
        pill_core::platform::futures::spawn(async move {
            let value = future.await;
            let run: Run = Box::new(move || -> Box<dyn ApplySlice> {
                Box::new(Applying {
                    result: value.and_then(|value| work(value, &thread_progress)),
                    apply,
                })
            });
            *future_slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(run);
        });
        self.push_load(name, progress, Work::Waiting(slot))
    }

    fn push_load(&mut self, name: &str, progress: Progress, work: Work) -> LoadId {
        if self.get_resource::<Loads>().is_none() {
            self.insert_resource(Loads::default());
        }
        let loads = self
            .get_resource_mut::<Loads>()
            .expect("Loads was inserted above");
        let id = LoadId(loads.next_id);
        loads.next_id += 1;
        loads.active.push(ActiveLoad {
            id,
            name: name.to_owned(),
            started_at: Instant::now(),
            progress,
            work,
        });
        id
    }

    /// Where the load `id` is. `None` for an id this world never started, or
    /// one that finished more than 64 loads ago.
    pub fn load_state(&self, id: LoadId) -> Option<LoadState> {
        self.get_resource::<Loads>()?.state(id)
    }

    /// Whether any load is still waiting for its input or running `work` or `apply`.
    pub fn loads_in_flight(&self) -> bool {
        self.get_resource::<Loads>().is_some_and(Loads::in_flight)
    }

    /// Whether a load's `work` is done and the next frame has more of it to `apply`.
    pub fn loads_applying(&self) -> bool {
        self.get_resource::<Loads>().is_some_and(Loads::applying)
    }

    /// Takes finished `work` and runs `apply` slices until all loads are done or [`APPLY_BUDGET`]
    /// is spent. Called once per frame, before the systems.
    pub(crate) fn apply_loads(&mut self) {
        let Some(loads) = self.get_resource_mut::<Loads>() else {
            return;
        };
        if loads.active.is_empty() {
            return;
        }
        // `apply` needs the whole world, so the loads leave the resource while it runs; a load
        // spawned inside `apply` lands in the resource and is kept.
        let mut active = std::mem::take(&mut loads.active);
        let turn = loads.turn;
        let deadline = Instant::now() + APPLY_BUDGET;
        let mut outcomes = Vec::new();
        let mut index = 0;
        while index < active.len() {
            let Some(state) = advance(&mut active[index], self, turn, deadline) else {
                index += 1;
                continue;
            };
            let load = active.remove(index);
            let milliseconds = load.started_at.elapsed().as_secs_f64() * 1000.0;
            match &state {
                LoadState::Failed(reason) => pill_core::error!(
                    target: telemetry_target::ENGINE,
                    ms = milliseconds,
                    "Load `{}` failed: {reason}",
                    load.name
                ),
                _ => pill_core::info!(
                    target: telemetry_target::ENGINE,
                    ms = milliseconds,
                    "Load `{}` ready",
                    load.name
                ),
            }
            outcomes.push((load.id, state));
        }
        let loads = self
            .get_resource_mut::<Loads>()
            .expect("apply cannot remove the Loads resource it is not in");
        active.append(&mut loads.active);
        loads.active = active;
        loads.finished.extend(outcomes);
        let forgotten = loads.finished.len().saturating_sub(FINISHED_KEPT);
        loads.finished.drain(..forgotten);
    }
}

/// Moves one load forward: starts `work` once its input lands, takes it in once done, then
/// runs `apply` slices until the deadline. Returns the outcome once it has one.
fn advance(
    load: &mut ActiveLoad,
    world: &mut World,
    turn: InlineTurn,
    deadline: Instant,
) -> Option<LoadState> {
    if let Work::Waiting(slot) = &load.work {
        let run = slot.lock().unwrap_or_else(PoisonError::into_inner).take()?;
        load.work = Work::Running(jobs::spawn("load", run));
    }
    // Work that ran inline took this frame's time, so the next load and `apply` get later frames.
    if !turn.may_run() {
        return None;
    }
    if let Work::Running(job) = &mut load.work {
        match job.try_take()? {
            Ok(applying) => load.work = Work::Done(applying),
            Err(reason) => return Some(LoadState::Failed(format!("its work {reason}"))),
        }
    }
    let Work::Done(applying) = &mut load.work else {
        return None;
    };
    if !turn.may_run() {
        return None;
    }
    let started = Instant::now();
    let mut outcome = None;
    while outcome.is_none() && Instant::now() < deadline {
        outcome = match applying.apply_slice(world) {
            Ok(false) => None,
            Ok(true) => Some(LoadState::Ready),
            Err(reason) => Some(LoadState::Failed(reason)),
        };
    }
    turn.charge(started.elapsed());
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Applies loads frame by frame until `id` has an outcome.
    fn run_until_done(world: &mut World, id: LoadId) -> LoadState {
        let started = Instant::now();
        loop {
            world.apply_loads();
            match world.load_state(id) {
                Some(LoadState::Pending(_) | LoadState::Applying) => {}
                Some(outcome) => return outcome,
                None => panic!("the load was forgotten"),
            }
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "the load never finished"
            );
            std::thread::yield_now();
        }
    }

    #[test]
    fn spawn_load_work_then_apply_slices_ready() {
        let mut world = World::new();
        let id = world.spawn_load(
            "numbers",
            |progress| {
                progress.set(1.0);
                Ok(vec![1_u32, 2, 3])
            },
            |world, numbers: &mut Vec<u32>| {
                let Some(number) = numbers.pop() else {
                    return Ok(true);
                };
                world.insert_resource(Sum(
                    world.get_resource::<Sum>().map_or(0, |sum| sum.0) + number
                ));
                Ok(false)
            },
        );
        assert_eq!(run_until_done(&mut world, id), LoadState::Ready);
        assert_eq!(world.get_resource::<Sum>().map(|sum| sum.0), Some(6));
        assert!(!world.get_resource::<Loads>().unwrap().in_flight());
    }

    #[test]
    fn spawn_load_work_error_failed() {
        let mut world = World::new();
        let id = world.spawn_load(
            "missing",
            |_| Err::<(), _>("no such file".to_owned()),
            |_, _: &mut ()| Ok(true),
        );
        assert_eq!(
            run_until_done(&mut world, id),
            LoadState::Failed("no such file".to_owned())
        );
    }

    #[test]
    fn spawn_load_work_panics_failed() {
        let mut world = World::new();
        let id = world.spawn_load(
            "broken",
            |_| -> Result<(), String> { panic!("decode bug") },
            |_, _: &mut ()| Ok(true),
        );
        assert!(matches!(
            run_until_done(&mut world, id),
            LoadState::Failed(_)
        ));
    }

    #[test]
    fn spawn_load_after_ready_future_work_gets_its_value_ready() {
        let mut world = World::new();
        let id = world.spawn_load_after(
            "fetched",
            async { Ok(vec![1_u32, 2, 3]) },
            |numbers, _| Ok(numbers.iter().sum::<u32>()),
            |world, sum: &mut u32| {
                world.insert_resource(Sum(*sum));
                Ok(true)
            },
        );
        assert_eq!(run_until_done(&mut world, id), LoadState::Ready);
        assert_eq!(world.get_resource::<Sum>().map(|sum| sum.0), Some(6));
    }

    #[test]
    fn spawn_load_after_failed_future_failed_work_never_runs() {
        let mut world = World::new();
        let work_ran = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let work_ran_inside = Arc::clone(&work_ran);
        let id = world.spawn_load_after(
            "missing",
            async { Err::<(), _>("HTTP 404".to_owned()) },
            move |(), _| {
                work_ran_inside.store(true, Ordering::Relaxed);
                Ok(())
            },
            |_, _: &mut ()| Ok(true),
        );
        assert_eq!(
            run_until_done(&mut world, id),
            LoadState::Failed("HTTP 404".to_owned())
        );
        assert!(!work_ran.load(Ordering::Relaxed));
    }

    #[test]
    fn finished_loads_over_the_limit_oldest_forgotten() {
        let mut world = World::new();
        let ids: Vec<LoadId> = (0..=FINISHED_KEPT)
            .map(|index| {
                let id = world.spawn_load(
                    &format!("load {index}"),
                    |_| Ok(()),
                    |_, _: &mut ()| Ok(true),
                );
                run_until_done(&mut world, id);
                id
            })
            .collect();
        assert_eq!(world.load_state(ids[0]), None);
        assert_eq!(world.load_state(ids[FINISHED_KEPT]), Some(LoadState::Ready));
        assert_eq!(
            world.get_resource::<Loads>().unwrap().finished.len(),
            FINISHED_KEPT
        );
    }

    struct Sum(u32);
    impl Resource for Sum {}
}
