//! The GPU objects that mirror the asset store: one object per live shader,
//! texture, mesh and material, rebuilt only when its asset changes.
//!
//! # Responsibilities
//!
//! - Hold one GPU object per live asset and the content version it was built
//!   from.
//! - Bring those objects up to date when the store's revision (its change
//!   counter) changes, and only the ones that changed: an edited texture is
//!   uploaded again while its neighbours keep the objects they already have,
//!   and a removed asset frees its slot.
//! - Own the resource epoch, the counter that goes up whenever a shader or
//!   texture object changes. The rendering chain reads it to learn that its bind groups
//!   are out of date.
//! - Resolve a frame's instances to the GPU handles the draw path needs, and
//!   hold the default shader and material that an asset naming none falls back
//!   to.
//!
//! # Design
//!
//! This mirrors the store instead of caching it. `AssetManager` finds an asset
//! by its handle, while this keys its GPU objects by asset key. A key alone
//! does not say whether the asset behind it is still live, so every sync reads
//! the store's list for its own asset type and notes which keys are still in
//! it.
//!
//! A failure is per asset and never fatal: a texture that will not upload, a
//! shader that will not compile or a material whose pipeline will not build is
//! named in the log and skipped. Its version is left unrecorded, so the next
//! store revision tries it again.

// Standard library
use std::collections::{HashMap, HashSet};
use std::panic::{catch_unwind, AssertUnwindSafe};

// External crates
use pill_core::jobs::{self, JobSet};
use pill_core::platform::Instant;
use pill_core::telemetry::telemetry_target;
use pill_engine::{AssetManager, Handle};
use pill_rendering_core::scene::SceneData;

// Current crate
use crate::{
    assets::{
        asset_key, slots_by_name, Material, MaterialParameter, Mesh, Shader, ShaderParameterSlot,
        ShaderParameterType, ShaderTextureKind, ShaderTextureSlot, Texture,
    },
    error::Result,
    frame::{
        render_queue::{compose_render_queue_key, QueuedDraw},
        RenderFrame, RenderInstance,
    },
    renderer::SharedGpuState,
    rendering_chain::RenderingChainContext,
    resources::{
        uploads::{MeshJob, TextureObjects, Uploaded, UploadedMesh, UploadedTexture, Uploads},
        RendererMaterial, RendererMaterialHandle, RendererMesh, RendererMeshHandle, RendererShader,
        RendererShaderHandle, RendererTexture, RendererTextureHandle, UniformGroupReads, Vertex,
    },
    Instance,
};

// =============================================================================
// GpuObjectColumn
// =============================================================================

/// One asset type's GPU objects, keyed by asset key.
///
/// Each entry holds the object's handle on the GPU plus the content version it
/// was built from. That gives the sync four cases per key: no entry yet, an
/// entry built from the current version, an entry built from a different
/// version, and an entry marked stale. A stale entry keeps its handle but
/// forgets the version, so the next sync rebuilds the object even though the
/// asset's own content did not change. That is what a material asks for when
/// its shader or texture changed.
pub(crate) struct GpuObjectColumn<H> {
    objects_by_asset_key: HashMap<u64, (H, Option<u64>)>,
}

impl<H: Copy> GpuObjectColumn<H> {
    /// Creates a column that holds no objects yet.
    pub(crate) fn new() -> Self {
        Self {
            objects_by_asset_key: HashMap::new(),
        }
    }

    /// The handle of the object behind `key`, when one is there.
    pub(crate) fn object_handle(&self, key: u64) -> Option<H> {
        self.objects_by_asset_key
            .get(&key)
            .map(|(gpu_handle, _)| *gpu_handle)
    }

    /// Returns whether `key`'s object was built from `content_version`.
    fn is_current(&self, key: u64, content_version: u64) -> bool {
        matches!(
            self.objects_by_asset_key.get(&key),
            Some((_, Some(built))) if *built == content_version
        )
    }

    /// Whether `key`'s object is newer than `content_version`. Jobs for two versions of one key
    /// can finish in either order, and the older must not replace the newer.
    fn holds_newer_than(&self, key: u64, content_version: u64) -> bool {
        matches!(
            self.objects_by_asset_key.get(&key),
            Some((_, Some(built))) if *built > content_version
        )
    }

    /// Records `gpu_handle` as `key`'s object, built from `content_version`.
    fn insert(&mut self, key: u64, gpu_handle: H, content_version: u64) {
        self.objects_by_asset_key
            .insert(key, (gpu_handle, Some(content_version)));
    }

    /// Removes `key`'s entry and hands back its handle, for the rebuild that
    /// replaces or drops the object.
    fn remove(&mut self, key: u64) -> Option<H> {
        self.objects_by_asset_key
            .remove(&key)
            .map(|(gpu_handle, _)| gpu_handle)
    }

    /// Keeps `key`'s handle but forgets the version, so the next sync rebuilds
    /// it from the assets it depends on as they are now.
    fn invalidate(&mut self, key: u64) {
        if let Some((_, content_version)) = self.objects_by_asset_key.get_mut(&key) {
            *content_version = None;
        }
    }

    /// Returns every key the column holds.
    fn keys(&self) -> impl Iterator<Item = u64> + '_ {
        self.objects_by_asset_key.keys().copied()
    }

    /// Forgets every object's version and keeps the handles, so the next sync
    /// rebuilds all of them.
    fn invalidate_all(&mut self) {
        for (_, content_version) in self.objects_by_asset_key.values_mut() {
            *content_version = None;
        }
    }
}

// =============================================================================
// RenderingResourcesManager
// =============================================================================

