//! # Responsibilities
//! - Draws the shadow maps of point and spot lights, and keeps those in which nothing changed.

// Standard library
use std::collections::BTreeMap;

// External crates
use glam::camera::rh::{proj::directx::perspective, view::look_to_mat4};
use glam::{Mat4, Vec3};
use pill_renderer_api::error::Result;
use pill_renderer_api::gpu::{BufferUsage, DepthBias, TextureFormat, TextureId};
use pill_renderer_api::pass::{
    FrameContext, InitContext, Pass, PassIo, PixelBuffer, QueryHandle, Target, View,
};
use pill_renderer_api::pipeline::Pipeline;
use pill_renderer_api::RenderViewport;

// Current crate
use super::casters::{light_up, mix, CasterPrints, Casters, TileDraw, TilePainter, Tiles};
use super::cluster_lights::{nearest_lamps, MAX_LAMPS};
use crate::camera::half_height;
use crate::queries::{Lamp, LampQuery, SceneQuery};
use crate::scene::visibility::ViewFrustum;
use crate::scene::{Aabb, Part};

/// The smallest and the largest side of a tile. Every side is a power of two.
const MIN_TILE: u32 = 128;
const MAX_TILE: u32 = 1024;

/// The most tiles drawn in one frame. The others wait for the next.
const MAX_DRAWN_TILES: usize = 128;

/// Nothing nearer to a lamp than this throws a shadow.
const NEAR: f32 = 0.05;

/// How many frames in a row a lamp has to want another tile size, which empties its tiles.
const RESIZE_FRAMES: u32 = 30;

/// How many frames a lamp keeps its tiles for moving meshes when there are none.
const KEEP_MOVING_FRAMES: u32 = 60;

/// How many times larger a lamp has to be on the screen to take the tiles of another.
const EVICT_MARGIN: f32 = 1.5;

/// Texels around a cube face, so the filter of a point on its edge reads that face alone.
const FACE_BORDER_TEXELS: f32 = 4.0;

/// The height of the screen that the settings count pixels on.
const SCREEN_HEIGHT: f32 = 1080.0;

/// The faces of a point light's cube: where each looks, and its up. `lamp_shadow.hlsl` numbers
/// them the same way.
const CUBE_FACES: [(Vec3, Vec3); 6] = [
    (Vec3::X, Vec3::Y),
    (Vec3::NEG_X, Vec3::Y),
    (Vec3::Y, Vec3::Z),
    (Vec3::NEG_Y, Vec3::Z),
    (Vec3::Z, Vec3::Y),
    (Vec3::NEG_Z, Vec3::Y),
];

/// What the pass reads. `lamps` is the query the [`super::ClusterLightsPass`] reads too.
pub struct LampShadowInputs {
    pub scene: QueryHandle<SceneQuery>,
}

/// What the pass writes: the tiles, and a storage buffer that says how to read them.
#[derive(Clone, Copy)]
pub struct LampShadowOutputs {
    pub lamps: QueryHandle<LampQuery>,
    pub atlas: Target,
    pub values: PixelBuffer,
}

impl LampShadowOutputs {
    /// Adds the atlas and its values to a pipeline.
    pub fn add(
        pipeline: &mut Pipeline,
        lamps: QueryHandle<LampQuery>,
        settings: &LampShadowSettings,
    ) -> Self {
        let side = settings.atlas_size.next_power_of_two().max(MIN_TILE);
        // Each tile is the face of at most one lamp, whose first face is at the lamp's own place.
        let most_values = MAX_LAMPS + (side / MIN_TILE).pow(2) as usize;
        let values_size = (most_values * size_of::<GpuLampShadow>()) as u64;
        Self {
            lamps,
            atlas: pipeline.fixed_target(
                "lamp_shadow_atlas",
                TextureFormat::Depth16Unorm,
                (side, side),
            ),
            values: pipeline.fixed_buffer("lamp_shadow_values", values_size, BufferUsage::Storage),
        }
    }
}

/// `texels_per_pixel` and the fade go by the radius of a lamp's range on the screen, the fade in
/// pixels of one 1080 high. `atlas_size` is for [`LampShadowOutputs::add`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LampShadowSettings {
    pub atlas_size: u32,
    pub texels_per_pixel: f32,
    pub fade_start: f32,
    pub fade_end: f32,
    pub fade_seconds: f32,
    pub far_update_frames: u32,
    pub depth_bias: DepthBias,
    pub normal_bias: f32,
}

impl Default for LampShadowSettings {
    fn default() -> Self {
        Self {
            atlas_size: 2048,
            texels_per_pixel: 0.5,
            fade_start: 96.0,
            fade_end: 48.0,
            fade_seconds: 0.25,
            far_update_frames: 4,
            depth_bias: DepthBias {
                constant: 2,
                slope: 2.0,
            },
            normal_bias: 1.5,
        }
    }
}

