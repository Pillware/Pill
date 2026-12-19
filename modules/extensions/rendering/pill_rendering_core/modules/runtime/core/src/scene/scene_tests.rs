//! Unit tests for the retained scene.
//!
//! # Responsibilities
//!
//! - Drive a real world and asset store through [`SceneData::sync`] and check
//!   slots, bins, parts and visibility after each edit.
//! - Compare the retained scene with a rebuild after seeded random edits.

// External crates
use glam::Mat4;
use pill_engine::{AssetManager, Entity, Handle, World};
use pill_rendering::assets::{Material, Mesh};
use pill_rendering::components::{
    AmbientLightComponent, MeshRendererComponent, TransformComponent,
};

// Current crate
use super::check::find_mismatches;
use super::visibility::{collect_visible, ViewFrustum, VisibleList};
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
fn promotion_static_slots_reported_dirty_once() {
    let mut fixture = Fixture::new();
    fixture.spawn([0.0; 3]);
    fixture.spawn([1.0, 0.0, 0.0]);
    for _ in 0..=PROMOTE_AFTER_SYNCS {
        fixture.sync();
    }
    let mut runs = Vec::new();

    fixture.scene.take_static_dirty_runs(&mut runs);
    assert_eq!(runs.iter().map(|run| run.len()).sum::<usize>(), 2);

    fixture.sync();
    fixture.scene.take_static_dirty_runs(&mut runs);
    assert!(runs.is_empty());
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
fn rendering_order_edit_rebins_all_its_drawables() {
    let mut fixture = Fixture::new();
    fixture.spawn([0.0; 3]);
    fixture.spawn([1.0, 0.0, 0.0]);
    fixture.sync();
    let key_before = fixture.scene.bins().next().unwrap().1.key;

    fixture
        .assets
        .get_mut(fixture.material)
        .unwrap()
        .rendering_order = 7;
    fixture.sync();

    let (_, bin) = fixture.scene.bins().next().unwrap();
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
    let mut list = VisibleList::default();

    collect_visible(&fixture.scene, &frustum, &mut list);

    assert_eq!(list.slots, vec![fixture.scene.slot_of(ahead).unwrap()]);
    assert_eq!(list.sections.len(), 1);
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
