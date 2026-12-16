//! A cube floating over a ground plane: the renderer's ray tracing layer fills
//! the shadow role on the matte plane and the reflection role on the mirror
//! cube.
//!
//! # Responsibilities
//!
//! - Load `res/models/cube.obj` and two materials through the project's asset
//!   store: `cube.material` for the plane and `cube_mirror.material` for the
//!   cube.
//! - Place the camera, the light, the ground plane and the two mirror cubes, so
//!   the light throws the cubes' shadows across the plane where the camera can
//!   see them, and so each cube stands in the other's reflection.
//! - Insert the two switches the keys write, so each role can be turned off and
//!   on while the scene runs ([`role_switches`]).
//!
//! # Design
//!
//! The scene exists for the renderer's ray tracing path, and its shape is what
//! makes that path observable. A convex object cannot shadow itself, so the
//! cube alone traces to a mask with nothing shadowed in it: the plane it floats
//! over is the surface the shadow lands on, and the light comes from the side
//! the camera is on and high up, so the shadow falls to the left of the cube
//! and stays in frame.
//!
//! The two materials are what show the two roles apart, and both are chosen for
//! what the shader does with them. The ground is a polished dielectric: half
//! its light is diffuse, so a traced shadow still reads on it, and half is a
//! smooth reflection, so the cubes appear in the floor. The cubes are smooth
//! metal, where the reflection is the strongest term.
//!
//! Two cubes, not one, for the same reason. A reflection ray leaves the pixel
//! away from the camera, so a mirror face only shows what lies in front of it,
//! and a lone cube's faces point into empty space: the trace returns black and
//! the metal reads as a dark surface rather than a mirror. The second cube
//! stands between the camera and the first, so each cube appears in the other
//! and both appear in the floor.
//!
//! The cube's mesh is reused, scaled flat, for the plane rather than shipped as
//! a second model: the path only needs a lit surface to receive the shadow, and
//! the scale is a transform's, not a new asset's.
//!
//! The project's `project_settings.yaml` sets `ray_tracing` under the
//! renderer's build options, which is what makes the path exist in the built
//! module. Without it this scene traces nothing and the renderer's `ray
//! tracing` line says why.
//!
//! `init` runs again on every hot reload, against the live world. Both setup
//! steps can run twice without adding a second copy: the asset store hands back
//! an already-loaded path, and each entity is only added when the world has
//! none of that kind yet. So a reload finds the running scene.

// Standard library
use std::path::{Path, PathBuf};

// External crates
use pill_engine::{pill_project, AssetLoader, AssetManager, Engine, Handle, Query, World};
use pill_rendering::{
    AmbientLightComponent, CameraComponent, DirectionalLightComponent, Material, Mesh,
    MeshRendererComponent, RayTracedReflections, RayTracedShadows, Shader, SkyComponent, Texture,
    TransformComponent,
};

mod role_switches;

/// The path to the cube's model, relative to `res`.
const CUBE_MESH_PATH: &str = "models/cube.obj";

/// The path to the ground's material, relative to `res`. It is a polished
/// dielectric: half its light is diffuse, which is where a traced shadow still
/// reads, and half is a smooth reflection, which is where the cubes show up in
/// the floor.
const GROUND_MATERIAL_PATH: &str = "materials/cube.material";

/// The path to the smooth metal material, relative to `res`. The cubes wear it,
/// because a smooth surface is where a traced reflection reads.
const MIRROR_MATERIAL_PATH: &str = "materials/cube_mirror.material";

/// The three assets the scene draws with: the cube's mesh, and the two
/// materials - the ground's and the mirrors'.
type SceneAssets = (Handle<Mesh>, Handle<Material>, Handle<Material>);

/// The studio panorama the scene stands in, relative to `res`. Its `.meta`
/// declares it an `Equirect`, which is what makes the importer keep it as linear
/// half floats instead of decoding it to eight-bit colour.
const SKY_TEXTURE_PATH: &str = "textures/ferndale_studio_12_2k.hdr";

/// How bright the sky is drawn. The panorama is a studio with lamps in it, so its
/// own values run well above 1; this keeps the sky behind the cubes readable and
/// the light it gives the scene close to the fill light it replaces.
const SKY_EXPOSURE: f32 = 0.35;

/// The renderer's sky shader for an equirectangular panorama, by the asset name
/// it is installed under.
const SKY_SHADER_NAME: &str = "shaders/sky/sky_equirect_fragment.hlsl";

