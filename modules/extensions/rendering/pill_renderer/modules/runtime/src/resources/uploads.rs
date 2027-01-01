//! Builds texture and mesh objects as jobs on the engine's pool; the frame submits their copies.
//! # Responsibilities: one job per asset, staging lent from a fixed pool, a per-frame byte budget

// Standard library
use std::collections::VecDeque;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex};

// External crates
use pill_core::jobs::{self, InlineTurn, JobSet};
use pill_core::platform::{worker, Instant};
use pill_core::telemetry::telemetry_target;

// Current crate
use crate::{
    assets::{Mesh, TexelSource, Texture, TextureType},
    error::{try_run_gpu_work_capturing_errors, RendererError},
    gpu::{
        staging_pool::{StagingLease, StagingPool},
        texture_uploader::{row_count, TextureUploader},
    },
    resources::{
        environment_textures::{BakeShaders, EnvironmentBake},
        texel_buffer::TexelBuffer,
        RendererMesh, RendererTexture,
    },
};

/// How many uploaded bytes one frame takes in and submits; the first upload always goes.
const SUBMIT_BYTES_PER_FRAME: u64 = 64 * 1024 * 1024;

/// How many bytes of assets one frame writes where uploads share the frame's thread.
const WRITE_BYTES_PER_FRAME: usize = 8 * 1024 * 1024;

/// One asset to create on the GPU, at the version it was read at.
enum UploadJob {
    Texture(TextureJob),
    Mesh(MeshJob),
}

/// A texture whose texels were decoded off the frame's thread, or what its decode failed with.
type Decoded = Result<(TextureJob, worker::Output), Uploaded>;

/// A texture asset to upload. Its texels are shared, not copied.
struct TextureJob {
    key: u64,
    version: u64,
    texture: Texture,
    staging: StagingLease,
    traces_rays: bool,
}

/// A mesh asset to upload. Its vertices and indices are shared, not copied.
pub(crate) struct MeshJob {
    pub(crate) key: u64,
    pub(crate) version: u64,
    pub(crate) mesh: Mesh,
    pub(crate) traces_rays: bool,
}

/// What one [`UploadJob`] built. The texture is boxed: its web GPU objects make it the larger variant.
pub(crate) enum Uploaded {
    Texture(Box<UploadedTexture>),
    Mesh(UploadedMesh),
}

/// The objects built for one [`TextureJob`].
pub(crate) struct UploadedTexture {
    pub(crate) key: u64,
    pub(crate) version: u64,
    pub(crate) name: String,
    pub(crate) bytes: u64,
    pub(crate) objects: Result<TextureObjects, String>,
}

/// A texture object, what an equirect image also gets, and the copies that fill them.
pub(crate) struct TextureObjects {
    pub(crate) texture: RendererTexture,
    pub(crate) texel_buffer: Option<TexelBuffer>,
    pub(crate) environment: Option<EnvironmentBake>,
    /// Has to be submitted before any submit that samples `texture`.
    pub(crate) commands: wgpu::CommandBuffer,
    /// The staging `commands` copies from; dropped after their submit, it returns to the pool.
    pub(crate) staging: StagingLease,
}

/// The object built for one [`MeshJob`]. Its buffer writes go out with the queue's next submit.
pub(crate) struct UploadedMesh {
    pub(crate) key: u64,
    pub(crate) version: u64,
    pub(crate) name: String,
    pub(crate) bytes: u64,
    pub(crate) object: Result<RendererMesh, String>,
}

impl Uploaded {
    fn bytes(&self) -> u64 {
        match self {
            Uploaded::Texture(texture) => texture.bytes,
            Uploaded::Mesh(mesh) => mesh.bytes,
        }
    }
}

