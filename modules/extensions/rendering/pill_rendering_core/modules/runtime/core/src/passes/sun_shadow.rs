//! # Responsibilities
//! - Draws the shadow maps of one directional light, and keeps the far ones between frames.

// External crates
use glam::camera::rh::{proj::directx::orthographic, view::look_to_mat4};
use glam::{Mat4, Quat, Vec3};
use pill_engine::common_components::rotation_or_identity;
use pill_renderer_api::error::Result;
use pill_renderer_api::gpu::{BufferUsage, DepthBias, TextureFormat, TextureId};
use pill_renderer_api::pass::{
    FrameContext, InitContext, Pass, PassIo, PixelBuffer, QueryHandle, Target, View,
};
use pill_renderer_api::pipeline::Pipeline;
use pill_renderer_api::{DirectionalLightBlock, LightBlock, RenderViewport, Role};

// Current crate
use super::casters::{light_up, CasterPrints, Casters, TileDraw, TilePainter, Tiles};
use crate::camera::{sanitize_orthographic_height, sanitize_projection_inputs};
use crate::queries::SceneQuery;
use crate::scene::visibility::ViewFrustum;
use crate::scene::{Aabb, Part};

/// The maps: one near the eye, one past it, and one for the rest.
const MAPS: usize = 3;

/// The tiles in a row of the atlas, and the rows. The first three are the maps in their order.
const TILES_PER_ROW: usize = 2;

/// The tile with what moves in the middle map. The map itself holds what stands still.
const MOVING_TILE: usize = 3;

/// The share of a map's distance that it lights alone, 1 - `SUN_SHADOW_FADE` of `sun_shadow.hlsl`.
const ALONE: f32 = 0.9;

/// How many times as far as the near map the last one reaches before there are three.
const FAR_WITH_TWO: f32 = 2.0;

/// How much larger than needed a kept map is drawn, so the eye can move before it is drawn again.
const KEPT_MARGIN: f32 = 1.25;

/// How many times that size a kept map may have before it is drawn again for being too coarse.
const KEPT_EXCESS: f32 = 2.0;

/// What the pass reads.
pub struct SunShadowInputs {
    pub scene: QueryHandle<SceneQuery>,
}

/// What the pass writes: an atlas with every map, and a uniform buffer that says how to read it.
#[derive(Clone, Copy)]
pub struct SunShadowOutputs {
    pub map: Target,
    pub values: PixelBuffer,
}

impl SunShadowOutputs {
    /// Adds the maps and their values to a pipeline.
    pub fn add(pipeline: &mut Pipeline, settings: &SunShadowSettings) -> Self {
        let side = settings.map_size * TILES_PER_ROW as u32;
        let size = (side, side);
        let values_size = size_of::<SunShadowValues>() as u64;
        Self {
            map: pipeline.fixed_target("sun_shadow", TextureFormat::Depth16Unorm, size),
            values: pipeline.fixed_buffer("sun_shadow_values", values_size, BufferUsage::Uniform),
        }
    }
}

/// The first map reaches `near_distance` from the camera, the others as far as something can be
/// seen, or `distance`. The biases keep a surface from shading itself, the second in texels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SunShadowSettings {
    pub map_size: u32,
    pub near_distance: f32,
    pub distance: f32,
    pub depth_bias: DepthBias,
    pub normal_bias: f32,
}

impl Default for SunShadowSettings {
    fn default() -> Self {
        Self {
            map_size: 2048,
            near_distance: 30.0,
            distance: f32::INFINITY,
            depth_bias: DepthBias {
                constant: 2,
                slope: 2.0,
            },
            normal_bias: 1.5,
        }
    }
}

impl SunShadowSettings {
    /// How far each map reaches, as many as it takes to see as far as `farthest`.
    fn distances(&self, farthest: f32) -> Vec<f32> {
        let near = self.near_distance.min(self.distance);
        let far = self.distance.min(farthest / ALONE);
        if far <= near {
            vec![near]
        } else if far <= near * FAR_WITH_TWO {
            vec![near, far]
        } else {
            vec![near, (near * far).sqrt(), far]
        }
    }
}

