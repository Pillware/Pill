//! # Responsibilities
//! - Keeps the World's surfaces as triangles that rays of a compute shader are tested against.

// Standard library
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

// External crates
use glam::{Mat3A, Vec3};
use pill_core::jobs::{self, Job};
use pill_core::telemetry::telemetry_target;
use pill_core::warn;
use pill_engine::{AssetManager, World};
use pill_renderer_api::error::Result;
use pill_renderer_api::gpu::{BufferId, BufferUsage, Gpu, GpuObject};
use pill_renderer_api::pass::{UploadContext, WorldQuery};
use pill_renderer_api::AssetKey;
use pill_rendering::assets::{Material, MaterialParameter, MeshVertex, Texture};
use pill_rendering::TRANSLUCENT_SHADER_GUID;

// Current crate
use crate::frame::frame_asset_key;
use crate::scene::{Aabb, Bin, ModelRows, Part, SceneData, PROMOTE_AFTER_SYNCS};
use crate::triangle_tree::{merged_by_cell, TreeNode, TreeTriangle, Triangle, TriangleTree};

/// Detail smaller than this, in metres, is merged: it changes no gathered light to speak of.
const CELL: f32 = 0.25;

/// The most triangles of things that stand still and of things that move, the largest things
/// first. Every device can bind a buffer this large.
const MAX_TRIANGLES: [usize; 2] = [1 << 20, 1 << 13];

/// In place of a root, for a tree without triangles.
const NO_TREE: u32 = u32::MAX;

/// Both trees on the GPU, the moving one right behind the still one. `still_version` grows with
/// each new tree of what stands still.
pub struct TriangleBuffers {
    pub nodes: BufferId,
    pub triangles: BufferId,
    pub roots: [u32; 2],
    pub still_version: u64,
    capacity: [usize; 2],
    uploaded: [u64; 2],
}

/// Solid and cut-out surfaces of every drawable, each in the mean colour of its material. Trees
/// are built beside the frame, so a change shows a few frames later.
#[derive(Default)]
pub struct TriangleQuery {
    scene: SceneData,
    still: TreeKeeper,
    moving: TreeKeeper,
    looks: Vec<Look>,
    look_changes: u64,
    asset_revision: u64,
}

/// What decides the shape and colour of a surface: its mesh, and of its material the colour, the
/// colour texture and whether it has holes.
type Look = (ContentKey, [f32; 3], Option<ContentKey>, bool);

impl WorldQuery for TriangleQuery {
    type Gpu = TriangleBuffers;

    fn sync(&mut self, world: &World, assets: &AssetManager) {
        self.scene.sync(world, assets);
        // Until then everything counts as moving.
        if self.scene.syncs() <= PROMOTE_AFTER_SYNCS as u64 {
            return;
        }
        if std::mem::replace(&mut self.asset_revision, assets.revision()) != assets.revision() {
            let looks = looks_of(&self.scene, assets);
            self.look_changes += u64::from(looks != self.looks);
            self.looks = looks;
        }
        let Self {
            scene,
            still,
            moving,
            ..
        } = self;
        let state = scene.static_changes() + self.look_changes;
        still.update(Some(state), MAX_TRIANGLES[0], || {
            surfaces_of(scene, Part::Static, assets)
        });
        let moves = scene.bins().any(|bin| !scene.bin_slots(bin)[1].is_empty());
        let state = if moves { Some(scene.syncs()) } else { None };
        moving.update(state, MAX_TRIANGLES[1], || {
            surfaces_of(scene, Part::Dynamic, assets)
        });
    }