/// Upload jobs on the engine's pool, and the finished ones a frame has not taken yet.
pub(crate) struct Uploads {
    device: wgpu::Device,
    uploader: Arc<TextureUploader>,
    gpu_work: Arc<Mutex<()>>,
    jobs: JobSet<Uploaded>,
    landed: VecDeque<Uploaded>,
    staging: StagingPool,
    decoded: Arc<Mutex<Vec<Decoded>>>,
    sliced: VecDeque<SlicedUpload>,
    turn: InlineTurn,
}

impl Uploads {
    /// No jobs yet, and an empty staging pool.
    pub(crate) fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        Self {
            device: device.clone(),
            uploader: Arc::new(TextureUploader::new(device, queue)),
            gpu_work: Arc::new(Mutex::new(())),
            jobs: JobSet::default(),
            landed: VecDeque::new(),
            staging: StagingPool::default(),
            decoded: Arc::default(),
            sliced: VecDeque::new(),
            turn: InlineTurn::default(),
        }
    }

    /// Uploads a texture a pass loaded itself. It holds its texels once the commands are submitted.
    pub(crate) fn upload_now(
        &self,
        texture: &mut Texture,
    ) -> Result<(RendererTexture, wgpu::CommandBuffer), RendererError> {
        let refused = |detail| RendererError::Other { detail };
        decode_texels(texture).map_err(refused)?;
        let label = Some("pass texture upload");
        let descriptor = wgpu::CommandEncoderDescriptor { label };
        let mut encoder = self.device.create_command_encoder(&descriptor);
        let uploaded = RendererTexture::new_texture(
            &self.device,
            &self.uploader,
            &mut encoder,
            Some(&texture.name),
            &texture.rgba,
            texture.width,
            texture.height,
            texture.texture_type,
            None,
        )?;
        let finish = || encoder.finish();
        let commands = try_run_gpu_work_capturing_errors(&self.device, finish).map_err(refused)?;
        Ok((uploaded, commands))
    }

    /// Starts uploading `texture` on the engine's pool with staging lent from the pool; `false`
    /// sends nothing while no staging fits ([`StagingPool::acquire`]), so the texture waits.
    pub(crate) fn try_send_texture(
        &mut self,
        key: u64,
        version: u64,
        texture: &Texture,
        traces_rays: bool,
    ) -> bool {
        let staging_bytes = TextureUploader::staging_bytes(
            (texture.width, texture.height),
            texture.texture_type.layer_count(),
            texture.texture_type.bytes_per_texel() as u32,
        );
        let Some(staging) = self.staging.acquire(staging_bytes) else {
            return false;
        };
        self.spawn(UploadJob::Texture(TextureJob {
            key,
            version,
            texture: texture.clone(),
            staging,
            traces_rays,
        }));
        true
    }

    /// Starts `job` on the engine's pool. Mesh jobs carry no decoded texels; no cap.
    pub(crate) fn send_mesh(&mut self, job: MeshJob) {
        self.spawn(UploadJob::Mesh(job));
    }

    /// Starts `job` on the pool, or in slices over the next frames where jobs would block a frame.
    fn spawn(&mut self, job: UploadJob) {
        if jobs::RUN_INLINE {
            return match job {
                UploadJob::Texture(job) => match undecoded_source(&job.texture).cloned() {
                    Some(source) => self.decode_off_thread(job, source),
                    None => {
                        let texels = Arc::clone(&job.texture.rgba).into();
                        self.sliced.push_back(SlicedUpload::texture(job, texels));
                    }
                },
                UploadJob::Mesh(job) => self.sliced.push_back(SlicedUpload::mesh(job)),
            };
        }
        let (device, uploader) = (self.device.clone(), Arc::clone(&self.uploader));
        let gpu_work = Arc::clone(&self.gpu_work);
        self.jobs.spawn("renderer upload", move || {
            run_caught(&device, &uploader, &gpu_work, job)
        });
    }

    /// Decodes `job`'s texels on the browser's event loop, where the source may hand them to a Web
    /// Worker; [`Self::take_uploaded`] starts the upload once they land.
    fn decode_off_thread(&self, job: TextureJob, source: Arc<dyn TexelSource>) {
        let decoded = Arc::clone(&self.decoded);
        pill_core::platform::futures::spawn(async move {
            let result = match source.decode_off_thread().await {
                Ok(texels) => Ok((job, texels)),
                Err(error) => Err(JobLabel::of(&UploadJob::Texture(job)).failed(undecoded(error))),
            };
            decoded
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(result);
        });
    }

    /// The finished jobs, up to the frame's byte budget; the rest wait for the next frame.
    pub(crate) fn take_uploaded(&mut self) -> Vec<Uploaded> {
        let decoded = std::mem::take(
            &mut *self
                .decoded
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        );
        for result in decoded {
            match result {
                Ok((job, texels)) => self.sliced.push_back(SlicedUpload::texture(job, texels)),
                Err(failed) => self.landed.push_back(failed),
            }
        }
        self.advance_sliced();
        self.staging.poll_remaps(&self.device);
        for finished in self.jobs.take_finished() {
            match finished {
                Ok(uploaded) => self.landed.push_back(uploaded),
                // `run_caught` turns a job's panic into its result, so this is never reached.
                Err(reason) => pill_core::error!(
                    target: telemetry_target::RENDERING,
                    reason = reason.as_str(),
                    "an upload job ended without a result"
                ),
            }
        }
        let mut taken = Vec::new();
        let mut bytes = 0;
        while let Some(uploaded) = self.landed.front() {
            if !taken.is_empty() && bytes + uploaded.bytes() > SUBMIT_BYTES_PER_FRAME {
                break;
            }
            bytes += uploaded.bytes();
            taken.extend(self.landed.pop_front());
        }
        taken
    }
}