/// Draws the shadow maps of the lamps that cast shadows, as many as the atlas has room for.
pub struct LampShadowPass {
    pub inputs: LampShadowInputs,
    pub outputs: LampShadowOutputs,
    pub settings: LampShadowSettings,
}

/// What the pass holds on the GPU, and what it knows of the tiles there.
pub struct LampShadowGpu {
    painter: TilePainter,
    atlas: Option<TextureId>,
    cache: ShadowCache,
    still_casters: CasterPrints,
    values: Vec<GpuLampShadow>,
}

/// `LampShadow` of `lamp_shadow.hlsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct GpuLampShadow {
    view_projection: Mat4,
    still_place: [f32; 2],
    moving_place: [f32; 2],
    tile_share: f32,
    texels: f32,
    normal_offset: f32,
    strength: f32,
    other_faces: u32,
    unused: [u32; 3],
}

impl Pass for LampShadowPass {
    type Gpu = LampShadowGpu;

    fn io(&self, io: &mut PassIo) {
        io.query(self.inputs.scene);
        io.query(self.outputs.lamps);
        io.write(self.outputs.atlas);
        io.write(self.outputs.values);
    }

    fn init(&self, ctx: &mut InitContext<'_>) -> Result<LampShadowGpu> {
        let format = ctx.format(self.outputs.atlas)?;
        Ok(LampShadowGpu {
            painter: TilePainter::new(ctx.gpu, format, self.settings.depth_bias, false)?,
            atlas: None,
            cache: ShadowCache::default(),
            still_casters: CasterPrints::default(),
            values: Vec::new(),
        })
    }

    fn draw(&mut self, gpu: &mut LampShadowGpu, frame: &mut FrameContext<'_>) -> Result<()> {
        let view = frame.view();
        let atlas = frame.texture(self.outputs.atlas)?;
        let atlas_size = frame.gpu.texture_size(atlas).0;
        if gpu.atlas != Some(atlas) {
            gpu.atlas = Some(atlas);
            gpu.cache = ShadowCache::new(atlas_size);
        }
        let lamps = nearest_lamps(frame.query(self.outputs.lamps)?.lamps(), &view);
        let scene = frame.query(self.inputs.scene)?;
        let casts = lamps.iter().any(|lamp| lamp.casts_shadows);
        let casters = |part: Part| match casts {
            true => Casters::of_part(scene, frame.gpu, part),
            false => Casters::none(scene),
        };
        let (still, moving) = (casters(Part::Static), casters(Part::Dynamic));
        if casts {
            gpu.still_casters.update(scene, &still);
        }

        let requests = lamps.iter().filter(|lamp| lamp.casts_shadows).map(|lamp| {
            let request = Request {
                radius: radius_on_screen(lamp, &view),
                has_moving: moving.any_in(&reach(lamp)),
            };
            (lamp_key(lamp), request)
        });
        let requests: BTreeMap<LampKey, Request> = requests.collect();
        let screen = Screen {
            height: view.viewport.height as f32,
            seconds: frame.data.delta_seconds,
        };
        gpu.cache.update(&requests, &self.settings, &screen);

        let mut plan = Plan::default();
        let mut largest_first: Vec<(usize, &Lamp)> = lamps.iter().copied().enumerate().collect();
        largest_first.retain(|(_, lamp)| requests.contains_key(&lamp_key(lamp)));
        largest_first.sort_by(|(_, one), (_, other)| {
            let radius = |lamp: &Lamp| requests[&lamp_key(lamp)].radius;
            radius(other).total_cmp(&radius(one))
        });
        let mut values = vec![GpuLampShadow::default(); lamps.len()];
        for (place, lamp) in largest_first {
            let is_due = gpu.cache.is_due(lamp_key(lamp), &self.settings, &screen);
            let Some(slot) = gpu.cache.slots.get_mut(&lamp_key(lamp)) else {
                continue;
            };
            plan.add(slot, lamp, &gpu.still_casters, is_due);
            let Some(shown) = slot.shown.as_ref().filter(|_| slot.strength > 0.0) else {
                continue;
            };
            let other_faces = values.len() as u32;
            let normal_offset = self.settings.normal_bias * texel_width(lamp, slot.size);
            for (face, view_projection) in shown.views.iter().enumerate() {
                let moving = slot.moving.get(face).filter(|_| slot.shows_moving);
                let value = GpuLampShadow {
                    view_projection: *view_projection,
                    still_place: slot.still[face].place(atlas_size),
                    moving_place: moving.map_or([-1.0; 2], |tile| tile.place(atlas_size)),
                    tile_share: slot.size as f32 / atlas_size as f32,
                    texels: slot.size as f32,
                    normal_offset,
                    strength: slot.strength,
                    other_faces: if shown.views.len() > 1 {
                        other_faces
                    } else {
                        0
                    },
                    unused: [0; 3],
                };
                match face {
                    0 => values[place] = value,
                    _ => values.push(value),
                }
            }
        }

        if gpu.values != values {
            let buffer = frame.buffer(self.outputs.values)?;
            frame
                .gpu
                .write_buffer(buffer, 0, bytemuck::cast_slice(&values));
            gpu.values = values;
        }
        // The tiles outlive the frame, so nothing may clear the whole texture.
        frame.takes_first_use(self.outputs.atlas)?;
        if plan.draws.is_empty() {
            return Ok(());
        }
        let instances = frame.query_gpu(self.inputs.scene)?.id;
        let Plan { views, draws } = plan;
        let tiles = Tiles {
            label: "lamp shadows",
            atlas,
            instances,
            views: &views,
            draws: &draws,
        };
        gpu.painter.draw(frame.gpu, &tiles, [&still, &moving])
    }
}