    fn upload(
        &mut self,
        gpu: &mut Option<TriangleBuffers>,
        ctx: &mut UploadContext<'_>,
    ) -> Result<()> {
        let versions = [self.still.version, self.moving.version];
        let trees = [&self.still.tree, &self.moving.tree];
        let [nodes, triangles] = [trees[0].nodes.len(), trees[0].triangles.len()];
        let needed = [nodes + 2 * MAX_TRIANGLES[1], triangles + MAX_TRIANGLES[1]];
        let fits =
            |held: &TriangleBuffers| held.capacity[0] >= needed[0] && held.capacity[1] >= needed[1];
        if !gpu.as_ref().is_some_and(fits) {
            if let Some(replaced) = gpu.take() {
                ctx.gpu.release(GpuObject::Buffer(replaced.nodes));
                ctx.gpu.release(GpuObject::Buffer(replaced.triangles));
            }
            *gpu = Some(TriangleBuffers::new(ctx.gpu, needed)?);
        }
        let Some(held) = gpu else {
            return Ok(());
        };
        let is_old = |place: usize| held.uploaded[place] != versions[place];
        let writes_still = is_old(0);
        if writes_still {
            held.write(ctx.gpu, [0, 0], &trees[0].nodes, &trees[0].triangles);
        }
        if writes_still || is_old(1) {
            let nodes_behind = trees[1].nodes_behind(nodes as u32, triangles as u32);
            held.write(
                ctx.gpu,
                [nodes, triangles],
                &nodes_behind,
                &trees[1].triangles,
            );
        }
        held.uploaded = versions;
        held.still_version = versions[0];
        let root = |tree: &TriangleTree, place: usize| match tree.nodes.is_empty() {
            true => NO_TREE,
            false => place as u32,
        };
        held.roots = [root(trees[0], 0), root(trees[1], nodes)];
        Ok(())
    }
}

impl TriangleBuffers {
    fn new(gpu: &mut dyn Gpu, capacity: [usize; 2]) -> Result<Self> {
        let mut storage = |label: &str, count: usize, size: usize| {
            gpu.create_buffer(label, (count * size) as u64, BufferUsage::Storage)
        };
        Ok(Self {
            nodes: storage("triangle tree", capacity[0], size_of::<TreeNode>())?,
            triangles: storage("triangles", capacity[1], size_of::<TreeTriangle>())?,
            roots: [NO_TREE; 2],
            still_version: 0,
            capacity,
            uploaded: [0; 2],
        })
    }

    fn write(
        &self,
        gpu: &mut dyn Gpu,
        [first_node, first_triangle]: [usize; 2],
        nodes: &[TreeNode],
        triangles: &[TreeTriangle],
    ) {
        if nodes.is_empty() {
            return;
        }
        let node_offset = (first_node * size_of::<TreeNode>()) as u64;
        let triangle_offset = (first_triangle * size_of::<TreeTriangle>()) as u64;
        gpu.write_buffer(self.nodes, node_offset, bytemuck::cast_slice(nodes));
        gpu.write_buffer(
            self.triangles,
            triangle_offset,
            bytemuck::cast_slice(triangles),
        );
    }
}

/// One tree and the job that makes the next. `built_from` is the state of the World it shows,
/// `None` for one without triangles.
#[derive(Default)]
struct TreeKeeper {
    tree: TriangleTree,
    version: u64,
    built_from: Option<u64>,
    job: Option<(u64, Job<(TriangleTree, SurfaceCache)>)>,
    cache: SurfaceCache,
}

impl TreeKeeper {
    fn update(
        &mut self,
        state: Option<u64>,
        most_triangles: usize,
        surfaces: impl FnOnce() -> Vec<Surfaces>,
    ) {
        if let Some((built_from, mut job)) = self.job.take() {
            match job.try_take() {
                None => {
                    self.job = Some((built_from, job));
                    return;
                }
                Some(Ok((tree, cache))) => {
                    self.tree = tree;
                    self.cache = cache;
                }
                Some(Err(reason)) => warn!(
                    target: telemetry_target::RENDERING,
                    reason = reason.as_str(),
                    "the triangles of the scene are left as they were"
                ),
            }
            self.version += 1;
            self.built_from = Some(built_from);
        }
        match state {
            Some(state) if self.built_from != Some(state) => {
                let (surfaces, cache) = (surfaces(), std::mem::take(&mut self.cache));
                let job = jobs::spawn("triangle tree", move || {
                    build_tree(&surfaces, most_triangles, cache)
                });
                self.job = Some((state, job));
            }
            None if self.built_from.is_some() => {
                self.tree = TriangleTree::default();
                self.version += 1;
                self.built_from = None;
            }
            _ => {}
        }
    }
}

