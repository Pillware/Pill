//! The rendering data: the assets, components and pipeline choice a game draws
//! with, and no graphics stack behind any of it.
//!
//! # Responsibilities
//!
//! - Define the assets a project draws from ([`Mesh`], [`Texture`], [`Shader`],
//!   [`Material`], [`RenderPass`], [`RenderingPipeline`],
//!   [`PostProcessProfile`]) and the [`components`] that place them in the
//!   world.
//! - Define the resource a game selects its pipeline in ([`RenderingManager`]).
//! - Register all of it with an engine through [`register`], which installs no
//!   pipeline of its own.
//!
//! # Design
//!
//! This crate never depends on wgpu or winit. It holds only data, and a
//! renderer crate (`pill_renderer`) holds the GPU code and is the only renderer
//! crate that links the graphics stack. Each renderer names this crate in its
//! own manifest (`renderer_data`), so two renderers can share it. That split
//! lets a headless build store a game's cameras, meshes and lights without
//! linking a renderer, and lets the GPU module be reloaded without registering
//! any data of its own.
//!
//! This crate builds on `pill_renderer_api`, the contract every renderer
//! shares: the backend trait, the frame, the pass vocabulary and the camera.
//! The types a game needs from it are re-exported here.
//!
//! The pipelines and their shaders are not here. The built-in shaders belong
//! to `pill_rendering_shaders`, the ray tracing stages to `pill_renderer` (its
//! own `res/shaders/`), and a renderer installs the default pipeline.

/// The drawable assets - meshes, textures, shaders, materials, passes - and the
/// builders that create them.
pub mod assets;
/// The sRGB transfer curve the importer and the renderers share.
pub mod color_space;

/// The world-side draw components and [`register_components`].
pub mod components;

/// The resource a game sets its pipeline in.
mod rendering_manager;

// Standard library
use std::path::Path;
// External crates
pub use pill_engine::AssetLoader;
use pill_engine::{pill_module, Engine};
pub use pill_renderer_api::debug_draw::{
    DebugColor, DebugDepth, DebugDraw, DebugFrame, DebugLabel, DebugLifetime, DebugLine,
    DebugStyle, GizmoLine, GizmoPoint, GizmoPointShape, GizmoTriangle, HiddenLook, LabelAlign,
    LabelAnchor,
};
pub use pill_renderer_api::frame::{
    AppendPass, CullMode, MaterialParameter, PassKind, PassSurfaces, PassTarget, RenderFrame,
    DEPTH_INPUT,
};
pub use pill_renderer_api::gizmos::{
    GizmoContext, GizmoDraw, GizmoFrame, GizmoRegistry, GizmoSelection, GizmoVisibility, GizmoWhen,
};
use pill_renderer_api::pipeline::ActivePipeline;

pub use pill_renderer_api::{
    DisplayFrame, DisplayOutput, DisplayOutputSlot, IndirectLighting, PixelByteOrder,
    RayTracedReflections, RayTracedShadows, RayTracingSettings,
};

// Current crate
pub use assets::{
    decode_image, decode_rgba8, identity_material_parameters, load_shipped_texture,
    new_material_parameters, DecodedImage, Material, MaterialBuilder, MaterialDocument,
    MaterialTexture, Mesh, MeshImportSettings, MeshVertex, PipelinePass, PipelinePassDocument,
    PostProcessProfile, PostProcessProfileDocument, ProfileMaterial, ProfileMaterialDocument,
    RenderPass, RenderPassDocument, RenderingPipeline, RenderingPipelineDocument, Shader,
    ShaderBuilder, ShaderImportSettings, ShaderParameterSlot, ShaderParameterType,
    ShaderTextureKind, ShaderTextureSlot, TexelSource, Texture, TextureImportSettings,
    TexturePlacement, TextureType, DEFAULT_COLOR_TEXTURE_PATH, DEFAULT_MATERIAL_PATH,
    DEFAULT_NORMAL_TEXTURE_PATH,
};
pub use components::*;
pub use rendering_manager::{AppendPipeline, RenderingManager};

// =============================================================================
// Constants
// =============================================================================