/// The tiles to draw, and the views to draw them from.
#[derive(Default)]
struct Plan {
    views: Vec<Mat4>,
    draws: Vec<TileDraw>,
}

impl Plan {
    /// Draws a lamp's tiles where they no longer show what they should, all or none of them.
    fn add(&mut self, slot: &mut Slot, lamp: &Lamp, casters: &CasterPrints, is_due: bool) {
        let views = lamp_views(lamp, slot.size);
        let draws_still = match &mut slot.shown {
            Some(shown) if shown.views == views => {
                let same = shown.version == casters.version
                    || shown.casters == casters.print_of(&reach(lamp));
                if same {
                    shown.version = casters.version;
                }
                !same
            }
            _ => true,
        };
        // Both kinds of tiles are read through the same view.
        let draws_moving = !slot.moving.is_empty() && (draws_still || is_due);
        let parts = [
            (draws_still, &[Part::Static], &slot.still),
            (draws_moving, &[Part::Dynamic], &slot.moving),
        ];
        let parts = parts.into_iter().filter(|(is_drawn, ..)| *is_drawn);
        let draws: Vec<TileDraw> = parts
            .flat_map(|(_, parts, tiles)| {
                let first_view = self.views.len();
                tiles.iter().enumerate().map(move |(face, tile)| TileDraw {
                    viewport: tile.viewport(),
                    view: first_view + face,
                    parts,
                })
            })
            .collect();
        if draws.is_empty() || self.draws.len() + draws.len() > MAX_DRAWN_TILES {
            return;
        }
        self.draws.extend(draws);
        self.views.extend_from_slice(&views);
        slot.shows_moving |= draws_moving;
        if draws_still {
            slot.shown = Some(Shown {
                views,
                version: casters.version,
                casters: casters.print_of(&reach(lamp)),
            });
        }
    }
}

/// What a lamp's shadow maps show: its cone, or the six faces of a cube around it.
fn lamp_views(lamp: &Lamp, size: u32) -> Vec<Mat4> {
    let projection = perspective(map_angle(lamp, size), 1.0, NEAR, lamp.range.max(NEAR * 2.0));
    let view = |(forward, up)| projection * look_to_mat4(lamp.position, forward, up);
    match lamp.cone {
        Some(cone) => vec![view((cone.axis, light_up(cone.axis)))],
        None => CUBE_FACES.map(view).to_vec(),
    }
}

/// The angle a shadow map covers, in radians.
fn map_angle(lamp: &Lamp, size: u32) -> f32 {
    match lamp.cone {
        Some(cone) => (cone.outer * 2.0).clamp(1_f32.to_radians(), 179_f32.to_radians()),
        None => 2.0 * (1.0 + 2.0 * FACE_BORDER_TEXELS / size as f32).atan(),
    }
}

/// How wide one texel of a lamp's map is, 1 away from the lamp.
fn texel_width(lamp: &Lamp, size: u32) -> f32 {
    2.0 * (map_angle(lamp, size) * 0.5).tan() / size as f32
}

/// The space in which something can throw a shadow of this lamp.
fn reach(lamp: &Lamp) -> ViewFrustum {
    match lamp.cone {
        Some(_) => ViewFrustum::from_view_projection(&lamp_views(lamp, MIN_TILE)[0]),
        None => ViewFrustum::of_box(&Aabb {
            min: (lamp.position - lamp.range).to_array(),
            max: (lamp.position + lamp.range).to_array(),
        }),
    }
}

/// The radius of a lamp's range on the screen, in pixels. It does not grow once the eye is inside.
fn radius_on_screen(lamp: &Lamp, view: &View) -> f32 {
    let at_one = view.viewport.height as f32 * 0.5 / half_height(&view.camera);
    if view.camera.orthographic {
        return lamp.range * at_one;
    }
    let distance = lamp
        .position
        .distance(Vec3::from(view.transform.translation));
    lamp.range / distance.max(lamp.range) * at_one
}

