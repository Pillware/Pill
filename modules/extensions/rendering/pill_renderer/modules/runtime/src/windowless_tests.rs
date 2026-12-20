//! Whole frames drawn into textures, so the renderer is tested without a window.
//! # Responsibilities: build one scene in code, draw it on one or two surfaces, read the pixels

// Standard library
use std::f32::consts::{PI, TAU};

// External crates
use glam::{Quat, Vec2, Vec3};
use pill_engine::{
    trait_type_map::TraitAccessible, Asset, AssetManager, Component, Engine, Entity, Handle, World,
};
use pill_renderer_api::pipeline::{set_pipeline, Pipeline};
use pill_renderer_api::{
    CameraBinding, FrameOutcome, PillRenderer, RenderFrame, SurfaceCameras, SurfaceId,
};
use pill_rendering::color_space::{linear_to_srgb, srgb_to_linear};
use pill_rendering::{
    AmbientLightComponent, CameraComponent, DirectionalLightComponent, Material, Mesh,
    MeshRendererComponent, MeshVertex, Shader, SkyComponent, Texture, TextureType,
    TransformComponent,
};
use pill_rendering_core::camera::{look_at_transform, CameraParameters};
use pill_rendering_shaders::pipelines::{
    pbr_pipeline,
    sky::{sky_material, EQUIRECT_SHADER_PATH},
};

// Current crate
use crate::{
    gpu::{readback::read_buffers_blocking, texture_uploader::padded_row_bytes},
    renderer::Renderer,
};

/// The first surface, in pixels.
pub(crate) const SIZE: (u32, u32) = (320, 200);
/// The second surface.
pub(crate) const SECOND: SurfaceId = SurfaceId(1);
/// The second surface, in pixels.
pub(crate) const SECOND_SIZE: (u32, u32) = (160, 160);
const MAX_WARM_UP_FRAMES: u32 = 600;

/// One image, four bytes per pixel without row padding.
#[derive(Clone, PartialEq)]
pub(crate) struct Picture {
    size: (u32, u32),
    rgba: Vec<u8>,
}

/// A world with the test scene and a renderer that draws it without a window.
pub(crate) struct Stage {
    pub(crate) engine: Engine,
    pub(crate) renderer: Renderer,
}

impl Stage {
    /// `None` when this machine has no GPU to draw with.
    pub(crate) fn new() -> Option<Self> {
        let renderer = match Renderer::without_window(SIZE) {
            Ok(renderer) => renderer,
            Err(error) => {
                eprintln!("skipped, no GPU: {error}");
                return None;
            }
        };
        let mut engine = Engine::new();
        assert_eq!(pill_rendering::register(&mut engine), 0);
        engine.world_mut().insert_resource(RenderFrame::default());
        let registered = pill_engine::component_registry::run_artifact_registration(
            &mut engine,
            crate::register,
        );
        assert_eq!(registered, 0);
        Some(Self { engine, renderer })
    }

    /// The World the scene is built in.
    pub(crate) fn world(&mut self) -> &mut World {
        self.engine.world_mut()
    }

    /// A frame that is not drawn, as one the GPU has no time for.
    pub(crate) fn skip(&mut self) {
        self.engine.process_frame().expect("the systems run");
        let world = self.engine.world();
        let assets = world.get_resource::<AssetManager>().expect("registered");
        self.renderer.sync_scene(world, assets);
    }

    /// Runs the systems once and draws a frame.
    pub(crate) fn draw(&mut self) -> FrameOutcome {
        self.skip();
        let world = self.engine.world();
        let frame = world.get_resource::<RenderFrame>().expect("inserted");
        let assets = world.get_resource::<AssetManager>().expect("registered");
        self.renderer.render(frame, assets).expect("a drawn frame")
    }

    /// The first surface as this pipeline draws it once everything is loaded, saved too.
    pub(crate) fn picture_of(&mut self, name: &str, pipeline: Pipeline) -> Picture {
        set_pipeline(self.world(), pipeline).expect("a valid pipeline");
        let picture = self.settled_picture(SurfaceId::PRIMARY);
        picture.save(name);
        assert_eq!(self.renderer.skipped_passes(SurfaceId::PRIMARY), []);
        picture
    }