/// Draws the shadow maps of the first directional light that casts shadows.
pub struct SunShadowPass {
    pub inputs: SunShadowInputs,
    pub outputs: SunShadowOutputs,
    pub settings: SunShadowSettings,
}

/// What the pass holds on the GPU, and what it knows of the tiles there.
pub struct SunShadowGpu {
    painter: TilePainter,
    atlas: Option<TextureId>,
    still_casters: CasterPrints,
    kept: [Option<KeptMap>; MAPS - 1],
    frame: usize,
}

/// What a map past the first was drawn with. `nearest` is the light-space height of its near side.
struct KeptMap {
    fit: LightFit,
    direction: Vec3,
    nearest: f32,
    version: u64,
    casters: u64,
}

/// `SunShadowMap` of `sun_shadow.hlsl`.
#[repr(C)]
#[derive(Clone, Copy, Default, bytemuck::Pod, bytemuck::Zeroable)]
struct MapValues {
    view_projection: Mat4,
    place: [f32; 2],
    distance: f32,
    normal_offset: f32,
}

/// `SunShadowParams` of `sun_shadow.hlsl`.
#[repr(C)]
#[derive(Clone, Copy, Default, bytemuck::Pod, bytemuck::Zeroable)]
struct SunShadowValues {
    maps: [MapValues; MAPS],
    forward: Vec3,
    light_index: u32,
    moving_place: [f32; 2],
    tile_share: f32,
    texels: f32,
    count: u32,
    unused: [u32; 3],
}

impl Pass for SunShadowPass {
    type Gpu = SunShadowGpu;

    fn io(&self, io: &mut PassIo) {
        io.query(self.inputs.scene);
        io.write(self.outputs.map);
        io.write(self.outputs.values);
    }

    fn init(&self, ctx: &mut InitContext<'_>) -> Result<SunShadowGpu> {
        let format = ctx.format(self.outputs.map)?;
        // A caster between the light and the box throws the same shadow from the box's near side.
        let clamp_depth = ctx.gpu.can_clamp_depth();
        Ok(SunShadowGpu {
            painter: TilePainter::new(ctx.gpu, format, self.settings.depth_bias, clamp_depth)?,
            atlas: None,
            still_casters: CasterPrints::default(),
            kept: Default::default(),
            frame: 0,
        })
    }