/// The GPU objects behind the asset store, and what they were built from.
///
/// The four columns below hold, per asset type, the content version each GPU
/// object was built from. A key that is not recorded, or whose version changed,
/// is rebuilt; a key whose version matches keeps its object.
pub(crate) struct RenderingResourcesManager {
    /// The store revision these caches are up to date with, or `None` after an
    /// explicit invalidation. The sync runs when it does not match the store's
    /// revision.
    synced_revision: Option<u64>,
    /// Store revision the mesh and texture columns were last compared against; between
    /// revisions only finished uploads come in, so the comparison is skipped.
    scanned_revision: Option<u64>,
    textures_refused: bool,
    /// Shader objects by asset key.
    shaders: GpuObjectColumn<RendererShaderHandle>,
    /// Material objects by asset key.
    materials: GpuObjectColumn<RendererMaterialHandle>,
    /// Texture objects by asset key.
    textures: GpuObjectColumn<RendererTextureHandle>,
    /// Mesh objects by asset key.
    meshes: GpuObjectColumn<RendererMeshHandle>,
    /// Builds the texture and mesh objects as jobs on the engine's pool.
    upload_jobs: Uploads,
    /// The texture jobs on their way and the ones that failed.
    texture_jobs: UploadLedger,
    /// The mesh jobs on their way and the ones that failed.
    mesh_jobs: UploadLedger,
    /// Builds the shader objects off the frame.
    shader_compiles: JobSet<CompiledShader>,
    /// The shader builds on their way and the ones that failed.
    shader_jobs: UploadLedger,
    /// The shader an instance draws with when its material names a shader that
    /// did not load, when its material is not in the resource storage, and when
    /// its material names none while the rendering chain's shader is missing.
    default_shader: RendererShaderHandle,
    /// The material an instance draws with when its material never built.
    default_material: RendererMaterialHandle,
    /// Bumped by each sync that creates, recreates or drops a shader object, which outdates every
    /// pass pipeline; passes notice texture changes by handle instead.
    resource_epoch: u64,
    /// Scratch: the keys the store still holds for the column being synced.
    ///
    /// One set serves all four columns, because the four syncs run one after
    /// another and each clears it first.
    live_asset_keys: HashSet<u64>,
    /// Scratch: the keys whose object this sync rebuilt or removed. `sync` reads
    /// it to decide whether the dependent materials need rebuilding, and it
    /// means nothing outside the sync that filled it.
    changed_asset_keys: HashSet<u64>,
    /// What was uploaded since the store last had nothing waiting, logged as
    /// `Uploads drained` once the sync catches up.
    uploads: UploadTally,
}

/// The versions one asset type's keys were sent to a builder thread at, and
/// the versions that failed there.
#[derive(Default)]
pub(crate) struct UploadLedger {
    /// The version each key was sent at, until its object comes back.
    in_flight: HashMap<u64, u64>,
    /// The version each key failed at. It is not sent again until its asset
    /// changes.
    failed: HashMap<u64, u64>,
}

impl UploadLedger {
    /// Whether `key` at `version` is on its way or failed, so it is not sent
    /// again.
    fn holds(&self, key: u64, version: u64) -> bool {
        self.in_flight.get(&key) == Some(&version) || self.failed.get(&key) == Some(&version)
    }

    fn sent(&mut self, key: u64, version: u64) {
        self.in_flight.insert(key, version);
    }

    /// Records that the job for `key` at `version` came back; a stale version leaves the newer
    /// version's in-flight entry in place.
    fn returned(&mut self, key: u64, version: u64, failed: bool) {
        if self.in_flight.get(&key) == Some(&version) {
            self.in_flight.remove(&key);
        }
        if failed {
            self.failed.insert(key, version);
        }
    }

    /// Forgets the failures of keys whose asset is gone.
    fn retain_failures(&mut self, live_asset_keys: &HashSet<u64>) {
        self.failed.retain(|key, _| live_asset_keys.contains(key));
    }

    fn waiting(&self) -> bool {
        !self.in_flight.is_empty()
    }

    /// Whether some version of `key` is on its way.
    pub(crate) fn is_building(&self, key: u64) -> bool {
        self.in_flight.contains_key(&key)
    }
}

/// The object one shader build produced.
struct CompiledShader {
    key: u64,
    version: u64,
    name: String,
    object: std::result::Result<RendererShader, String>,
}

/// The shaders, textures, meshes and bytes built since the sync last caught up.
#[derive(Default)]
struct UploadTally {
    shaders: u32,
    textures: u32,
    meshes: u32,
    bytes: u64,
    started_at: Option<Instant>,
    frames: u32,
    longest_frame_ms: f64,
}

impl RenderingResourcesManager {
    /// Creates a manager that holds no asset objects yet, and builds the shader
    /// and material the fallbacks draw with.
    ///
    /// # Errors
    ///
    /// Returns a [`RendererError`](crate::RendererError) when the built-in lit
    /// shader or the material built from it will not build. Both defaults are
    /// built here and every later fallback depends on them, so this is the one
    /// creation failure that stops the renderer from starting.
    pub(crate) fn new(state: &mut SharedGpuState) -> Result<Self> {
        let (default_shader, default_material) = install_default_shader_and_material(state)?;
        Ok(Self {
            synced_revision: None,
            scanned_revision: None,
            textures_refused: false,
            shaders: GpuObjectColumn::new(),
            materials: GpuObjectColumn::new(),
            textures: GpuObjectColumn::new(),
            meshes: GpuObjectColumn::new(),
            upload_jobs: Uploads::new(&state.device),
            texture_jobs: UploadLedger::default(),
            mesh_jobs: UploadLedger::default(),
            shader_compiles: JobSet::default(),
            shader_jobs: UploadLedger::default(),
            default_shader,
            default_material,
            resource_epoch: 0,
            live_asset_keys: HashSet::new(),
            changed_asset_keys: HashSet::new(),
            uploads: UploadTally::default(),
        })
    }

