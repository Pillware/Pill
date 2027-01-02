//! Asset previews on the rendering data extension's editor side: what a tile
//! shows, and the off-screen snapshot it asks a renderer for.
//!
//! # Responsibilities
//!
//! - Turn one preview request into the snapshot it asks for
//!   ([`request_preview_snapshots`]): a texture file as it is, a material on
//!   the preview sphere, a mesh with the neutral preview material.
//! - Install the sphere a material preview draws on and the material a mesh
//!   preview draws with ([`install_preview_assets`]).
//! - Frame a preview's camera so any asset fills its tile
//!   ([`framing_for_bounds`], [`sphere_framing`], [`mesh_framing`]).
//! - Hand the snapshot's colours back as the editor's own preview answers.
//!
//! # Design
//!
//! A renderer only draws: it takes a scene's instances and a camera, or a
//! texture file, and answers with the pixels. Everything that decides what a
//! tile shows lives here, next to the editor that owns the tiles, so the
//! renderer holds no asset kind, no preview sphere and no editor colour.
//!
//! These functions run from the snapshot exchange in [`crate::snapshots`], in
//! the `project` phase, before the renderer's `rendering` system in
//! `post_project`, so a preview asked for this frame is drawn this frame. The
//! background comes from the editor theme, so a transparent texture still reads
//! as a tile rather than as a hole.

// Standard library
use std::f32::consts::FRAC_PI_4;

// External crates
use pill_core::math::Vector3f;
use pill_core::telemetry::telemetry_target;
use pill_editor_core::style;
use pill_engine::common_components::TransformComponent;
use pill_engine::{AssetManager, Entity};
use pill_renderer_api::editor::{
    PreviewAsset, PreviewImage, PreviewRequests, PreviewResults, SnapshotCamera, SnapshotContent,
    SnapshotOutput, SnapshotRequest, SnapshotRequests,
};
use pill_renderer_api::{AssetKey, CameraComponent, RenderInstance};
use pill_rendering::assets::{Material, Mesh, MeshVertex};
use pill_rendering_core::camera::{look_at_transform, perspective_matrix, view_matrix};
use pill_rendering_core::frame::frame_asset_key;

// =============================================================================
// Constants
// =============================================================================

/// Edge length of one preview, in texels.
pub const PREVIEW_SIZE: u32 = 128;

/// The name the editor installs its preview sphere under.
///
/// The sphere is an ordinary asset, so the rendering chain (the project's list of render
/// passes) draws a material on it exactly as it draws a game's mesh: one
/// instance, with its own material.
pub const SPHERE_MESH_NAME: &str = "pill.preview.sphere";

/// The asset name the editor gives the material a mesh preview draws with.
///
/// A bare mesh has no material of its own, and the rendering chain's default one is a
/// mirror. A metal with nothing behind the camera shows no diffuse light and
/// reads as a flat dark shape, so a preview of a mesh gets a surface that shows
/// its form instead.
pub const MESH_MATERIAL_NAME: &str = "pill.preview.material";

/// How wide the preview camera's field of view is, in radians.
///
/// A preview is square, so the vertical and horizontal angles are the same.
const PREVIEW_FIELD_OF_VIEW_RADIANS: f32 = FRAC_PI_4;

// =============================================================================
// Free Functions
// =============================================================================

/// Turns the editor's queued preview requests into snapshot requests, and
/// answers an asset that cannot be drawn at once.
///
/// A request whose asset is missing or cannot be drawn - an unloaded material,
/// a mesh with no bounds - is answered at once with a refusal. The grid then
/// asks for the next tile instead of waiting for a picture that will never come.
pub fn request_preview_snapshots(
    preview_requests: &mut PreviewRequests,
    assets: &AssetManager,
    snapshot_requests: &mut SnapshotRequests,
    preview_results: &mut PreviewResults,
) {
    if preview_requests.pending.is_empty() {
        return;
    }
    let background = preview_background();
    for request in std::mem::take(&mut preview_requests.pending) {
        let asset_label = asset_label(&request.asset);
        match snapshot_for(&request.asset, &request.id, background, assets) {
            Some(snapshot) => {
                pill_core::debug!(
                    target: telemetry_target::EDITOR,
                    id = request.id,
                    asset = asset_label,
                    "preview drew"
                );
                snapshot_requests.pending.push(snapshot);
            }
            None => preview_results
                .results
                .push(PreviewImage::refused(request.id)),
        }
    }
}

