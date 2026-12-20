//! Unit tests for the retained scene.
//!
//! # Responsibilities
//!
//! - Drive a real world and asset store through [`SceneData::sync`] and check
//!   slots, bins, parts and visibility after each edit.
//! - Compare the retained scene with a rebuild after seeded random edits.

// Standard library
use std::ops::Range;
use std::sync::Arc;

// External crates
use glam::{Mat4, Quat, Vec3};
use pill_engine::{AssetManager, Entity, Handle, World};
use pill_rendering::assets::{
    AnimationClip, ClipChannel, ClipInterpolation, ClipProperty, Joints, Material, Mesh, MeshSkin,
    NodePlace, Skeleton, SkeletonNode,
};
use pill_rendering::components::{
    AmbientLightComponent, AnimationComponent, MeshRendererComponent, TransformComponent,
};

// Current crate
use super::check::find_mismatches;
use super::visibility::{find_visible_runs, ViewFrustum};
use super::{Aabb, Part, SceneData, State, PROMOTE_AFTER_SYNCS};

// =============================================================================
// Fixture
// =============================================================================

struct Fixture {
    world: World,
    assets: AssetManager,
    mesh: Handle<Mesh>,
    material: Handle<Material>,
    scene: SceneData,
}

impl Fixture {
    fn new() -> Self {
        let mut world = World::new();
        pill_rendering::components::register_components(&mut world);
        let mut assets = AssetManager::new();
        let mesh = assets.add(Mesh::triangle());
        let material = assets.add(Material::builder("first").build());
        Self {
            world,
            assets,
            mesh,
            material,
            scene: SceneData::new(),
        }
    }

    fn spawn(&mut self, translation: [f32; 3]) -> Entity {
        self.world
            .create_entity()
            .with(TransformComponent {
                translation,
                ..Default::default()
            })
            .with(MeshRendererComponent {
                mesh: self.mesh,
                material: self.material,
                hidden: false,
            })
            .build()
            .unwrap()
    }

    fn sync(&mut self) {
        self.world.increment_change_tick();
        self.scene.sync(&self.world, &self.assets);
    }

    fn translate(&mut self, entity: Entity, translation: [f32; 3]) {
        self.world
            .get_component_mut::<TransformComponent>(entity)
            .unwrap()
            .translation = translation;
    }

    fn renderer(&mut self, entity: Entity) -> &mut MeshRendererComponent {
        self.world
            .get_component_mut::<MeshRendererComponent>(entity)
            .unwrap()
    }

    fn part_of(&self, entity: Entity) -> Option<Part> {
        match self.scene.state_of(entity) {
            State::Drawn { part, .. } => Some(part),
            _ => None,
        }
    }

    fn translation_in_slot(&self, entity: Entity) -> [f32; 3] {
        let rows = self.scene.matrices()[self.scene.slot_of(entity).unwrap() as usize];
        [rows[0][3], rows[1][3], rows[2][3]]
    }

    fn assert_matches_rebuild(&self) {
        let mismatches = find_mismatches(&self.scene, &self.world, &self.assets);
        assert!(mismatches.is_empty(), "{mismatches:#?}");
    }
}

// =============================================================================
// Tests
// =============================================================================

#[test]
fn first_sync_two_drawables_one_pair_shares_one_bin() {
    let mut fixture = Fixture::new();
    fixture.spawn([0.0; 3]);
    fixture.spawn([1.0, 0.0, 0.0]);

    fixture.sync();

    assert_eq!(fixture.scene.bin_count(), 1);
    assert_eq!(fixture.scene.drawn_count(), 2);
}

