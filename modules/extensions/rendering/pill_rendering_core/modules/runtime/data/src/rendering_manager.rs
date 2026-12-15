//! The world resource that holds the pipelines the renderer runs.
//!
//! # Responsibilities
//!
//! - Hold the pipeline the renderer should run: the game's choice, or none,
//!   which leaves the renderer on its built-in rendering chain.
//! - Hold the append pipelines owners add, each with the surfaces it runs on and
//!   an order, so any owner can draw after a surface's rendering chain without replacing
//!   the rendering chain.
//! - Cross the module boundary: a project DLL sets the pipelines, the host's
//!   renderer executes them, and both sides have to agree on one resource.
//!
//! # Design
//!
//! [`crate::register`] inserts this resource when it is missing, so it exists
//! before any project code runs and code that sets a pipeline finds it already
//! there. The resource id the host binary and a project DLL both use is the
//! shared name the resource attribute gives the type. `RenderFrame` carries a
//! shared name the same way. Without a shared name the renderer would read a
//! resource the project never wrote. C#'s generated `RenderingManager` marker
//! carries the same name, so a managed system declares
//! `ResMut<RenderingManager>` and calls `Clear()`.
//!
//! The appended pipelines add a map of entries beside the optional pipeline
//! handle, so this file defines the manager's layout. The type declares that,
//! and a reload that changes the layout drops the live value with a
//! `resource layout changed` warning instead of reading it through the old type.

// Standard library
use std::collections::BTreeMap;

// External crates
use pill_engine::{pill_mirror_impl, pill_mirror_method, pill_mirror_resource, Handle};
use pill_renderer_api::PassSurfaces;

// Current crate
use crate::RenderingPipeline;

// =============================================================================
// AppendPipeline
// =============================================================================

/// One package's pipeline, appended after a surface's rendering chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppendPipeline {
    /// The package that appended it; the same package's next call replaces this
    /// entry.
    pub owner_package: String,
    /// The pipeline to run.
    pub pipeline: Handle<RenderingPipeline>,
    /// The surfaces its passes run on.
    pub surfaces: PassSurfaces,
    /// Where it runs in the append list: the higher the number, the later.
    pub order: i32,
}

// =============================================================================
// RenderingManager
// =============================================================================

/// The renderer's pipeline selection: the rendering chain a surface runs, the pipelines
/// owners append after it, and the colour a frame with no sky starts from.
#[derive(Clone, Debug)]
#[pill_mirror_resource(
    "pill_rendering::RenderingManager",
    former = "pill_master_renderer::RenderingManager",
    layout_sources = ["rendering_manager.rs"]
)]
pub struct RenderingManager {
    pipeline: Option<Handle<RenderingPipeline>>,
    append_pipelines: BTreeMap<String, AppendPipeline>,
    background: [f32; 4],
}

impl Default for RenderingManager {
    fn default() -> Self {
        Self {
            pipeline: None,
            append_pipelines: BTreeMap::new(),
            background: pill_renderer_api::DEFAULT_BACKGROUND,
        }
    }
}

#[pill_mirror_impl]
impl RenderingManager {
    /// Creates a manager with no pipeline, which leaves the renderer on its
    /// built-in rendering chain, and the engine's default background.
    pub fn new() -> Self {
        Self::default()
    }

    /// The colour a frame starts from, in linear red, green, blue and alpha.
    ///
    /// It is what a scene shows behind its geometry: a scene that names no sky
    /// shows it directly, and a scene that draws a
    /// [`Sky`](crate::SkyComponent) has the sky drawn over it, so the sky
    /// always wins. Both renderers clear to this value.
    #[pill_mirror_method]
    pub fn background(&self) -> [f32; 4] {
        self.background
    }

    /// Sets the colour a frame starts from.
    ///
    /// The channels are linear, the units the frame's floating-point targets
    /// hold, so a value of 1 is white and 0.15 is the engine default. A
    /// renderer displays it the way it displays any other colour.
    #[pill_mirror_method]
    pub fn set_background(&mut self, background: [f32; 4]) {
        self.background = background;
    }