    fn draw(&mut self, gpu: &mut SunShadowGpu, frame: &mut FrameContext<'_>) -> Result<()> {
        let atlas = frame.texture(self.outputs.map)?;
        let map_size = frame.gpu.texture_size(atlas).0 / TILES_PER_ROW as u32;
        if gpu.atlas != Some(atlas) {
            gpu.atlas = Some(atlas);
            gpu.kept = Default::default();
        }
        gpu.frame += 1;
        // Maps outlive the frame, so nothing may clear the whole texture.
        frame.takes_first_use(self.outputs.map)?;

        let scene = frame.query(self.inputs.scene)?;
        // The lit shaders read a traced shadow instead of the maps.
        let light = casting_light(&frame.data.lights)
            .filter(|_| !frame.gpu.is_traced(Role::ShadowVisibility));
        let casters = |part: Part| match light {
            Some(_) => Casters::of_part(scene, frame.gpu, part),
            None => Casters::none(scene),
        };
        let (still, moving) = (casters(Part::Static), casters(Part::Dynamic));
        let mut values = SunShadowValues::default();
        let mut draws = Vec::new();
        // With nothing to draw the maps say nothing, so the shaders are told not to read them.
        let light = light.filter(|_| !(still.is_empty() && moving.is_empty()));
        if let Some((light_index, light)) = light {
            let view = frame.view();
            let bounds = scene.scene().bounds();
            let seen = ShadowedPart::of_view(&view, f32::INFINITY).distance;
            let distances = self
                .settings
                .distances(farthest_of(bounds, &view).min(seen));
            if distances.len() > 1 {
                gpu.still_casters.update(scene, &still);
            }
            values.light_index = light_index;
            values.count = distances.len() as u32;
            values.texels = map_size as f32;
            values.tile_share = 1.0 / TILES_PER_ROW as f32;
            values.moving_place = [-1.0; 2];

            let clamps_depth = frame.gpu.can_clamp_depth();
            let sun = Sun {
                direction: -Vec3::from(light.direction),
                bounds: (!clamps_depth).then_some(bounds),
            };
            let values_of = |index: usize, fit: &LightFit, nearest: f32| MapValues {
                view_projection: fit.view_projection(nearest),
                place: place_of(index),
                distance: distances[index],
                normal_offset: self.settings.normal_bias * fit.texel_size,
            };
            let part = ShadowedPart::of_view(&view, distances[0]);
            let fit = LightFit::new(part.center, part.radius, sun.direction, map_size);
            values.maps[0] = values_of(0, &fit, sun.nearest(&fit));
            values.forward = part.forward;
            draws.push(TileDraw {
                viewport: viewport_of(0, map_size),
                view: 0,
                parts: &[Part::Static, Part::Dynamic],
            });

            for (index, distance) in distances.iter().enumerate().skip(1) {
                let part = ShadowedPart::around_eye(&view, *distance);
                let kept = &mut gpu.kept[index - 1];
                let last = kept.as_ref().map(|map| map.fit.radius);
                let turn = Turn {
                    is_its_own: gpu.frame % 2 == index % 2,
                    casters_can_wait: index > 1,
                };
                let casters = &gpu.still_casters;
                if !kept
                    .as_mut()
                    .is_some_and(|map| map.is_kept(&part, &sun, casters, &turn))
                {
                    *kept = None;
                    draws.push(TileDraw {
                        viewport: viewport_of(index, map_size),
                        view: index,
                        parts: &[Part::Static],
                    });
                }
                let map = kept.get_or_insert_with(|| {
                    let radius = kept_radius(part.radius, last);
                    let fit = LightFit::new(part.center, radius, sun.direction, map_size);
                    KeptMap::new(fit, &sun, casters)
                });
                values.maps[index] = values_of(index, &map.fit, map.nearest);
                if index == 1 && moving.any_in(&map.fit.caster_frustum()) {
                    values.moving_place = place_of(MOVING_TILE);
                    draws.push(TileDraw {
                        viewport: viewport_of(MOVING_TILE, map_size),
                        view: index,
                        parts: &[Part::Dynamic],
                    });
                }
            }
        }
        let values_buffer = frame.buffer(self.outputs.values)?;
        frame
            .gpu
            .write_buffer(values_buffer, 0, bytemuck::bytes_of(&values));
        if draws.is_empty() {
            return Ok(());
        }
        let views = values.maps.map(|map| map.view_projection);
        let tiles = Tiles {
            label: "sun shadow",
            atlas,
            instances: frame.query_gpu(self.inputs.scene)?.id,
            views: &views,
            draws: &draws,
        };
        gpu.painter.draw(frame.gpu, &tiles, [&still, &moving])
    }
}

/// The column and the row of a tile.
fn steps_to(tile: usize) -> [usize; 2] {
    [tile % TILES_PER_ROW, tile / TILES_PER_ROW]
}

/// Where its corner is, as a texture coordinate.
fn place_of(tile: usize) -> [f32; 2] {
    steps_to(tile).map(|step| step as f32 / TILES_PER_ROW as f32)
}

fn viewport_of(tile: usize, map_size: u32) -> RenderViewport {
    let [x, y] = steps_to(tile).map(|step| step as u32 * map_size);
    RenderViewport::new(x, y, map_size, map_size)
}