    /// Draws until every asset is on the GPU, and returns the image drawn after that.
    pub(crate) fn settled_picture(&mut self, surface: SurfaceId) -> Picture {
        for _ in 0..MAX_WARM_UP_FRAMES {
            self.draw();
            let assets = self.engine.world().get_resource::<AssetManager>();
            if self
                .renderer
                .has_uploaded_everything(assets.expect("registered"))
            {
                self.draw();
                self.draw();
                return self.picture(surface);
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("assets are still uploading after {MAX_WARM_UP_FRAMES} frames");
    }

    /// What a surface shows, read back from the GPU.
    pub(crate) fn picture(&self, surface: SurfaceId) -> Picture {
        let texture = self
            .renderer
            .drawn_texture(surface)
            .expect("an attached surface");
        read_picture(
            &self.renderer.state.device,
            &self.renderer.state.queue,
            texture,
        )
    }
}

impl Picture {
    /// One pixel as red, green, blue and alpha.
    pub(crate) fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let start = ((y * self.size.0 + x) * 4) as usize;
        self.rgba[start..start + 4].try_into().expect("four bytes")
    }

    /// How many pixels differ from another picture of the same size.
    pub(crate) fn different_pixels(&self, other: &Self) -> usize {
        assert_eq!(self.size, other.size);
        let theirs = other.rgba.as_chunks::<4>().0;
        let pairs = self.rgba.as_chunks::<4>().0.iter().zip(theirs);
        pairs.filter(|(mine, theirs)| mine != theirs).count()
    }

    /// How many pixels have a channel more than this many levels off another picture's.
    pub(crate) fn pixels_apart(&self, other: &Self, levels: u8) -> usize {
        assert_eq!(self.size, other.size);
        let theirs = other.rgba.as_chunks::<4>().0;
        let pairs = self.rgba.as_chunks::<4>().0.iter().zip(theirs);
        let is_apart = |(mine, theirs): (&[u8; 4], &[u8; 4])| {
            let mut channels = mine.iter().zip(theirs);
            channels.any(|(mine, theirs)| mine.abs_diff(*theirs) > levels)
        };
        pairs.filter(|pair| is_apart(*pair)).count()
    }

    /// The most levels any channel differs by from another picture of the same size.
    pub(crate) fn farthest_level(&self, other: &Self) -> u8 {
        assert_eq!(self.size, other.size);
        let pairs = self.rgba.iter().zip(&other.rgba);
        let levels = pairs.map(|(mine, theirs)| mine.abs_diff(*theirs));
        levels.max().unwrap_or(0)
    }

    fn different_colours(&self) -> usize {
        let pixels = self.rgba.as_chunks::<4>().0;
        pixels
            .iter()
            .collect::<std::collections::HashSet<_>>()
            .len()
    }

    /// Saved beside the test's build output, for looking at a failed comparison.
    pub(crate) fn save(&self, name: &str) -> std::path::PathBuf {
        let directory = std::env::var_os("PILL_TEST_PICTURES")
            .map_or_else(std::env::temp_dir, std::path::PathBuf::from);
        let path = directory.join(format!("{name}.png"));
        let file = std::fs::File::create(&path).expect("a writable picture folder");
        let mut encoder = png::Encoder::new(file, self.size.0, self.size.1);
        encoder.set_color(png::ColorType::Rgba);
        encoder
            .write_header()
            .and_then(|mut writer| writer.write_image_data(&self.rgba))
            .expect("a written picture");
        path
    }
}

fn read_picture(device: &wgpu::Device, queue: &wgpu::Queue, texture: &wgpu::Texture) -> Picture {
    let size = (texture.width(), texture.height());
    let row_bytes = padded_row_bytes(size.0, 4);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("test picture"),
        size: u64::from(row_bytes) * u64::from(size.1),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row_bytes),
                rows_per_image: None,
            },
        },
        texture.size(),
    );
    queue.submit([encoder.finish()]);
    let sources = [(&buffer, buffer.size())];
    let rgba = read_buffers_blocking(device, queue, "test picture", &sources, |bytes| {
        bytes[0]
            .chunks_exact(row_bytes as usize)
            .flat_map(|row| &row[..(size.0 * 4) as usize])
            .copied()
            .collect()
    })
    .expect("the GPU hands the picture back");
    Picture { size, rgba }
}