impl Uploads {
    /// Steps the sliced uploads until the frame's bytes are written, its time is up or a shader
    /// compiled, whose cost shows only later, in the browser's GPU process.
    fn advance_sliced(&mut self) {
        let mut room = WRITE_BYTES_PER_FRAME;
        while room > 0 && !self.sliced.is_empty() && self.turn.may_run() {
            let started = Instant::now();
            let Some(mut upload) = self.sliced.pop_front() else {
                return;
            };
            match upload.step(&self.device, &self.uploader, room) {
                Ok(Step::Wrote(bytes)) => {
                    room = room.saturating_sub(bytes);
                    self.sliced.push_front(upload);
                }
                Ok(Step::Compiled) => {
                    room = 0;
                    self.sliced.push_front(upload);
                }
                last => {
                    let steps = last.map(|_| ());
                    let uploaded = upload.finish(&self.device, &self.uploader, steps);
                    self.landed.push_back(uploaded);
                }
            }
            self.turn.charge(started.elapsed());
        }
    }
}

/// The source `texture` decodes its texels from, when it stores none.
fn undecoded_source(texture: &Texture) -> Option<&Arc<dyn TexelSource>> {
    texture.source.as_ref().filter(|_| texture.rgba.is_empty())
}

/// Fills in `texture`'s texels from its source when it stores none.
fn decode_texels(texture: &mut Texture) -> Result<(), String> {
    texture.rgba = texture.texels().map_err(undecoded)?;
    Ok(())
}

fn undecoded(error: String) -> String {
    format!("its texels did not decode: {error}")
}

/// Runs one job, turning a panic into that job's failure so the ledger still hears back.
/// Decodes run in parallel; GPU objects are created one job at a time under `gpu_work`.
fn run_caught(
    device: &wgpu::Device,
    uploader: &TextureUploader,
    gpu_work: &Mutex<()>,
    job: UploadJob,
) -> Uploaded {
    let label = JobLabel::of(&job);
    catch_unwind(AssertUnwindSafe(|| match job {
        UploadJob::Texture(job) => {
            Uploaded::Texture(Box::new(upload_texture(device, uploader, gpu_work, job)))
        }
        UploadJob::Mesh(job) => {
            let _gpu_work = gpu_work
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            Uploaded::Mesh(upload_mesh(device, job))
        }
    }))
    .unwrap_or_else(|payload| label.failed(jobs::panic_text(payload.as_ref())))
}