    /// Brings the GPU objects up to date with the asset store, one asset type
    /// at a time.
    ///
    /// The store's revision decides whether the sync runs at all. Within a run,
    /// each asset's content version decides whether its object is rebuilt, so
    /// one edited texture is uploaded again while its neighbours keep their GPU
    /// objects, and an asset that is gone frees its slot. A failure to create an
    /// object is logged and skipped instead of ending the run, so one bad asset
    /// neither holds up the rest of the revision nor is retried every frame.
    ///
    /// The two scratch sets are fields rather than locals, because this runs on
    /// every frame in which the store changed and a game that edits assets
    /// changes it often.
    pub(crate) fn sync(&mut self, assets: &AssetManager, state: &mut SharedGpuState) {
        let revision = assets.revision();
        if self.synced_revision == Some(revision) {
            return;
        }
        self.uploads.started_at.get_or_insert_with(Instant::now);
        let sync_started_at = Instant::now();

        // Step 1: Shaders, which materials and passes build against. Only they advance the
        // epoch; passes notice texture changes by handle.
        self.changed_asset_keys.clear();
        let scan = self.scanned_revision != Some(revision);
        self.scanned_revision = Some(revision);
        let (epoch_advanced, shaders_deferred) = self.sync_shaders(assets, state, scan);
        // Step 2: Meshes and textures finished on the pool. A mesh draws once it lands; a
        // texture's materials bind a stand-in until then.
        let (mut uploaded_meshes, mut uploaded_textures) = (Vec::new(), Vec::new());
        for uploaded in self.upload_jobs.take_uploaded() {
            match uploaded {
                Uploaded::Mesh(mesh) => uploaded_meshes.push(mesh),
                Uploaded::Texture(texture) => uploaded_textures.push(texture),
            }
        }
        let landed = epoch_advanced || !uploaded_meshes.is_empty() || !uploaded_textures.is_empty();
        let meshes_deferred = self.sync_meshes(assets, state, uploaded_meshes, scan);
        let scan_textures = scan || self.textures_refused;
        let textures_deferred = self.sync_textures(assets, state, uploaded_textures, scan_textures);
        // Step 3: Materials built against a just-changed object keep their content version, so
        // their record is dropped first; then materials whose own content changed are rebuilt.
        if !self.changed_asset_keys.is_empty() {
            self.invalidate_dependent_materials(assets);
        }
        self.sync_materials(assets, state);
        if epoch_advanced {
            self.resource_epoch = self.resource_epoch.wrapping_add(1);
        }
        self.uploads.frames += 1;
        self.uploads.longest_frame_ms = self
            .uploads
            .longest_frame_ms
            .max(sync_started_at.elapsed().as_secs_f64() * 1000.0);
        // Step 4: The revision counts as synced only once nothing is left over.
        if shaders_deferred || meshes_deferred || textures_deferred {
            return;
        }
        // An object that landed without a scan may belong to an asset removed while its job ran;
        // one more scan sweeps it.
        if landed && !scan {
            self.scanned_revision = None;
            return;
        }
        self.synced_revision = Some(revision);
        self.log_drained_uploads();
    }

    /// Whether the last sync left assets on their way to the GPU.
    pub(crate) fn uploads_waiting(&self) -> bool {
        self.synced_revision != self.scanned_revision
    }

    /// Logs what was uploaded since the sync last caught up, when anything was.
    fn log_drained_uploads(&mut self) {
        let uploads = std::mem::take(&mut self.uploads);
        if uploads.shaders == 0 && uploads.textures == 0 && uploads.meshes == 0 {
            return;
        }
        let milliseconds = uploads.started_at.map_or(0.0, |started_at| {
            started_at.elapsed().as_secs_f64() * 1000.0
        });
        pill_core::info!(
            target: telemetry_target::RENDERING,
            shaders = uploads.shaders,
            textures = uploads.textures,
            meshes = uploads.meshes,
            bytes = uploads.bytes,
            ms = %format_args!("{milliseconds:.1}"),
            frames = uploads.frames,
            longest_frame_ms = %format_args!("{:.1}", uploads.longest_frame_ms),
            "Uploads drained"
        );
    }

    /// Forgets which versions the objects were built from, so the next sync
    /// rebuilds all of them.
    ///
    /// The objects themselves stay in place until that rebuild replaces them:
    /// the sync removes a key's old object when it creates the new one, so
    /// clearing the records is enough to get the whole store onto the GPU
    /// again.
    pub(crate) fn invalidate(&mut self) {
        self.synced_revision = None;
        self.scanned_revision = None;
        self.texture_jobs.failed.clear();
        self.mesh_jobs.failed.clear();
        self.shader_jobs.failed.clear();
        self.textures.invalidate_all();
        self.shaders.invalidate_all();
        self.meshes.invalidate_all();
        self.materials.invalidate_all();
    }

    /// Builds the queue of a snapshot's own instances, one item each, in draw
    /// order.
    ///
    /// An instance whose mesh never uploaded is skipped. One whose material
    /// never built draws with the default material, and a material the
    /// resource storage does not hold draws with the default shader. A partly
    /// broken revision therefore still draws something, which is what the two
    /// defaults are for.
    pub(crate) fn build_snapshot_queue(
        &self,
        instances: &[RenderInstance],
        state: &SharedGpuState,
    ) -> Vec<QueuedDraw> {
        let mut sorted_draws = Vec::with_capacity(instances.len());
        // The mesh and material keys resolved last time round, with the handles
        // they resolved to. Instances that use the same mesh and material are
        // usually many and close together (one archetype's worth), so keeping
        // the last answer skips nearly every lookup, and those lookups take most
        // of this function's time once thousands of instances share one mesh and
        // material. Nothing changes the caches during the call, so a remembered
        // answer is the one a fresh lookup would give.
        let mut last_resolved_draw = None;
        for (index, instance) in instances.iter().enumerate() {
            let draw_handles = match last_resolved_draw {
                Some((mesh_key, material_key, resolved_handles))
                    if mesh_key == instance.mesh && material_key == instance.material =>
                {
                    resolved_handles
                }
                _ => {
                    // The renderer's own caches key by the raw value, while the
                    // frame names it as a typed key.
                    let resolved_handles =
                        self.resolve_draw_handles(instance.mesh.0, instance.material.0, state);
                    last_resolved_draw = Some((instance.mesh, instance.material, resolved_handles));
                    resolved_handles
                }
            };
            let Some(handles @ (shader, material, mesh)) = draw_handles else {
                continue;
            };
            let sort_key =
                compose_render_queue_key(instance.rendering_order, shader, material, mesh);
            sorted_draws.push((sort_key, index as u32, handles));
        }
        sorted_draws.sort_unstable_by_key(|(sort_key, index, _)| (*sort_key, *index));
        sorted_draws
            .into_iter()
            .map(|(_, index, (shader, material, mesh))| QueuedDraw {
                shader,
                material,
                mesh,
                instances: index..index + 1,
                cull_disabled: false,
            })
            .collect()
    }