/// How large to draw a kept map for what has this radius. Its texels stay where they are when it
/// is as large as the one before.
fn kept_radius(radius: f32, last: Option<f32>) -> f32 {
    let wanted = radius * KEPT_MARGIN;
    let fits = |last: &f32| (wanted..=wanted * KEPT_EXCESS).contains(last);
    last.filter(fits).unwrap_or(wanted)
}

/// Every second frame is a kept map's own, so a sun that moves has one of them drawn per frame.
/// Casters cannot wait where one that starts to stand still leaves the tile of what moves.
struct Turn {
    is_its_own: bool,
    casters_can_wait: bool,
}

/// The light, and the world boxes of a scene whose maps cannot clamp depth.
struct Sun<'a> {
    direction: Vec3,
    bounds: Option<&'a [Aabb]>,
}

impl Sun<'_> {
    /// The light-space height a map of this box has to start at to hold every caster.
    fn nearest(&self, fit: &LightFit) -> f32 {
        let top = fit.center.z + fit.radius;
        self.bounds
            .map_or(top, |bounds| fit.nearest_to_light(bounds))
    }
}

impl KeptMap {
    fn new(fit: LightFit, sun: &Sun<'_>, casters: &CasterPrints) -> Self {
        Self {
            direction: sun.direction,
            nearest: sun.nearest(&fit),
            version: casters.version,
            casters: casters.print_of(&fit.caster_frustum()),
            fit,
        }
    }

    /// Whether it can stay as it is for this frame.
    fn is_kept(
        &mut self,
        part: &ShadowedPart,
        sun: &Sun<'_>,
        casters: &CasterPrints,
        turn: &Turn,
    ) -> bool {
        self.serves(part, sun)
            && (self.direction == sun.direction || !turn.is_its_own)
            && (self.shows(casters) || (turn.casters_can_wait && !turn.is_its_own))
    }

    /// Whether it holds a part of the view, with everything that throws a shadow there.
    fn serves(&self, part: &ShadowedPart, sun: &Sun<'_>) -> bool {
        let place = self.fit.view.transform_point3(part.center);
        let aside = (place - self.fit.center).abs().max_element();
        aside + part.radius <= self.fit.radius
            && self.fit.radius <= part.radius * KEPT_MARGIN * KEPT_EXCESS
            && sun.nearest(&self.fit) <= self.nearest
    }

    /// Whether the meshes that stand still in it are the ones it was drawn with.
    fn shows(&mut self, casters: &CasterPrints) -> bool {
        let same = self.version == casters.version
            || self.casters == casters.print_of(&self.fit.caster_frustum());
        if same {
            self.version = casters.version;
        }
        same
    }
}

/// How far from the eye the farthest of these world boxes ends.
fn farthest_of(bounds: &[Aabb], view: &View) -> f32 {
    let eye = Vec3::from(view.transform.translation);
    let boxes = bounds.iter().filter(|bounds| !bounds.is_empty());
    let corners = boxes.map(|bounds| {
        let [from_min, to_max] = [eye - Vec3::from(bounds.min), Vec3::from(bounds.max) - eye];
        from_min.abs().max(to_max.abs()).length_squared()
    });
    corners.fold(0.0, f32::max).sqrt()
}

/// The light the maps are drawn for, and its place in the block.
fn casting_light(lights: &LightBlock) -> Option<(u32, &DirectionalLightBlock)> {
    let live = &lights.directional[..lights.directional_count()];
    (0..)
        .zip(live)
        .find(|(_, light)| light.casts_shadows != 0.0 && light.intensity > 0.0)
}

/// The sphere around the part of a view that shows shadows: up to `distance` from the eye. A view
/// without perspective shows them up to that depth along `forward`, which is zero otherwise.
struct ShadowedPart {
    center: Vec3,
    radius: f32,
    distance: f32,
    forward: Vec3,
}