    /// Hands the renderer a pipeline to run.
    ///
    /// This call is what makes the renderer build a new rendering chain. On its next
    /// frame the renderer resolves the passes, checks that every offscreen
    /// target a pass reads was declared by an earlier pass, and creates the GPU
    /// pipelines it does not have yet. Until then it keeps drawing the rendering chain it
    /// already has.
    #[pill_mirror_method]
    pub fn set_pipeline(&mut self, pipeline: Handle<RenderingPipeline>) {
        self.pipeline = Some(pipeline);
    }

    /// Returns the pipeline the renderer should run, or `None` when none is set.
    #[pill_mirror_method]
    pub fn pipeline(&self) -> Option<Handle<RenderingPipeline>> {
        self.pipeline
    }

    /// Drops the pipeline, which puts the renderer back on its built-in rendering chain.
    #[pill_mirror_method]
    pub fn clear(&mut self) {
        self.pipeline = None;
    }

    /// Appends `pipeline` after the rendering chain of the surfaces `surfaces` names.
    ///
    /// The entry belongs to `owner_package` - the package that asked for it -
    /// so a second call from the same package replaces the first instead of
    /// stacking a second copy. `order` places it among the other packages'
    /// appended pipelines: the higher the number, the later it runs. It is not
    /// mirrored to C#, because a managed host has no asset handle to pass.
    pub fn set_append_pipeline(
        &mut self,
        owner_package: &str,
        pipeline: Handle<RenderingPipeline>,
        surfaces: PassSurfaces,
        order: i32,
    ) {
        self.append_pipelines.insert(
            owner_package.to_owned(),
            AppendPipeline {
                owner_package: owner_package.to_owned(),
                pipeline,
                surfaces,
                order,
            },
        );
    }

    /// Drops the pipeline `owner_package` appended, when it appended one.
    ///
    /// A package that stops appending clears its entry when it registers, and
    /// registration runs again on every generation. A reload therefore never
    /// leaves a pass pointing at an asset the new image no longer holds.
    pub fn clear_append_pipeline(&mut self, owner_package: &str) {
        self.append_pipelines.remove(owner_package);
    }