/// The name the host knows this module by, which is its crate name.
pub const MODULE_NAME: &str = "pill_rendering";

// =============================================================================
// Free Functions
// =============================================================================

/// Registers the renderer's components, asset types and resources with an
/// engine, then returns zero.
///
/// A reload runs this again in the new image, because every declaration below
/// points at code in that image. A generation that skipped it would leave the
/// kept tables calling into an image that is no longer mapped.
///
/// It registers no system and installs no pipeline. Filling the frame, drawing
/// it and shipping a default rendering chain belong to a renderer (`pill_renderer`).
///
/// The components go in through [`register_components`]. The seven asset types
/// declare themselves, so their tables point at code in the mapped image
/// without a call here. The [`RenderFrame`] and [`RenderingManager`] values are
/// only inserted when they are missing. Declaring a type or a resource twice
/// changes nothing, so a second call is harmless.
///
/// # Panics
///
/// Panics when one of this crate's asset roots exists but a file it names
/// below that root is missing. `declare_crate_roots` makes that check while
/// this function runs.
pub fn register(engine: &mut Engine) -> u32 {
    // Step 1: Register the components, field layouts included.
    register_components(engine.world_mut());

    // Step 2: Declare the reference fields the asset documents use, so the
    // editor can draw a picker without knowing any renderer type. Each target
    // is the Rust type the field holds, so a type rename updates it
    // automatically. A `.*` key covers a whole family: `textures.*` is every
    // texture slot the material's shader declares, and `passes.*` is every
    // entry of a rendering chain's pass list.
    if let Some(import_registry) = engine
        .world_mut()
        .get_resource_mut::<pill_engine::ImportRegistry>()
    {
        import_registry.declare_references(
            <Material as pill_engine::StandaloneAsset>::metadata_type_name(),
            &[
                (
                    "shader",
                    <Shader as pill_engine::ImportedAsset>::metadata_type_name(),
                ),
                (
                    "textures.*",
                    <Texture as pill_engine::ImportedAsset>::metadata_type_name(),
                ),
            ],
        );
        import_registry.declare_references(
            <RenderingPipeline as pill_engine::StandaloneAsset>::metadata_type_name(),
            &[(
                "passes.*",
                <RenderPass as pill_engine::StandaloneAsset>::metadata_type_name(),
            )],
        );
        import_registry.declare_references(
            <PostProcessProfile as pill_engine::StandaloneAsset>::metadata_type_name(),
            &[(
                "materials.*",
                <Material as pill_engine::StandaloneAsset>::metadata_type_name(),
            )],
        );
        // A texture's settings are stored by variant name, which is also the
        // variant's `Debug` text.
        import_registry.declare_field_decorators(
            <Texture as pill_engine::ImportedAsset>::metadata_type_name(),
            &[
                (
                    "texture_type",
                    pill_engine::FieldDecorator::Choices(
                        TextureType::ALL
                            .iter()
                            .map(|texture_type| format!("{texture_type:?}"))
                            .collect(),
                    ),
                ),
                (
                    "placement",
                    pill_engine::FieldDecorator::Choices(
                        TexturePlacement::ALL
                            .iter()
                            .map(|placement| format!("{placement:?}"))
                            .collect(),
                    ),
                ),
            ],
        );
    }

    // Step 3: Store the resources the renderer's systems read, once: a reload keeps the values,
    // and each type is declared before this runs, so its drop never points at an unmapped image.
    if engine.world().get_resource::<RenderFrame>().is_none() {
        engine.world_mut().insert_resource(RenderFrame::default());
    }
    // The game writes the pipeline here and the renderer reads it back. It is
    // inserted here so a project that never sets one still finds the resource.
    if engine.world().get_resource::<RenderingManager>().is_none() {
        engine.world_mut().insert_resource(RenderingManager::new());
    }
    if engine.world().get_resource::<ActivePipeline>().is_none() {
        engine
            .world_mut()
            .insert_resource(ActivePipeline::default());
    }

    // Step 4: Declare this crate's own assets - the default material the rendering chain
    // draws with and the two default textures - from the crate's directory. The
    // store then answers `materials/pill.pbr.material` by name and the editor
    // lists the folder read-only. A file that went missing stops the engine
    // here instead of leaving a scene unlit.
    //
    // A shipped build links this crate statically and mounts its pack instead,
    // so it has no module directory to declare.
    declare_crate_roots();
    0
}

