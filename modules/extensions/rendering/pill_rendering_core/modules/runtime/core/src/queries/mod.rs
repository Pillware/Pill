//! # Responsibilities
//! - Holds the engine's World queries, one per file. A game writes its own the same way.

mod instances;
mod lights;
mod outlined;
mod scene;

pub use instances::InstanceBuffer;
pub use lights::{Lamp, LampCone, LampQuery};
pub use outlined::OutlinedQuery;
pub use scene::{SceneDraw, SceneQuery};