/// The texture slot the sky shaders read the panorama from.
const SKY_SLOT: &str = "sky";

/// The name the scene's sky material is stored under, so a reload finds the one
/// the previous generation built instead of building a second.
const SKY_MATERIAL_NAME: &str = "cube_rt_rust.sky";

/// Where the camera stands: above and in front of the cube, looking at it.
const CAMERA_TRANSLATION: [f32; 3] = [0.0, 1.6, 6.5];

/// What the camera aims at: the middle of the cube, rather than the middle of
/// the scene, so the shadow on the plane stays in frame below it.
const CAMERA_TARGET: [f32; 3] = [0.0, 0.3, 0.0];

/// How far the cube floats above the ground plane. A gap is what lets the
/// light put a shadow beside the cube instead of underneath it, where the cube
/// itself would hide it.
const CUBE_TRANSLATION: [f32; 3] = [0.0, 0.4, 0.0];

/// Where the ground plane sits. The cube's mesh is two units tall, so the
/// plane's top edge is at `-1.0` and the cube floats half a unit above it.
const GROUND_TRANSLATION: [f32; 3] = [0.0, -1.05, 0.0];

/// How flat and how wide the ground plane is: the cube's mesh squashed into a
/// slab, wide enough for the whole shadow to land on it.
const GROUND_SCALE: [f32; 3] = [4.0, 0.05, 4.0];

/// Where the second cube stands: to the right and *towards the camera*, so it
/// sits between the camera and the first cube.
///
/// That position is what makes the reflection read. A traced reflection shoots
/// from the pixel away from the camera, so a mirror face only shows what lies
/// in front of it: the first cube's front face reflects the second cube and the
/// plane, and the second cube's left face reflects the first cube back. One
/// mirror cube alone reflects empty space, which is a black reflection and
/// looks like a dark surface rather than a mirror.
const SECOND_CUBE_TRANSLATION: [f32; 3] = [2.3, -0.3, 1.9];

/// How big the second cube is: smaller than the first, so it reads as a
/// companion in the scene rather than a wall in front of the camera.
const SECOND_CUBE_SCALE: f32 = 0.7;

/// How far the second cube is turned around its up axis, in degrees. The turn
/// angles its left face at the camera and the first cube, so the two see each
/// other instead of standing edge to edge.
const SECOND_CUBE_YAW_DEGREES: f32 = 30.0;

/// The direction the scene's light travels: down, to the left and slightly away
/// from the camera, which puts the cube's shadow on the visible side of it.
const LIGHT_TRAVEL_DIRECTION: [f32; 3] = [-0.9, -1.2, -0.35];

/// How strong the scene's fill light is, so the shadowed part of the plane is
/// darker than the lit part without going black.
const AMBIENT_INTENSITY: f32 = 0.05;

/// How strong the key light is. Chosen so the lit plane sits in the middle of
/// the range rather than at white: a surface that clips to white has no room
/// left to show a reflection, because the shader adds the reflected colour to
/// what the light already produced.
const KEY_LIGHT_INTENSITY: f32 = 1.3;

/// Registers the renderer's data, loads the cube's files and builds the scene.
///
/// Returns `0` when the scene is ready, or `1` after logging why loading the
/// files or building the scene failed.
#[pill_project]
pub fn init(engine: &mut Engine) -> u32 {
    // Step 1: Register the renderer's data and point the asset store at this
    // project's `res`. The material names the PBR shader by guid, so the chain
    // has to be installed before the material is imported.
    pill_rendering::register(engine);
    AssetLoader::set_root(res_directory());

    // Step 2: Load the mesh and the two materials.
    let (mesh_handle, ground_material, mirror_material) = match load_assets(engine.world_mut()) {
        Ok(asset_handles) => asset_handles,
        Err(error) => {
            pill_engine::tracing::error!("asset loading failed: {error}");
            return 1;
        }
    };

    // Step 2b: Build the sky material from the panorama. A scene whose sky is
    // missing still draws, so a failure here is logged and the light and the
    // cubes are built anyway.
    let sky_material = match load_sky(engine.world_mut()) {
        Ok(material) => Some(material),
        Err(error) => {
            pill_engine::tracing::error!("sky loading failed: {error}");
            None
        }
    };

    // Step 3: Add the camera, the plane and the cubes to the world.
    if let Err(error) = create_scene(
        engine.world_mut(),
        &mesh_handle,
        &ground_material,
        &mirror_material,
    ) {
        pill_engine::tracing::error!("scene creation failed: {error}");
        return 1;
    }

    // Step 3b: Stand the scene in that sky, unless it already stands in one. The
    // renderer turns this component into the chain's sky pass, and the sky's own
    // radiance becomes the fill light the shaders read.
    if let Some(sky_material) = sky_material {
        let world = engine.world_mut();
        if Query::<&SkyComponent>::new(world)
            .iter_mut()
            .next()
            .is_none()
        {
            world
                .create_entity()
                .with(SkyComponent::new(sky_material))
                .build()
                .map_err(|error| error.to_string())
                .map(|_| ())
                .unwrap_or_else(|error| pill_engine::tracing::error!("sky entity failed: {error}"));
        }
    }

    // Step 4: Give both roles a switch the keys can flip. The renderer reads
    // them through the frame and traces both when they are absent, so inserting
    // them only makes the project's answer reachable. A reload finds the ones
    // the previous generation inserted and keeps them.
    let world = engine.world_mut();
    if world.get_resource::<RayTracedShadows>().is_none() {
        world.insert_resource(RayTracedShadows::default());
    }
    if world.get_resource::<RayTracedReflections>().is_none() {
        world.insert_resource(RayTracedReflections::default());
    }
    0
}