#[test]
fn move_rewrites_its_slot_only() {
    let mut fixture = Fixture::new();
    let moved = fixture.spawn([0.0; 3]);
    let still = fixture.spawn([5.0, 0.0, 0.0]);
    fixture.sync();
    let still_slot = fixture.scene.slot_of(still);

    fixture.translate(moved, [2.0, 3.0, 4.0]);
    fixture.sync();

    assert_eq!(fixture.translation_in_slot(moved), [2.0, 3.0, 4.0]);
    assert_eq!(fixture.translation_in_slot(still), [5.0, 0.0, 0.0]);
    assert_eq!(fixture.scene.slot_of(still), still_slot);
}

#[test]
fn remove_range_last_fills_the_gap() {
    let mut fixture = Fixture::new();
    let removed = fixture.spawn([0.0; 3]);
    fixture.spawn([1.0, 0.0, 0.0]);
    let last = fixture.spawn([2.0, 0.0, 0.0]);
    fixture.sync();
    let freed_slot = fixture.scene.slot_of(removed);

    assert!(fixture.world.destroy_entity(removed));
    fixture.sync();

    assert_eq!(fixture.scene.slot_of(removed), None);
    assert_eq!(fixture.scene.slot_of(last), freed_slot);
    assert_eq!(fixture.translation_in_slot(last), [2.0, 0.0, 0.0]);
}

#[test]
fn add_after_remove_reuses_freed_room() {
    let mut fixture = Fixture::new();
    let removed = fixture.spawn([0.0; 3]);
    fixture.spawn([1.0, 0.0, 0.0]);
    fixture.sync();
    let capacity = fixture.scene.slot_capacity();

    assert!(fixture.world.destroy_entity(removed));
    let added = fixture.spawn([3.0, 0.0, 0.0]);
    fixture.sync();

    assert_eq!(fixture.scene.slot_capacity(), capacity);
    assert_eq!(fixture.translation_in_slot(added), [3.0, 0.0, 0.0]);
}

#[test]
fn material_change_rebinned_into_dynamic_part() {
    let mut fixture = Fixture::new();
    let other_material = fixture.assets.add(Material::builder("second").build());
    let entity = fixture.spawn([0.0; 3]);
    fixture.spawn([1.0, 0.0, 0.0]);
    fixture.sync();

    fixture.renderer(entity).material = other_material;
    fixture.sync();

    assert_eq!(fixture.scene.bin_count(), 2);
    assert_eq!(fixture.part_of(entity), Some(Part::Dynamic));
    fixture.assert_matches_rebuild();
}

#[test]
fn hidden_frees_slot_shown_takes_one_back() {
    let mut fixture = Fixture::new();
    let entity = fixture.spawn([0.0; 3]);
    fixture.sync();

    fixture.renderer(entity).hidden = true;
    fixture.sync();
    assert_eq!(fixture.scene.slot_of(entity), None);
    assert_eq!(fixture.scene.bin_count(), 0);

    fixture.renderer(entity).hidden = false;
    fixture.sync();
    assert!(fixture.scene.slot_of(entity).is_some());
}

#[test]
fn still_for_promote_syncs_promoted_moved_demoted_same_sync() {
    let mut fixture = Fixture::new();
    let entity = fixture.spawn([0.0; 3]);
    fixture.sync();
    assert_eq!(fixture.part_of(entity), Some(Part::Dynamic));

    for _ in 0..PROMOTE_AFTER_SYNCS {
        fixture.sync();
    }
    assert_eq!(fixture.part_of(entity), Some(Part::Static));

    fixture.translate(entity, [0.0, 1.0, 0.0]);
    fixture.sync();
    assert_eq!(fixture.part_of(entity), Some(Part::Dynamic));
    assert_eq!(fixture.translation_in_slot(entity), [0.0, 1.0, 0.0]);
}

