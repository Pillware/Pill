//! # Responsibilities
//! - Draws with the engine's pipeline, and turns its effects, its views and the rain on and off.

// External crates
use pill_engine::{system, Input, KeyCode, Query, Res, ResMut, Resource, SystemError, World};
use pill_project_ui::egui;
use pill_renderer_api::pipeline::{set_pipeline, ActivePipeline};
use pill_rendering::WetnessComponent;
use pill_rendering_core::default_pipeline::{engine_pipeline, PipelineOptions};
use pill_rendering_core::passes::{
    ExposureSettings, GlobalIlluminationSettings, LampShadowSettings, ReflectionsSettings,
    ShadingView, SunShadowSettings,
};

/// Room for the shadows of a hundred lamps.
fn lamp_shadows() -> LampShadowSettings {
    LampShadowSettings {
        atlas_size: 4096,
        ..Default::default()
    }
}

/// Grids that reach 28 m around the camera in detail, and over the whole street without.
fn global_illumination() -> GlobalIlluminationSettings {
    GlobalIlluminationSettings {
        spacings: [2.0, 6.0, 9.0, 15.0],
        ..Default::default()
    }
}

/// Makes the shade of a low sun bright enough to see, and leaves the night darker than the day.
fn exposure() -> ExposureSettings {
    ExposureSettings {
        darkest: -5.0,
        ..Default::default()
    }
}

/// What the picture shows.
#[derive(Clone, Copy)]
enum View {
    Whole,
    Shading(ShadingView),
    Reflections,
}

/// The views in the order that V goes through them.
#[rustfmt::skip]
const VIEWS: [(&str, View); 7] = [
    ("Whole picture",         View::Whole),
    ("Light",                 View::Shading(ShadingView::Lighting)),
    ("Light and normal maps", View::Shading(ShadingView::DetailLighting)),
    ("Base colour",           View::Shading(ShadingView::Unlit)),
    ("Number of lamps",       View::Shading(ShadingView::LampCount)),
    ("Bounced light",         View::Shading(ShadingView::Bounced)),
    ("Reflections",           View::Reflections),
];

/// What the keys and the panel change, and the options of the pipeline in use.
pub struct Look {
    shadows: bool,
    global_illumination: bool,
    probes: bool,
    reflections: bool,
    ambient_occlusion: bool,
    bloom: bool,
    eye_adaptation: bool,
    depth_of_field: bool,
    motion_blur: bool,
    fxaa: bool,
    view: usize,
    in_use: PipelineOptions,
}

impl Resource for Look {}

/// The key and the name of each effect, and the switch that turns it on and off.
type Effect = (KeyCode, &'static str, fn(&mut Look) -> &mut bool);
#[rustfmt::skip]
const EFFECTS: [Effect; 10] = [
    (KeyCode::KeyK, "Shadows (K)",             |look| &mut look.shadows),
    (KeyCode::KeyG, "Global illumination (G)", |look| &mut look.global_illumination),
    (KeyCode::KeyN, "Its light probes (N)",    |look| &mut look.probes),
    (KeyCode::KeyR, "Reflections (R)",         |look| &mut look.reflections),
    (KeyCode::KeyO, "Ambient occlusion (O)",   |look| &mut look.ambient_occlusion),
    (KeyCode::KeyB, "Bloom (B)",               |look| &mut look.bloom),
    (KeyCode::KeyT, "Eye adaptation (T)",      |look| &mut look.eye_adaptation),
    (KeyCode::KeyF, "Depth of field (F)",      |look| &mut look.depth_of_field),
    (KeyCode::KeyM, "Motion blur (M)",         |look| &mut look.motion_blur),
    (KeyCode::KeyX, "FXAA (X)",                |look| &mut look.fxaa),
];

impl Look {
    /// Every effect of the street, without the two of a camera: focus and motion blur.
    fn first() -> Self {
        Self {
            shadows: true,
            global_illumination: true,
            probes: false,
            reflections: true,
            ambient_occlusion: true,
            bloom: true,
            eye_adaptation: true,
            depth_of_field: false,
            motion_blur: false,
            fxaa: true,
            view: 0,
            in_use: PipelineOptions::default(),
        }
    }

    fn options(&self) -> PipelineOptions {
        let view = VIEWS[self.view].1;
        let reflections = ReflectionsSettings {
            is_alone: matches!(view, View::Reflections),
            ..Default::default()
        };
        let mut options = PipelineOptions {
            sun_shadow: self.shadows.then(SunShadowSettings::default),
            lamp_shadows: self.shadows.then(lamp_shadows),
            ambient_occlusion: self.ambient_occlusion.then(Default::default),
            global_illumination: self.global_illumination.then(global_illumination),
            probe_view: self.probes,
            reflections: (self.reflections || reflections.is_alone).then_some(reflections),
            depth_of_field: self.depth_of_field.then(Default::default),
            motion_blur: self.motion_blur.then(Default::default),
            exposure: self.eye_adaptation.then(exposure),
            fxaa: self.fxaa.then(Default::default),
            ..Default::default()
        };
        if let View::Shading(view) = view {
            options.shading_view = Some(view);
        }
        if !self.bloom {
            options.bloom.strength = 0.0;
        }
        options
    }
}

/// Sets the pipeline that the project starts with.
pub(crate) fn insert_state(world: &mut World) -> Result<(), String> {
    let mut look = Look::first();
    let options = look.options();
    look.in_use = options;
    world.insert_resource(look);
    set_pipeline(world, engine_pipeline(options)).map_err(|error| error.to_string())
}

/// The panel's switches for the effects, and its list of views.
pub(crate) fn controls(ui: &mut egui::Ui, look: &mut Look) {
    for (_, name, switch) in EFFECTS {
        ui.checkbox(switch(look), name);
    }
    let views = egui::ComboBox::from_label("View (V)");
    views.show_index(ui, &mut look.view, VIEWS.len(), |view| VIEWS[view].0);
}

/// Changes what the keys change, and builds the pipeline anew when the keys or the panel did.
#[system(name = "bistro_look", order = 508)]
pub(crate) fn look_system(
    input: Res<Input>,
    mut look: ResMut<Look>,
    mut active: ResMut<ActivePipeline>,
    mut rain: Query<&mut WetnessComponent>,
) -> Result<(), SystemError> {
    let (Some(input), Some(mut look), Some(mut active)) =
        (input.get(), look.get_mut(), active.get_mut())
    else {
        return Ok(());
    };
    if input.key_pressed(KeyCode::KeyP) {
        for mut rain in rain.iter_mut() {
            rain.amount = if rain.amount > 0.0 { 0.0 } else { 1.0 };
        }
    }
    for (key, _, switch) in EFFECTS {
        if input.key_pressed(key) {
            let is_on = switch(&mut look);
            *is_on = !*is_on;
        }
    }
    if input.key_pressed(KeyCode::KeyV) {
        look.view = (look.view + 1) % VIEWS.len();
    }

    let options = look.options();
    if options == look.in_use {
        return Ok(());
    }
    look.in_use = options;
    if let Err(error) = active.set(engine_pipeline(options)) {
        pill_core::error!(target: "project", "the pipeline is refused: {error}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reflections_alone_keep_the_other_effects() {
        let mut look = Look::first();
        look.reflections = false;
        look.view = VIEWS.len() - 1;
        let options = look.options();
        assert!(options
            .reflections
            .is_some_and(|settings| settings.is_alone));
        assert!(options.ambient_occlusion.is_some());
    }
}