// =============================================================================
// Snapshots
// =============================================================================

/// The background every preview square opens with: the editor's panel fill.
pub fn preview_background() -> [f32; 4] {
    style::to_linear_color(style::panel())
}

/// The kind a request's asset is, for the log line a suite reads.
pub fn asset_label(asset: &PreviewAsset) -> &'static str {
    match asset {
        PreviewAsset::Texture { .. } => "texture",
        PreviewAsset::Material { .. } => "material",
        PreviewAsset::Mesh { .. } => "mesh",
    }
}

/// Returns the snapshot one preview request asks for, or `None` when its asset
/// cannot be drawn.
pub fn snapshot_for(
    asset: &PreviewAsset,
    id: &u64,
    background: [f32; 4],
    assets: &AssetManager,
) -> Option<SnapshotRequest> {
    let (content, snapshot_output) = match asset {
        PreviewAsset::Texture { path } => (
            SnapshotContent::TextureFile { path: path.clone() },
            SnapshotOutput::Colour,
        ),
        PreviewAsset::Material { guid } => {
            let asset_guid = pill_engine::AssetGuid::parse(guid)?;
            let material_handle = assets.handle_by_guid::<Material>(asset_guid)?;
            let sphere_handle = assets.handle_by_name::<Mesh>(SPHERE_MESH_NAME)?;
            let instance = RenderInstance {
                entity: Entity::NULL,
                // The sphere sits at the origin; the camera is what stands
                // back from it.
                transform: TransformComponent::default(),
                mesh: frame_asset_key(sphere_handle),
                material: frame_asset_key(material_handle),
                rendering_order: 0,
            };
            (
                SnapshotContent::Scene {
                    instances: vec![instance],
                    camera: snapshot_camera(&sphere_framing()),
                },
                SnapshotOutput::Colour,
            )
        }
        PreviewAsset::Mesh { path } => {
            let mesh_handle = assets.handle_by_name::<Mesh>(path)?;
            let mesh = assets.get(mesh_handle)?;
            let framing = mesh_framing(&mesh.vertices)?;
            let instance = RenderInstance {
                entity: Entity::NULL,
                // The mesh is drawn where its own vertices put it, and the
                // framing's camera looks at their centre.
                transform: TransformComponent::default(),
                mesh: frame_asset_key(mesh_handle),
                // A bare mesh names no material, so it draws with the neutral
                // one installed for previews rather than the rendering chain's
                // mirror-like default, which reads as an unlit shape.
                material: preview_material_key(assets),
                rendering_order: 0,
            };
            (
                SnapshotContent::Scene {
                    instances: vec![instance],
                    camera: snapshot_camera(&framing),
                },
                SnapshotOutput::Colour,
            )
        }
    };
    Some(SnapshotRequest {
        id: *id,
        size: PREVIEW_SIZE,
        background,
        content,
        output: snapshot_output,
    })
}

/// Returns the renderer key of the material a mesh preview draws with.
///
/// If the store does not hold it - in a test, or on a renderer whose
/// registration never ran against this world - the instance names no material,
/// and the rendering chain draws it with its own default.
pub fn preview_material_key(assets: &AssetManager) -> AssetKey {
    let material_handle = assets
        .handle_by_name::<Material>(MESH_MATERIAL_NAME)
        .unwrap_or(pill_engine::Handle::INVALID);
    frame_asset_key(material_handle)
}