#[test]
fn animated_drawable_is_boxed_in_its_pose_and_moves_until_it_stops() {
    let mut fixture = Fixture::new();
    let node = SkeletonNode {
        parent: None,
        rest: NodePlace {
            translation: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            scale: Vec3::ONE,
        },
    };
    let slide = ClipChannel {
        node: 0,
        property: ClipProperty::Translation,
        interpolation: ClipInterpolation::Linear,
        times: vec![0.0, 1.0],
        values: vec![0.0, 0.0, 0.0, 10.0, 0.0, 0.0],
    };
    let clip = AnimationClip {
        name: "slide".to_owned(),
        channels: vec![slide],
        duration: 1.0,
    };
    let joints = Joints {
        nodes: vec![0],
        inverse_bind: vec![Mat4::IDENTITY],
    };
    let skeleton = Skeleton::new(vec![node], vec![joints], vec![clip]);
    let weights = (vec![[0; 4]; 3], vec![[1.0, 0.0, 0.0, 0.0]; 3]);
    let mesh = fixture.assets.get_mut(fixture.mesh).unwrap();
    let skin = MeshSkin::new(Arc::new(skeleton), 0, weights, false, &mesh.vertices);
    mesh.skin = Some(Arc::new(skin));
    let entity = fixture.spawn([0.0, 5.0, 0.0]);
    let animation = AnimationComponent::default();
    fixture.world.add_component(entity, animation).unwrap();
    let left_edge = |fixture: &Fixture| {
        let slot = fixture.scene.slot_of(entity).unwrap();
        fixture.scene.bounds()[slot as usize].min[0]
    };
    for step in 0..PROMOTE_AFTER_SYNCS + 4 {
        let time = step as f32 * 0.05;
        let animation = fixture
            .world
            .get_component_mut::<AnimationComponent>(entity);
        animation.unwrap().time = time;
        fixture.sync();
        assert!((left_edge(&fixture) - (10.0 * time - 0.5)).abs() < 1e-5);
        assert_eq!(fixture.part_of(entity), Some(Part::Dynamic));
    }
    let left = left_edge(&fixture);
    for _ in 0..=PROMOTE_AFTER_SYNCS {
        fixture.sync();
    }
    assert_eq!(fixture.part_of(entity), Some(Part::Static));
    fixture.assets.get_mut(fixture.mesh).unwrap();
    fixture.sync();
    assert_eq!(left_edge(&fixture), left);
    fixture.assert_matches_rebuild();
}

#[test]
fn still_drawables_uploaded_once_after_promotion() {
    let mut fixture = Fixture::new();
    fixture.spawn([0.0; 3]);
    fixture.spawn([1.0, 0.0, 0.0]);
    for _ in 0..=PROMOTE_AFTER_SYNCS {
        fixture.sync();
    }
    let mut runs = Vec::new();

    fixture.scene.take_upload_runs(false, &mut runs);
    assert_eq!(runs, vec![0..2]);

    fixture.sync();
    fixture.scene.take_upload_runs(false, &mut runs);
    assert!(runs.is_empty());
}

#[test]
fn last_matrix_is_where_a_drawable_was_the_sync_before() {
    let mut fixture = Fixture::new();
    fixture.scene = SceneData::with_last_matrices();
    let [still, mover, starter] = [1.0, 2.0, 3.0].map(|x| fixture.spawn([x, 0.0, 0.0]));
    let last_x = |fixture: &Fixture, entity| {
        let slot = fixture.scene.slot_of(entity).unwrap() as usize;
        fixture.scene.last_matrices().unwrap()[slot][0][3]
    };
    fixture.sync();
    for entity in [still, mover, starter] {
        let slot = fixture.scene.slot_of(entity).unwrap() as usize;
        assert_eq!(
            last_x(&fixture, entity),
            fixture.scene.matrices()[slot][0][3]
        );
    }
    for step in 0..PROMOTE_AFTER_SYNCS + 2 {
        fixture.translate(mover, [10.0 + step as f32, 0.0, 0.0]);
        fixture.sync();
        let before = if step == 0 { 2.0 } else { 9.0 + step as f32 };
        assert_eq!(last_x(&fixture, mover), before);
    }
    assert_eq!(fixture.part_of(starter), Some(Part::Static));

    // The first step out of the static part, beside new drawables that make the scene grow.
    fixture.translate(starter, [30.0, 0.0, 0.0]);
    let new = fixture.spawn([40.0, 0.0, 0.0]);
    for _ in 0..100 {
        fixture.spawn([50.0, 0.0, 0.0]);
    }
    fixture.sync();
    assert_eq!(last_x(&fixture, starter), 3.0);
    assert_eq!(last_x(&fixture, new), 40.0);

    // One taken out of the middle moves another to its slot, which keeps its own last matrix.
    fixture.translate(new, [41.0, 0.0, 0.0]);
    assert!(fixture.world.destroy_entity(mover));
    fixture.sync();
    assert_eq!(last_x(&fixture, new), 40.0);
    assert_eq!(last_x(&fixture, starter), 30.0);
}