/// Spheres from rough to smooth and from plastic to metal, two that glow, a
/// textured floor, a sky with a sun, and one directional light.
pub(crate) fn build_scene(world: &mut World) {
    let sphere = add(world, sphere_mesh());
    let floor = add(world, floor_mesh());
    for row in 0..3_u8 {
        for column in 0..5_u8 {
            let glow = if row == 2 && column % 4 == 0 {
                6.0
            } else {
                0.0
            };
            let material = pbr_material(
                world,
                [0.9, 0.35 + 0.1 * f32::from(column), 0.2],
                f32::from(column) / 4.0,
                f32::from(row) / 2.0,
                [glow, glow * 0.5, 0.0],
            );
            let place = Vec3::new(f32::from(column) - 2.0, f32::from(row) - 0.8, 0.0);
            let material = add(world, material);
            spawn_mesh(world, place, sphere, material);
        }
    }
    let checks = add(world, checker_texture());
    let bumps = add(world, bump_texture());
    let mut floor_material = pbr_material(world, [1.0; 3], 0.6, 0.0, [0.0; 3]);
    for (slot, texture) in [("base_color", checks), ("normal", bumps)] {
        floor_material
            .textures
            .insert(slot.to_owned(), pill_rendering::MaterialTexture { texture });
    }
    let floor_material = add(world, floor_material);
    spawn_mesh(world, Vec3::new(0.0, -1.4, 0.0), floor, floor_material);

    let panorama = add(world, sky_panorama());
    let sky_shader = assets(world)
        .handle_by_name::<Shader>(EQUIRECT_SHADER_PATH)
        .expect("the renderer installed the sky shader");
    let sky = add(
        world,
        sky_material("test.sky", sky_shader, panorama, 1.0, [1.0; 3], 20.0),
    );
    spawn(world, TransformComponent::default(), SkyComponent::new(sky));
    let light_direction = Vec3::new(-0.4, -0.8, -0.5).normalize();
    spawn(
        world,
        TransformComponent {
            rotation: Quat::from_rotation_arc(Vec3::NEG_Z, light_direction).to_array(),
            ..Default::default()
        },
        DirectionalLightComponent {
            color: [1.0, 0.95, 0.85],
            intensity: 2.0,
            casts_shadows: false,
        },
    );
    spawn(
        world,
        TransformComponent::default(),
        AmbientLightComponent {
            color: [0.4, 0.5, 0.7],
            intensity: 0.1,
        },
    );
    spawn(
        world,
        looking_from(Vec3::new(0.0, 0.6, 4.5)),
        CameraComponent::default(),
    );
}

/// Draws the second surface through a camera of its own, from the side.
pub(crate) fn show_on_second_surface(stage: &mut Stage) {
    stage
        .renderer
        .attach_without_window(SECOND, SECOND_SIZE)
        .expect("a second surface");
    let mut cameras = SurfaceCameras::default();
    cameras.set(
        SECOND,
        Some(CameraBinding::View {
            camera: CameraComponent::default(),
            transform: looking_from(Vec3::new(4.0, 1.5, 3.0)),
        }),
    );
    stage.world().insert_resource(cameras);
}

/// A place to stand, turned toward the middle of the world.
pub(crate) fn looking_from(position: Vec3) -> TransformComponent {
    looking_at(position, Vec3::ZERO)
}

pub(crate) fn looking_at(position: Vec3, target: Vec3) -> TransformComponent {
    let view = glam::camera::rh::view::look_at_mat4(position, target, Vec3::Y);
    TransformComponent {
        translation: position.to_array(),
        rotation: Quat::from_mat4(&view.inverse()).to_array(),
        ..Default::default()
    }
}

/// Where a camera at this place sees a point, in pixels of the first surface.
pub(crate) fn pixel_of(eye: TransformComponent, point: Vec3) -> Vec2 {
    let mut camera = CameraParameters::new();
    let aspect_ratio = SIZE.0 as f32 / SIZE.1 as f32;
    camera.update_from_components(&CameraComponent::default(), &eye, aspect_ratio);
    let place = camera.view_projection_matrix.project_point3(point);
    Vec2::new(place.x * 0.5 + 0.5, 0.5 - place.y * 0.5) * Vec2::new(SIZE.0 as f32, SIZE.1 as f32)
}

/// The World's assets.
pub(crate) fn assets(world: &mut World) -> &mut AssetManager {
    world
        .get_resource_mut::<AssetManager>()
        .expect("registered")
}

/// Adds an asset of any type.
pub(crate) fn add<T>(world: &mut World, asset: T) -> Handle<T>
where
    T: Asset + TraitAccessible<dyn Asset>,
{
    assets(world).add(asset)
}

/// Makes an entity of one component at a place.
pub(crate) fn spawn(
    world: &mut World,
    transform: TransformComponent,
    component: impl Component,
) -> Entity {
    world
        .create_entity()
        .with(transform)
        .with(component)
        .build()
        .expect("a spawned entity")
}