/// Returns the camera a framing's snapshot draws through, with the matrices a
/// renderer reads.
pub fn snapshot_camera(framing: &PreviewFraming) -> SnapshotCamera {
    let view_projection = perspective_matrix(
        framing.camera.vertical_fov,
        framing.camera.near,
        framing.camera.far,
        // A preview is square, so the vertical and horizontal angles agree.
        1.0,
    ) * view_matrix(&framing.transform);
    SnapshotCamera {
        position: framing.transform.translation,
        view_projection: view_projection.to_cols_array_2d(),
    }
}

// =============================================================================
// Framing
// =============================================================================

/// Where a preview's camera stands and what it draws through.
///
/// The camera looks at the centre of the object's bounds from a three-quarter
/// angle and stands back until the bounding sphere fits the field of view, so
/// any asset fills the tile and a solid reads as a solid rather than as a flat
/// outline.
pub struct PreviewFraming {
    /// The camera to draw through.
    pub camera: CameraComponent,
    /// Where the camera stands and which way it looks: the camera's own
    /// transform, never the drawn object's.
    pub transform: TransformComponent,
}

/// Frames a sphere of `radius` around `centre`, or returns `None` when the
/// bounds are unusable: a radius that is not positive or not finite, or a
/// centre that is not finite.
pub fn framing_for_bounds(centre: Vector3f, radius: f32) -> Option<PreviewFraming> {
    if !centre.is_finite() || !radius.is_finite() || radius <= 0.0 {
        return None;
    }
    let distance = radius / (PREVIEW_FIELD_OF_VIEW_RADIANS * 0.5).tan() * 1.15;
    let direction = Vector3f::new(0.45, 0.35, 1.0).normalize();
    let eye = centre + direction * distance;
    let camera = CameraComponent {
        vertical_fov: PREVIEW_FIELD_OF_VIEW_RADIANS.to_degrees(),
        near: (distance - radius * 2.0).max(distance * 0.01),
        far: distance + radius * 4.0,
        ..Default::default()
    };
    Some(PreviewFraming {
        camera,
        transform: look_at_transform(eye, centre),
    })
}

/// Returns the framing a material preview draws through, for the unit sphere at
/// the origin, whose bounds are known before a single vertex is read.
pub fn sphere_framing() -> PreviewFraming {
    framing_for_bounds(Vector3f::ZERO, 1.0).expect("a unit sphere has usable bounds")
}

/// Frames `vertices` with a camera, or returns `None` when the mesh has no
/// usable bounds: no vertices, all of them at one point, or bounds that never
/// become finite.
pub fn mesh_framing(vertices: &[MeshVertex]) -> Option<PreviewFraming> {
    let mut bounds_min = Vector3f::splat(f32::INFINITY);
    let mut bounds_max = Vector3f::splat(f32::NEG_INFINITY);
    for vertex in vertices {
        let position = Vector3f::from_array(vertex.position);
        bounds_min = bounds_min.min(position);
        bounds_max = bounds_max.max(position);
    }
    if !bounds_min.is_finite() || !bounds_max.is_finite() || bounds_min == bounds_max {
        return None;
    }
    framing_for_bounds(
        (bounds_min + bounds_max) * 0.5,
        ((bounds_max - bounds_min) * 0.5).length(),
    )
}

// =============================================================================
// Installed assets
// =============================================================================

/// Adds the sphere a material preview draws on and the material a mesh preview
/// draws with, unless the store already holds them.
///
/// The names are the editor's own, so a project never collides with them. A
/// second registration, which is what a reload does, finds them and changes
/// nothing.
pub fn install_preview_assets(world: &mut pill_engine::World) {
    let Some(assets) = world.get_resource_mut::<AssetManager>() else {
        return;
    };
    if assets.handle_by_name::<Mesh>(SPHERE_MESH_NAME).is_none() {
        let _ = assets.add_named(SPHERE_MESH_NAME, sphere_mesh());
    }
    if assets
        .handle_by_name::<Material>(MESH_MATERIAL_NAME)
        .is_none()
    {
        let _ = assets.add_named(MESH_MATERIAL_NAME, mesh_preview_material());
    }
}