#[test]
fn one_still_drawable_moved_only_its_slots_uploaded() {
    let mut fixture = Fixture::new();
    let entities: Vec<Entity> = (0..500)
        .map(|index| fixture.spawn([index as f32, 0.0, 0.0]))
        .collect();
    for _ in 0..=PROMOTE_AFTER_SYNCS {
        fixture.sync();
    }
    let mut runs = Vec::new();
    fixture.scene.take_upload_runs(false, &mut runs);
    let left = fixture.scene.slot_of(entities[10]).unwrap();

    fixture.translate(entities[10], [0.0, 1.0, 0.0]);
    fixture.sync();
    let entered = fixture.scene.slot_of(entities[10]).unwrap();
    fixture.scene.take_upload_runs(false, &mut runs);

    assert_eq!(runs, vec![left..left + 1, entered..entered + 1]);
}

#[test]
fn new_copy_gets_every_slot_in_use() {
    let mut fixture = Fixture::new();
    fixture.spawn([0.0; 3]);
    for _ in 0..=PROMOTE_AFTER_SYNCS {
        fixture.sync();
    }
    let moving = fixture.spawn([1.0, 0.0, 0.0]);
    fixture.sync();
    let mut runs = Vec::new();
    fixture.scene.take_upload_runs(false, &mut runs);

    fixture.scene.take_upload_runs(true, &mut runs);

    let slots = [0, fixture.scene.slot_of(moving).unwrap()];
    assert!(slots
        .iter()
        .all(|slot| runs.iter().any(|run| run.contains(slot))));
}

#[test]
fn unrelated_component_added_keeps_slot() {
    let mut fixture = Fixture::new();
    let entity = fixture.spawn([0.0; 3]);
    fixture.sync();
    let slot = fixture.scene.slot_of(entity);

    fixture
        .world
        .add_component(entity, AmbientLightComponent::default())
        .unwrap();
    fixture.sync();

    assert_eq!(fixture.scene.slot_of(entity), slot);
    assert_eq!(fixture.scene.drawn_count(), 1);
}

#[test]
fn id_reused_new_generation_drawn_old_forgotten() {
    let mut fixture = Fixture::new();
    let old = fixture.spawn([0.0; 3]);
    fixture.sync();

    assert!(fixture.world.destroy_entity(old));
    let reused = fixture.spawn([4.0, 0.0, 0.0]);
    fixture.sync();

    assert_eq!(reused.id(), old.id());
    assert_eq!(fixture.scene.slot_of(old), None);
    assert_eq!(fixture.translation_in_slot(reused), [4.0, 0.0, 0.0]);
    assert_eq!(fixture.scene.drawn_count(), 1);
}

#[test]
fn material_removed_parked_live_material_drawn() {
    let mut fixture = Fixture::new();
    let entity = fixture.spawn([0.0; 3]);
    fixture.sync();

    fixture.assets.remove(fixture.material);
    fixture.sync();
    assert_eq!(fixture.scene.state_of(entity), State::Parked);

    let replacement = fixture.assets.add(Material::builder("replacement").build());
    fixture.renderer(entity).material = replacement;
    fixture.sync();
    assert!(fixture.scene.slot_of(entity).is_some());
}