    /// The scene's bins as queue items, in their draw order: one item for a
    /// bin's static slots and one for its dynamic slots.
    pub(crate) fn build_scene_queue(
        &self,
        scene: &SceneData,
        frame: &RenderFrame,
        state: &SharedGpuState,
    ) -> Vec<QueuedDraw> {
        let mut queue = Vec::with_capacity(2 * scene.bin_count());
        let cull_disabled = any_pass_culls_no_faces(frame);
        for bin in scene.bins() {
            let Some((shader, material, mesh)) =
                self.resolve_draw_handles(bin.key.mesh.0, bin.key.material.0, state)
            else {
                continue;
            };
            for instances in scene.bin_slots(bin) {
                if !instances.is_empty() {
                    queue.push(QueuedDraw {
                        shader,
                        material,
                        mesh,
                        instances,
                        cull_disabled,
                    });
                }
            }
        }
        queue
    }

    /// Returns the shader, material and mesh handles one instance draws with,
    /// or `None` when its mesh never uploaded.
    ///
    /// A material that never built falls back to the default material, and one
    /// the resource storage does not hold falls back to the default shader.
    fn resolve_draw_handles(
        &self,
        mesh_key: u64,
        material_key: u64,
        state: &SharedGpuState,
    ) -> Option<(
        RendererShaderHandle,
        RendererMaterialHandle,
        RendererMeshHandle,
    )> {
        let mesh_handle = self.meshes.object_handle(mesh_key)?;
        let material_handle = self
            .materials
            .object_handle(material_key)
            .unwrap_or(self.default_material);
        let shader_handle = state
            .renderer_resource_storage
            .materials
            .get(material_handle)
            .map(|material| material.shader_handle)
            .unwrap_or(self.default_shader);
        Some((shader_handle, material_handle, mesh_handle))
    }

    /// Returns the shader column, which the rendering chain reads to find the pipeline
    /// behind a pass's shader.
    pub(crate) fn shader_handles(&self) -> &GpuObjectColumn<RendererShaderHandle> {
        &self.shaders
    }

    /// Returns the material object the store built for `raw_key`, when it holds
    /// one.
    ///
    /// The frame carries the scene's sky as a material key, and the rendering chain
    /// resolves it here to the bind groups the sky pass binds. A material that
    /// never built has no object, and then the frame draws no sky.
    pub(crate) fn material_of_key(&self, raw_key: u64) -> Option<RendererMaterialHandle> {
        self.materials.object_handle(raw_key)
    }