/// One mesh in one material, and everywhere it is drawn.
struct Surfaces {
    mesh: ContentKey,
    vertices: Arc<Vec<MeshVertex>>,
    indices: Arc<Vec<u32>>,
    bounds: Aabb,
    paint: Paint,
    places: Vec<ModelRows>,
}

/// An asset and the version of its content.
type ContentKey = (AssetKey, Option<u64>);

/// What a material makes of its whole surface. Cut-out ones stop as many rays as they are opaque.
struct Paint {
    color: [f32; 3],
    texture: Option<(ContentKey, Texture)>,
    is_cut_out: bool,
}

impl Paint {
    /// `None` for a material that light goes through.
    fn of(material: &Material, assets: &AssetManager) -> Option<Self> {
        if assets.handle_by_guid(TRANSLUCENT_SHADER_GUID) == Some(material.shader) {
            return None;
        }
        let color = match material.parameters.get("pbr_base") {
            Some(MaterialParameter::Color(color)) => *color,
            _ => [1.0; 3],
        };
        let cutoff = material.parameters.get("pbr_alpha_cutoff");
        let handle = material.textures.get("base_color").map(|slot| slot.texture);
        let texture = handle.and_then(|handle| {
            let texture = assets.get(handle)?;
            let key = (frame_asset_key(handle), assets.content_version(handle));
            Some((key, texture.clone()))
        });
        Some(Self {
            color,
            texture,
            is_cut_out: matches!(cutoff, Some(MaterialParameter::Scalar(cutoff)) if *cutoff > 0.0),
        })
    }
}

fn looks_of(scene: &SceneData, assets: &AssetManager) -> Vec<Look> {
    let still = scene
        .bins()
        .filter(|bin| !scene.bin_slots(bin)[0].is_empty());
    let look = |bin: &Bin| {
        let paint = Paint::of(assets.get(bin.material)?, assets)?;
        let texture = paint.texture.map(|(key, _)| key);
        let mesh = (bin.key.mesh, bin.mesh_version);
        Some((mesh, paint.color, texture, paint.is_cut_out))
    };
    still.filter_map(look).collect()
}

/// What one part of the scene shows. A material without the engine's values counts as white.
fn surfaces_of(scene: &SceneData, part: Part, assets: &AssetManager) -> Vec<Surfaces> {
    let surfaces = |bin: &Bin| {
        let slots = scene.bin_slots(bin)[part as usize].clone();
        if slots.is_empty() {
            return None;
        }
        let mesh = assets.get(bin.mesh)?;
        Some(Surfaces {
            mesh: (bin.key.mesh, bin.mesh_version),
            vertices: Arc::clone(&mesh.vertices),
            indices: Arc::clone(&mesh.indices),
            bounds: bin.local_bounds,
            paint: Paint::of(assets.get(bin.material)?, assets)?,
            places: scene.matrices()[slots.start as usize..slots.end as usize].to_vec(),
        })
    };
    scene.bins().filter_map(surfaces).collect()
}

/// A mesh with its fine detail merged, by the size of the cells in its own units.
type MergedMesh = Arc<(Vec<Vec3>, Vec<u32>)>;

/// What the next tree most likely needs again.
#[derive(Default)]
struct SurfaceCache {
    left_out: usize,
    meshes: HashMap<(ContentKey, u32), MergedMesh>,
    textures: HashMap<ContentKey, [f32; 4]>,
}

impl SurfaceCache {
    fn mesh(&mut self, surfaces: &Surfaces, cell: f32) -> MergedMesh {
        let merged = || {
            let vertices = surfaces.vertices.iter();
            let positions: Vec<Vec3> = vertices.map(|vertex| vertex.position.into()).collect();
            Arc::new(merged_by_cell(&positions, &surfaces.indices, cell))
        };
        let key = (surfaces.mesh, cell.to_bits());
        Arc::clone(self.meshes.entry(key).or_insert_with(merged))
    }

    /// The colour of a surface and how much of it is there.
    fn color(&mut self, paint: &Paint) -> ([f32; 3], f32) {
        let [red, green, blue, alpha] = match &paint.texture {
            Some((key, texture)) => *self.textures.entry(*key).or_insert_with(|| {
                // The renderer reports a texture that does not decode.
                texture.average_color().unwrap_or([1.0; 4])
            }),
            None => [1.0; 4],
        };
        let color = Vec3::from(paint.color) * Vec3::new(red, green, blue);
        (color.to_array(), if paint.is_cut_out { alpha } else { 1.0 })
    }
}

