//! The cube example for the ESP32-C6.
//!
//! # Responsibilities
//!
//! - Log `hello` once, when the project starts.
//! - Built with `rendering`, build the cube's mesh and material in code and add
//!   the camera, the light and the cube to the world ([`setup`]), spin it every
//!   frame ([`spin_cube_system`]), and register the ST7789 display the frames go
//!   to ([`st7789_display_driver`]).
//!
//! # Design
//!
//! Without `rendering` the board has no display output, so the serial console
//! is the only thing a run shows. Every line starts with `[cube_esp32]`, which
//! is how you find the project's own lines between ESP-IDF's boot log and the
//! engine's.
//!
//! The renderer belongs to the frontend, not to this project. Each frame it
//! draws the scene this world describes into its own RGB565 buffer, then lends
//! those pixels to the output registered here. This file says what to draw; the
//! display driver says how the pixels reach the glass, and never draws a pixel
//! itself.
//!
//! The project logs nothing per frame: a console write waits until its bytes
//! are on the wire, so a line every frame costs the board time it could spend
//! drawing. The runtime's heartbeat says
//! the frame loop is alive, and the engine's frame breakdown says where the
//! time goes, both on a slow beat.
//!
//! The mesh and the material are built in code rather than read from `res`, so
//! the device image needs no asset pack and no file system.
//!
//! The display exists only in the device build (`target_os = "espidf"`). A
//! desktop build with this feature still builds the scene, but registers no
//! output, so nothing shows it; without the feature the project is only the
//! greeting.

// External crates
use pill_engine::*;

/// The renderer's components, assets and the panel output contract: what the
/// `rendering` feature draws with.
#[cfg(feature = "rendering")]
use pill_engine::{system, AssetManager, Query, Res, SystemError, Time, World};
#[cfg(feature = "rendering")]
use pill_rendering::{
    CameraComponent, DirectionalLightComponent, Material, Mesh, MeshRendererComponent, MeshVertex,
    TransformComponent,
};

/// The ST7789 display the cube is shown on, which only the device build has.
#[cfg(all(feature = "rendering", target_os = "espidf"))]
pub mod st7789_display_driver;

/// Logs the start-up greeting and, built with `rendering`, sets up the cube and
/// its display.
///
/// Returns `0`, or `1` after logging why the cube or its display could not be
/// set up. The host treats any non-zero status as a failed initialization.
#[pill_project]
pub fn init(engine: &mut Engine) -> u32 {
    tracing::info!("[cube_esp32] hello");
    #[cfg(feature = "rendering")]
    if let Err(error) = setup(engine) {
        tracing::error!("[cube_esp32] rendering setup failed: {error}");
        return 1;
    }
    #[cfg(not(feature = "rendering"))]
    let _ = engine;
    0
}

// =============================================================================
// Constants
// =============================================================================

/// Spin speed around X, Y and Z, in radians per second: the desktop cube's.
#[cfg(feature = "rendering")]
pub const SPIN_RATES_RADIANS_PER_SECOND: [f32; 3] = [0.6, 1.0, 0.3];

/// Where the camera stands: on +Z, looking down -Z at the cube. Closer than the
/// desktop cube's camera, so the cube fills more of a small panel.
#[cfg(feature = "rendering")]
const CAMERA_TRANSLATION: [f32; 3] = [0.0, 0.0, 3.0];

/// The cube's colour, as sRGB channels in `0.0..=1.0`: an orange that stays
/// readable on a small panel in daylight.
#[cfg(feature = "rendering")]
const CUBE_COLOUR: [f32; 3] = [1.0, 0.55, 0.1];

/// The material slot both renderers read a surface's base colour from.
#[cfg(feature = "rendering")]
const BASE_COLOUR_SLOT: &str = "pbr_base";