/// The same lamp in every frame: its entity, and whether it is the spot light there.
type LampKey = (u64, u32, bool);

fn lamp_key(lamp: &Lamp) -> LampKey {
    (
        lamp.entity.id(),
        lamp.entity.generation(),
        lamp.cone.is_some(),
    )
}

/// A lamp that casts shadows this frame. `radius` is that of its range, in pixels.
#[derive(Clone, Copy, Debug)]
struct Request {
    radius: f32,
    has_moving: bool,
}

/// The frame the requests are for: how high the view is, and how long the last frame took.
struct Screen {
    height: f32,
    seconds: f32,
}

impl Screen {
    /// How strong a shadow of this radius is meant to be.
    fn strength(&self, radius: f32, settings: &LampShadowSettings) -> f32 {
        let span = (settings.fade_start - settings.fade_end).max(1e-3);
        ((self.radius(radius) - settings.fade_end) / span).clamp(0.0, 1.0)
    }

    /// A radius as it would be on the screen the settings count on.
    fn radius(&self, radius: f32) -> f32 {
        radius * SCREEN_HEIGHT / self.height.max(1.0)
    }
}

/// One lamp's tiles, as many as its maps. `moving` is empty while nothing moves near the lamp, and
/// `other_size` is a size it wants in place of its own, with the number of frames it has.
#[derive(Debug)]
struct Slot {
    size: u32,
    still: Vec<Tile>,
    moving: Vec<Tile>,
    radius: f32,
    strength: f32,
    is_gone: bool,
    is_evicted: bool,
    shown: Option<Shown>,
    shows_moving: bool,
    frames_without_moving: u32,
    other_size: (u32, u32),
}

/// What a lamp's tiles were drawn with.
#[derive(Debug)]
struct Shown {
    views: Vec<Mat4>,
    version: u64,
    casters: u64,
}

impl Slot {
    fn is_leaving(&self) -> bool {
        self.is_gone || self.is_evicted
    }

    /// Gives a lamp tiles of this size, or of its old size if those do not fit.
    fn resize(&mut self, atlas: &mut TileAtlas, size: u32) {
        let count = self.still.len();
        for tile in self.still.drain(..).chain(self.moving.drain(..)) {
            atlas.free(tile);
        }
        self.shown = None;
        self.shows_moving = false;
        self.other_size = (size, 0);
        for size in [size, self.size] {
            if let Some(tiles) = atlas.allocate_all(size, count) {
                self.still = tiles;
                self.size = size;
                return;
            }
        }
        self.is_evicted = true;
        self.strength = 0.0;
    }

    /// Adds and takes away the tiles for moving meshes.
    fn follow_moving(&mut self, atlas: &mut TileAtlas, has_moving: bool) {
        if has_moving {
            self.frames_without_moving = 0;
            if self.moving.is_empty() && !self.is_leaving() {
                let tiles = atlas.allocate_all(self.size, self.still.len());
                self.moving = tiles.unwrap_or_default();
                self.shows_moving = false;
            }
            return;
        }
        self.frames_without_moving += 1;
        if self.frames_without_moving >= KEEP_MOVING_FRAMES {
            for tile in self.moving.drain(..) {
                atlas.free(tile);
            }
        }
    }
}

/// The side of the tiles a lamp of this radius wants.
fn wanted_tile(radius: f32, settings: &LampShadowSettings, atlas_size: u32) -> u32 {
    let largest = MAX_TILE.min(atlas_size);
    let texels = (radius * settings.texels_per_pixel).clamp(MIN_TILE as f32, largest as f32);
    (texels.ceil() as u32).next_power_of_two().min(largest)
}

/// Which lamp has which tiles, from one frame to the next.
#[derive(Default)]
struct ShadowCache {
    atlas: TileAtlas,
    slots: BTreeMap<LampKey, Slot>,
    frame: u64,
}

impl ShadowCache {
    fn new(atlas_size: u32) -> Self {
        Self {
            atlas: TileAtlas::new(atlas_size, MIN_TILE),
            ..Self::default()
        }
    }

    /// Whether the moving meshes near a lamp are drawn again this frame: in every frame for a lamp
    /// large on the screen, in fewer for a small one, and not for all small ones at once.
    fn is_due(&self, key: LampKey, settings: &LampShadowSettings, screen: &Screen) -> bool {
        let Some(slot) = self.slots.get(&key) else {
            return false;
        };
        let radius = screen.radius(slot.radius);
        let period = if radius >= settings.fade_start * 4.0 {
            1
        } else if radius >= settings.fade_start * 2.0 {
            2
        } else {
            u64::from(settings.far_update_frames.max(1))
        };
        !slot.shows_moving || self.frame % period == mix(0, [key.0]) % period
    }

