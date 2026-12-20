//! # Responsibilities
//! - Draws with the engine's pipeline, and turns its effects on and off with K, F, M and X.

// External crates
use pill_engine::{system, Input, KeyCode, Res, ResMut, Resource, SystemError, World};
use pill_renderer_api::pipeline::{set_pipeline, ActivePipeline};
use pill_rendering_core::default_pipeline::{engine_pipeline, PipelineOptions};
use pill_rendering_core::passes::{
    DepthOfFieldSettings, FxaaSettings, MotionBlurSettings, SunShadowSettings,
};

/// The street is long, so its shadows reach farther than the engine's and stay as sharp.
fn sun_shadow() -> SunShadowSettings {
    SunShadowSettings {
        map_size: 4096,
        distance: 60.0,
        ..Default::default()
    }
}

/// What the pipeline in use draws with.
pub struct Look(PipelineOptions);

impl Resource for Look {}

/// Sets the pipeline: the sun's shadow and smooth edges, no focus or motion blur.
pub(crate) fn insert_state(world: &mut World) -> Result<(), String> {
    let options = PipelineOptions {
        sun_shadow: Some(sun_shadow()),
        fxaa: Some(FxaaSettings::default()),
        ..Default::default()
    };
    world.insert_resource(Look(options));
    set_pipeline(world, engine_pipeline(options)).map_err(|error| error.to_string())
}

/// Builds the pipeline anew when one of the keys goes down.
#[system(name = "bistro_look", order = 508)]
pub(crate) fn look_system(
    input: Res<Input>,
    mut look: ResMut<Look>,
    mut active: ResMut<ActivePipeline>,
) -> Result<(), SystemError> {
    let (Some(input), Some(mut look), Some(mut active)) =
        (input.get(), look.get_mut(), active.get_mut())
    else {
        return Ok(());
    };
    let mut options = look.0;
    if input.key_pressed(KeyCode::KeyK) {
        toggle(&mut options.sun_shadow, sun_shadow());
    }
    if input.key_pressed(KeyCode::KeyF) {
        toggle(&mut options.depth_of_field, DepthOfFieldSettings::default());
    }
    if input.key_pressed(KeyCode::KeyM) {
        toggle(&mut options.motion_blur, MotionBlurSettings::default());
    }
    if input.key_pressed(KeyCode::KeyX) {
        toggle(&mut options.fxaa, FxaaSettings::default());
    }
    if options == look.0 {
        return Ok(());
    }
    look.0 = options;
    if let Err(error) = active.set(engine_pipeline(options)) {
        pill_core::error!(target: "project", "the pipeline is refused: {error}");
    }
    Ok(())
}

fn toggle<T>(option: &mut Option<T>, settings: T) {
    *option = match option {
        Some(_) => None,
        None => Some(settings),
    };
}