fn build_tree(
    surfaces: &[Surfaces],
    most_triangles: usize,
    mut cache: SurfaceCache,
) -> (TriangleTree, SurfaceCache) {
    let used: HashSet<ContentKey> = surfaces.iter().map(|surfaces| surfaces.mesh).collect();
    cache.meshes.retain(|(mesh, _), _| used.contains(mesh));
    let textures = surfaces
        .iter()
        .filter_map(|surfaces| surfaces.paint.texture.as_ref());
    let used: HashSet<ContentKey> = textures.map(|(key, _)| *key).collect();
    cache.textures.retain(|texture, _| used.contains(texture));

    let mut placed: Vec<(f32, &Surfaces, &ModelRows)> = Vec::new();
    for surfaces in surfaces {
        placed.extend(surfaces.places.iter().map(|place| {
            let bounds = surfaces.bounds.transformed(place);
            let size = Vec3::from(bounds.max) - Vec3::from(bounds.min);
            (size.length_squared(), surfaces, place)
        }));
    }
    placed.sort_by(|(one, ..), (other, ..)| other.total_cmp(one));

    let mut triangles = Vec::new();
    let mut left_out = 0;
    for (_, surfaces, rows) in placed {
        let [across, up, along] = rows.map(|[x, y, z, _]| Vec3::new(x, y, z));
        let turn = Mat3A::from_cols(across.into(), up.into(), along.into()).transpose();
        let offset = Vec3::new(rows[0][3], rows[1][3], rows[2][3]);
        let scale = [turn.x_axis, turn.y_axis, turn.z_axis].map(|axis| axis.length());
        let scale = scale.into_iter().fold(1e-6, f32::max);
        let mesh = cache.mesh(surfaces, CELL / scale);
        let (corners, indices) = &*mesh;
        if triangles.len() + indices.len() / 3 > most_triangles {
            left_out += 1;
            continue;
        }
        let (color, coverage) = cache.color(&surfaces.paint);
        triangles.extend(indices.as_chunks::<3>().0.iter().map(|triangle| Triangle {
            corners: triangle.map(|index| turn * corners[index as usize] + offset),
            color,
            coverage,
        }));
    }
    if std::mem::replace(&mut cache.left_out, left_out) < left_out {
        warn!(
            target: telemetry_target::RENDERING,
            surfaces = left_out,
            most_triangles,
            "some surfaces take no part in global illumination: they have too many triangles"
        );
    }
    (TriangleTree::build(&triangles), cache)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pill_engine::Handle;
    use pill_rendering::assets::{Mesh, Shader, TextureType};
    use pill_rendering::components::{MeshRendererComponent, TransformComponent};

    /// Syncs until both trees show the World as it is now.
    fn settle(query: &mut TriangleQuery, world: &mut World, assets: &AssetManager) {
        for _ in 0..1000 {
            world.increment_change_tick();
            query.sync(world, assets);
            let state = query.scene.static_changes() + query.look_changes;
            let is_still = query.still.built_from == Some(state);
            if is_still && query.moving.built_from.is_none() && query.moving.job.is_none() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        panic!("the trees were not built");
    }

    fn place_of(x: f32, scale: f32) -> TransformComponent {
        TransformComponent {
            translation: [x, 0.0, 0.0],
            scale: [scale; 3],
            ..Default::default()
        }
    }

    #[test]
    fn surfaces_are_placed_and_painted_and_a_removed_one_goes() {
        let mut world = World::new();
        pill_rendering::components::register_components(&mut world);
        let mut assets = AssetManager::new();
        let texels = vec![255, 255, 255, 255, 0, 0, 0, 0];
        let texture = Texture::from_rgba("leaf", TextureType::Color, texels, 2, 1).unwrap();
        let texture: Handle<Texture> = assets.add(texture);
        let leaf = Material::builder("leaf")
            .texture("base_color", &texture)
            .color_parameter("pbr_base", [1.0, 0.0, 0.0])
            .scalar_parameter("pbr_alpha_cutoff", 0.5);
        let leaf = assets.add(leaf.build());
        let mesh = assets.add(Mesh::triangle());
        let mut add = |place: TransformComponent| {
            let renderer = MeshRendererComponent::builder()
                .mesh(&mesh)
                .material(&leaf)
                .build();
            let entity = world.create_entity().with(place).with(renderer);
            entity.build().unwrap()
        };
        let near = add(place_of(5.0, 1.0));
        add(place_of(20.0, 4.0));

        let mut query = TriangleQuery::default();
        settle(&mut query, &mut world, &assets);

        let triangles = &query.still.tree.triangles;
        assert_eq!(triangles.len(), 2);
        assert!(triangles
            .iter()
            .all(|triangle| triangle.color == 0x8000_00FF));
        let reach = |place: usize| Vec3::from(triangles[place].edge_1).length();
        let larger = if reach(0) > reach(1) { 0 } else { 1 };
        assert!((reach(larger) / reach(1 - larger) - 4.0).abs() < 1e-3);
        assert!(triangles[larger].corner[0] > 15.0);

        let blue = [0.0, 0.0, 1.0];
        let parameters = &mut assets.get_mut(leaf).unwrap().parameters;
        parameters.insert("pbr_base".into(), MaterialParameter::Color(blue));
        settle(&mut query, &mut world, &assets);
        assert_eq!(query.still.tree.triangles[0].color, 0x80FF_0000);

        let version = query.still.version;
        assert!(world.destroy_entity(near));
        settle(&mut query, &mut world, &assets);
        assert_eq!(query.still.tree.triangles.len(), 1);
        assert!(query.still.version > version);

        let glass = Shader::new("glass").with_wgsl("vertex", "fragment");
        let glass = glass.build().unwrap();
        let glass = assets.add_named_with_guid("glass", TRANSLUCENT_SHADER_GUID, glass);
        assets.get_mut(leaf).unwrap().shader = glass.unwrap();
        settle(&mut query, &mut world, &assets);
        assert!(query.still.tree.triangles.is_empty());
    }

    /// `mesh` at these sizes.
    fn surfaces_of(mesh: &Mesh, key: u64, sizes: &[f32]) -> Surfaces {
        let positions = mesh.vertices.iter().map(|vertex| vertex.position);
        let place = |&size: &f32| crate::instance::model_rows(&place_of(0.0, size));
        Surfaces {
            mesh: (AssetKey(key), None),
            bounds: Aabb::of_points(positions),
            vertices: Arc::clone(&mesh.vertices),
            indices: Arc::clone(&mesh.indices),
            paint: Paint {
                color: [1.0; 3],
                texture: None,
                is_cut_out: false,
            },
            places: sizes.iter().map(place).collect(),
        }
    }

    #[test]
    fn the_largest_surfaces_stay_when_there_are_too_many() {
        let mesh = Mesh::triangle();
        let surfaces = surfaces_of(&mesh, 1, &[1.0, 3.0, 2.0]);
        let (tree, _) = build_tree(&[surfaces], 2, SurfaceCache::default());
        let edges = tree.triangles.iter();
        let edges = edges.map(|triangle| Vec3::from(triangle.edge_1).length());
        let one = Vec3::from(mesh.vertices[1].position) - Vec3::from(mesh.vertices[0].position);
        let smallest = edges.fold(f32::INFINITY, f32::min) / one.length();
        assert_eq!(tree.triangles.len(), 2);
        assert!((smallest - 2.0).abs() < 1e-3);
    }

    #[test]
    fn a_surface_that_does_not_fit_leaves_room_for_smaller_ones() {
        let mesh = Mesh::triangle();
        let [a, b, c] = [0, 1, 2].map(|index| mesh.vertices[index]);
        let two_sided = Mesh::from_data("two_sided", vec![a, b, c], vec![0, 1, 2, 2, 1, 0]);
        let surfaces = [
            surfaces_of(&two_sided, 1, &[9.0]),
            surfaces_of(&mesh, 2, &[1.0]),
        ];
        let (tree, cache) = build_tree(&surfaces, 1, SurfaceCache::default());
        assert_eq!((tree.triangles.len(), cache.left_out), (1, 1));
    }
}