    /// Gives this frame's lamps their tiles. A lamp that is gone, or makes room for one much larger
    /// on the screen, keeps its own until its shadow has faded.
    fn update(
        &mut self,
        requests: &BTreeMap<LampKey, Request>,
        settings: &LampShadowSettings,
        screen: &Screen,
    ) {
        self.frame += 1;
        let atlas = &mut self.atlas;
        for (key, slot) in &mut self.slots {
            let request = requests.get(key);
            slot.is_gone = request.is_none();
            let Some(request) = request else {
                slot.radius = 0.0;
                continue;
            };
            slot.radius = request.radius;
            let wanted = wanted_tile(request.radius, settings, atlas.size);
            let (size, frames) = slot.other_size;
            slot.other_size = match wanted {
                _ if wanted == slot.size => (wanted, 0),
                _ if wanted == size => (wanted, frames + 1),
                _ => (wanted, 1),
            };
            if slot.other_size.1 >= RESIZE_FRAMES {
                slot.resize(atlas, wanted);
            }
        }

        let mut new: Vec<(LampKey, &Request)> = requests
            .iter()
            .filter(|(key, request)| {
                !self.slots.contains_key(*key) && screen.strength(request.radius, settings) > 0.0
            })
            .map(|(key, request)| (*key, request))
            .collect();
        new.sort_by(|(_, one), (_, other)| other.radius.total_cmp(&one.radius));
        let mut has_evicted = false;
        for (key, request) in new {
            let count = if key.2 { 1 } else { CUBE_FACES.len() };
            let wanted = wanted_tile(request.radius, settings, atlas.size);
            let sizes = std::iter::successors(Some(wanted), |size| Some(size / 2));
            let fitting = sizes
                .take_while(|size| *size >= MIN_TILE)
                .find_map(|size| Some((size, atlas.allocate_all(size, count)?)));
            if let Some((size, still)) = fitting {
                let slot = Slot {
                    size,
                    still,
                    moving: Vec::new(),
                    radius: request.radius,
                    strength: 0.0,
                    is_gone: false,
                    is_evicted: false,
                    shown: None,
                    shows_moving: false,
                    frames_without_moving: 0,
                    other_size: (size, 0),
                };
                self.slots.insert(key, slot);
            } else if !has_evicted {
                let staying = self.slots.values_mut().filter(|slot| !slot.is_leaving());
                let smallest = staying.min_by(|one, other| one.radius.total_cmp(&other.radius));
                if let Some(slot) = smallest {
                    has_evicted = slot.radius * EVICT_MARGIN < request.radius;
                    slot.is_evicted = has_evicted;
                }
            }
        }

        let step = match settings.fade_seconds > 0.0 {
            true => screen.seconds.max(0.0) / settings.fade_seconds,
            false => 1.0,
        };
        self.slots.retain(|key, slot| {
            let has_moving = requests.get(key).is_some_and(|request| request.has_moving);
            slot.follow_moving(atlas, has_moving);
            let strength = match slot.is_leaving() || slot.shown.is_none() {
                true => 0.0,
                false => screen.strength(slot.radius, settings),
            };
            slot.strength += (strength - slot.strength).clamp(-step, step);
            let stays = !slot.is_leaving() || slot.strength > 0.0;
            if !stays {
                for tile in slot.still.drain(..).chain(slot.moving.drain(..)) {
                    atlas.free(tile);
                }
            }
            stays
        });
    }
}

/// A square part of the atlas, in texels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Tile {
    x: u32,
    y: u32,
    size: u32,
}

impl Tile {
    fn viewport(&self) -> RenderViewport {
        RenderViewport::new(self.x, self.y, self.size, self.size)
    }

    /// Where its corner is, as a texture coordinate.
    fn place(&self, atlas_size: u32) -> [f32; 2] {
        [self.x, self.y].map(|texel| texel as f32 / atlas_size as f32)
    }
}

/// The free tiles of a square texture: in `free[0]` the whole of it, in each next level quarters of
/// the one before.
#[derive(Default)]
struct TileAtlas {
    size: u32,
    free: Vec<Vec<(u32, u32)>>,
}

impl TileAtlas {
    /// Both sides are powers of two.
    fn new(size: u32, min_tile: u32) -> Self {
        let levels = (size / min_tile).ilog2() as usize + 1;
        let mut free = vec![Vec::new(); levels];
        free[0].push((0, 0));
        Self { size, free }
    }

