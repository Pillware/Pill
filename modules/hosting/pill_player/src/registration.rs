//! The owners that a module, the renderer and the project register their ECS
//! systems under.
//!
//! # Responsibilities
//!
//! - Give each part that registers ECS systems an owner, and record every
//!   system it registers under that owner.
//! - Run an entry point with that owner set for the length of the call.
//!
//! # Design
//!
//! An owner is a tag stored with each registered system that says what
//! registered it. It is one extension, the renderer, the project, the
//! project's own editor crate, or the engine for its own systems. A system
//! gets whichever owner was active when it was registered, so the caller must
//! set the owner around the call that registers the systems
//! ([`register_module`]).
//!
//! The owner decides three things: what a reload clears, what a pause
//! suspends, and how the editor's system list labels a row. A statically
//! linked build and the reloading host both get it from [`extension_owner`]
//! or [`renderer_owner`], so a module registers under the same owner in
//! either mode.

// External crates
use pill_engine::{Engine, SystemOwner};

// =============================================================================
// Constants
// =============================================================================

/// The registration scope the project's systems are registered in: no owner
/// is set, so the systems keep the owner already in effect, which is
/// [`SystemOwner::PROJECT`] outside a module's registration.
pub const PROJECT_SCOPE: Option<SystemOwner> = None;

// =============================================================================
// Free Functions
// =============================================================================

/// Returns the owner that the extension at `index` registers its systems
/// under.
///
/// `index` counts from zero in the order the host loads the extensions. When
/// the project uses a renderer, the renderer's own data crate is the first
/// extension.
pub fn extension_owner(index: usize) -> SystemOwner {
    SystemOwner::extension(index)
}

/// Returns the owner that a renderer registers its systems under.
///
/// The engine reserves this owner ([`SystemOwner::RENDERER`]) instead of
/// using the next number after the extensions. A host can skip an extension
/// and keep that module's owner free for a later load, so counting the
/// extensions that did load can produce an owner that is already taken.
/// Deriving the renderer's owner from that count could give the renderer and
/// a module the same owner, and a reload of either would then clear the
/// other's systems.
pub fn renderer_owner() -> SystemOwner {
    SystemOwner::RENDERER
}

/// Runs `init` with the owner from `scope` set for the length of the call,
/// and returns the status `init` reported.
///
/// The engine records every ECS system `init` registers under that owner.
/// With no scope, no owner is set, so the systems keep the owner that was
/// already in effect. Outside a module's registration that is
/// [`SystemOwner::PROJECT`].
pub fn register_module(
    engine: &mut Engine,
    scope: Option<SystemOwner>,
    init: impl FnOnce(&mut Engine) -> u32,
) -> u32 {
    match scope {
        Some(system_owner) => {
            engine.begin_module_registration(system_owner);
            let status = init(engine);
            engine.end_module_registration();
            status
        }
        None => init(engine),
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// Extension owners start at one, and the renderer's owner stays outside
    /// the extension range whatever the host loaded.
    #[test]
    fn owners_follow_the_load_order() {
        for index in 0..4usize {
            assert_eq!(extension_owner(index).0, index as u64 + 1);
            assert_ne!(renderer_owner(), extension_owner(index));
            assert_eq!(extension_owner(index).extension_index(), Some(index));
        }
        assert_eq!(renderer_owner(), SystemOwner::RENDERER);
        assert_eq!(renderer_owner().extension_index(), None);
        assert_ne!(renderer_owner(), SystemOwner::PROJECT);
        assert_ne!(renderer_owner(), SystemOwner::ENGINE);
    }

    /// The status a scoped entry point reports comes back from
    /// `register_module`, and the unscoped path still runs the entry point.
    #[test]
    fn a_scoped_entry_point_reports_its_status() {
        let mut engine = Engine::new();
        assert_eq!(
            register_module(&mut engine, Some(extension_owner(0)), |_| 7),
            7
        );
        assert_eq!(register_module(&mut engine, PROJECT_SCOPE, |_| 0), 0);
    }
}