    /// Returns what the rendering chain needs from these caches to build its GPU objects.
    ///
    /// The rendering chain reads the shader and texture columns by key, plus the epoch
    /// that changes when one of them is rebuilt. Handing them over together
    /// keeps the borrow split in one place instead of at every call site. The
    /// surface arrives as the pieces the rendering chain reads (its format, its size, its
    /// depth buffer and its offscreen targets) rather than as one whole target,
    /// so the rendering chain those pieces belong to can be rebuilt at the same time.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn rendering_chain_context<'a>(
        &'a self,
        state: &'a mut SharedGpuState,
        surface_format: wgpu::TextureFormat,
        surface_size: (u32, u32),
        depth_texture: &'a RendererTexture,
        offscreen_targets: &'a mut HashMap<String, RendererTexture>,
    ) -> RenderingChainContext<'a> {
        RenderingChainContext {
            state,
            surface_format,
            surface_size,
            depth_texture,
            offscreen_targets,
            shader_handles: &self.shaders,
            shader_jobs: &self.shader_jobs,
            texture_handles: &self.textures,
            resource_epoch: self.resource_epoch,
        }
    }

    /// Forgets the version of every material that reads an asset this sync
    /// rebuilt.
    ///
    /// A material's bind groups are built from the layouts and views its
    /// shader and textures had at the time. When one of those is rebuilt or
    /// removed, the bind groups are out of date, yet the material's own
    /// content version does not change. Forgetting the version makes
    /// `sync_materials` rebuild the material in the same pass, against the new
    /// object.
    fn invalidate_dependent_materials(&mut self, assets: &AssetManager) {
        // A material that names no shader draws with the rendering chain's, so its object
        // was built against the rendering chain's shader.
        let rendering_chain_shader_key = self.rendering_chain_shader_key(assets);
        for (handle, material) in assets.iter_handles::<Material>() {
            let shader_changed = drawn_shader_key(material, rendering_chain_shader_key)
                .is_some_and(|key| self.changed_asset_keys.contains(&key));
            let texture_changed = material.textures.values().any(|texture| {
                self.changed_asset_keys
                    .contains(&asset_key(texture.texture))
            });
            if shader_changed || texture_changed {
                self.materials.invalidate(asset_key(handle));
            }
        }
    }

    /// Takes in finished texture uploads and, when `scan`, sends every changed texture. Returns
    /// whether one is on its way or unsent; an old object stays bound until its replacement lands.
    fn sync_textures(
        &mut self,
        assets: &AssetManager,
        state: &mut SharedGpuState,
        uploaded_textures: Vec<UploadedTexture>,
        scan: bool,
    ) -> bool {
        // Step 1: Take in the finished objects.
        for uploaded in uploaded_textures {
            self.texture_jobs
                .returned(uploaded.key, uploaded.version, uploaded.objects.is_err());
            if self
                .textures
                .holds_newer_than(uploaded.key, uploaded.version)
            {
                continue;
            }
            let TextureObjects {
                texture: texture_object,
                texel_buffer,
                commands,
                staging,
            } = match uploaded.objects {
                Ok(objects) => objects,
                Err(error) => {
                    pill_core::warn!(
                        target: telemetry_target::RENDERING,
                        "texture `{}` is not uploaded: {error}",
                        uploaded.name
                    );
                    continue;
                }
            };
            self.changed_asset_keys.insert(uploaded.key);
            state.upload_commands.push(commands);
            state.upload_staging.push(staging);
            let storage = &mut state.renderer_resource_storage;
            if let Some(old_handle) = self.textures.remove(uploaded.key) {
                storage.textures.remove(old_handle);
            }
            let gpu_handle = storage.textures.insert(texture_object);
            self.textures
                .insert(uploaded.key, gpu_handle, uploaded.version);
            storage.texel_buffers.remove(&uploaded.key);
            if let Some(texel_buffer) = texel_buffer {
                storage.texel_buffers.insert(uploaded.key, texel_buffer);
            }
            self.uploads.textures += 1;
            self.uploads.bytes += uploaded.bytes;
        }
        if !scan {
            return self.texture_jobs.waiting();
        }

        // Step 2: Send every changed texture not already in flight or failed at this version.
        // Caches key by asset key, so reading the whole store is the only liveness check.
        // A texture refused for lack of staging keeps the revision unsynced, so it is sent later.
        let mut refused = false;
        self.live_asset_keys.clear();
        for (handle, texture) in assets.iter_handles::<Texture>() {
            let key = asset_key(handle);
            self.live_asset_keys.insert(key);
            let content_version = assets.content_version(handle).unwrap_or(0);
            if self.textures.is_current(key, content_version)
                || self.texture_jobs.holds(key, content_version)
            {
                continue;
            }
            if !self
                .upload_jobs
                .try_send_texture(key, content_version, texture)
            {
                refused = true;
                continue;
            }
            self.texture_jobs.sent(key, content_version);
        }

        // Step 3: A key the store no longer holds belongs to a removed asset,
        // so its object goes with it.
        let removed_keys: Vec<u64> = self
            .textures
            .keys()
            .filter(|key| !self.live_asset_keys.contains(key))
            .collect();
        for removed_key in removed_keys {
            if let Some(gpu_handle) = self.textures.remove(removed_key) {
                state.renderer_resource_storage.textures.remove(gpu_handle);
                self.changed_asset_keys.insert(removed_key);
            }
            state
                .renderer_resource_storage
                .texel_buffers
                .remove(&removed_key);
        }
        self.texture_jobs.retain_failures(&self.live_asset_keys);
        self.textures_refused = refused;
        self.texture_jobs.waiting() || refused
    }

    /// Takes in finished compiles and, when `scan`, sends changed shaders and drops removed ones.
    /// Returns (a shader object changed, a shader is still compiling).
    fn sync_shaders(
        &mut self,
        assets: &AssetManager,
        state: &mut SharedGpuState,
        scan: bool,
    ) -> (bool, bool) {
        let mut shader_object_changed = false;
        // Step 1: Take in the finished objects. Replacing an existing object is a recompile,
        // which the log line below reports.
        for compiled in self.shader_compiles.take_finished() {
            let compiled = match compiled {
                Ok(compiled) => compiled,
                // The job catches its own panic, so this is never reached.
                Err(reason) => {
                    pill_core::error!(
                        target: telemetry_target::RENDERING,
                        reason = reason.as_str(),
                        "a shader compile job ended without a result"
                    );
                    continue;
                }
            };
            self.shader_jobs
                .returned(compiled.key, compiled.version, compiled.object.is_err());
            // Compiles run in parallel, so an older version can land after a newer one.
            if self
                .shaders
                .holds_newer_than(compiled.key, compiled.version)
            {
                continue;
            }
            let shader_object = match compiled.object {
                Ok(shader_object) => shader_object,
                Err(error) => {
                    pill_core::warn!(
                        target: telemetry_target::RENDERING,
                        "shader `{}` is not compiled: {error}",
                        compiled.name
                    );
                    continue;
                }
            };
            let storage = &mut state.renderer_resource_storage;
            let shader_recompiled = match self.shaders.remove(compiled.key) {
                Some(old_handle) => {
                    storage.shaders.remove(old_handle);
                    true
                }
                None => false,
            };
            let gpu_handle = storage.shaders.insert(shader_object);
            self.shaders
                .insert(compiled.key, gpu_handle, compiled.version);
            self.changed_asset_keys.insert(compiled.key);
            shader_object_changed = true;
            self.uploads.shaders += 1;
            if shader_recompiled {
                pill_core::info!(
                    target: telemetry_target::RENDERING,
                    shader = compiled.name.as_str(),
                    version = compiled.version,
                    "shader recompiled"
                );
            }
        }
        if !scan {
            return (shader_object_changed, self.shader_jobs.waiting());
        }

        // Step 2: Send every changed shader not already compiling or failed at this version.
        // As in `sync_textures`, reading the store is the only liveness check for cached keys.
        self.live_asset_keys.clear();
        for (handle, shader) in assets.iter_handles::<Shader>() {
            let key = asset_key(handle);
            self.live_asset_keys.insert(key);
            let content_version = assets.content_version(handle).unwrap_or(0);
            if self.shaders.is_current(key, content_version)
                || self.shader_jobs.holds(key, content_version)
            {
                continue;
            }
            self.shader_jobs.sent(key, content_version);
            let shader = shader.clone();
            let device = state.device.clone();
            let (color_format, depth_format) = (state.surface_format, state.depth_format);
            let engine_layout = state
                .renderer_resource_storage
                .engine_parameters
                .engine_parameters_bind_group_layout
                .clone();
            let camera_layout = state.camera_bind_group_layout.clone();
            self.shader_compiles.spawn("shader compile", move || {
                // A panic fails this shader alone and keeps its key, so the ledger hears back.
                let object = catch_unwind(AssertUnwindSafe(|| {
                    RendererShader::new(
                        &shader.name,
                        &device,
                        color_format,
                        Some(depth_format),
                        &[
                            RendererMesh::vertex_buffer_layout(),
                            Instance::vertex_buffer_layout(),
                        ],
                        &shader.vertex_wgsl,
                        &shader.fragment_wgsl,
                        &shader.parameter_slots,
                        &shader.texture_slots,
                        &engine_layout,
                        &camera_layout,
                        UniformGroupReads {
                            reads_engine_parameters: shader.pass_engine_parameters,
                            reads_camera_parameters: shader.pass_camera_parameters,
                        },
                    )
                }))
                .map_err(|payload| jobs::panic_text(payload.as_ref()))
                .and_then(|object| object.map_err(|error| error.to_string()));
                CompiledShader {
                    key,
                    version: content_version,
                    name: shader.name,
                    object,
                }
            });
        }

        // Step 3: A key the store no longer holds belongs to a removed asset,
        // so its object goes with it.
        let removed_keys: Vec<u64> = self
            .shaders
            .keys()
            .filter(|key| !self.live_asset_keys.contains(key))
            .collect();
        for removed_key in removed_keys {
            if let Some(gpu_handle) = self.shaders.remove(removed_key) {
                state.renderer_resource_storage.shaders.remove(gpu_handle);
                self.changed_asset_keys.insert(removed_key);
                shader_object_changed = true;
            }
        }
        self.shader_jobs.retain_failures(&self.live_asset_keys);
        (shader_object_changed, self.shader_jobs.waiting())
    }

    /// Same-sized mesh changes are written in place, others rebuilt on the upload thread. No epoch
    /// bump: draws resolve mesh handles per frame. Returns whether a mesh is still on its way.
    fn sync_meshes(
        &mut self,
        assets: &AssetManager,
        state: &mut SharedGpuState,
        uploaded_meshes: Vec<UploadedMesh>,
        scan: bool,
    ) -> bool {
        // Step 1: Take in the finished objects.
        for uploaded in uploaded_meshes {
            self.mesh_jobs
                .returned(uploaded.key, uploaded.version, uploaded.object.is_err());
            if self.meshes.holds_newer_than(uploaded.key, uploaded.version) {
                continue;
            }
            let mesh_object = match uploaded.object {
                Ok(mesh_object) => mesh_object,
                Err(error) => {
                    pill_core::warn!(
                        target: telemetry_target::RENDERING,
                        "mesh `{}` is not on the GPU: {error}",
                        uploaded.name
                    );
                    continue;
                }
            };
            if let Some(old_handle) = self.meshes.remove(uploaded.key) {
                state.renderer_resource_storage.meshes.remove(old_handle);
                state.mesh_structure_removed(old_handle);
            }
            let gpu_handle = state.renderer_resource_storage.meshes.insert(mesh_object);
            self.meshes
                .insert(uploaded.key, gpu_handle, uploaded.version);
            state.mesh_structure_changed(gpu_handle);
            self.uploads.meshes += 1;
            self.uploads.bytes += uploaded.bytes;
        }
        if !scan {
            return self.mesh_jobs.waiting();
        }

        // Step 2: Write a same-sized change into the buffers it has, and send
        // every other change that is not already on its way, or failed.
        self.live_asset_keys.clear();
        for (handle, mesh) in assets.iter_handles::<Mesh>() {
            let key = asset_key(handle);
            self.live_asset_keys.insert(key);
            let content_version = assets.content_version(handle).unwrap_or(0);
            if self.meshes.is_current(key, content_version)
                || self.mesh_jobs.holds(key, content_version)
            {
                continue;
            }
            if let Some(gpu_handle) = self.meshes.object_handle(key) {
                let updated_in_place = state
                    .renderer_resource_storage
                    .meshes
                    .get_mut(gpu_handle)
                    .is_some_and(|mesh_object| mesh_object.update_in_place(&state.queue, mesh));
                if updated_in_place {
                    self.meshes.insert(key, gpu_handle, content_version);
                    state.mesh_structure_changed(gpu_handle);
                    continue;
                }
            }
            self.mesh_jobs.sent(key, content_version);
            self.upload_jobs.send_mesh(MeshJob {
                key,
                version: content_version,
                mesh: mesh.clone(),
                traces_rays: state.traces_rays(),
            });
        }

        // Step 3: A key the store no longer holds belongs to a removed asset,
        // so its object goes with it.
        let removed_keys: Vec<u64> = self
            .meshes
            .keys()
            .filter(|key| !self.live_asset_keys.contains(key))
            .collect();
        for removed_key in removed_keys {
            if let Some(gpu_handle) = self.meshes.remove(removed_key) {
                state.renderer_resource_storage.meshes.remove(gpu_handle);
                state.mesh_structure_removed(gpu_handle);
            }
        }
        self.mesh_jobs.retain_failures(&self.live_asset_keys);
        self.mesh_jobs.waiting()
    }

    /// Brings the materials up to date with their assets.
    ///
    /// A changed material whose shader and textures are the ones its GPU object
    /// was built from has only its values rewritten into the buffer it already
    /// owns; every other change drops the object and builds a new one.
    fn sync_materials(&mut self, assets: &AssetManager, state: &mut SharedGpuState) {
        self.live_asset_keys.clear();
        // A material that names no shader draws through the rendering chain's shader, so
        // look that up once for the whole pass instead of once per material.
        let rendering_chain_shader = self.rendering_chain_shader(assets);

        for (handle, material) in assets.iter_handles::<Material>() {
            let key = asset_key(handle);
            self.live_asset_keys.insert(key);
            let content_version = assets.content_version(handle).unwrap_or(0);
            if self.materials.is_current(key, content_version) {
                continue;
            }
            let shader_key = asset_key(material.shader);
            let shader_handle = if material.shader == Handle::INVALID {
                // A material with no shader draws with the rendering chain's shader, which
                // is what the shipped default material relies on: it names no
                // shader so that any renderer can draw the same file.
                rendering_chain_shader.unwrap_or(self.default_shader)
            } else if let Some(shader_handle) = self.shaders.object_handle(shader_key) {
                shader_handle
            } else if self.shader_jobs.is_building(shader_key) {
                // Rebuilt against the shader when it lands.
                self.default_shader
            } else {
                pill_core::warn!(
                    target: telemetry_target::RENDERING,
                    "material `{}` names a shader that is not loaded; drawing with the default shader",
                    material.name
                );
                self.default_shader
            };
            let textures = material
                .textures
                .iter()
                .filter_map(|(slot_name, texture)| {
                    self.textures
                        .object_handle(asset_key(texture.texture))
                        .map(|gpu_handle| (slot_name.clone(), gpu_handle))
                })
                .collect::<Vec<_>>();

            // A material whose bindings did not change needs no new object: its
            // bind groups already point at the right layouts and views, so the
            // new values go into the buffer the shader reads.
            if self.update_material_in_place(
                state,
                key,
                content_version,
                shader_handle,
                &textures,
                &material.parameters,
            ) {
                continue;
            }

            if let Some(old_handle) = self.materials.remove(key) {
                state.renderer_resource_storage.materials.remove(old_handle);
            }
            match RendererMaterial::new(
                &state.device,
                &state.queue,
                &state.renderer_resource_storage,
                &material.name,
                shader_handle,
                &textures,
                &material.parameters,
            ) {
                Ok(material_object) => {
                    let gpu_handle = state
                        .renderer_resource_storage
                        .materials
                        .insert(material_object);
                    self.materials.insert(key, gpu_handle, content_version);
                }
                Err(error) => pill_core::warn!(
                    target: telemetry_target::RENDERING,
                    "material `{}` has no pipeline: {error}",
                    material.name
                ),
            }
        }

        let removed_keys: Vec<u64> = self
            .materials
            .keys()
            .filter(|key| !self.live_asset_keys.contains(key))
            .collect();
        for removed_key in removed_keys {
            if let Some(gpu_handle) = self.materials.remove(removed_key) {
                state.renderer_resource_storage.materials.remove(gpu_handle);
            }
        }
    }

    /// Rewrites `key`'s material values in place when its bindings did not
    /// change, and returns whether it did.
    ///
    /// The object keeps its handle, its bind groups and the buffer the shader
    /// reads, so nothing else in the frame has to learn about the edit: the
    /// next submission reads the new numbers.
    fn update_material_in_place(
        &mut self,
        state: &mut SharedGpuState,
        key: u64,
        content_version: u64,
        shader_handle: RendererShaderHandle,
        textures: &[(String, RendererTextureHandle)],
        parameters: &std::collections::BTreeMap<String, MaterialParameter>,
    ) -> bool {
        let Some(old_handle) = self.materials.object_handle(key) else {
            return false;
        };
        let storage = &mut state.renderer_resource_storage;
        let Some(material) = storage.materials.get_mut(old_handle) else {
            return false;
        };
        if !material_can_be_updated_in_place(
            material.shader_handle,
            material.bound_textures(),
            shader_handle,
            textures,
        ) {
            return false;
        }
        let Some(shader) = storage.shaders.get(shader_handle) else {
            return false;
        };
        material.update_parameters(&state.queue, &shader.parameter_slots, parameters);
        self.materials.insert(key, old_handle, content_version);
        true
    }

    /// Returns the asset key of the shader the installed rendering chain's geometry pass
    /// names, or `None` when the store does not hold that shader.
    fn rendering_chain_shader_key(&self, assets: &AssetManager) -> Option<u64> {
        assets
            .handle_by_name::<Shader>(crate::config::pbr_pipeline::SHADER_PATH)
            .map(asset_key)
    }

    /// Returns the GPU object of the shader the installed rendering chain's geometry pass
    /// names, or `None` when that shader has no object on the GPU.
    fn rendering_chain_shader(&self, assets: &AssetManager) -> Option<RendererShaderHandle> {
        self.rendering_chain_shader_key(assets)
            .and_then(|key| self.shaders.object_handle(key))
    }
}