    /// That many tiles, or none.
    fn allocate_all(&mut self, size: u32, count: usize) -> Option<Vec<Tile>> {
        let mut tiles = Vec::with_capacity(count);
        while tiles.len() < count {
            let Some(tile) = self.allocate(size) else {
                for tile in tiles {
                    self.free(tile);
                }
                return None;
            };
            tiles.push(tile);
        }
        Some(tiles)
    }

    /// A tile from the first rows that have room, cut out of a larger one if it has to be.
    fn allocate(&mut self, size: u32) -> Option<Tile> {
        let level = (self.size / size).ilog2() as usize;
        let found = (0..=level)
            .rev()
            .find(|level| !self.free[*level].is_empty())?;
        let free = &self.free[found];
        let first = (0..free.len()).min_by_key(|place| (free[*place].1, free[*place].0))?;
        let (x, y) = self.free[found].swap_remove(first);
        for cut in found + 1..=level {
            let half = self.size >> cut;
            self.free[cut].extend([(x + half, y), (x, y + half), (x + half, y + half)]);
        }
        Some(Tile { x, y, size })
    }

    /// Takes a tile back. Four free quarters become one tile again.
    fn free(&mut self, tile: Tile) {
        let mut level = (self.size / tile.size).ilog2() as usize;
        let (mut x, mut y) = (tile.x, tile.y);
        while level > 0 {
            let size = self.size >> level;
            let (left, top) = (x - x % (size * 2), y - y % (size * 2));
            let quarters = [
                (left, top),
                (left + size, top),
                (left, top + size),
                (left + size, top + size),
            ];
            let is_free =
                |quarter: &(u32, u32)| *quarter == (x, y) || self.free[level].contains(quarter);
            if !quarters.iter().all(is_free) {
                break;
            }
            self.free[level].retain(|place| !quarters.contains(place));
            (x, y) = (left, top);
            level -= 1;
        }
        self.free[level].push((x, y));
    }
}

#[cfg(test)]
mod tests {
    use pill_engine::Entity;

    use super::*;
    use crate::queries::LampCone;

    fn settings() -> LampShadowSettings {
        LampShadowSettings {
            texels_per_pixel: 1.0,
            ..Default::default()
        }
    }

    const SCREEN: Screen = Screen {
        height: 1080.0,
        seconds: 1.0 / 60.0,
    };

    const POINT: LampKey = (1, 0, false);

    fn spot(id: u64) -> LampKey {
        (id, 0, true)
    }

    fn lamps(radii: &[(LampKey, f32)]) -> BTreeMap<LampKey, Request> {
        let request = |radius| Request {
            radius,
            has_moving: false,
        };
        radii
            .iter()
            .map(|(key, radius)| (*key, request(*radius)))
            .collect()
    }

    /// Runs frames in which every tile is drawn.
    fn run(cache: &mut ShadowCache, requests: &BTreeMap<LampKey, Request>, frames: u32) {
        for _ in 0..frames {
            cache.update(requests, &settings(), &SCREEN);
            for slot in cache.slots.values_mut() {
                slot.shown = Some(Shown {
                    views: Vec::new(),
                    version: 0,
                    casters: 0,
                });
            }
        }
    }

    fn lamp(position: Vec3, cone: Option<(Vec3, f32)>) -> Lamp {
        Lamp {
            entity: Entity::NULL,
            position,
            range: 10.0,
            light: Vec3::ONE,
            cone: cone.map(|(axis, degrees)| LampCone {
                axis,
                inner: 0.0,
                outer: degrees.to_radians(),
            }),
            casts_shadows: true,
        }
    }

    fn overlap(one: &Tile, other: &Tile) -> bool {
        let apart = |one: u32, one_size: u32, other: u32, other_size: u32| {
            one + one_size <= other || other + other_size <= one
        };
        !apart(one.x, one.size, other.x, other.size) && !apart(one.y, one.size, other.y, other.size)
    }

    #[test]
    fn tiles_of_mixed_sizes_fill_the_atlas_without_overlap() {
        let mut atlas = TileAtlas::new(2048, 128);
        let sizes = [512, 128, 1024, 256, 128, 256, 512, 128];
        let mut tiles = sizes
            .map(|size| atlas.allocate(size).expect("room"))
            .to_vec();
        while let Some(tile) = atlas.allocate(128) {
            tiles.push(tile);
        }
        let area: u32 = tiles.iter().map(|tile| tile.size * tile.size).sum();
        assert_eq!(area, 2048 * 2048);
        for (index, one) in tiles.iter().enumerate() {
            assert!(one.x + one.size <= 2048 && one.y + one.size <= 2048);
            let mut others = tiles[index + 1..].iter();
            assert!(!others.any(|other| overlap(one, other)), "{one:?}");
        }
    }

