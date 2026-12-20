//! # Responsibilities
//! - Keeps the pose of every animated mesh, and what the GPU needs to move its vertices.

// Standard library
use std::collections::{HashMap, HashSet};

// External crates
use pill_engine::{AssetManager, ComponentId, Handle, World};
use pill_renderer_api::error::Result;
use pill_renderer_api::gpu::{BufferId, BufferUsage, Gpu, GpuObject};
use pill_renderer_api::pass::{UploadContext, WorldQuery};
use pill_renderer_api::AssetKey;
use pill_rendering::assets::{Mesh, MeshSkin};
use pill_rendering::components::{AnimationComponent, MeshRendererComponent};

// Current crate
use crate::frame::frame_asset_key;
use crate::scene::ModelRows;

/// The meshes that animations move, each once.
#[derive(Default)]
pub struct AnimatedQuery {
    meshes: Vec<AnimatedMesh>,
}

/// One mesh, and what each joint does to its vertices this frame.
struct AnimatedMesh {
    handle: Handle<Mesh>,
    pose: Vec<ModelRows>,
}

/// What the skinning shader reads for one mesh: its vertices at rest, what moves each, and the
/// pose. It runs once per vertex, or once per triangle where those give the normals.
#[derive(Clone, Copy, Debug)]
pub struct SkinBuffers {
    pub vertices: BufferId,
    pub influences: BufferId,
    pub pose: BufferId,
    pub vertex_count: u32,
    pub flat_normals: bool,
    joint_count: usize,
    is_leaving: bool,
    version: Option<u64>,
}

/// What a joint does to vertices that stay as they are.
const AT_REST: ModelRows = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
];

/// `Influence` of `skinning_compute.hlsl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Influence {
    joints: [u32; 4],
    weights: [f32; 4],
}

impl WorldQuery for AnimatedQuery {
    type Gpu = HashMap<AssetKey, SkinBuffers>;

    fn sync(&mut self, world: &World, assets: &AssetManager) {
        self.meshes.clear();
        let registry = world.component_registry();
        let (Some(animation_bit), Some(renderer_bit)) = (
            registry.get_bit(&ComponentId::of::<AnimationComponent>()),
            registry.get_bit(&ComponentId::of::<MeshRendererComponent>()),
        ) else {
            return;
        };
        let mut posed = HashSet::new();
        let animated = world.archetypes_iter().filter(|archetype| {
            archetype.has_component_bit(animation_bit) && archetype.has_component_bit(renderer_bit)
        });
        for archetype in animated {
            let storages = &archetype.component_storages;
            let animations = storages.column_of::<AnimationComponent>();
            let renderers = storages.column_of::<MeshRendererComponent>();
            let renderers = renderers.as_slice::<MeshRendererComponent>();
            for (animation, renderer) in animations.as_slice().iter().zip(renderers) {
                if renderer.hidden || !posed.insert(renderer.mesh) {
                    continue;
                }
                if let Some(skin) = skin_of(assets, renderer.mesh) {
                    self.meshes.push(AnimatedMesh {
                        handle: renderer.mesh,
                        pose: rows_of(skin, animation),
                    });
                }
            }
        }
    }

    fn upload(&mut self, gpu: &mut Option<Self::Gpu>, ctx: &mut UploadContext<'_>) -> Result<()> {
        let held = gpu.get_or_insert_default();
        let keys = self.meshes.iter().map(|mesh| frame_asset_key(mesh.handle));
        let keys: HashSet<AssetKey> = keys.collect();
        held.retain(|key, buffers| {
            let was_leaving = buffers.is_leaving;
            buffers.is_leaving = !keys.contains(key);
            match (was_leaving, buffers.is_leaving) {
                (_, false) => true,
                // Its vertices stay as they were drawn last, so they are moved once more.
                (false, true) => {
                    let pose = vec![AT_REST; buffers.joint_count];
                    let pose = bytemuck::cast_slice(&pose);
                    ctx.gpu.write_buffer(buffers.pose, 0, pose);
                    true
                }
                (true, true) => {
                    buffers.release(ctx.gpu);
                    false
                }
            }
        });
        for AnimatedMesh { handle, pose } in &self.meshes {
            let key = frame_asset_key(*handle);
            let version = ctx.assets.content_version(*handle);
            if held.get(&key).is_none_or(|held| held.version != version) {
                let Some(mesh) = ctx.assets.get(*handle) else {
                    continue;
                };
                let buffers = SkinBuffers::new(ctx.gpu, mesh, pose.len(), version)?;
                if let Some(replaced) = held.insert(key, buffers) {
                    replaced.release(ctx.gpu);
                }
            }
            let buffers = held[&key];
            ctx.gpu
                .write_buffer(buffers.pose, 0, bytemuck::cast_slice(pose));
        }
        Ok(())
    }
}

impl SkinBuffers {
    fn new(
        gpu: &mut dyn Gpu,
        mesh: &Mesh,
        joint_count: usize,
        version: Option<u64>,
    ) -> Result<Self> {
        let skin = mesh.skin.as_deref();
        let moved = skin.map_or((&[][..], &[][..]), |skin| (skin.joints(), skin.weights()));
        let influence = |(joints, weights): (&[u16; 4], &[f32; 4])| Influence {
            joints: joints.map(u32::from),
            weights: *weights,
        };
        let influences: Vec<Influence> = moved.0.iter().zip(moved.1).map(influence).collect();
        let mut storage =
            |label: &str, size: usize| gpu.create_buffer(label, size as u64, BufferUsage::Storage);
        let vertices: &[u8] = bytemuck::cast_slice(&mesh.vertices);
        let influences: &[u8] = bytemuck::cast_slice(&influences);
        let buffers = Self {
            vertices: storage("vertices at rest", vertices.len())?,
            influences: storage("influences", influences.len())?,
            pose: storage("pose", joint_count * size_of::<ModelRows>())?,
            vertex_count: mesh.vertices.len() as u32,
            flat_normals: skin.is_some_and(MeshSkin::flat_normals),
            joint_count,
            is_leaving: false,
            version,
        };
        gpu.write_buffer(buffers.vertices, 0, vertices);
        gpu.write_buffer(buffers.influences, 0, influences);
        Ok(buffers)
    }

    fn release(&self, gpu: &mut dyn Gpu) {
        for buffer in [self.vertices, self.influences, self.pose] {
            gpu.release(GpuObject::Buffer(buffer));
        }
    }
}

fn skin_of(assets: &AssetManager, mesh: Handle<Mesh>) -> Option<&MeshSkin> {
    assets.get(mesh)?.skin.as_deref()
}

fn rows_of(skin: &MeshSkin, animation: &AnimationComponent) -> Vec<ModelRows> {
    let pose = skin.pose(animation.clip, animation.time);
    let rows = pose.iter().map(|joint| {
        let rows = joint.transpose();
        [rows.x_axis, rows.y_axis, rows.z_axis].map(|row| row.to_array())
    });
    rows.collect()
}
