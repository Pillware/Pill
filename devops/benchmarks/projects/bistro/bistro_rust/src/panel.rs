//! # Responsibilities
//! - Draws the "Bistro" panel: the hour, the sun, the rain, and the effects of the pipeline.

// External crates
use pill_core::math::Vector2f;
use pill_engine::{system, Input, Query, Res, ResMut, SystemError};
use pill_project_ui::{egui, GameUi, InputFrame, UiFrameSlot, PRIMARY_SURFACE};
use pill_rendering::WetnessComponent;

// Current crate
use crate::hour::{self, Hour};
use crate::look::{self, Look};

/// Pixels of a point. The engine does not tell a project its monitor's scale.
const SCALE: f32 = if cfg!(target_os = "macos") { 2.0 } else { 1.0 };
/// The part of the window that the panel may cover, in points.
const ROOM: Vector2f = Vector2f::new(800.0, 600.0);

/// Draws the panel and changes what the user changes in it, before the systems that use it.
#[system(name = "bistro_panel", order = 506)]
pub(crate) fn panel_system(
    input: Res<Input>,
    mut game_ui: ResMut<GameUi>,
    mut frame: ResMut<UiFrameSlot>,
    mut hour: ResMut<Hour>,
    mut look: ResMut<Look>,
    mut rain: Query<&mut WetnessComponent>,
) -> Result<(), SystemError> {
    let (Some(input), Some(mut game_ui), Some(mut frame), Some(mut hour), Some(mut look)) = (
        input.get(),
        game_ui.get_mut(),
        frame.get_mut(),
        hour.get_mut(),
        look.get_mut(),
    ) else {
        return Ok(());
    };
    let input = InputFrame::capture(input);
    game_ui.run(&mut frame, &input, ROOM, SCALE, PRIMARY_SURFACE, |ui| {
        egui::Window::new("Bistro")
            .default_open(false)
            .vscroll(true)
            .show(ui.ctx(), |ui| {
                hour::controls(ui, &mut hour);
                for mut rain in rain.iter_mut() {
                    ui.add(egui::Slider::new(&mut rain.amount, 0.0..=1.0).text("Wet (P)"));
                }
                ui.separator();
                look::controls(ui, &mut look);
            });
    });
    Ok(())
}