// =============================================================================
// Free Functions
// =============================================================================/// Whether a material whose asset changed can keep its GPU object.
///
/// It can when the shader and every texture binding are the ones the object was
/// built from: its bind groups already point at the right layouts and views, so
/// only the values in its uniform buffer differ.
fn material_can_be_updated_in_place(
    built_with_shader: RendererShaderHandle,
    built_textures: &[(String, RendererTextureHandle)],
    shader_handle: RendererShaderHandle,
    textures: &[(String, RendererTextureHandle)],
) -> bool {
    built_with_shader == shader_handle && built_textures == textures
}

/// The asset key of the shader a material draws with.
///
/// A material that names no shader draws with the rendering chain's, so that is the key
/// its GPU object depends on. `None` when neither names one.
fn drawn_shader_key(material: &Material, rendering_chain_shader_key: Option<u64>) -> Option<u64> {
    if material.shader == Handle::INVALID {
        rendering_chain_shader_key
    } else {
        Some(asset_key(material.shader))
    }
}

/// Builds the built-in lit shader and a material from it, and returns both.
///
/// The material is what an instance draws with when its own material never
/// built. The shader is what a material draws with when it names one that is
/// not loaded, or names none while the rendering chain's shader is missing. The two are
/// built together and kept as one pair.
///
/// The WGSL is the shipped pipeline's own text rather than a copy: the vertex
/// stage comes from `res/shaders/common_shaders/default_vertex.wgsl` in the
/// shared shader crate and the fragment from
/// `res/shaders/simple_pipeline/default_lit_fragment.wgsl` in the same crate.
/// `simple_pipeline` names the same shader with the same declared slots, so a
/// material written for this fallback draws there without being rebuilt.
///
/// # Errors
///
/// Returns a [`RendererError`](crate::RendererError) when wgpu refuses the
/// built-in shader's pipeline or the material's bind groups. Both point at this
/// fallback rather than at a project's own asset.
fn install_default_shader_and_material(
    state: &mut SharedGpuState,
) -> Result<(RendererShaderHandle, RendererMaterialHandle)> {
    // Step 1: Build the shader from the two embedded stages and store it.
    let parameter_slots = slots_by_name(
        "pill_default_lit",
        "parameter",
        [
            ShaderParameterSlot::new("tint", ShaderParameterType::Color),
            ShaderParameterSlot::new("specularity", ShaderParameterType::Scalar),
        ],
    );
    let texture_slots = slots_by_name(
        "pill_default_lit",
        "texture",
        [
            ShaderTextureSlot::new("color", ShaderTextureKind::Color, (0, 1)),
            ShaderTextureSlot::new("normal", ShaderTextureKind::Normal, (2, 3)),
        ],
    );
    let shader = RendererShader::new(
        "pill_default_lit",
        &state.device,
        state.surface_format,
        Some(state.depth_format),
        &[
            RendererMesh::vertex_buffer_layout(),
            Instance::vertex_buffer_layout(),
        ],
        crate::config::simple_pipeline::DEFAULT_VERTEX.source,
        crate::config::simple_pipeline::DEFAULT_LIT_FRAGMENT.source,
        &parameter_slots,
        &texture_slots,
        &state
            .renderer_resource_storage
            .engine_parameters
            .engine_parameters_bind_group_layout,
        &state.camera_bind_group_layout,
        UniformGroupReads {
            reads_engine_parameters: true,
            reads_camera_parameters: true,
        },
    )?;
    let shader_handle = state.renderer_resource_storage.shaders.insert(shader);
    // Step 2: Build a material from the shader, with one value for each
    // declared parameter slot, and store it.
    let parameters = std::collections::BTreeMap::from([
        ("tint".to_owned(), MaterialParameter::Color([1.0; 3])),
        ("specularity".to_owned(), MaterialParameter::Scalar(0.5)),
    ]);
    let material = RendererMaterial::new(
        &state.device,
        &state.queue,
        &state.renderer_resource_storage,
        "pill_default_lit",
        shader_handle,
        &[],
        &parameters,
    )?;
    let material_handle = state.renderer_resource_storage.materials.insert(material);
    Ok((shader_handle, material_handle))
}