/// Returns the path to this project's `res` directory.
///
/// In a normal build, `file!()` gives this source's path relative to the
/// project manifest. When the dev host builds the project from a generated
/// crate elsewhere in the engine workspace, the manifest lives elsewhere and
/// `file!()` gives an absolute path instead. Joining it onto
/// `CARGO_MANIFEST_DIR` gives this file's real location in both cases.
fn res_directory() -> PathBuf {
    let source_file_path = Path::new(env!("CARGO_MANIFEST_DIR")).join(file!());
    source_file_path
        .parent()
        .and_then(Path::parent)
        .expect("this file lives in the project's `src`")
        .join("res")
}

/// Builds the material the scene's sky draws through, or finds the one an
/// earlier generation built.
///
/// The material samples the panorama through the renderer's equirect sky shader
/// at [`SKY_EXPOSURE`], with a neutral tint and no rotation.
///
/// # Errors
///
/// Returns the engine's message when the panorama cannot be read or its `.meta`
/// does not declare it an `Equirect`, and its own message when the world has no
/// `AssetManager` resource or no renderer installed the sky shader.
fn load_sky(world: &mut World) -> Result<Handle<Material>, String> {
    let panorama = world.load_asset::<Texture>(SKY_TEXTURE_PATH)?;
    let asset_manager = world
        .get_resource_mut::<AssetManager>()
        .ok_or("the engine AssetManager resource is missing")?;
    // `init` runs again on every reload: the store already holds the material
    // the previous generation built, and a second one under the name is refused.
    if let Some(existing_material) = asset_manager.handle_by_name::<Material>(SKY_MATERIAL_NAME) {
        return Ok(existing_material);
    }
    let sky_shader = asset_manager
        .handle_by_name::<Shader>(SKY_SHADER_NAME)
        .ok_or("no renderer installed the equirect sky shader")?;
    let material = Material::builder(SKY_MATERIAL_NAME)
        .shader(&sky_shader)
        .texture(SKY_SLOT, &panorama)
        .color_parameter("sky_tint", [1.0, 1.0, 1.0])
        .scalar_parameter("sky_exposure", SKY_EXPOSURE)
        .scalar_parameter("sky_rotation", 0.0)
        .build();
    asset_manager
        .add_named(SKY_MATERIAL_NAME, material)
        .map_err(|error| error.to_string())
}

/// Imports the model and the two materials, in that order.
///
/// The order matters: a material names its shader by guid, and a reference to a
/// shader that is not loaded yet resolves to the renderer's built-in shader
/// instead.
///
/// # Errors
///
/// Returns the engine's message when no asset types are registered, when a
/// file cannot be read, does not decode as its type, or names an asset of
/// another type. It returns its own message when the world has no
/// `AssetManager` resource.
fn load_assets(world: &mut World) -> Result<SceneAssets, String> {
    let mesh_handle = world.load_asset::<Mesh>(CUBE_MESH_PATH)?;
    let asset_manager = world
        .get_resource_mut::<AssetManager>()
        .ok_or("the engine AssetManager resource is missing")?;
    let ground_material = asset_manager
        .import_standalone_asset::<Material>(Path::new(GROUND_MATERIAL_PATH))
        .map_err(|error| error.to_string())?
        .handle;
    let mirror_material = asset_manager
        .import_standalone_asset::<Material>(Path::new(MIRROR_MATERIAL_PATH))
        .map_err(|error| error.to_string())?
        .handle;
    Ok((mesh_handle, ground_material, mirror_material))
}