    #[test]
    fn freed_tiles_join_to_the_whole_atlas() {
        let mut atlas = TileAtlas::new(1024, 128);
        let tiles = atlas.allocate_all(128, 64).expect("room");
        assert_eq!(atlas.allocate(128), None);
        atlas.free(tiles[5]);
        assert_eq!(atlas.allocate(128), Some(tiles[5]));
        for tile in tiles {
            atlas.free(tile);
        }
        assert!(atlas.allocate_all(512, 5).is_none());
        let whole = atlas.allocate(1024);
        assert_eq!(whole.map(|tile| (tile.x, tile.y)), Some((0, 0)));
    }

    #[test]
    fn tile_size_and_strength_follow_the_radius() {
        let wanted = [10.0, 300.0, 5000.0].map(|radius| wanted_tile(radius, &settings(), 2048));
        assert_eq!(wanted, [MIN_TILE, 512, MAX_TILE]);
        assert_eq!(wanted_tile(5000.0, &settings(), 256), 256);
        let strength = [40.0, 72.0, 200.0].map(|radius| SCREEN.strength(radius, &settings()));
        assert_eq!(strength, [0.0, 0.5, 1.0]);
    }

    #[test]
    fn shadow_fades_in_once_drawn_and_out_before_its_tiles_are_free() {
        let mut cache = ShadowCache::new(2048);
        let one = lamps(&[(POINT, 300.0)]);
        cache.update(&one, &settings(), &SCREEN);
        cache.update(&one, &settings(), &SCREEN);
        assert_eq!(cache.slots[&POINT].strength, 0.0, "not drawn yet");
        assert_eq!(cache.slots[&POINT].still.len(), 6);
        run(&mut cache, &one, 30);
        assert_eq!(cache.slots[&POINT].strength, 1.0);
        // A quarter of a second is 15 frames.
        run(&mut cache, &lamps(&[]), 14);
        assert!(cache.slots[&POINT].strength > 0.0);
        run(&mut cache, &lamps(&[]), 2);
        assert!(cache.slots.is_empty());
        assert!(cache.atlas.allocate(2048).is_some());
    }

    #[test]
    fn lamp_that_is_dark_for_a_frame_keeps_its_shadow() {
        let mut cache = ShadowCache::new(2048);
        let one = lamps(&[(POINT, 300.0)]);
        run(&mut cache, &one, 30);
        run(&mut cache, &lamps(&[]), 1);
        assert!(cache.slots[&POINT].strength > 0.9);
        run(&mut cache, &one, 2);
        assert_eq!(cache.slots[&POINT].strength, 1.0);
    }

    #[test]
    fn tile_size_changes_only_after_it_was_wanted_for_a_while() {
        let mut cache = ShadowCache::new(2048);
        let (small, large) = (lamps(&[(spot(1), 300.0)]), lamps(&[(spot(1), 900.0)]));
        run(&mut cache, &small, 5);
        run(&mut cache, &large, RESIZE_FRAMES - 1);
        run(&mut cache, &small, 1);
        run(&mut cache, &large, RESIZE_FRAMES - 1);
        assert_eq!(cache.slots[&spot(1)].size, 512);
        cache.update(&large, &settings(), &SCREEN);
        assert_eq!(cache.slots[&spot(1)].size, 1024);
        assert!(cache.slots[&spot(1)].shown.is_none(), "drawn again");
    }

    #[test]
    fn full_atlas_makes_room_only_for_a_much_larger_lamp() {
        let full = [(1, 2000.0), (2, 2000.0), (3, 2000.0), (4, 1100.0)];
        let full = full.map(|(id, radius)| (spot(id), radius));
        for (radius, has_room) in [(1500.0, false), (3000.0, true)] {
            let mut cache = ShadowCache::new(2048);
            run(&mut cache, &lamps(&full), 30);
            assert_eq!(cache.slots.len(), 4);
            let more = lamps(&[&full[..], &[(spot(5), radius)]].concat());
            run(&mut cache, &more, 1);
            assert_eq!(cache.slots[&spot(4)].is_evicted, has_room);
            run(&mut cache, &more, 40);
            assert_eq!(cache.slots.contains_key(&spot(5)), has_room);
            assert_eq!(cache.slots.contains_key(&spot(4)), !has_room);
        }
    }

    #[test]
    fn tiles_for_moving_meshes_come_at_once_and_go_after_a_while() {
        let mut cache = ShadowCache::new(2048);
        let still = lamps(&[(POINT, 300.0)]);
        let mut moving = still.clone();
        moving.get_mut(&POINT).expect("a lamp").has_moving = true;
        run(&mut cache, &moving, 1);
        assert_eq!(cache.slots[&POINT].moving.len(), 6);
        run(&mut cache, &still, KEEP_MOVING_FRAMES - 1);
        assert_eq!(cache.slots[&POINT].moving.len(), 6);
        run(&mut cache, &still, 1);
        assert!(cache.slots[&POINT].moving.is_empty());
    }