/// Adds an entity that draws a mesh with a material.
pub(crate) fn spawn_mesh(
    world: &mut World,
    position: Vec3,
    mesh: Handle<Mesh>,
    material: Handle<Material>,
) {
    let transform = TransformComponent {
        translation: position.to_array(),
        ..Default::default()
    };
    spawn_placed_mesh(world, transform, mesh, material);
}

/// [`spawn_mesh`] with a rotation and a size too.
pub(crate) fn spawn_placed_mesh(
    world: &mut World,
    transform: TransformComponent,
    mesh: Handle<Mesh>,
    material: Handle<Material>,
) -> Entity {
    let renderer = MeshRendererComponent::builder()
        .mesh(&mesh)
        .material(&material)
        .build();
    spawn(world, transform, renderer)
}

/// Adds white light from all around.
pub(crate) fn add_ambient_light(stage: &mut Stage, intensity: f32) {
    let ambient = AmbientLightComponent {
        color: [1.0; 3],
        intensity,
    };
    spawn(stage.world(), TransformComponent::default(), ambient);
}

/// Adds a white sun straight above.
pub(crate) fn add_sun_overhead(stage: &mut Stage, casts_shadows: bool) {
    let sun = DirectionalLightComponent {
        color: [1.0; 3],
        intensity: 1.0,
        casts_shadows,
    };
    let down = look_at_transform(Vec3::ZERO, Vec3::NEG_Y);
    spawn(stage.world(), down, sun);
}

/// A card of one by one that faces up. Its picture runs from 0 to 1 along x and z.
pub(crate) fn card_mesh() -> Mesh {
    let corners = [(-0.5, -0.5), (-0.5, 0.5), (0.5, 0.5), (0.5, -0.5)];
    let vertices = corners.map(|(x, z)| {
        let picture = [x + 0.5, z + 0.5];
        vertex(Vec3::new(x, 0.0, z), picture, Vec3::Y, Vec3::X)
    });
    Mesh::from_data("test.card", vertices.to_vec(), vec![0, 1, 2, 0, 2, 3])
}

/// Light from 0 to 1 as a level of an sRGB picture.
pub(crate) fn level_of(light: f32) -> u8 {
    (linear_to_srgb(light.clamp(0.0, 1.0)) * 255.0).round() as u8
}

/// The light a level of an sRGB picture stands for.
pub(crate) fn light_of(level: u8) -> f32 {
    srgb_to_linear(f32::from(level) / 255.0)
}

/// A material of the PBR shader, without pictures.
pub(crate) fn pbr_material(
    world: &mut World,
    base: [f32; 3],
    roughness: f32,
    metallic: f32,
    emissive: [f32; 3],
) -> Material {
    let shader = assets(world)
        .handle_by_guid::<Shader>(pbr_pipeline::SHADER_GUID)
        .expect("the renderer installed the PBR shader");
    Material::builder("test.material")
        .shader(&shader)
        .color_parameter("pbr_base", base)
        .scalar_parameter("pbr_roughness", roughness)
        .scalar_parameter("pbr_metallic", metallic)
        .color_parameter("pbr_emissive", emissive)
        .build()
}

/// A ball 0.42 in radius.
pub(crate) fn sphere_mesh() -> Mesh {
    const RINGS: u32 = 24;
    const SEGMENTS: u32 = 48;
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for ring in 0..=RINGS {
        for segment in 0..=SEGMENTS {
            let (u, v) = (segment as f32 / SEGMENTS as f32, ring as f32 / RINGS as f32);
            let (around, down) = (u * TAU, v * PI);
            let normal = Vec3::new(
                down.sin() * around.cos(),
                down.cos(),
                -down.sin() * around.sin(),
            );
            let tangent = Vec3::new(-around.sin(), 0.0, -around.cos());
            vertices.push(vertex(normal * 0.42, [u, v], normal, tangent));
            if ring < RINGS && segment < SEGMENTS {
                let here = ring * (SEGMENTS + 1) + segment;
                let below = here + SEGMENTS + 1;
                indices.extend([here, below, here + 1, here + 1, below, below + 1]);
            }
        }
    }
    Mesh::from_data("test.sphere", vertices, indices)
}

/// Eight by eight, facing up.
pub(crate) fn floor_mesh() -> Mesh {
    let corners = [(-4.0, -4.0), (-4.0, 4.0), (4.0, 4.0), (4.0, -4.0)];
    let vertices = corners
        .map(|(x, z)| vertex(Vec3::new(x, 0.0, z), [x, z], Vec3::Y, Vec3::X))
        .to_vec();
    Mesh::from_data("test.floor", vertices, vec![0, 1, 2, 0, 2, 3])
}