    /// The appended pipelines, in the order they run: by `order`, then by
    /// package name, so two packages with the same number always run in the
    /// same order.
    pub fn append_pipelines(&self) -> impl Iterator<Item = &AppendPipeline> {
        let mut ordered_pipelines: Vec<&AppendPipeline> = self.append_pipelines.values().collect();
        ordered_pipelines.sort_by(|left, right| {
            left.order
                .cmp(&right.order)
                .then_with(|| left.owner_package.cmp(&right.owner_package))
        });
        ordered_pipelines.into_iter()
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use pill_engine::Resource;

    #[test]
    fn a_new_manager_has_no_pipeline() {
        assert_eq!(RenderingManager::new().pipeline(), None);
    }

    /// A manager nobody configured starts at the engine's own background, and
    /// setting one moves the value both renderers clear to.
    #[test]
    fn the_background_starts_at_the_engine_default_and_can_be_set() {
        let mut rendering_manager = RenderingManager::new();
        assert_eq!(
            rendering_manager.background(),
            pill_renderer_api::DEFAULT_BACKGROUND
        );

        rendering_manager.set_background([0.2, 0.3, 0.4, 1.0]);
        assert_eq!(rendering_manager.background(), [0.2, 0.3, 0.4, 1.0]);
    }

    #[test]
    fn setting_and_clearing_the_pipeline_moves_one_handle() {
        let pipeline = Handle::from_raw(3, 1);
        let mut rendering_manager = RenderingManager::new();

        rendering_manager.set_pipeline(pipeline);
        assert_eq!(rendering_manager.pipeline(), Some(pipeline));

        rendering_manager.clear();
        assert_eq!(rendering_manager.pipeline(), None);
    }

    /// Appended pipelines run by order, then by package name, and the same
    /// package replaces its own entry.
    #[test]
    fn appended_pipelines_run_by_order_then_owner() {
        let mut rendering_manager = RenderingManager::new();
        rendering_manager.set_append_pipeline(
            "late",
            Handle::from_raw(1, 1),
            PassSurfaces::Every,
            900,
        );
        rendering_manager.set_append_pipeline(
            "early",
            Handle::from_raw(2, 1),
            PassSurfaces::Every,
            100,
        );
        rendering_manager.set_append_pipeline(
            "early",
            Handle::from_raw(3, 1),
            PassSurfaces::Every,
            100,
        );

        let owners_in_run_order: Vec<&str> = rendering_manager
            .append_pipelines()
            .map(|entry| entry.owner_package.as_str())
            .collect();
        assert_eq!(
            owners_in_run_order,
            ["early", "late"],
            "order first, one entry per package"
        );
        assert_eq!(
            rendering_manager
                .append_pipelines()
                .next()
                .map(|entry| entry.pipeline),
            Some(Handle::from_raw(3, 1)),
            "the second call from one package replaced the first"
        );

        rendering_manager.set_append_pipeline(
            "also-early",
            Handle::from_raw(4, 1),
            PassSurfaces::Every,
            100,
        );
        let owners_after_the_extra_append: Vec<&str> = rendering_manager
            .append_pipelines()
            .map(|entry| entry.owner_package.as_str())
            .collect();
        assert_eq!(
            owners_after_the_extra_append,
            ["also-early", "early", "late"],
            "equal orders go by package name"
        );
    }

    /// Clearing one package's appended pipeline leaves every other package's
    /// alone.
    #[test]
    fn clearing_an_appended_pipeline_keeps_the_others() {
        let mut rendering_manager = RenderingManager::new();
        rendering_manager.set_append_pipeline(
            "first",
            Handle::from_raw(1, 1),
            PassSurfaces::EditorViews,
            10,
        );
        rendering_manager.set_append_pipeline(
            "second",
            Handle::from_raw(2, 1),
            PassSurfaces::Every,
            20,
        );

        rendering_manager.clear_append_pipeline("first");

        let owner_surface_pairs: Vec<(&str, PassSurfaces)> = rendering_manager
            .append_pipelines()
            .map(|entry| (entry.owner_package.as_str(), entry.surfaces))
            .collect();
        assert_eq!(owner_surface_pairs, [("second", PassSurfaces::Every)]);
    }

    /// The manager declares the file that defines its layout, so a reload that
    /// changes the fields drops the value instead of reading it.
    #[test]
    fn the_manager_declares_its_layout_sources() {
        assert_eq!(
            <RenderingManager as Resource>::layout_sources(),
            Some(&["rendering_manager.rs"][..])
        );
    }

    #[test]
    fn the_resource_crosses_the_module_boundary_by_name() {
        assert_eq!(
            RenderingManager::shared_name(),
            Some("pill_rendering::RenderingManager")
        );
        assert_eq!(
            RenderingManager::former_shared_names(),
            ["pill_master_renderer::RenderingManager"],
            "a snapshot taken before the rename still finds the manager"
        );
    }

    #[test]
    fn a_play_session_can_copy_the_manager() {
        // Play copies every resource it restores on Stop, so a resource the
        // engine cannot copy refuses the session by name.
        let erased_manager = pill_engine::resource::ErasedResource::new(RenderingManager::new());
        assert!(RenderingManager::clone_erased(&erased_manager).is_some());
    }

    /// A pipeline the game sets during a session is the session's: Stop puts
    /// the editor's selection back.
    #[test]
    fn a_pipeline_set_during_a_play_session_is_reverted_on_stop() {
        let mut engine = pill_engine::Engine::new();
        engine.set_run_mode(pill_engine::RunMode::Editing);
        engine.world_mut().insert_resource(RenderingManager::new());

        engine.enter_play().expect("the manager is copyable");
        let pipeline = Handle::from_raw(5, 2);
        engine
            .world_mut()
            .get_resource_mut::<RenderingManager>()
            .expect("the manager is live")
            .set_pipeline(pipeline);
        assert_eq!(
            engine
                .world()
                .get_resource::<RenderingManager>()
                .and_then(RenderingManager::pipeline),
            Some(pipeline)
        );

        assert!(engine.exit_play(), "the session ends");

        assert_eq!(
            engine
                .world()
                .get_resource::<RenderingManager>()
                .and_then(RenderingManager::pipeline),
            None,
            "Stop puts the edit world's pipeline selection back"
        );
    }
}