    #[test]
    fn small_lamps_draw_moving_meshes_in_every_fourth_frame() {
        for (radius, times) in [(70.0, 2), (200.0, 4), (400.0, 8)] {
            let mut cache = ShadowCache::new(2048);
            let one = lamps(&[(POINT, radius)]);
            run(&mut cache, &one, 1);
            cache.slots.get_mut(&POINT).expect("a slot").shows_moving = true;
            let due = (0..8).filter(|_| {
                cache.frame += 1;
                cache.is_due(POINT, &settings(), &SCREEN)
            });
            assert_eq!(due.count(), times, "{radius}");
        }
    }

    #[test]
    fn tiles_are_drawn_again_only_after_a_change_the_lamp_reaches() {
        let mut lamp = lamp(Vec3::ZERO, None);
        let mut cache = ShadowCache::new(2048);
        cache.update(&lamps(&[(POINT, 300.0)]), &settings(), &SCREEN);
        let slot = cache.slots.get_mut(&POINT).expect("a slot");
        let at = |x: f32| Aabb {
            min: [x; 3],
            max: [x + 1.0; 3],
        };
        let mut casters = CasterPrints {
            version: 1,
            casters: vec![(at(1.0), 7), (at(20.0), 8)],
        };
        let mut drawn = |lamp: &Lamp, casters: &CasterPrints| {
            let mut plan = Plan::default();
            plan.add(slot, lamp, casters, false);
            (plan.draws.len(), plan.views.len())
        };
        assert_eq!(drawn(&lamp, &casters), (6, 6), "never drawn");
        assert_eq!(drawn(&lamp, &casters), (0, 0), "no change");
        casters.version = 2;
        casters.casters[1].1 = 9;
        assert_eq!(drawn(&lamp, &casters), (0, 0), "a change out of reach");
        casters.version = 3;
        casters.casters[0].1 = 10;
        assert_eq!(drawn(&lamp, &casters), (6, 6), "a change in reach");
        lamp.position.x = 0.1;
        assert_eq!(drawn(&lamp, &casters), (6, 6), "the lamp moved");
    }

    /// The face a direction is on, as `lamp_shadow.hlsl` picks it.
    fn cube_face(direction: Vec3) -> usize {
        let size = direction.abs();
        let axis = if size.x >= size.y && size.x >= size.z {
            0
        } else if size.y >= size.z {
            1
        } else {
            2
        };
        axis * 2 + usize::from(direction[axis] <= 0.0)
    }

    #[test]
    fn every_direction_is_inside_the_map_of_its_face() {
        let lamp = lamp(Vec3::new(1.0, 2.0, 3.0), None);
        let views = lamp_views(&lamp, 1024);
        for step in 0..500 {
            let step = step as f32;
            let direction = Vec3::new((step * 1.7).sin(), (step * 2.3).cos(), (step * 0.9).sin());
            let point = lamp.position + direction.normalize() * 2.0;
            let seen = views[cube_face(direction)].project_point3(point);
            assert!(seen.x.abs() < 1.0 && seen.y.abs() < 1.0, "{direction}");
            assert!((0.0..=1.0).contains(&seen.z), "{direction}");
            assert!(reach(&lamp).intersects(&Aabb {
                min: point.to_array(),
                max: point.to_array(),
            }));
        }
    }

    #[test]
    fn edge_of_a_cube_face_is_a_filter_away_from_the_edge_of_its_tile() {
        let views = lamp_views(&lamp(Vec3::ZERO, None), 1024);
        for face in [0, 4] {
            let edge = views[face].project_point3(Vec3::new(1.0, 0.0, 1.0));
            let texels = (1.0 - edge.x.abs().max(edge.y.abs())) * 512.0;
            assert!((texels - FACE_BORDER_TEXELS).abs() < 0.05, "{texels}");
        }
    }

    #[test]
    fn cone_of_a_spot_light_fills_its_map() {
        for degrees in [20.0, 89.9_f32] {
            let lamp = lamp(Vec3::Y * 10.0, Some((Vec3::NEG_Y, degrees)));
            let half = map_angle(&lamp, 512) * 0.5;
            let view = lamp_views(&lamp, 512)[0];
            let on_axis = view.project_point3(Vec3::Y * 5.0);
            assert!(on_axis.x.abs() < 1e-4 && on_axis.y.abs() < 1e-4);
            assert!((0.0..=1.0).contains(&on_axis.z));
            let edge = view.project_point3(Vec3::new(half.tan() * 5.0, 5.0, 0.0));
            let edge = edge.x.abs().max(edge.y.abs());
            assert!((edge - 1.0).abs() < 1e-3, "{edge}");
        }
    }
}
