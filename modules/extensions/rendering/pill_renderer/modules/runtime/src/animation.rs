//! # Responsibilities
//! - Plays the clips of animated meshes: moves each animation's time along, and nothing else.

// External crates
use pill_engine::{system, AssetManager, Query, Res, SystemError, Time};
use pill_rendering::components::{AnimationComponent, MeshRendererComponent};

/// Moves every animation on by the last frame's time. One that stands still is not written, so the
/// scene stops counting its mesh as moving.
#[system(name = "animation", run_phase = "post_project")]
pub fn animation_system(
    time: Res<Time>,
    assets: Res<AssetManager>,
    mut animated: Query<(&mut AnimationComponent, &MeshRendererComponent)>,
) -> Result<(), SystemError> {
    let (Some(time), Some(assets)) = (time.get(), assets.get()) else {
        return Ok(());
    };
    for (mut animation, renderer) in animated.iter_mut() {
        let skin = assets
            .get(renderer.mesh)
            .and_then(|mesh| mesh.skin.as_ref());
        let Some(clip) = skin.and_then(|skin| skin.clips().get(animation.clip as usize)) else {
            continue;
        };
        let moved = animation.time_after(time.delta_seconds(), clip.duration);
        if moved != animation.time {
            animation.time = moved;
        }
    }
    Ok(())
}
