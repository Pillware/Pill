//! # Responsibilities
//! - Keeps the hour of the day, which `[`, `]` and the panel change, and lights the scene for it.

// Standard library
use std::f32::consts::PI;

// External crates
use glam::{EulerRot, Quat};
use pill_engine::{
    component, system, AssetManager, Handle, Input, KeyCode, Query, Res, ResMut, Resource,
    SystemError, Time, World,
};
use pill_project_ui::egui;
use pill_rendering::{
    DirectionalLightComponent, Material, MaterialParameter, PointLightComponent, TransformComponent,
};

/// The hour that the scene starts at.
pub(crate) const START: f32 = 17.5;
const HOURS_PER_PRESS: f32 = 0.5;
/// Two days, so that the panel's slider goes through a whole night.
const HOURS: f32 = 48.0;

/// The light at some hours: of the moon until 6:00 and from 18:15 on, else of the sun. The azimuth
/// is the sun's, clockwise from the scene's -Z, and the moon stands across from it: past 90° up.
#[rustfmt::skip]
const DAY: [[f32; 9]; 14] = [
    // hour, azimuth, elevation, red, green, blue, intensity, sky, share of the lamps
    [ 0.0,   -6.5, 132.2,  0.62, 0.72, 1.0,   0.8,  0.02,  1.0],
    [ 3.0,   52.2, 145.4,  0.62, 0.72, 1.0,   0.8,  0.02,  1.0],
    [ 5.5,   81.4, 171.4,  0.62, 0.72, 1.0,   0.8,  0.13,  1.0],
    [ 6.0,   87.2, 176.6,  0.62, 0.72, 1.0,   0.0,  0.15,  0.5],
    [ 6.0,   87.2,   0.0,  1.0,  0.38, 0.07,  0.0,  0.15,  0.5],
    [ 7.0,  101.6,   5.1,  1.0,  0.46, 0.18,  1.1,  0.29,  0.0],
    [ 9.0,  130.3,  22.2,  1.0,  0.61, 0.41,  3.2,  0.57,  0.0],
    [12.0,  173.5,  47.9,  1.0,  0.85, 0.76,  4.0,  1.0,   0.0],
    [16.0,  235.9,  18.2,  1.0,  0.54, 0.3,   2.9,  0.6,   0.0],
    [17.5,  259.3,   7.0,  1.0,  0.42, 0.13,  1.5,  0.45,  0.0],
    [18.25, 269.7,   0.0,  1.0,  0.38, 0.07,  0.0,  0.36,  1.0],
    [18.25, 269.7, 180.0,  0.62, 0.72, 1.0,   0.0,  0.36,  1.0],
    [20.0,  287.8, 161.3,  0.62, 0.72, 1.0,   0.8,  0.02,  1.0],
    [24.0,  353.5, 132.2,  0.62, 0.72, 1.0,   0.8,  0.02,  1.0],
];

/// What the glow of the materials is multiplied by.
const DAY_GLOW: f32 = 0.5;
const NIGHT_GLOW: f32 = 50.0;

/// A lamp of this intensity at night. `seed` gives each lamp a flicker of its own.
#[component]
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NightLamp {
    pub intensity: f32,
    pub seed: u32,
}

/// The sky's material, and its rotation in degrees for a sun in the north.
#[derive(Clone, Copy)]
pub struct Sky {
    pub material: Handle<Material>,
    pub rotation: f32,
}

/// The hour, how far the sun's path is turned and what its light is multiplied by, and the
/// materials that change with them. `glowing` has the colour that each glows in by itself.
pub struct Hour {
    hour: f32,
    turn_degrees: f32,
    sunlight: f32,
    has_changed: bool,
    sky: Option<Sky>,
    glowing: Vec<(Handle<Material>, [f32; 3])>,
}

impl Resource for Hour {}

/// Starts the day of a scene that is in the World.
pub(crate) fn insert_state(
    world: &mut World,
    sky: Option<Sky>,
    glowing: Vec<(Handle<Material>, [f32; 3])>,
) {
    world.insert_resource(Hour {
        hour: START,
        turn_degrees: 0.0,
        sunlight: 1.0,
        has_changed: true,
        sky,
        glowing,
    });
}

