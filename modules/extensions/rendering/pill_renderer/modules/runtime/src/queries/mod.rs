//! # Responsibilities
//! - Holds the World queries that need this renderer itself instead of only its `Gpu` interface.

mod traced_scene;

pub(crate) use traced_scene::TracedSceneQuery;