#[test]
fn transform_replaced_in_the_last_syncs_tick_new_matrix_kept() {
    let mut fixture = Fixture::new();
    let entity = fixture.spawn([0.0; 3]);
    fixture.sync();

    fixture
        .world
        .remove_component::<TransformComponent>(entity)
        .unwrap();
    fixture
        .world
        .add_component(
            entity,
            TransformComponent {
                translation: [5.0, 0.0, 0.0],
                ..Default::default()
            },
        )
        .unwrap();
    fixture.sync();

    assert_eq!(fixture.translation_in_slot(entity), [5.0, 0.0, 0.0]);
    fixture.assert_matches_rebuild();
}

#[test]
fn all_drawables_promoted_dynamic_slots_given_back() {
    let mut fixture = Fixture::new();
    for _ in 0..100 {
        fixture.spawn([0.0; 3]);
    }
    for _ in 0..=PROMOTE_AFTER_SYNCS {
        fixture.sync();
    }

    assert_eq!(fixture.scene.static_slots().len(), 128);
    assert_eq!(fixture.scene.dynamic_slots().len(), 0);
    fixture.assert_matches_rebuild();
}

#[test]
fn rendering_order_edit_rebins_all_its_drawables() {
    let mut fixture = Fixture::new();
    fixture.spawn([0.0; 3]);
    fixture.spawn([1.0, 0.0, 0.0]);
    fixture.sync();
    let key_before = fixture.scene.bins().next().unwrap().key;

    fixture
        .assets
        .get_mut(fixture.material)
        .unwrap()
        .rendering_order = 7;
    fixture.sync();

    let bin = fixture.scene.bins().next().unwrap();
    assert_ne!(bin.key, key_before);
    assert_eq!(fixture.scene.drawn_count(), 2);
    fixture.assert_matches_rebuild();
}

#[test]
fn box_behind_camera_not_listed() {
    let mut fixture = Fixture::new();
    let ahead = fixture.spawn([0.0, 0.0, -10.0]);
    fixture.spawn([0.0, 0.0, 10.0]);
    fixture.sync();
    let projection = glam::camera::rh::proj::directx::perspective(1.0, 1.0, 0.1, 100.0);
    let frustum = ViewFrustum::from_view_projection(&(projection * Mat4::IDENTITY));
    let mut runs = Vec::new();

    find_visible_runs(
        fixture.scene.bounds(),
        &frustum,
        fixture.scene.dynamic_slots(),
        &mut runs,
    );

    let slot = fixture.scene.slot_of(ahead).unwrap();
    assert_eq!(runs, vec![slot..slot + 1]);
}

/// The runs of boxes standing in front of the camera where `seen` says so and
/// behind it elsewhere.
fn runs_where(count: u32, seen: impl Fn(u32) -> bool) -> Vec<Range<u32>> {
    let bounds: Vec<Aabb> = (0..count)
        .map(|slot| {
            let z = if seen(slot) { -10.0 } else { 10.0 };
            Aabb::of_points([[-0.5, -0.5, z - 0.5], [0.5, 0.5, z + 0.5]])
        })
        .collect();
    let projection = glam::camera::rh::proj::directx::perspective(1.0, 1.0, 0.1, 100.0);
    let frustum = ViewFrustum::from_view_projection(&projection);
    let mut runs = Vec::new();
    find_visible_runs(&bounds, &frustum, 0..count, &mut runs);
    runs
}

#[test]
fn gap_of_16_one_run_gap_of_17_two() {
    assert_eq!(runs_where(18, |slot| slot == 0 || slot == 17), vec![0..18]);
    assert_eq!(
        runs_where(19, |slot| slot == 0 || slot == 18),
        vec![0..1, 18..19]
    );
}