/// The panel's sliders for the hour and the sun.
pub(crate) fn controls(ui: &mut egui::Ui, state: &mut Hour) {
    let hour = egui::Slider::new(&mut state.hour, 0.0..=HOURS)
        .custom_formatter(|hour, _| {
            let minutes = (hour * 60.0).round() as u32;
            format!("{:02}:{:02}", minutes / 60 % 24, minutes % 60)
        })
        .text("Hour ([ ])");
    let turn = egui::Slider::new(&mut state.turn_degrees, 0.0..=360.0)
        .suffix("°")
        .text("Sun rotation");
    let sunlight = egui::Slider::new(&mut state.sunlight, 0.0..=5.0).text("Sun intensity");
    for slider in [hour, turn, sunlight] {
        state.has_changed |= ui.add(slider).changed();
    }
    let elevation = light_at(state.hour)[2];
    ui.label(format!(
        "{:.0}° above the horizon",
        elevation.min(180.0 - elevation)
    ));
}

/// The row of [`DAY`] for an hour, mixed from the two around it.
pub(crate) fn light_at(hour: f32) -> [f32; 9] {
    let hour = hour.rem_euclid(24.0);
    let next = DAY.partition_point(|row| row[0] <= hour);
    let (from, to) = (DAY[next - 1], DAY[next]);
    let share = (hour - from[0]) / (to[0] - from[0]);
    std::array::from_fn(|column| from[column] + (to[column] - from[column]) * share)
}

/// Changes the hour and everything that follows it.
#[system(name = "bistro_hour", order = 507)]
pub(crate) fn hour_system(
    input: Res<Input>,
    time: Res<Time>,
    mut hour: ResMut<Hour>,
    mut assets: ResMut<AssetManager>,
    mut suns: Query<(&mut TransformComponent, &mut DirectionalLightComponent)>,
    mut lamps: Query<(&mut PointLightComponent, &NightLamp)>,
) -> Result<(), SystemError> {
    let (Some(input), Some(time), Some(mut state), Some(mut assets)) =
        (input.get(), time.get(), hour.get_mut(), assets.get_mut())
    else {
        return Ok(());
    };
    let presses = f32::from(input.key_pressed(KeyCode::BracketRight))
        - f32::from(input.key_pressed(KeyCode::BracketLeft));
    if presses != 0.0 {
        state.hour = (state.hour + presses * HOURS_PER_PRESS).rem_euclid(HOURS);
        state.has_changed = true;
        pill_core::info!(target: "project", "[bistro] hour {}", state.hour % 24.0);
    }

    let [_, azimuth, elevation, red, green, blue, intensity, exposure, night] =
        light_at(state.hour);
    let azimuth = azimuth + state.turn_degrees;
    for (mut light, lamp) in lamps.iter_mut() {
        let speed = 2.0 + (lamp.seed % 5) as f32;
        let flicker = (time.elapsed_seconds() * speed + lamp.seed as f32).sin();
        light.intensity = lamp.intensity * night * (0.95 + 0.05 * flicker);
    }
    // The renderer uploads a material again after every write.
    if !std::mem::take(&mut state.has_changed) {
        return Ok(());
    }

    let (turn, pitch) = (PI - azimuth.to_radians(), -elevation.to_radians());
    for (mut place, mut light) in suns.iter_mut() {
        place.rotation = Quat::from_euler(EulerRot::YXZ, turn, pitch, 0.0).to_array();
        light.color = [red, green, blue];
        light.intensity = intensity * state.sunlight;
    }
    let mut set = |material: Handle<Material>, name: &str, value| {
        if let Some(material) = assets.get_mut(material) {
            material.parameters.insert(name.to_owned(), value);
        }
    };
    if let Some(Sky { material, rotation }) = state.sky {
        let exposure = MaterialParameter::Scalar(exposure);
        set(material, "sky_exposure", exposure);
        let rotation = MaterialParameter::Scalar(rotation - azimuth);
        set(material, "sky_rotation", rotation);
    }
    let glow = DAY_GLOW + (NIGHT_GLOW - DAY_GLOW) * night;
    for &(material, color) in &state.glowing {
        let color = MaterialParameter::Color(color.map(|channel| channel * glow));
        set(material, "pbr_emissive", color);
    }
    Ok(())
}