impl ShadowedPart {
    fn of_view(view: &View, distance: f32) -> Self {
        let (vertical_fov, near, far, _) = sanitize_projection_inputs(&view.camera);
        let aspect_ratio = view.viewport.width as f32 / view.viewport.height as f32;
        // How far the view's corners are from its middle, next to half its height.
        let corner = aspect_ratio.hypot(1.0);
        let eye = Vec3::from(view.transform.translation);
        let rotation = Quat::from_array(rotation_or_identity(view.transform.rotation));
        let forward = rotation * Vec3::NEG_Z;
        if view.camera.orthographic {
            let corner = sanitize_orthographic_height(&view.camera).0 * 0.5 * corner;
            let distance = far.min(distance).max(near + 1e-3);
            return Self {
                center: eye + forward * ((near + distance) * 0.5),
                radius: ((distance - near) * 0.5).hypot(corner),
                distance,
                forward,
            };
        }
        let angle = ((vertical_fov.to_radians() * 0.5).tan() * corner).atan();
        let distance = distance.min(far / angle.cos()).max(near);
        // The sphere through the eye and the corners, or the one the corners are widest in.
        let ahead = distance * angle.cos();
        let half = distance * 0.5 / angle.cos();
        let (ahead, radius) = if half < ahead {
            (half, half)
        } else {
            (ahead, distance * angle.sin())
        };
        Self {
            center: eye + forward * ahead,
            radius,
            distance,
            forward: Vec3::ZERO,
        }
    }

    /// The same whichever way the camera turns, unless the view has no perspective.
    fn around_eye(view: &View, distance: f32) -> Self {
        let part = Self::of_view(view, distance);
        if view.camera.orthographic {
            return part;
        }
        Self {
            center: Vec3::from(view.transform.translation),
            radius: part.distance,
            ..part
        }
    }
}

/// The box a shadow map covers, `radius` to each side of `center` in the light's own space. That
/// looks along -Z, so the light is up.
struct LightFit {
    view: Mat4,
    center: Vec3,
    radius: f32,
    texel_size: f32,
}

impl LightFit {
    /// The box around a sphere. That is as large whichever way the camera turns, and the box
    /// moves by whole texels, so the edges of shadows stand still.
    fn new(center: Vec3, radius: f32, direction: Vec3, map_size: u32) -> Self {
        let direction = direction.normalize_or(Vec3::NEG_Y);
        // Rounded up, so the last digits of the sum do not change the size of a texel.
        let radius = (radius * 16.0).ceil() / 16.0;

        let view = look_to_mat4(Vec3::ZERO, direction, light_up(direction));
        let texel_size = 2.0 * radius / map_size.max(1) as f32;
        let mut center = view.transform_point3(center);
        center.x = (center.x / texel_size).floor() * texel_size;
        center.y = (center.y / texel_size).floor() * texel_size;
        Self {
            view,
            center,
            radius,
            texel_size,
        }
    }

    /// From light-space height `nearest` down to the far side of the box.
    fn view_projection(&self, nearest: f32) -> Mat4 {
        let [min, max] = [-self.radius, self.radius].map(|side| self.center + side);
        orthographic(min.x, max.x, min.y, max.y, -nearest, -min.z) * self.view
    }

    /// Everything that can throw a shadow into the box, however near to the light it is.
    fn caster_frustum(&self) -> ViewFrustum {
        let top = self.center.z + self.radius;
        ViewFrustum::from_view_projection(&self.view_projection(top)).without_near_plane()
    }

    /// The light-space height of the nearest of these world boxes that throws a shadow into the
    /// box, or of the box itself.
    fn nearest_to_light(&self, bounds: &[Aabb]) -> f32 {
        let frustum = self.caster_frustum();
        let height = self.view.row(2);
        let above = bounds.iter().filter(|bounds| frustum.intersects(bounds));
        let heights = above.map(|bounds| bounds.farthest_along(height));
        heights.fold(self.center.z + self.radius, f32::max)
    }
}

