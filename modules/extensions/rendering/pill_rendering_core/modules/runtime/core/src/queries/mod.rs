//! # Responsibilities
//! - Holds the engine's World queries, one per file. A game writes its own the same way.

mod instances;
mod outlined;
mod scene;

pub use instances::InstanceBuffer;
pub use outlined::OutlinedQuery;
pub use scene::{SceneDraw, SceneQuery};