/// What reporting a job as failed needs once the job itself is gone.
struct JobLabel {
    is_texture: bool,
    key: u64,
    version: u64,
    name: String,
}

impl JobLabel {
    fn of(job: &UploadJob) -> Self {
        match job {
            UploadJob::Texture(job) => Self {
                is_texture: true,
                key: job.key,
                version: job.version,
                name: job.texture.name.clone(),
            },
            UploadJob::Mesh(job) => Self {
                is_texture: false,
                key: job.key,
                version: job.version,
                name: job.mesh.name.clone(),
            },
        }
    }

    fn failed(self, error: String) -> Uploaded {
        if self.is_texture {
            Uploaded::Texture(Box::new(UploadedTexture {
                key: self.key,
                version: self.version,
                name: self.name,
                bytes: 0,
                objects: Err(error),
            }))
        } else {
            Uploaded::Mesh(UploadedMesh {
                key: self.key,
                version: self.version,
                name: self.name,
                bytes: 0,
                object: Err(error),
            })
        }
    }
}

/// Decodes `job`'s texels and records the copy and mip draws into a command buffer of its own;
/// an equirect image also gets its light's bake, and the texel buffer traced rays read.
fn upload_texture(
    device: &wgpu::Device,
    uploader: &TextureUploader,
    gpu_work: &Mutex<()>,
    job: TextureJob,
) -> UploadedTexture {
    let TextureJob {
        key,
        version,
        mut texture,
        mut staging,
        traces_rays,
    } = job;
    let objects = decode_texels(&mut texture).and_then(|()| {
        // Compiled before the lock the other uploads wait for. A shader that fails is compiled
        // again by the bake, which reports it.
        let mut shaders = BakeShaders::default();
        if texture.texture_type == TextureType::Equirect {
            let compile = || while shaders.compile_next(device).unwrap_or(false) {};
            if try_run_gpu_work_capturing_errors(device, compile).is_err() {
                shaders = BakeShaders::default();
            }
        }
        let _gpu_work = gpu_work
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("texture upload"),
        });
        let texture_object = RendererTexture::new_texture(
            device,
            uploader,
            &mut encoder,
            Some(&texture.name),
            &texture.rgba,
            texture.width,
            texture.height,
            texture.texture_type,
            Some(staging.buffer(device)),
        )
        .map_err(|error| error.to_string())?;
        texture_objects(
            device,
            &texture,
            texture_object,
            encoder,
            &mut shaders,
            staging,
            traces_rays,
        )
    });
    let bytes = texture.rgba.len() as u64;
    UploadedTexture {
        key,
        version,
        name: texture.name,
        bytes,
        objects,
    }
}

/// Finishes `encoder`, which fills `texture_object`, and adds what an equirect image also gets.
fn texture_objects(
    device: &wgpu::Device,
    texture: &Texture,
    texture_object: RendererTexture,
    encoder: wgpu::CommandEncoder,
    shaders: &mut BakeShaders,
    staging: StagingLease,
    traces_rays: bool,
) -> Result<TextureObjects, String> {
    let is_panorama = texture.texture_type == TextureType::Equirect;
    let bake = is_panorama
        .then(|| EnvironmentBake::new(device, &texture.name, &texture_object.texture, shaders));
    let environment = bake.and_then(|bake| {
        // The sky shows without its light.
        bake.inspect_err(|error| {
            pill_core::error!(
                target: telemetry_target::RENDERING,
                reason = error.to_string().as_str(),
                "a sky gives no light"
            );
        })
        .ok()
    });
    // A refused copy or mip draw shows when the encoder is finished, and fails this texture.
    let commands = try_run_gpu_work_capturing_errors(device, || encoder.finish())
        .map_err(|detail| format!("its copy to the GPU was refused: {detail}"))?;
    let texel_buffer = (is_panorama && traces_rays)
        .then(|| TexelBuffer::new(device, &texture.name, texture))
        .flatten();
    Ok(TextureObjects {
        texture: texture_object,
        texel_buffer,
        environment,
        commands,
        staging,
    })
}