#[cfg(test)]
mod tests {
    use pill_renderer_api::{RenderViewport, SurfaceId};
    use pill_rendering::{CameraComponent, TransformComponent};

    use super::*;
    use crate::camera::{look_at_transform, CameraParameters};

    const DOWN_AND_ASIDE: Vec3 = Vec3::new(0.3, -0.9, 0.3);

    const EYE: Vec3 = Vec3::new(0.0, 2.0, 5.0);
    const REACH: f32 = 20.0;

    /// A view 60 degrees high, or 30 units high without perspective.
    fn view(forward: Vec3, orthographic: bool) -> View {
        View {
            surface: SurfaceId::PRIMARY,
            camera: CameraComponent {
                vertical_fov: 60.0,
                orthographic,
                orthographic_height: 30.0,
                ..Default::default()
            },
            transform: TransformComponent {
                translation: EYE.to_array(),
                ..look_at_transform(Vec3::ZERO, forward)
            },
            viewport: RenderViewport::full(1600, 900),
            size: (1600, 900),
        }
    }

    fn fit_of(part: &ShadowedPart, direction: Vec3, map_size: u32) -> LightFit {
        LightFit::new(part.center, part.radius, direction, map_size)
    }

    fn part(forward: Vec3) -> ShadowedPart {
        ShadowedPart::of_view(&view(forward, false), REACH)
    }

    fn lies_in(matrix: Mat4, point: Vec3) -> bool {
        let point = matrix.project_point3(point);
        point.x.abs() <= 1.0 && point.y.abs() <= 1.0 && (0.0..=1.0).contains(&point.z)
    }

    #[test]
    fn box_holds_every_point_that_shows_a_shadow() {
        for orthographic in [false, true] {
            let view = view(Vec3::new(0.2, -0.1, -1.0), orthographic);
            let part = ShadowedPart::of_view(&view, REACH);
            let fit = fit_of(&part, DOWN_AND_ASIDE, 2048);
            let matrix = fit.view_projection(fit.center.z + fit.radius);
            let to_world = CameraParameters::of_view(&view).inverse_view_projection_matrix;
            let mut farthest = 0.0_f32;
            for step in 0..4000 {
                let along = |factor: f32| (step as f32 * factor).fract() * 2.0 - 1.0;
                let pixel =
                    |depth| to_world.project_point3(Vec3::new(along(0.7549), along(0.5698), depth));
                let (from, to) = (pixel(0.0), pixel(1.0));
                let point = if orthographic {
                    from + (to - from).normalize() * (REACH - 0.2) * along(0.4386).abs()
                } else {
                    EYE + (to - from).normalize() * REACH * along(0.4386).abs()
                };
                farthest = farthest.max((point - part.center).length());
                assert!(lies_in(matrix, point), "{point} of {orthographic}");
            }
            assert!(
                farthest > part.radius * 0.95,
                "{farthest} of {}",
                part.radius
            );
        }
    }

    #[test]
    fn maps_reach_as_far_as_there_is_something_to_see() {
        let settings = SunShadowSettings::default();
        let distances = |farthest: f32| settings.distances(farthest);
        assert_eq!(distances(5.0), [30.0]);
        assert_eq!(distances(27.0), [30.0]);
        assert_eq!(distances(45.0), [30.0, 50.0]);
        assert_eq!(distances(432.0), [30.0, 120.0, 480.0]);
        let short = SunShadowSettings {
            distance: 3.0,
            ..settings
        };
        assert_eq!(short.distances(432.0), [3.0]);
    }