/// The six faces of the unit cube, as `(normal, tangent, bitangent)`.
///
/// Each face's corners are its centre plus or minus half a tangent and half a
/// bitangent. The tangent crossed with the bitangent is the normal, so the
/// corners in the order [`cube_mesh`] takes them wind counter-clockwise when
/// seen from outside.
#[cfg(feature = "rendering")]
const CUBE_FACES: [([f32; 3], [f32; 3], [f32; 3]); 6] = [
    ([1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]),
    ([-1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]),
    ([0.0, 1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]),
    ([0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
    ([0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
    ([0.0, 0.0, -1.0], [-1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
];

// =============================================================================
// Free Functions
// =============================================================================

/// Registers the renderer's data, adds the camera, the light and the cube, and,
/// on the ESP32-C6, registers the display the frames go to.
///
/// # Errors
///
/// Returns why the scene could not be built - the world has no asset store, or
/// an entity could not be created - or why the display did not start.
#[cfg(feature = "rendering")]
pub fn setup(engine: &mut Engine) -> Result<(), String> {
    // Step 1: the renderer's components, asset types and the resources its
    // frame system reads.
    let status = pill_rendering::register(engine);
    if status != 0 {
        return Err(format!(
            "the renderer's data failed to register with status {status}"
        ));
    }
    // Step 2: the camera and the cube.
    create_scene(engine.world_mut())?;
    // Step 3: the display, on the board only.
    #[cfg(target_os = "espidf")]
    {
        use crate::st7789_display_driver::{
            free_heap, St7789Display, DISPLAY_BYTE_ORDER, DISPLAY_HEIGHT, DISPLAY_WIDTH,
            PRESENT_MODE,
        };

        let display = St7789Display::take()
            .map_err(|error| format!("the ST7789 display did not start: {error}"))?;
        let transfer_bytes = display.transfer_bytes();
        #[allow(unreachable_code)]
        let transfer_bytes = display.transfer_bytes();
        engine
            .world_mut()
            .insert_resource(pill_rendering::PanelOutputSlot::new(display));
        // The renderer's two buffers are allocated next, and each needs one
        // free block of `width * height * 2` bytes, so the free heap and its
        // longest block are what decide whether the display can run. The
        // settings say how the frames will reach the glass.
        let (free_bytes, largest_free_block_bytes) = free_heap();
        pill_engine::tracing::info!(
            "[cube_esp32] display ready | width={} height={} byte_order={:?} present_mode={:?} transfer_bytes={} free_heap_bytes={} largest_free_block_bytes={}",
            DISPLAY_WIDTH,
            DISPLAY_HEIGHT,
            DISPLAY_BYTE_ORDER,
            PRESENT_MODE,
            transfer_bytes,
            free_bytes,
            largest_free_block_bytes
        );
    }
    Ok(())
}

/// Adds the camera, the light, then the cube with its mesh and material, unless
/// the world already has them.
///
/// The check keeps a second `init` - what a desktop hot reload runs - from
/// adding a second cube.
///
/// # Errors
///
/// Returns the engine's entity-creation error as text, or a message when the
/// world has no `AssetManager` resource.
#[cfg(feature = "rendering")]
fn create_scene(world: &mut World) -> Result<(), String> {
    // Step 1: the camera.
    if Query::<&CameraComponent>::new(world)
        .iter_mut()
        .next()
        .is_none()
    {
        world
            .create_entity()
            .with(CameraComponent::default())
            .with(TransformComponent {
                translation: CAMERA_TRANSLATION,
                ..Default::default()
            })
            .build()
            .map_err(|error| error.to_string())?;
    }

    // Step 2: the scene's light, aimed down and toward the camera the way the
    // renderer's key light used to shine. A scene is lit only by what it
    // declares, so without it the cube draws black.
    if Query::<&DirectionalLightComponent>::new(world)
        .iter_mut()
        .next()
        .is_none()
    {
        let travel_direction = glam::Vec3::new(-0.5, -0.6, -1.0).normalize();
        let rotation = glam::Quat::from_rotation_arc(glam::Vec3::NEG_Z, travel_direction);
        world
            .create_entity()
            .with(TransformComponent {
                rotation: rotation.to_array(),
                ..Default::default()
            })
            .with(DirectionalLightComponent::default())
            .build()
            .map_err(|error| error.to_string())?;
    }

    // Step 3: the cube, with its mesh and material added to the asset store.
    if Query::<&MeshRendererComponent>::new(world)
        .iter_mut()
        .next()
        .is_none()
    {
        let asset_manager = world
            .get_resource_mut::<AssetManager>()
            .ok_or("the engine AssetManager resource is missing")?;
        let mesh_handle = asset_manager.add(cube_mesh());
        let material_handle = asset_manager.add(
            Material::builder("cube")
                .color_parameter(BASE_COLOUR_SLOT, CUBE_COLOUR)
                .build(),
        );
        world
            .create_entity()
            .with(TransformComponent::default())
            .with(
                MeshRendererComponent::builder()
                    .mesh(&mesh_handle)
                    .material(&material_handle)
                    .build(),
            )
            .build()
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// The unit cube, centred on the origin: four corners and two triangles per
/// face, so every face carries its own normal.
#[cfg(feature = "rendering")]
fn cube_mesh() -> Mesh {
    let mut vertices = Vec::with_capacity(CUBE_FACES.len() * 4);
    let mut indices = Vec::with_capacity(CUBE_FACES.len() * 6);
    for (normal, tangent, bitangent) in CUBE_FACES {
        let first_index = vertices.len() as u32;
        // Corners counter-clockwise from the face's lower left, seen from
        // outside, with the texture coordinates that go with them.
        for (tangent_side, bitangent_side, texture_coordinates) in [
            (-0.5, -0.5, [0.0, 1.0]),
            (0.5, -0.5, [1.0, 1.0]),
            (0.5, 0.5, [1.0, 0.0]),
            (-0.5, 0.5, [0.0, 0.0]),
        ] {
            let position = std::array::from_fn(|axis| {
                normal[axis] * 0.5 + tangent[axis] * tangent_side + bitangent[axis] * bitangent_side
            });
            vertices.push(MeshVertex {
                position,
                texture_coordinates,
                normal,
                tangent,
                bitangent,
            });
        }
        indices.extend([0, 1, 2, 0, 2, 3].map(|corner| first_index + corner));
    }
    Mesh::from_data("cube", vertices, indices)
}

/// Spins every drawn entity around X, Y and Z.
///
/// The rotation is scaled by the time the frame took, so the cube turns at the
/// same speed whatever frame rate the panel reaches.
#[cfg(feature = "rendering")]
#[system(name = "spin_cube")]
fn spin_cube_system(
    time: Res<Time>,
    mut drawn_entities: Query<(&mut TransformComponent, &MeshRendererComponent)>,
) -> Result<(), SystemError> {
    let Some(time) = time.get() else {
        return Ok(());
    };
    let delta_seconds = time.delta_seconds();
    let [x, y, z] = SPIN_RATES_RADIANS_PER_SECOND;
    let frame_rotation = glam::Quat::from_euler(
        glam::EulerRot::XYZ,
        x * delta_seconds,
        y * delta_seconds,
        z * delta_seconds,
    );
    for (mut transform, _) in drawn_entities.iter_mut() {
        let current_rotation = glam::Quat::from_array(
            pill_engine::common_components::rotation_or_identity(transform.rotation),
        );
        transform.rotation = (frame_rotation * current_rotation).normalize().to_array();
    }
    Ok(())
}
