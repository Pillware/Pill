//! Which shader a newly created file should name, and the world resource that
//! carries that answer from a renderer to the editor.
//!
//! # Responsibilities
//!
//! - Carry the shader a newly created file should name ([`DefaultShader`]).
//! - Insert that value where it is missing ([`ensure_editor_resources`]), so a
//!   renderer that sets it never has to insert a resource of its own.
//!
//! # Design
//!
//! An editor writes files. It does not own a rendering chain, so it cannot work
//! out which shader a material or a pass should start with. The renderer that
//! owns the rendering chain knows, and says so through this value.
//!
//! A frontend that never creates a file ignores the value. A renderer that
//! cannot name a shader leaves it empty. A created file then names no shader,
//! and the renderer draws that material with the shader it uses for a material
//! that names none.
//!
//! The value is a resource rather than a function because it crosses a DLL
//! boundary. A renderer sets it, the editor reads it, and neither links the
//! other. The host inserts it before any artifact loads, because a renderer may
//! register no data of its own: a failed load of a module clears only its
//! systems, and that is safe only while the module owns no data.

// External crates
use pill_engine::{AssetGuid, Resource, World};

// =============================================================================
// DefaultShader
// =============================================================================

/// The shader a newly created material or pass should name, when the renderer
/// can name one.
///
/// `None` means the renderer had no shader to name. Neither a pass in the
/// rendering chain nor the shader the renderer falls back to was in the project's asset
/// store. A created file then names no shader, and the renderer draws the
/// material with the shader it uses for one that names none.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DefaultShader {
    /// The guid of the shader the editor writes into a created file that names
    /// no shader.
    pub guid: Option<AssetGuid>,
}

impl DefaultShader {
    /// Returns a value that gives `guid` as the shader a created file should
    /// name.
    pub fn with(guid: AssetGuid) -> Self {
        Self { guid: Some(guid) }
    }

    /// Returns the guid of the shader a created file should name, or `None` when
    /// the renderer named none.
    pub fn guid(&self) -> Option<AssetGuid> {
        self.guid
    }
}

impl Resource for DefaultShader {
    /// Infrastructure, not game state. Play leaves this value alone, and Stop
    /// does not restore it.
    fn play_state() -> pill_engine::resource::PlayState {
        pill_engine::resource::PlayState::Keep
    }

    /// The name the renderer's artifact and the editor's artifact both know
    /// this resource by. It is how the value one of them sets reaches the
    /// other.
    fn shared_name() -> Option<&'static str> {
        Some("pill_renderer_api::DefaultShader")
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Inserts the default value unless the world already has one, so a value the
/// renderer set is never overwritten.
pub fn ensure_editor_resources(world: &mut World) {
    if !world.has_resource::<DefaultShader>() {
        world.insert_resource(DefaultShader::default());
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// Both the renderer's artifact and the editor's know this value by the
    /// same name, so the value the renderer sets is the one the editor reads.
    #[test]
    fn the_world_shares_the_default_shader_by_one_name() {
        assert_eq!(
            DefaultShader::shared_name(),
            Some("pill_renderer_api::DefaultShader")
        );
    }

    /// A world that already holds the value keeps it when the installer runs
    /// again, which is what lets a renderer's answer survive a reload.
    #[test]
    fn installing_twice_keeps_the_answer_the_renderer_gave() {
        let mut world = World::new();
        ensure_editor_resources(&mut world);
        let shader_guid = AssetGuid::from_name("an editor's shader");
        world.get_resource_mut::<DefaultShader>().unwrap().guid = Some(shader_guid);

        ensure_editor_resources(&mut world);

        assert_eq!(
            world.get_resource::<DefaultShader>().unwrap().guid(),
            Some(shader_guid),
            "a second install must not clear what the renderer said"
        );
    }
}