/// The sphere a material preview draws on is built from this many segments
/// around it and this many rings from pole to pole.
const SPHERE_SEGMENT_COUNT: u32 = 32;
const SPHERE_RING_COUNT: u32 = 16;

/// The base colour of the surface a mesh preview draws.
const PREVIEW_SURFACE_COLOR: [f32; 3] = [0.8, 0.8, 0.8];

/// How rough that surface is: dull enough to show shading, smooth enough to
/// keep a highlight that follows the shape.
const PREVIEW_SURFACE_ROUGHNESS: f32 = 0.55;

/// Builds the unit sphere a material preview draws on.
///
/// Every vertex carries a position, a normal and texture coordinates, so a
/// shader that reads those three draws the ball, and one that samples a map
/// shows it wrapped around the ball. Its triangles wind the way the rendering chain's
/// culling expects, so the faces turned away from the camera are the ones
/// dropped.
pub fn sphere_mesh() -> Mesh {
    let mut vertices =
        Vec::with_capacity(((SPHERE_RING_COUNT + 1) * (SPHERE_SEGMENT_COUNT + 1)) as usize);
    for ring in 0..=SPHERE_RING_COUNT {
        let polar = std::f32::consts::PI * (ring as f32 / SPHERE_RING_COUNT as f32);
        let (sin_polar, cos_polar) = polar.sin_cos();
        for segment in 0..=SPHERE_SEGMENT_COUNT {
            let azimuth = std::f32::consts::TAU * (segment as f32 / SPHERE_SEGMENT_COUNT as f32);
            let (sin_azimuth, cos_azimuth) = azimuth.sin_cos();
            let normal = [sin_polar * cos_azimuth, cos_polar, sin_polar * sin_azimuth];
            vertices.push(MeshVertex {
                position: normal,
                texture_coordinates: [
                    segment as f32 / SPHERE_SEGMENT_COUNT as f32,
                    ring as f32 / SPHERE_RING_COUNT as f32,
                ],
                normal,
                tangent: [-sin_azimuth, 0.0, cos_azimuth],
                bitangent: [cos_polar * cos_azimuth, -sin_polar, cos_polar * sin_azimuth],
            });
        }
    }
    let vertices_per_ring = SPHERE_SEGMENT_COUNT + 1;
    let mut indices = Vec::with_capacity((SPHERE_RING_COUNT * SPHERE_SEGMENT_COUNT * 6) as usize);
    for ring in 0..SPHERE_RING_COUNT {
        for segment in 0..SPHERE_SEGMENT_COUNT {
            let top = ring * vertices_per_ring + segment;
            let bottom = top + vertices_per_ring;
            // Wound so that the outside of the ball is the face turned toward
            // the camera, the side the rendering chain keeps when it culls back faces.
            // Swapping two corners of a triangle flips which side is the
            // front, so the order of the three indices is all that decides it.
            indices.extend_from_slice(&[top, top + 1, bottom]);
            indices.extend_from_slice(&[top + 1, bottom + 1, bottom]);
        }
    }
    Mesh::from_data(SPHERE_MESH_NAME, vertices, indices)
}