/// Whether any geometry pass culls no faces. An instance such a pass draws must
/// not be culled by the traced primary rays either.
fn any_pass_culls_no_faces(frame: &RenderFrame) -> bool {
    frame.passes.iter().any(|pass| {
        pass.settings.kind == pill_renderer_api::PassKind::Geometry
            && pass.settings.cull == pill_renderer_api::CullMode::None
    })
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// A material whose shader or texture changed keeps its handle but loses
    /// its version, so the next sync rebuilds it against the new object.
    #[test]
    fn forgetting_a_version_keeps_the_handle_and_asks_for_a_rebuild() {
        let mut column: GpuObjectColumn<u32> = GpuObjectColumn::new();
        column.insert(7, 42, 3);
        assert!(column.is_current(7, 3));

        column.invalidate(7);

        assert_eq!(column.object_handle(7), Some(42), "the handle stays");
        assert!(!column.is_current(7, 3), "and the next sync rebuilds it");
    }

    /// A column hands back the object it drops, which is what lets the sync
    /// remove it from the resource storage.
    #[test]
    fn removing_an_entry_hands_back_its_handle() {
        let mut column: GpuObjectColumn<u32> = GpuObjectColumn::new();
        column.insert(1, 10, 0);

        assert_eq!(column.remove(1), Some(10));
        assert_eq!(column.object_handle(1), None);
        assert_eq!(column.remove(1), None, "removing twice is harmless");
    }

    /// Versions are compared per key, so one asset changing leaves its
    /// neighbours' objects alone.
    #[test]
    fn a_moved_version_only_touches_its_own_key() {
        let mut column: GpuObjectColumn<u32> = GpuObjectColumn::new();
        column.insert(1, 10, 0);
        column.insert(2, 20, 0);

        column.insert(1, 11, 1);

        assert!(column.is_current(1, 1));
        assert!(!column.is_current(1, 0));
        assert!(column.is_current(2, 0), "its neighbour is untouched");
        assert_eq!(column.object_handle(2), Some(20));
    }

    #[test]
    fn landed_v1_after_installed_v2_is_older() {
        let mut column: GpuObjectColumn<u32> = GpuObjectColumn::new();
        column.insert(1, 10, 2);

        assert!(column.holds_newer_than(1, 1), "v1 is dropped");
        assert!(!column.holds_newer_than(1, 3), "v3 replaces v2");
        assert!(
            !column.holds_newer_than(2, 1),
            "an empty key takes any version"
        );
        column.invalidate(1);
        assert!(
            !column.holds_newer_than(1, 1),
            "a stale entry takes any version"
        );
    }

    /// A material that names no shader is built against the rendering chain's shader, so
    /// recompiling that shader must rebuild the material too. Every pass claims
    /// the draws that use the shader handle it was built with.
    #[test]
    fn a_shaderless_material_depends_on_the_rendering_chains_shader() {
        let shaderless_material = Material::builder("default").build();
        assert_eq!(drawn_shader_key(&shaderless_material, Some(42)), Some(42));
        assert_eq!(
            drawn_shader_key(&shaderless_material, None),
            None,
            "no rendering chain shader to depend on"
        );

        let named_shader = Handle::from_raw(3, 0);
        let material_with_shader = Material::builder("named").shader(&named_shader).build();
        assert_eq!(
            drawn_shader_key(&material_with_shader, Some(42)),
            Some(asset_key(named_shader)),
            "the shader it names wins over the rendering chain's"
        );
    }

    /// A material keeps its GPU object when only its values changed: the shader
    /// and every texture binding are the ones it was built from. A new shader,
    /// another texture or a dropped texture means a new object.
    #[test]
    fn a_values_only_change_keeps_the_materials_gpu_object() {
        let shader = RendererShaderHandle::new(0, std::num::NonZeroU32::new(1).unwrap());
        let other_shader = RendererShaderHandle::new(1, std::num::NonZeroU32::new(1).unwrap());
        let texture = RendererTextureHandle::new(0, std::num::NonZeroU32::new(1).unwrap());
        let other_texture = RendererTextureHandle::new(1, std::num::NonZeroU32::new(1).unwrap());
        let built_textures = vec![("albedo".to_owned(), texture)];

        assert!(
            material_can_be_updated_in_place(shader, &built_textures, shader, &built_textures),
            "the same shader and textures only need the values rewritten"
        );
        assert!(!material_can_be_updated_in_place(
            shader,
            &built_textures,
            other_shader,
            &built_textures
        ));
        assert!(!material_can_be_updated_in_place(
            shader,
            &built_textures,
            shader,
            &[("albedo".to_owned(), other_texture)]
        ));
        assert!(
            !material_can_be_updated_in_place(shader, &built_textures, shader, &[]),
            "a dropped texture rebuilds the material"
        );
    }
}
