//! A scene's post-processing look, as the materials its rendering chain passes draw
//! with.
//!
//! # Responsibilities
//!
//! - Define [`PostProcessProfile`]: one ordered list of materials a scene names
//!   on a `PostProcessingComponent`.
//! - Load a profile from a `.post_profile` file in `res` ([`StandaloneAsset`]
//!   with [`PostProcessProfileDocument`]), which names its materials by guid so
//!   the file still resolves in the next run.
//!
//! # Design
//!
//! The profile is the scene's half of post-processing, the way a sky material
//! is the scene's half of the sky. The rendering chain declares the passes and their
//! shaders; the profile supplies the values, and the renderer matches a material
//! to the running pass whose shader equals the material's own. Nothing here
//! adds or removes a pass: a scene changes its look, never the frame's
//! structure.
//!
//! One list, in the order the scene wrote it. Two materials that name the same
//! shader both match one pass, so the first wins and the renderer says so once.
//!
//! An entry is a [`ProfileMaterial`] rather than a bare handle for the reason a
//! pipeline's entries are [`PipelinePass`](crate::PipelinePass): a list of
//! mirrored values is what the editor draws as rows it can reorder, and a field
//! can be added to an entry later without changing the file's shape.

// External crates
use pill_engine::{
    asset, pill_mirror_object, AssetLoadResult, AssetManager, AssetReference, Handle, PillMirror,
    StandaloneAsset,
};
use serde::{Deserialize, Serialize};

// Current crate
use super::Material;

// =============================================================================
// ProfileMaterial
// =============================================================================

/// One material in a profile.
///
/// It holds the asset handle, not a copy of the material, so one material can
/// appear in several profiles and editing it moves every scene that names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PillMirror)]
pub struct ProfileMaterial {
    /// The material this entry supplies.
    pub material: Handle<Material>,
}

impl ProfileMaterial {
    /// Builds an entry that names `material`.
    pub fn new(material: Handle<Material>) -> Self {
        Self { material }
    }
}

// =============================================================================
// PostProcessProfile
// =============================================================================

/// The materials a scene's post-processing passes draw with.
///
/// A renderer matches each material to the running pass whose shader equals the
/// material's, and binds the material's values in place of that pass's own. A
/// pass with no matching material draws with the values the rendering chain gives it.
#[asset(standalone)]
#[pill_mirror_object(asset, standalone, shared = "pill_rendering::PostProcessProfile")]
#[derive(Clone, Debug, Default)]
pub struct PostProcessProfile {
    /// The materials, in the order the scene wrote them. When two name the same
    /// shader, the first is the one a pass draws with.
    pub materials: Vec<ProfileMaterial>,
}

impl PostProcessProfile {
    /// An empty profile, which leaves every pass drawing with its own values.
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends one material and returns the profile, so calls can be chained.
    pub fn with_material(mut self, material: Handle<Material>) -> Self {
        self.materials.push(ProfileMaterial::new(material));
        self
    }
}

// =============================================================================
// ProfileMaterialDocument
// =============================================================================

/// One entry in a `.post_profile` file: the material it names, by guid.
///
/// The reference's fields are written at the entry's top level instead of under
/// a key of their own, so an entry reads `{ "guid": … }` - the same shape a
/// pipeline's pass entries have.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ProfileMaterialDocument {
    /// The material this entry supplies.
    #[serde(flatten)]
    pub material: AssetReference<Material>,
}

impl Default for ProfileMaterialDocument {
    /// An entry that names no material.
    fn default() -> Self {
        Self {
            material: AssetReference::unset(),
        }
    }
}

// =============================================================================
// PostProcessProfileDocument
// =============================================================================

/// A profile as written in its `.post_profile` file.
///
/// A reference that names no loaded material resolves to [`Handle::INVALID`],
/// the same rule a material's shader and textures follow: the renderer reports
/// the material as unresolved and keeps drawing the pass with its own values.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PostProcessProfileDocument {
    /// The materials, in the order the scene wrote them.
    pub materials: Vec<ProfileMaterialDocument>,
}

impl StandaloneAsset for PostProcessProfile {
    type Document = PostProcessProfileDocument;
    const FILE_EXTENSION: &'static str = "post_profile";

    fn from_document(
        _name: &str,
        document: PostProcessProfileDocument,
        assets: &AssetManager,
    ) -> AssetLoadResult<Self> {
        Ok(Self {
            materials: document
                .materials
                .iter()
                .map(|entry| ProfileMaterial {
                    material: entry.material.resolve(assets),
                })
                .collect(),
        })
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// A profile file round-trips through its document: the entries are listed
    /// in order, each as a flat reference, and a loaded profile resolves them to
    /// the materials the store holds.
    #[test]
    fn a_profile_document_names_its_materials_in_order() {
        let mut assets = AssetManager::new();
        let first = assets
            .add_named_with_guid(
                "first",
                pill_engine::AssetGuid::from_name("first"),
                Material::builder("first").build(),
            )
            .expect("a free name");
        let second = assets
            .add_named_with_guid(
                "second",
                pill_engine::AssetGuid::from_name("second"),
                Material::builder("second").build(),
            )
            .expect("a free name");

        let document = PostProcessProfileDocument {
            materials: vec![
                ProfileMaterialDocument {
                    material: AssetReference::from_handle(&assets, second)
                        .expect("a guid to name it by"),
                },
                ProfileMaterialDocument {
                    material: AssetReference::from_handle(&assets, first)
                        .expect("a guid to name it by"),
                },
            ],
        };
        let profile =
            PostProcessProfile::from_document("profiles/a.post_profile", document, &assets)
                .expect("the materials resolve");

        assert_eq!(
            profile
                .materials
                .iter()
                .map(|entry| entry.material)
                .collect::<Vec<_>>(),
            vec![second, first],
            "the file's order is the profile's order"
        );

        let json = serde_json::to_value(PostProcessProfileDocument {
            materials: vec![ProfileMaterialDocument {
                material: AssetReference::from_handle(&assets, first)
                    .expect("a guid to name it by"),
            }],
        })
        .unwrap();
        assert!(
            json["materials"][0].get("guid").is_some(),
            "an entry writes its reference at the top level: {json}"
        );
    }

    /// The builder is the code path to the same value.
    #[test]
    fn the_builder_appends_materials_in_order() {
        let mut assets = AssetManager::new();
        let first = assets
            .add_named("first", Material::builder("first").build())
            .expect("a free name");
        let second = assets
            .add_named("second", Material::builder("second").build())
            .expect("a free name");

        let profile = PostProcessProfile::new()
            .with_material(first)
            .with_material(second);

        assert_eq!(
            profile
                .materials
                .iter()
                .map(|entry| entry.material)
                .collect::<Vec<_>>(),
            vec![first, second]
        );
    }
}