/// What one step of a [`SlicedUpload`] did.
#[derive(Debug, PartialEq)]
enum Step {
    /// Wrote this many bytes, or created the object.
    Wrote(usize),
    /// Compiled one of a sky's bake shaders.
    Compiled,
    /// Nothing: only the finish is left.
    Done,
}

/// An asset uploaded in steps over frames where uploads share the frame's thread (the web).
enum SlicedUpload {
    Texture(Box<SlicedTexture>),
    Mesh(SlicedMesh),
}

impl SlicedUpload {
    /// An upload of `job`, whose texels are `texels`.
    fn texture(job: TextureJob, texels: worker::Output) -> Self {
        Self::Texture(Box::new(SlicedTexture {
            job,
            texels,
            created: None,
            next_row: 0,
            shaders: BakeShaders::default(),
        }))
    }

    fn mesh(job: MeshJob) -> Self {
        Self::Mesh(SlicedMesh {
            job,
            created: None,
            written: 0,
        })
    }

    /// Takes the next step, which writes about `room` bytes at most.
    fn step(
        &mut self,
        device: &wgpu::Device,
        uploader: &TextureUploader,
        room: usize,
    ) -> Result<Step, String> {
        match self {
            Self::Texture(texture) => texture.step(device, uploader, room),
            Self::Mesh(mesh) => mesh.step(device, uploader, room),
        }
    }

    /// The uploaded asset, unless one of its `steps` failed.
    fn finish(
        self,
        device: &wgpu::Device,
        uploader: &TextureUploader,
        steps: Result<(), String>,
    ) -> Uploaded {
        match self {
            Self::Texture(texture) => {
                Uploaded::Texture(Box::new(texture.finish(device, uploader, steps)))
            }
            Self::Mesh(mesh) => Uploaded::Mesh(mesh.finish(steps)),
        }
    }
}

/// A mesh's buffers, filled a slice at a time.
struct SlicedMesh {
    job: MeshJob,
    created: Option<RendererMesh>,
    written: usize,
}

impl SlicedMesh {
    fn step(
        &mut self,
        device: &wgpu::Device,
        uploader: &TextureUploader,
        room: usize,
    ) -> Result<Step, String> {
        let mesh = &self.job.mesh;
        let Some(created) = &self.created else {
            let created = RendererMesh::new_empty(device, &mesh.name, mesh, self.job.traces_rays);
            self.created = Some(created.map_err(|error| error.to_string())?);
            return Ok(Step::Wrote(0));
        };
        match created.write(uploader, mesh, self.written, room) {
            0 => Ok(Step::Done),
            bytes => {
                self.written += bytes;
                Ok(Step::Wrote(bytes))
            }
        }
    }

    fn finish(self, steps: Result<(), String>) -> UploadedMesh {
        let created = self
            .created
            .ok_or_else(|| "its buffers were never created".to_owned());
        UploadedMesh {
            key: self.job.key,
            version: self.job.version,
            bytes: mesh_bytes(&self.job.mesh),
            name: self.job.mesh.name,
            object: steps.and(created),
        }
    }
}

/// A texture's rows, written a slice at a time, a sky's bake shaders one by one, then the mip
/// draws and the bake.
struct SlicedTexture {
    job: TextureJob,
    texels: worker::Output,
    created: Option<RendererTexture>,
    next_row: u32,
    shaders: BakeShaders,
}