    #[test]
    fn kept_map_serves_until_the_eye_leaves_it_or_needs_far_less() {
        let sun = Sun {
            direction: DOWN_AND_ASIDE,
            bounds: None,
        };
        let part = |forward: Vec3, aside: f32, distance: f32| {
            let mut view = view(forward, false);
            view.transform.translation[0] += aside;
            ShadowedPart::around_eye(&view, distance)
        };
        let ahead = part(Vec3::NEG_Z, 0.0, 100.0);
        let radius = kept_radius(ahead.radius, None);
        let fit = LightFit::new(ahead.center, radius, sun.direction, 2048);
        let map = KeptMap::new(fit, &sun, &CasterPrints::default());
        for (forward, aside, distance, is_kept) in [
            (Vec3::NEG_Z, 0.0, 100.0, true),
            (Vec3::Z, 20.0, 100.0, true),
            (Vec3::NEG_Z, 40.0, 100.0, false),
            (Vec3::NEG_Z, 0.0, 130.0, false),
            (Vec3::NEG_Z, 0.0, 55.0, true),
            (Vec3::NEG_Z, 0.0, 45.0, false),
        ] {
            let serves = map.serves(&part(forward, aside, distance), &sun);
            assert_eq!(serves, is_kept, "{aside} {distance}");
        }
    }

    #[test]
    fn kept_map_drawn_again_elsewhere_has_its_texels_where_they_were() {
        let first = LightFit::new(EYE, kept_radius(67.3, None), DOWN_AND_ASIDE, 2048);
        let radius = kept_radius(66.1, Some(first.radius));
        let next = LightFit::new(EYE + 17.0, radius, DOWN_AND_ASIDE, 2048);
        assert_eq!(first.texel_size, next.texel_size);
        let moved = (next.center - first.center) / first.texel_size;
        assert!((moved.x - moved.x.round()).abs() < 1e-2, "{moved}");
        assert!((moved.y - moved.y.round()).abs() < 1e-2, "{moved}");
    }

    #[test]
    fn camera_turns_texel_size_stays() {
        let [ahead, aside] = [Vec3::NEG_Z, Vec3::new(1.0, -0.3, 0.2)]
            .map(|forward| fit_of(&part(forward), DOWN_AND_ASIDE, 2048));
        assert_eq!(ahead.texel_size, aside.texel_size);
    }

    #[test]
    fn box_moves_by_whole_texels() {
        let fit = fit_of(&part(Vec3::NEG_Z), DOWN_AND_ASIDE, 1024);
        let texels = fit.center.x / fit.texel_size;
        assert!((texels - texels.round()).abs() < 1e-2, "{texels}");
    }

    #[test]
    fn casters_above_the_box_are_kept_and_beyond_or_beside_it_are_not() {
        let fit = fit_of(&part(Vec3::NEG_Z), Vec3::NEG_Y, 1024);
        let [min, max] = [-fit.radius, fit.radius].map(|side| fit.center + side);
        let to_world = fit.view.inverse();
        let cube = |x: f32, z: f32| {
            let place = to_world.transform_point3(Vec3::new(x, fit.center.y, z));
            Aabb {
                min: (place - 1.0).to_array(),
                max: (place + 1.0).to_array(),
            }
        };
        let above = cube(fit.center.x, max.z + 10.0);
        let frustum = fit.caster_frustum();
        assert!(frustum.intersects(&above));
        assert!(!frustum.intersects(&cube(fit.center.x, min.z - 10.0)));
        assert!(!frustum.intersects(&cube(max.x + 10.0, max.z)));

        let nearest = fit.nearest_to_light(&[above, Aabb::EMPTY]);
        assert!((nearest - max.z - 11.0).abs() < 1e-3, "{nearest}");
        assert!(lies_in(
            fit.view_projection(nearest),
            Vec3::from(above.max) - 1.0
        ));
    }

    #[test]
    fn first_light_that_casts_shadows_is_chosen() {
        let light = |casts_shadows| DirectionalLightBlock {
            intensity: 1.0,
            casts_shadows,
            ..Default::default()
        };
        let mut lights = LightBlock::new();
        lights.push_directional(light(0.0));
        assert!(casting_light(&lights).is_none());
        lights.push_directional(light(1.0));
        assert_eq!(casting_light(&lights).map(|(index, _)| index), Some(1));
    }
}
