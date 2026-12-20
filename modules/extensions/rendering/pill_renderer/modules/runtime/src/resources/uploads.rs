//! Builds texture and mesh objects as jobs on the engine's pool; the frame submits their copies.
//! # Responsibilities: one job per asset, staging lent from a fixed pool, a per-frame byte budget

// Standard library
use std::collections::VecDeque;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex};

// External crates
use pill_core::jobs::{self, JobSet};
use pill_core::telemetry::telemetry_target;

// Current crate
use crate::{
    assets::{Mesh, Texture, TextureType},
    error::{try_run_gpu_work_capturing_errors, RendererError},
    gpu::{
        staging_pool::{StagingLease, StagingPool},
        texture_uploader::TextureUploader,
    },
    resources::{
        environment_textures::EnvironmentTextures, texel_buffer::TexelBuffer, RendererMesh,
        RendererTexture,
    },
};

/// How many uploaded bytes one frame takes in and submits; the first upload always goes.
const SUBMIT_BYTES_PER_FRAME: u64 = 64 * 1024 * 1024;

/// One asset to create on the GPU, at the version it was read at.
enum UploadJob {
    Texture(TextureJob),
    Mesh(MeshJob),
}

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

/// What one [`UploadJob`] built.
pub(crate) enum Uploaded {
    Texture(UploadedTexture),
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
    pub(crate) environment: Option<EnvironmentTextures>,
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
}

impl Uploads {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        Self {
            device: device.clone(),
            uploader: Arc::new(TextureUploader::new(device)),
            gpu_work: Arc::new(Mutex::new(())),
            jobs: JobSet::default(),
            landed: VecDeque::new(),
            staging: StagingPool::default(),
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

    fn spawn(&mut self, job: UploadJob) {
        let (device, uploader) = (self.device.clone(), Arc::clone(&self.uploader));
        let gpu_work = Arc::clone(&self.gpu_work);
        self.jobs.spawn("renderer upload", move || {
            run_caught(&device, &uploader, &gpu_work, job)
        });
    }

    /// The finished jobs, up to the frame's byte budget; the rest wait for the next frame.
    pub(crate) fn take_uploaded(&mut self) -> Vec<Uploaded> {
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

/// Whether `texture` stores no texels and has a source to decode them from.
fn needs_decode(texture: &Texture) -> bool {
    texture.rgba.is_empty() && texture.source.is_some()
}

/// Fills in `texture`'s texels from its source when it stores none.
fn decode_texels(texture: &mut Texture) -> Result<(), String> {
    if !needs_decode(texture) {
        return Ok(());
    }
    if let Some(source) = &texture.source {
        let texels = source
            .decode()
            .map_err(|error| format!("its texels did not decode: {error}"))?;
        texture.rgba = Arc::new(texels);
    }
    Ok(())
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
            Uploaded::Texture(upload_texture(device, uploader, gpu_work, job))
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
            Uploaded::Texture(UploadedTexture {
                key: self.key,
                version: self.version,
                name: self.name,
                bytes: 0,
                objects: Err(error),
            })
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
/// an equirect image also gets its light's textures, and the texel buffer traced rays read.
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
        let is_panorama = texture.texture_type == TextureType::Equirect;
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
        let panorama = &texture_object.texture;
        let environment = is_panorama
            .then(|| EnvironmentTextures::new(device, &mut encoder, &texture.name, panorama));
        // The sky shows without its light.
        let environment = environment.and_then(|light| {
            light
                .inspect_err(|error| {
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
            .then(|| TexelBuffer::new(device, &texture.name, &texture))
            .flatten();
        Ok(TextureObjects {
            texture: texture_object,
            texel_buffer,
            environment,
            commands,
            staging,
        })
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
            Uploaded::Texture(texture) => texture,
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
        let Some((device, _queue)) = windowless_device() else {
            return;
        };
        let mut uploads = Uploads::new(&device);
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
        let mut uploads = Uploads::new(&device);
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
        let Some((device, _queue)) = windowless_device() else {
            return;
        };
        let mut uploads = Uploads::new(&device);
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
}
