//! `PILL_BISTRO_SWAP_AT_S`: an unload and a reload of textures during the ride.
//! # Responsibilities: remove every other texture, add it back [`RELOAD_AFTER_SECONDS`] later.

// External crates
use pill_assets::gltf_scene::SceneMaterial;
use pill_engine::{system, AssetManager, Handle, Res, ResMut, Resource, SystemError, Time, World};
use pill_rendering::gltf::{texture_slots, GltfImport};
use pill_rendering::{Material, Texture};

/// Seconds between the unload and the load that brings the textures back.
const RELOAD_AFTER_SECONDS: f32 = 5.0;

/// What the swap removes and brings back, and how far it has got. It keeps the textures it
/// removes: their sources decode again at the reload.
pub struct SwapState {
    at_seconds: f32,
    started_at: Option<f32>,
    phase: Phase,
    import: GltfImport,
    texture_handles: Vec<Handle<Texture>>,
    materials: Vec<(SceneMaterial, Handle<Material>)>,
    unloaded: Vec<(usize, Texture)>,
}

enum Phase {
    Waiting,
    Unloaded,
    Done,
}

impl Resource for SwapState {}

/// Schedules the swap `at_seconds` after its first run, on the scene as loaded.
pub(crate) fn insert_state(
    world: &mut World,
    at_seconds: f32,
    import: GltfImport,
    texture_handles: Vec<Handle<Texture>>,
    materials: Vec<(SceneMaterial, Handle<Material>)>,
) {
    world.insert_resource(SwapState {
        at_seconds,
        started_at: None,
        phase: Phase::Waiting,
        import,
        texture_handles,
        materials,
        unloaded: Vec::new(),
    });
}

/// Unloads the swapped textures at the swap time and loads them back [`RELOAD_AFTER_SECONDS`]
/// later.
#[system(name = "bistro_swap", order = 511)]
pub(crate) fn swap_system(
    time: Res<Time>,
    mut swap: ResMut<SwapState>,
    mut assets: ResMut<AssetManager>,
) -> Result<(), SystemError> {
    let (Some(time), Some(mut swap), Some(mut assets)) =
        (time.get(), swap.get_mut(), assets.get_mut())
    else {
        return Ok(());
    };
    let now = time.elapsed_seconds();
    let elapsed = now - *swap.started_at.get_or_insert(now);
    match swap.phase {
        Phase::Waiting if elapsed >= swap.at_seconds => {
            swap.rebind_materials(&mut assets, false);
            let unloaded = (0..swap.texture_handles.len())
                .filter(|index| is_swapped(*index))
                .filter_map(|index| Some((index, assets.remove(swap.texture_handles[index])?)))
                .collect();
            swap.unloaded = unloaded;
            swap.log("unloaded");
            swap.phase = Phase::Unloaded;
        }
        Phase::Unloaded if elapsed >= swap.at_seconds + RELOAD_AFTER_SECONDS => {
            swap.log("loaded");
            for (index, texture) in std::mem::take(&mut swap.unloaded) {
                swap.texture_handles[index] = assets.add(texture);
            }
            swap.rebind_materials(&mut assets, true);
            swap.phase = Phase::Done;
        }
        _ => {}
    }
    Ok(())
}

impl SwapState {
    /// Logs `event` with the count and RGBA8 level-0 megabytes of the unloaded textures.
    fn log(&self, event: &str) {
        let bytes: usize = self
            .unloaded
            .iter()
            .map(|(_, texture)| crate::level0_bytes(texture))
            .sum();
        pill_core::info!(
            target: "project",
            textures = self.unloaded.len(),
            megabytes = bytes / 1_000_000,
            "[bistro] swap {event}"
        );
    }

    /// Rebuilds every material that uses a swapped texture, with it when `with_swapped`.
    fn rebind_materials(&self, assets: &mut AssetManager, with_swapped: bool) {
        for (scene_material, handle) in &self.materials {
            let uses_swapped = texture_slots(scene_material)
                .into_iter()
                .filter_map(|(_, texture)| texture)
                .any(is_swapped);
            if !uses_swapped {
                continue;
            }
            let material = self.import.material(scene_material, |index| {
                (with_swapped || !is_swapped(index)).then(|| self.texture_handles[index])
            });
            if let Some(slot) = assets.get_mut(*handle) {
                *slot = material;
            }
        }
    }
}

/// Whether the swap unloads texture `index`: every other one.
fn is_swapped(index: usize) -> bool {
    index % 2 == 1
}