#[test]
fn more_than_64_runs_whole_range() {
    let every_20th = |slot: u32| slot.is_multiple_of(20);

    assert_eq!(runs_where(64 * 20, every_20th).len(), 64);
    assert_eq!(runs_where(65 * 20, every_20th), vec![0..1300]);
}

#[test]
fn run_across_parallel_tasks_stays_one_run() {
    assert_eq!(
        runs_where(20_000, |slot| (3000..9000).contains(&slot)),
        vec![3000..9000]
    );
}

#[test]
fn wider_view_sees_a_box_the_narrow_one_misses() {
    let bounds = [Aabb::of_points([[8.0, 0.0, -10.0], [9.0, 1.0, -9.0]])];
    let runs_at = |aspect: f32| {
        let projection = glam::camera::rh::proj::directx::perspective(1.0, aspect, 0.1, 100.0);
        let mut runs = Vec::new();
        find_visible_runs(
            &bounds,
            &ViewFrustum::from_view_projection(&projection),
            0..1,
            &mut runs,
        );
        runs.len()
    };

    assert_eq!((runs_at(1.0), runs_at(2.0)), (0, 1));
}

#[test]
fn released_neighbours_merge_into_one_run() {
    let mut scene = SceneData::new();
    let first = scene.allocate(Part::Dynamic, 4);
    let second = scene.allocate(Part::Dynamic, 4);
    scene.allocate(Part::Dynamic, 4);

    scene.release(Part::Dynamic, first, 4);
    scene.release(Part::Dynamic, second, 4);

    assert_eq!(scene.allocate(Part::Dynamic, 8), first);
}

#[test]
fn one_bin_growing_keeps_its_slots_and_leaves_no_hole() {
    let mut fixture = Fixture::new();
    let first = fixture.spawn([0.0; 3]);
    fixture.sync();
    let first_slot = fixture.scene.slot_of(first);
    for _ in 0..99 {
        fixture.spawn([0.0; 3]);
    }
    fixture.sync();

    assert_eq!(fixture.scene.slot_of(first), first_slot);
    let dynamic = fixture.scene.dynamic_slots();
    assert_eq!(dynamic.end - dynamic.start, 128);
    fixture.assert_matches_rebuild();
}

#[test]
fn empty_box_not_visible() {
    let projection = glam::camera::rh::proj::directx::perspective(1.0, 1.0, 0.1, 100.0);
    let frustum = ViewFrustum::from_view_projection(&projection);

    assert!(!frustum.intersects(&Aabb::EMPTY));
}

#[test]
fn seeded_random_edits_match_a_rebuild_after_every_sync() {
    let mut fixture = Fixture::new();
    let other_material = fixture.assets.add(Material::builder("second").build());
    let mut alive: Vec<Entity> = Vec::new();
    let mut seed: u64 = 0x5eed;
    let mut next = |bound: u64| {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) % bound
    };
    for step in 0..600 {
        let pick = next(alive.len().max(1) as u64) as usize;
        match next(6) {
            0 | 1 => alive.push(fixture.spawn([next(50) as f32, 0.0, 0.0])),
            2 if !alive.is_empty() => {
                assert!(fixture.world.destroy_entity(alive.swap_remove(pick)));
            }
            3 if !alive.is_empty() => fixture.translate(alive[pick], [0.0, next(50) as f32, 0.0]),
            4 if !alive.is_empty() => {
                let renderer = fixture.renderer(alive[pick]);
                renderer.hidden = !renderer.hidden;
            }
            5 if !alive.is_empty() => {
                let (first, second) = (fixture.material, other_material);
                let renderer = fixture.renderer(alive[pick]);
                renderer.material = if renderer.material == first {
                    second
                } else {
                    first
                };
            }
            _ => {}
        }
        if step % 3 == 0 {
            fixture.sync();
            fixture.assert_matches_rebuild();
        }
    }
}