/// Adds the camera, the light, the ground plane and the cube, unless the world
/// already has them.
///
/// A scene is lit only by what it declares, so the light entity is what makes
/// the cube visible: its rotation aims the light, which shines along the
/// entity's forward axis.
///
/// # Errors
///
/// Returns the engine's entity-creation error as text.
fn create_scene(
    world: &mut World,
    mesh_handle: &Handle<Mesh>,
    ground_material: &Handle<Material>,
    mirror_material: &Handle<Material>,
) -> Result<(), String> {
    // Step 1: Add a camera unless the world already has one.
    if Query::<&CameraComponent>::new(world)
        .iter_mut()
        .next()
        .is_none()
    {
        let look_direction =
            glam::Vec3::from_array(CAMERA_TARGET) - glam::Vec3::from_array(CAMERA_TRANSLATION);
        world
            .create_entity()
            .with(CameraComponent::default())
            .with(TransformComponent {
                translation: CAMERA_TRANSLATION,
                rotation: glam::Quat::from_rotation_arc(
                    glam::Vec3::NEG_Z,
                    look_direction.normalize(),
                )
                .to_array(),
                ..Default::default()
            })
            .build()
            .map_err(|error| error.to_string())?;
    }

    // Step 2: Add the ground plane and the two cubes unless an entity is
    // already drawn. The plane goes first so it exists on the first frame,
    // which is when the renderer starts counting the pixels its traced mask
    // shadowed. The plane wears the polished material, which shows both roles:
    // the shadow darkens its diffuse half and the reflection shows the cubes in
    // it. The cubes wear the metal.
    if Query::<&MeshRendererComponent>::new(world)
        .iter_mut()
        .next()
        .is_none()
    {
        world
            .create_entity()
            .with(TransformComponent {
                translation: GROUND_TRANSLATION,
                scale: GROUND_SCALE,
                ..Default::default()
            })
            .with(
                MeshRendererComponent::builder()
                    .mesh(mesh_handle)
                    .material(ground_material)
                    .build(),
            )
            .build()
            .map_err(|error| error.to_string())?;
        world
            .create_entity()
            .with(TransformComponent {
                translation: CUBE_TRANSLATION,
                ..Default::default()
            })
            .with(
                MeshRendererComponent::builder()
                    .mesh(mesh_handle)
                    .material(mirror_material)
                    .build(),
            )
            .build()
            .map_err(|error| error.to_string())?;
        world
            .create_entity()
            .with(TransformComponent {
                translation: SECOND_CUBE_TRANSLATION,
                rotation: glam::Quat::from_rotation_y(SECOND_CUBE_YAW_DEGREES.to_radians())
                    .to_array(),
                scale: [SECOND_CUBE_SCALE; 3],
            })
            .with(
                MeshRendererComponent::builder()
                    .mesh(mesh_handle)
                    .material(mirror_material)
                    .build(),
            )
            .build()
            .map_err(|error| error.to_string())?;
    }

    // Step 3: Add the light and the fill light, unless the world already has
    // them. The light's rotation is what aims it: it shines along its own
    // forward axis, which is `-Z` turned by the rotation.
    if Query::<&DirectionalLightComponent>::new(world)
        .iter_mut()
        .next()
        .is_none()
    {
        let travel_direction = glam::Vec3::from_array(LIGHT_TRAVEL_DIRECTION).normalize();
        let rotation = glam::Quat::from_rotation_arc(glam::Vec3::NEG_Z, travel_direction);
        world
            .create_entity()
            .with(TransformComponent {
                rotation: rotation.to_array(),
                ..Default::default()
            })
            .with(DirectionalLightComponent {
                color: [1.0, 0.97, 0.92],
                intensity: KEY_LIGHT_INTENSITY,
                casts_shadows: true,
            })
            .build()
            .map_err(|error| error.to_string())?;
    }
    if Query::<&AmbientLightComponent>::new(world)
        .iter_mut()
        .next()
        .is_none()
    {
        world
            .create_entity()
            .with(AmbientLightComponent {
                color: [1.0; 3],
                intensity: AMBIENT_INTENSITY,
            })
            .build()
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}