impl SlicedTexture {
    fn step(
        &mut self,
        device: &wgpu::Device,
        uploader: &TextureUploader,
        room: usize,
    ) -> Result<Step, String> {
        let asset = &self.job.texture;
        let Some(created) = &self.created else {
            let (size, texture_type) = ((asset.width, asset.height), asset.texture_type);
            let (name, byte_count) = (Some(asset.name.as_str()), self.texels.len());
            let created = RendererTexture::new_empty(device, name, byte_count, size, texture_type);
            self.created = Some(created.map_err(|error| error.to_string())?);
            return Ok(Step::Wrote(0));
        };
        let row_count = row_count(&created.texture);
        if self.next_row < row_count {
            let row_bytes = self.texels.len() / row_count as usize;
            let rows = (room / row_bytes).max(1) as u32;
            let end = row_count.min(self.next_row + rows);
            let bytes = self.next_row as usize * row_bytes..end as usize * row_bytes;
            let written = bytes.len();
            let texels = self.texels.read(bytes);
            uploader.write_rows(&created.texture, &texels, self.next_row..end);
            self.next_row = end;
            return Ok(Step::Wrote(written));
        }
        // A shader that does not compile is reported by the bake, which tries it again.
        let is_panorama = asset.texture_type == TextureType::Equirect;
        if is_panorama && self.shaders.compile_next(device).unwrap_or(false) {
            return Ok(Step::Compiled);
        }
        Ok(Step::Done)
    }

    /// Records the mip draws and the bake, unless one of its `steps` failed.
    fn finish(
        mut self,
        device: &wgpu::Device,
        uploader: &TextureUploader,
        steps: Result<(), String>,
    ) -> UploadedTexture {
        let texture = self.job.texture;
        let created = steps.and_then(|()| {
            self.created
                .ok_or_else(|| "its texture was never created".to_owned())
        });
        let objects = created.and_then(|created| {
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("texture upload"),
            });
            uploader.draw_mips(device, &mut encoder, &created.texture);
            texture_objects(
                device,
                &texture,
                created,
                encoder,
                &mut self.shaders,
                self.job.staging,
                self.job.traces_rays,
            )
        });
        UploadedTexture {
            key: self.job.key,
            version: self.job.version,
            bytes: self.texels.len() as u64,
            name: texture.name,
            objects,
        }
    }
}

/// Builds the vertex and index buffers for `job`.
fn upload_mesh(device: &wgpu::Device, job: MeshJob) -> UploadedMesh {
    let mesh = &job.mesh;
    let object = RendererMesh::new(device, &mesh.name, mesh, job.traces_rays)
        .map_err(|error| error.to_string());
    UploadedMesh {
        key: job.key,
        version: job.version,
        name: mesh.name.clone(),
        bytes: mesh_bytes(mesh),
        object,
    }
}