/// A vertex whose tangent basis is right-handed.
pub(crate) fn vertex(
    position: Vec3,
    texture_coordinates: [f32; 2],
    normal: Vec3,
    tangent: Vec3,
) -> MeshVertex {
    MeshVertex {
        position: position.to_array(),
        texture_coordinates,
        normal: normal.to_array(),
        tangent: tangent.to_array(),
        bitangent: normal.cross(tangent).to_array(),
    }
}

fn checker_texture() -> Texture {
    texture_from("test.checks", TextureType::Color, |x, y| {
        if (x / 16 + y / 16) % 2 == 0 {
            [220, 220, 210, 255]
        } else {
            [60, 90, 120, 255]
        }
    })
}

fn bump_texture() -> Texture {
    texture_from("test.bumps", TextureType::Normal, |x, _| {
        let slope = (x as f32 / 64.0 * TAU * 4.0).sin() * 0.3;
        let normal = Vec3::new(slope, 0.0, 1.0).normalize() * 0.5 + 0.5;
        let [red, green, blue] = (normal * 255.0).to_array().map(|value| value as u8);
        [red, green, blue, 255]
    })
}

/// A picture of 64 by 64, one texel at a time.
pub(crate) fn texture_from(
    name: &str,
    texture_type: TextureType,
    texel: impl Fn(u32, u32) -> [u8; 4],
) -> Texture {
    let rgba = (0..64)
        .flat_map(|y| (0..64).map(move |x| (x, y)))
        .flat_map(|(x, y)| texel(x, y))
        .collect();
    Texture::from_rgba(name, texture_type, rgba, 64, 64).expect("a valid texture")
}

/// Blue, with a small bright sun.
pub(crate) fn sky_panorama() -> Texture {
    const WIDTH: u32 = 128;
    const HEIGHT: u32 = 64;
    let mut rgba = Vec::new();
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let height = 1.0 - y as f32 / HEIGHT as f32;
            let is_sun = x.abs_diff(40) < 3 && y.abs_diff(18) < 3;
            let color = if is_sun {
                [60.0, 50.0, 35.0]
            } else {
                [0.3 + 0.2 * height, 0.35 + 0.35 * height, 0.4 + 0.6 * height]
            };
            rgba.extend(color);
            rgba.push(1.0);
        }
    }
    Texture::from_rgba_f32("test.sky", TextureType::Equirect, &rgba, WIDTH, HEIGHT)
        .expect("a valid panorama")
}

#[test]
fn one_surface_draws_the_scene() {
    let Some(mut stage) = Stage::new() else {
        return;
    };
    build_scene(stage.world());

    let picture = stage.settled_picture(SurfaceId::PRIMARY);

    let path = picture.save("one_surface");
    assert!(
        picture.different_colours() > 1000,
        "a lit scene has many colours, see {}",
        path.display()
    );
    assert_ne!(picture.pixel(2, 2), picture.pixel(160, 100));
}

#[test]
fn two_surfaces_draw_through_their_own_cameras() {
    let Some(mut stage) = Stage::new() else {
        return;
    };
    build_scene(stage.world());
    show_on_second_surface(&mut stage);

    let second = stage.settled_picture(SECOND);
    let primary = stage.picture(SurfaceId::PRIMARY);

    second.save("two_surfaces_second");
    assert_eq!(primary.size, SIZE);
    assert_eq!(second.size, SECOND_SIZE);
    assert!(primary.different_colours() > 1000);
    assert!(second.different_colours() > 1000);
}

#[test]
fn a_resized_surface_draws_at_its_new_size() {
    let Some(mut stage) = Stage::new() else {
        return;
    };
    build_scene(stage.world());
    stage.settled_picture(SurfaceId::PRIMARY);

    stage.renderer.resize_surface(SurfaceId::PRIMARY, 200, 120);
    let picture = stage.settled_picture(SurfaceId::PRIMARY);

    assert_eq!(picture.size, (200, 120));
    assert!(picture.different_colours() > 1000);
}

#[test]
fn a_restored_window_of_the_same_size_keeps_its_depth_buffer() {
    let Some(mut stage) = Stage::new() else {
        return;
    };
    let depth = |stage: &Stage| stage.renderer.depth_texture(SurfaceId::PRIMARY).cloned();
    let before = depth(&stage);

    stage.renderer.resize_surface(SurfaceId::PRIMARY, 0, 0);
    stage
        .renderer
        .resize_surface(SurfaceId::PRIMARY, SIZE.0, SIZE.1);

    assert!(depth(&stage) == before);
}