/// The artifact's init entry point.
///
/// Nothing in the module has to run only once: everything it owns is
/// registration, and [`register`] repeats all of it on every generation. This
/// function exists because a statically linked build loads the module once and
/// calls this entry point alone, so it defers to [`register`].
///
/// The generated `host_module_pill_rendering` wrapper carries it as
/// `pill_module_init` for the host.
#[pill_module(register = register)]
pub fn init(engine: &mut Engine) -> u32 {
    register(engine)
}

/// Declares the read-only root this crate ships, its own `res`.
///
/// It holds the default material and the renderer's default textures. The
/// pipelines' shaders are not here: they ship with `pill_rendering_shaders`,
/// under its own `res/shaders/`.
///
/// Declaring the same root again is what a reload does, and it changes
/// nothing. It is also what lets a renderer declare this crate's content beside
/// its own, and what lets tests read the same files a running module reads.
///
/// # Panics
///
/// Panics when `res` exists but one of the files this function names below it
/// is missing; the message names the module and the path.
pub fn declare_crate_roots() {
    let resources_directory = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/res"));
    if resources_directory.is_dir() {
        pill_engine::asset_store::declare_module_root_hiding(
            MODULE_NAME,
            resources_directory,
            &[
                assets::DEFAULT_MATERIAL_PATH,
                assets::DEFAULT_COLOR_TEXTURE_PATH,
                assets::DEFAULT_NORMAL_TEXTURE_PATH,
            ],
            &[],
        );
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use pill_engine::{AssetManager, Engine, Handle, ImportRegistry, MetadataPolicy};

    /// Every choice a texture's settings declare is a name its metadata file
    /// can hold, so picking one in the editor never writes a value the import
    /// refuses.
    #[test]
    fn the_declared_texture_choices_are_names_the_metadata_reads() {
        let mut engine = Engine::new();
        assert_eq!(register(&mut engine), 0);
        let import_registry = engine
            .world_mut()
            .get_resource::<ImportRegistry>()
            .expect("the engine holds an import registry");
        let texture_type_name = <Texture as pill_engine::ImportedAsset>::metadata_type_name();
        for (settings_key, expected_choice_count) in [("texture_type", 4), ("placement", 3)] {
            let Some(pill_engine::FieldDecorator::Choices(choice_names)) =
                import_registry.field_decorator(texture_type_name, settings_key)
            else {
                panic!("{settings_key} declares its choices");
            };
            assert_eq!(choice_names.len(), expected_choice_count, "{settings_key}");
            for choice_name in choice_names {
                let settings_document = serde_json::json!({ settings_key: choice_name });
                serde_json::from_value::<TextureImportSettings>(settings_document)
                    .unwrap_or_else(|error| panic!("{settings_key}: {choice_name}: {error}"));
            }
        }
    }

    /// A mesh renderer's handle fields are typed asset references: reading one
    /// names the registered asset type, writing another mesh's handle goes
    /// through the field layer into the component the renderer reads, and a
    /// material handle is refused for the mesh field.
    #[test]
    fn the_mesh_renderers_handles_are_writable_asset_references() {
        let mut engine = Engine::new();
        assert_eq!(register(&mut engine), 0);
        let world = engine.world_mut();
        let entity = world
            .create_entity()
            .with(MeshRendererComponent {
                mesh: Handle::from_raw(0, 0),
                material: Handle::from_raw(1, 0),
                ..Default::default()
            })
            .build()
            .unwrap();
        let component_name =
            pill_engine::component::ComponentRegistry::registered_name::<MeshRendererComponent>();
        let mesh_type_name = "pill_rendering::Mesh";
        assert_eq!(
            world
                .read_component_field(entity, &component_name, "mesh")
                .unwrap(),
            pill_engine::FieldValue::Asset {
                asset_type: Some(mesh_type_name.to_owned()),
                index: 0,
                generation: 0,
            }
        );

        world
            .write_component_field(
                entity,
                &component_name,
                "mesh",
                pill_engine::FieldValue::Asset {
                    asset_type: Some(mesh_type_name.to_owned()),
                    index: 5,
                    generation: 2,
                },
            )
            .expect("another mesh's handle writes");
        assert_eq!(
            world
                .get_component::<MeshRendererComponent>(entity)
                .unwrap()
                .mesh,
            Handle::from_raw(5, 2),
            "the component the renderer reads holds the new mesh"
        );

        let refused_write = world.write_component_field(
            entity,
            &component_name,
            "mesh",
            pill_engine::FieldValue::Asset {
                asset_type: Some("pill_rendering::Material".to_owned()),
                index: 1,
                generation: 0,
            },
        );
        assert!(
            matches!(
                refused_write,
                Err(pill_engine::component_field::ComponentFieldError::AssetTypeMismatch { .. })
            ),
            "{refused_write:?}"
        );
    }

    /// Registering the crate makes texture and mesh files importable by
    /// extension through the registry, without naming their types.
    ///
    /// This is the only test in this crate that mounts a directory, so it needs
    /// no lock against another test replacing the mount.
    #[test]
    fn textures_and_meshes_import_by_extension_through_the_registry() {
        let asset_root_directory =
            std::env::temp_dir().join(format!("pill_data_registry_{}", std::process::id()));
        std::fs::create_dir_all(&asset_root_directory).unwrap();
        {
            let mut png_bytes = Vec::new();
            {
                let mut encoder = png::Encoder::new(&mut png_bytes, 1, 1);
                encoder.set_color(png::ColorType::Rgba);
                encoder.set_depth(png::BitDepth::Eight);
                let mut writer = encoder.write_header().expect("the PNG header writes");
                writer
                    .write_image_data(&[1, 2, 3, 255])
                    .expect("the PNG pixel writes");
            }
            std::fs::write(asset_root_directory.join("pixel.png"), png_bytes).unwrap();
        }
        std::fs::write(
            asset_root_directory.join("triangle.obj"),
            "v 0 0 0
v 1 0 0
v 0 1 0
vt 0 0
vt 1 0
vt 0 1
f 1/1 2/2 3/3
",
        )
        .unwrap();
        pill_engine::asset_store::mount_directory(&asset_root_directory);
        let mut engine = Engine::new();
        // The asset types declare themselves, so the import registry learns
        // their extensions from the artifact entry point; `register` keeps the
        // half a reload repeats and declares no type of its own.
        assert_eq!(
            pill_engine::component_registry::run_artifact_registration(&mut engine, register),
            0
        );

        let world = engine.world_mut();
        let import_registry = world
            .remove_resource::<ImportRegistry>()
            .unwrap()
            .expect("register records the imported types");
        let asset_manager = world.get_resource_mut::<AssetManager>().unwrap();
        let texture_import = import_registry
            .import(
                asset_manager,
                std::path::Path::new("pixel.png"),
                MetadataPolicy::ReadIfPresent,
            )
            .unwrap();
        let mesh_import = import_registry
            .import(
                asset_manager,
                std::path::Path::new("triangle.obj"),
                MetadataPolicy::ReadIfPresent,
            )
            .unwrap();

        assert_eq!(texture_import.type_name, "pill_rendering::Texture");
        assert_eq!(mesh_import.type_name, "pill_rendering::Mesh");
        assert!(asset_manager.get_by_name::<Texture>("pixel.png").is_some());
        assert!(asset_manager.get_by_name::<Mesh>("triangle.obj").is_some());
        std::fs::remove_dir_all(&asset_root_directory).unwrap();
    }

    /// Registering the data registers no system: drawing belongs to the
    /// renderer module, and a headless engine must not run any of it.
    #[test]
    fn registering_the_data_registers_no_rendering_system() {
        let mut engine = Engine::new();

        register(&mut engine);

        assert!(!engine.is_registered("rendering"));
    }
}