/// The bytes a mesh's vertex and index buffers hold.
fn mesh_bytes(mesh: &Mesh) -> u64 {
    std::mem::size_of_val(mesh.vertices.as_slice()) as u64
        + std::mem::size_of_val(mesh.indices.as_slice()) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::gpu::windowless_device;

    #[derive(Debug)]
    struct PanickingSource;

    impl crate::assets::TexelSource for PanickingSource {
        fn decode(&self) -> Result<Vec<u8>, String> {
            panic!("bad image");
        }
    }

    fn panicking_texture() -> Texture {
        Texture::from_source(
            "broken",
            TextureType::Color,
            4,
            4,
            Arc::new(PanickingSource),
        )
        .unwrap()
    }

    fn texture_result(uploaded: Uploaded) -> UploadedTexture {
        match uploaded {
            Uploaded::Texture(texture) => *texture,
            Uploaded::Mesh(_) => panic!("a texture job came back as a mesh"),
        }
    }

    fn take_all(uploads: &mut Uploads, count: usize) -> Vec<UploadedTexture> {
        let started = pill_core::platform::Instant::now();
        let mut results = Vec::new();
        while results.len() < count {
            assert!(
                started.elapsed() < std::time::Duration::from_secs(10),
                "an upload never came back"
            );
            results.extend(uploads.take_uploaded().into_iter().map(texture_result));
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        results.sort_by_key(|uploaded| uploaded.key);
        results
    }

    #[test]
    fn decode_panics_texture_err_next_texture_uploads() {
        let Some((device, queue)) = windowless_device() else {
            return;
        };
        let mut uploads = Uploads::new(&device, &queue);
        assert!(uploads.try_send_texture(1, 1, &panicking_texture(), false));
        assert!(uploads.try_send_texture(
            2,
            1,
            &Texture::from_rgba("white", TextureType::Color, vec![255; 4], 1, 1).unwrap(),
            false,
        ));

        let results = take_all(&mut uploads, 2);

        let error = results[0]
            .objects
            .as_ref()
            .err()
            .expect("the panicking decode fails");
        assert!(error.contains("panicked: bad image"), "{error}");
        assert_eq!((results[0].key, results[0].version), (1, 1));
        assert!(results[1].objects.is_ok(), "the pool keeps running");
    }

    #[test]
    fn texture_64x64_commands_submitted_texture_built() {
        let Some((device, queue)) = windowless_device() else {
            return;
        };
        let mut uploads = Uploads::new(&device, &queue);
        let texture =
            Texture::from_rgba("large", TextureType::Color, vec![200; 64 * 64 * 4], 64, 64)
                .unwrap();
        assert!(uploads.try_send_texture(1, 1, &texture, false));

        let uploaded = take_all(&mut uploads, 1).remove(0);
        let objects = uploaded.objects.expect("the texture uploads");
        let submitted = try_run_gpu_work_capturing_errors(&device, || {
            queue.submit(std::iter::once(objects.commands));
        });

        assert!(submitted.is_ok(), "{submitted:?}");
        assert_eq!(uploaded.bytes, 64 * 64 * 4);
        assert_eq!(objects.texture.texture.mip_level_count(), 7);
    }

    #[test]
    fn frame_takes_at_most_its_byte_budget() {
        let Some((device, queue)) = windowless_device() else {
            return;
        };
        let mut uploads = Uploads::new(&device, &queue);
        let side = 2048;
        for key in 0..5 {
            let texels = vec![1; side * side * 4];
            let texture =
                Texture::from_rgba("big", TextureType::Color, texels, side as u32, side as u32)
                    .unwrap();
            assert!(uploads.try_send_texture(key, 1, &texture, false));
        }
        let started = pill_core::platform::Instant::now();
        while !uploads.jobs.is_empty() {
            assert!(
                started.elapsed() < std::time::Duration::from_secs(30),
                "uploads hung"
            );
            uploads.landed.extend(
                uploads
                    .jobs
                    .take_finished()
                    .into_iter()
                    .map(|result| result.unwrap()),
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        let first_frame = uploads.take_uploaded();
        let second_frame = uploads.take_uploaded();

        // 16 MiB each: four fit in 64 MiB, the fifth waits a frame.
        assert_eq!((first_frame.len(), second_frame.len()), (4, 1));
    }

    fn sliced_texture(key: u64, texture: Texture) -> TextureJob {
        TextureJob {
            key,
            version: 2,
            texture,
            staging: StagingPool::default().acquire(1).unwrap(),
            traces_rays: false,
        }
    }

    fn stored(job: TextureJob) -> SlicedUpload {
        let texels = job.texture.texels().unwrap().into();
        SlicedUpload::texture(job, texels)
    }

    #[test]
    fn sliced_sky_a_slice_or_a_shader_per_frame_then_light() {
        let Some((device, queue)) = windowless_device() else {
            return;
        };
        pill_rendering_shaders::declare_crate_roots();
        let mut uploads = Uploads::new(&device, &queue);
        // 16 MiB: two slices of rows.
        let texels = vec![0; 2048 * 1024 * 8];
        let sky = Texture::from_rgba("sky", TextureType::Equirect, texels, 2048, 1024).unwrap();
        let job = sliced_texture(1, sky);
        uploads.sliced.push_back(stored(job));

        let frames: Vec<usize> = (0..6).map(|_| uploads.take_uploaded().len()).collect();
        // Both slices, then the bake's three shaders, then the finish.
        assert_eq!(frames[..5], [0; 5]);
        assert_eq!(frames[5], 1);
    }

    #[test]
    fn sliced_sky_commands_submitted_has_its_light() {
        let Some((device, queue)) = windowless_device() else {
            return;
        };
        pill_rendering_shaders::declare_crate_roots();
        let mut uploads = Uploads::new(&device, &queue);
        let sky = Texture::from_rgba("sky", TextureType::Equirect, vec![0; 64 * 32 * 8], 64, 32);
        let job = sliced_texture(1, sky.unwrap());
        uploads.sliced.push_back(stored(job));
        let uploaded = take_all(&mut uploads, 1).remove(0);
        assert_eq!((uploaded.key, uploaded.version), (1, 2));
        let objects = uploaded.objects.expect("the sky uploads");
        assert!(objects.environment.is_some());
        let submitted = try_run_gpu_work_capturing_errors(&device, || {
            queue.submit([objects.commands]);
        });
        assert!(submitted.is_ok(), "{submitted:?}");
    }

    #[test]
    fn sliced_100_small_textures_one_frame() {
        let Some((device, queue)) = windowless_device() else {
            return;
        };
        let mut uploads = Uploads::new(&device, &queue);
        for key in 0..100 {
            let small = Texture::from_rgba("small", TextureType::Color, vec![1; 64], 4, 4).unwrap();
            let job = sliced_texture(key, small);
            uploads.sliced.push_back(stored(job));
        }
        assert_eq!(uploads.take_uploaded().len(), 100);
    }

    #[derive(Debug)]
    struct EmptySource;

    impl crate::assets::TexelSource for EmptySource {
        fn decode(&self) -> Result<Vec<u8>, String> {
            Ok(Vec::new())
        }
    }

    #[test]
    fn decode_of_zero_bytes_fails_once() {
        let Some((device, queue)) = windowless_device() else {
            return;
        };
        let mut uploads = Uploads::new(&device, &queue);
        let source = Arc::new(EmptySource);
        let texture = Texture::from_source("empty", TextureType::Color, 4, 4, source.clone());
        uploads.decode_off_thread(sliced_texture(1, texture.unwrap()), source);

        let uploaded = take_all(&mut uploads, 1).remove(0);
        let error = uploaded.objects.err().expect("no texels is no texture");
        assert!(error.contains("carries 0 bytes"), "{error}");
        assert!(uploads.take_uploaded().is_empty());
    }

    #[test]
    fn sliced_mesh_280_plus_24_bytes_by_100_four_writes() {
        let Some((device, queue)) = windowless_device() else {
            return;
        };
        let uploader = TextureUploader::new(&device, &queue);
        let vertices: Vec<crate::assets::MeshVertex> = (0..5)
            .map(|index| crate::assets::MeshVertex {
                position: [index as f32; 3],
                ..bytemuck::Zeroable::zeroed()
            })
            .collect();
        let mesh = Mesh::from_data("mesh", vertices, vec![0, 1, 2, 2, 3, 4]);
        let mut sliced = SlicedMesh {
            job: MeshJob {
                key: 1,
                version: 1,
                mesh: mesh.clone(),
                traces_rays: false,
            },
            created: None,
            written: 0,
        };
        let mut slices = 0;
        while sliced.step(&device, &uploader, 100).unwrap() != Step::Done {
            slices += 1;
        }
        // The buffers, 280 bytes of vertices in three slices, 24 bytes of indices in one.
        assert_eq!(slices, 5);
        let uploaded = sliced.finish(Ok(())).object.expect("the mesh uploads");
        assert_eq!(uploaded.index_count, 6);
    }
}
