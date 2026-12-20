//! # Responsibilities
//! - Holds the engine's World queries, one per file. A game writes its own the same way.

mod animated;
mod instances;
mod lights;
mod outlined;
mod scene;
mod triangles;

pub use animated::{AnimatedQuery, SkinBuffers};
pub use instances::InstanceBuffer;
pub use lights::{Lamp, LampCone, LampQuery};
pub use outlined::OutlinedQuery;
pub use scene::{SceneDraw, SceneQuery};
pub use triangles::{TriangleBuffers, TriangleQuery};