/// Builds the material a mesh preview draws with.
///
/// It names no shader, so it is drawn by whichever shader the rendering chain uses for a
/// material that names none: a project with its own rendering chain sees its own shading,
/// exactly as its scenes do. Its parameters are the slots the shipped PBR
/// shader reads; a rendering chain whose shader declares other slots ignores them.
pub fn mesh_preview_material() -> Material {
    Material::builder(MESH_MATERIAL_NAME)
        .color_parameter("pbr_base", PREVIEW_SURFACE_COLOR)
        .scalar_parameter("pbr_roughness", PREVIEW_SURFACE_ROUGHNESS)
        .scalar_parameter("pbr_metallic", 0.0)
        .color_parameter("pbr_emissive", [0.0, 0.0, 0.0])
        .build()
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// A vertex at `position`, with the attributes a preview never reads set to
    /// a unit basis.
    fn vertex(position: [f32; 3]) -> MeshVertex {
        MeshVertex {
            position,
            texture_coordinates: [0.0, 0.0],
            normal: [0.0, 1.0, 0.0],
            tangent: [1.0, 0.0, 0.0],
            bitangent: [0.0, 0.0, 1.0],
        }
    }

    /// The corners of an axis-aligned box from `-1` to `1`.
    fn unit_box() -> Vec<MeshVertex> {
        let mut corners = Vec::with_capacity(8);
        for x in [-1.0, 1.0] {
            for y in [-1.0, 1.0] {
                for z in [-1.0, 1.0] {
                    corners.push(vertex([x, y, z]));
                }
            }
        }
        corners
    }

    /// The sphere a material preview draws on is a unit ball whose triangles are
    /// well formed: three indices per face, and every index in range.
    #[test]
    fn the_preview_sphere_is_a_unit_ball_with_valid_triangles() {
        let mesh = sphere_mesh();
        assert!(!mesh.vertices.is_empty() && !mesh.indices.is_empty());
        assert_eq!(mesh.indices.len() % 3, 0);
        for vertex in mesh.vertices.iter() {
            let length = Vector3f::from_array(vertex.position).length();
            assert!(
                (length - 1.0).abs() < 1e-4,
                "a sphere vertex sits {length} from the centre"
            );
        }
        assert!(
            mesh.indices
                .iter()
                .all(|vertex_index| (*vertex_index as usize) < mesh.vertices.len()),
            "an index points past the vertices"
        );
    }

    /// Every triangle of the preview sphere turns its front toward the outside
    /// of the ball, so the rendering chain's back-face culling drops the far side and the
    /// camera sees the near side. Wound the other way round, the visible pixels
    /// would be the inside of the far side, lit by nothing.
    #[test]
    fn the_preview_spheres_faces_turn_outward() {
        let mesh = sphere_mesh();
        let mut checked_face_count = 0;
        for triangle in mesh.indices.as_chunks::<3>().0 {
            let corner = |corner_index: usize| {
                Vector3f::from_array(mesh.vertices[triangle[corner_index] as usize].position)
            };
            let (first, second, third) = (corner(0), corner(1), corner(2));
            let face_normal = (second - first).cross(third - first);
            if face_normal.length() < 1e-6 {
                // The quad touching a pole has one triangle of zero area,
                // because a pole vertex and the one beside it are the same
                // point.
                continue;
            }
            let centroid = (first + second + third) / 3.0;
            assert!(
                face_normal.dot(centroid) > 0.0,
                "a face at {centroid} turns away from the ball: {face_normal}"
            );
            checked_face_count += 1;
        }
        assert!(
            checked_face_count
                >= (SPHERE_RING_COUNT * SPHERE_SEGMENT_COUNT * 2 - SPHERE_SEGMENT_COUNT * 2)
                    as usize,
            "only {checked_face_count} faces had any surface to check"
        );
    }

    /// The material a mesh preview draws with is a mid-grey dielectric, not the
    /// rendering chain's mirror-like default: metal with no environment behind it takes
    /// no diffuse light and reads as an unlit blob.
    #[test]
    fn the_mesh_preview_material_is_a_neutral_dielectric() {
        let material = mesh_preview_material();
        assert_eq!(material.name, MESH_MATERIAL_NAME);
        assert_eq!(
            material.shader,
            pill_engine::Handle::INVALID,
            "the rendering chain's own shader is what draws it"
        );
        assert_eq!(
            material.parameters.get("pbr_base"),
            Some(&pill_rendering::assets::MaterialParameter::Color(
                PREVIEW_SURFACE_COLOR
            ))
        );
        assert_eq!(
            material.parameters.get("pbr_metallic"),
            Some(&pill_rendering::assets::MaterialParameter::Scalar(0.0)),
            "a dielectric shows shading; a metal shows only the lights"
        );
        assert_eq!(
            material.parameters.get("pbr_emissive"),
            Some(&pill_rendering::assets::MaterialParameter::Color([
                0.0, 0.0, 0.0
            ])),
            "a preview surface gives off no light of its own"
        );
    }

    /// A material preview frames the unit sphere it draws on from outside: the
    /// eye stands clear of the ball, looks at its centre, and the ball fits
    /// inside the field of view.
    #[test]
    fn the_material_preview_frames_the_unit_sphere_from_outside() {
        let framing = sphere_framing();
        let eye = Vector3f::from_array(framing.transform.translation);
        let distance = eye.length();
        assert!(
            distance > 1.5,
            "the eye must stand clear of the unit sphere, not inside it: {distance}"
        );
        let camera = snapshot_camera(&framing);
        let clip = pill_core::math::Matrix4f::from_cols_array_2d(&camera.view_projection)
            * pill_core::math::Vector4f::new(0.0, 0.0, 0.0, 1.0);
        assert!(clip.w > 0.0, "the sphere's centre is ahead of the camera");
        assert!(
            (clip.x / clip.w).abs() < 1e-4 && (clip.y / clip.w).abs() < 1e-4,
            "the camera must look at the sphere's centre: {clip:?}"
        );
        assert!(
            framing.camera.near < distance - 1.0,
            "the sphere's near side must be past the near plane"
        );
        let half_angle = (framing.camera.vertical_fov * 0.5).to_radians();
        assert!(
            (1.0 / distance).asin() < half_angle,
            "the whole ball must fit inside the field of view"
        );
    }

    /// A mesh preview's camera frames the whole mesh inside the square.
    #[test]
    fn a_mesh_preview_frames_the_whole_mesh_inside_the_square() {
        let framing = mesh_framing(&unit_box()).expect("a box has bounds to frame");
        let camera = snapshot_camera(&framing);
        let matrix = pill_core::math::Matrix4f::from_cols_array_2d(&camera.view_projection);
        let mut widest_extent: f32 = 0.0;
        for corner in unit_box() {
            let clip = matrix
                * pill_core::math::Vector4f::new(
                    corner.position[0],
                    corner.position[1],
                    corner.position[2],
                    1.0,
                );
            assert!(clip.w > 0.0, "a corner landed behind the camera");
            let ndc = clip.truncate() / clip.w;
            assert!(
                ndc.x.abs() <= 1.0 && ndc.y.abs() <= 1.0 && (0.0..=1.0).contains(&ndc.z),
                "a corner fell outside the clip volume: {ndc:?}"
            );
            widest_extent = widest_extent.max(ndc.x.abs().max(ndc.y.abs()));
        }
        assert!(
            widest_extent >= 0.5,
            "the mesh filled only {widest_extent:.2} of the square, so the preview would be mostly empty"
        );
    }

    /// A mesh with no bounds to frame is not drawn, so its tile keeps its type
    /// icon instead of asking again forever.
    #[test]
    fn a_mesh_with_no_extent_is_not_drawn() {
        assert!(mesh_framing(&[]).is_none());
        let point = vertex([0.5, 0.5, 0.5]);
        assert!(mesh_framing(&[point, point]).is_none());
        // A vertex with no usable position gives no bound to frame. The other
        // vertices still do, but a mesh made only of such vertices does not.
        assert!(mesh_framing(&[vertex([f32::NAN, 0.0, 0.0])]).is_none());
        let unplaced_then_placed = [vertex([f32::NAN, 0.0, 0.0]), vertex([1.0, 1.0, 1.0])];
        assert!(mesh_framing(&unplaced_then_placed).is_some());
    }

    /// Registering twice finds the assets the first call added, so a reload
    /// changes nothing.
    #[test]
    fn the_preview_assets_are_installed_once() {
        let mut world = pill_engine::World::new();
        world.insert_resource(pill_engine::AssetManager::default());
        install_preview_assets(&mut world);
        install_preview_assets(&mut world);
        let assets = world.get_resource::<pill_engine::AssetManager>().unwrap();
        assert!(assets.handle_by_name::<Mesh>(SPHERE_MESH_NAME).is_some());
        assert!(assets
            .handle_by_name::<Material>(MESH_MATERIAL_NAME)
            .is_some());
    }
}
