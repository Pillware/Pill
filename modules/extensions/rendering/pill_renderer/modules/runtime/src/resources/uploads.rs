//! Builds texture and mesh objects as jobs on the engine's pool; the frame submits their copies.
//! # Responsibilities: one job per asset, a cap on uploads in flight, a per-frame byte budget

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
    error::try_run_gpu_work_capturing_errors,
    gpu::texture_uploader::TextureUploader,
    resources::{texel_buffer::TexelBuffer, RendererMesh, RendererTexture},
};

/// How many texture uploads may be queued, running or waiting to be taken, per pool thread;
/// bounds the decoded texels and staging buffers alive at once.
const IN_FLIGHT_PER_THREAD: usize = 2;

/// The fewest texture uploads in flight, so a target that runs jobs inline still queues a few.
const MIN_IN_FLIGHT: usize = 8;

/// How many uploaded bytes one frame takes in and submits; the first upload always goes.
const SUBMIT_BYTES_PER_FRAME: u64 = 64 * 1024 * 1024;

/// One asset to create on the GPU, at the version it was read at.
pub(crate) enum UploadJob {
    Texture(TextureJob),
    Mesh(MeshJob),
}

/// A texture asset to upload. Its texels are shared, not copied.
pub(crate) struct TextureJob {
    pub(crate) key: u64,
    pub(crate) version: u64,
    pub(crate) texture: Texture,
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

/// A texture object, the texel buffer an equirect image also gets, and the copy that fills it.
pub(crate) struct TextureObjects {
    pub(crate) texture: RendererTexture,
    pub(crate) texel_buffer: Option<TexelBuffer>,
    /// Has to be submitted before any submit that samples `texture`.
    pub(crate) commands: wgpu::CommandBuffer,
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
    textures_in_flight: usize,
    texture_limit: usize,
}

impl Uploads {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        Self {
            device: device.clone(),
            uploader: Arc::new(TextureUploader::new(device)),
            gpu_work: Arc::new(Mutex::new(())),
            jobs: JobSet::default(),
            landed: VecDeque::new(),
            textures_in_flight: 0,
            texture_limit: (IN_FLIGHT_PER_THREAD * jobs::thread_count()).max(MIN_IN_FLIGHT),
        }
    }

    /// Whether another texture job may be sent now. Mesh jobs carry no decoded texels; no cap.
    pub(crate) fn has_texture_room(&self) -> bool {
        self.textures_in_flight < self.texture_limit
    }

    /// Starts `job` on the engine's pool.
    pub(crate) fn send(&mut self, job: UploadJob) {
        if matches!(job, UploadJob::Texture(_)) {
            self.textures_in_flight += 1;
        }
        let (device, uploader) = (self.device.clone(), Arc::clone(&self.uploader));
        let gpu_work = Arc::clone(&self.gpu_work);
        self.jobs.spawn("renderer upload", move || {
            run_caught(&device, &uploader, &gpu_work, job)
        });
    }

    /// The finished jobs, up to the frame's byte budget; the rest wait for the next frame.
    pub(crate) fn take_uploaded(&mut self) -> Vec<Uploaded> {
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
            if matches!(uploaded, Uploaded::Texture(_)) {
                self.textures_in_flight = self.textures_in_flight.saturating_sub(1);
            }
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
/// an equirect image also gets the texel buffer the sky pass and traced reflections read.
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
    } = job;
    let objects = decode_texels(&mut texture).and_then(|()| {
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
        )
        .map_err(|error| error.to_string())?;
        // A refused copy or mip draw shows when the encoder is finished, and fails this texture.
        let commands = try_run_gpu_work_capturing_errors(device, || encoder.finish())
            .map_err(|detail| format!("its copy to the GPU was refused: {detail}"))?;
        let texel_buffer = (texture.texture_type == TextureType::Equirect)
            .then(|| TexelBuffer::new(device, &texture.name, &texture))
            .flatten();
        Ok(TextureObjects {
            texture: texture_object,
            texel_buffer,
            commands,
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

    /// A device with no surface, or `None` when the platform offers no
    /// adapter.
    fn windowless_device() -> Option<(wgpu::Device, wgpu::Queue)> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::PRIMARY,
            flags: wgpu::InstanceFlags::from_build_config(),
            backend_options: wgpu::BackendOptions::default(),
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        pill_core::platform::futures::block_on(async {
            let adapter = instance
                .request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference: wgpu::PowerPreference::default(),
                    compatible_surface: None,
                    force_fallback_adapter: false,
                    apply_limit_buckets: false,
                })
                .await
                .ok()?;
            adapter
                .request_device(&wgpu::DeviceDescriptor {
                    label: Some("uploads test device"),
                    required_features: wgpu::Features::empty(),
                    required_limits: wgpu::Limits::default(),
                    memory_hints: wgpu::MemoryHints::default(),
                    trace: wgpu::Trace::default(),
                    experimental_features: wgpu::ExperimentalFeatures::disabled(),
                    default_queue: wgpu::QueueDescriptor::default(),
                })
                .await
                .ok()
        })
    }

    #[derive(Debug)]
    struct PanickingSource;

    impl crate::assets::TexelSource for PanickingSource {
        fn decode(&self) -> Result<Vec<u8>, String> {
            panic!("bad image");
        }
    }

    fn texture_job(key: u64, texture: Texture) -> UploadJob {
        UploadJob::Texture(TextureJob {
            key,
            version: 1,
            texture,
        })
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
        let started = std::time::Instant::now();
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
        uploads.send(texture_job(1, panicking_texture()));
        uploads.send(texture_job(
            2,
            Texture::from_rgba("white", TextureType::Color, vec![255; 4], 1, 1).unwrap(),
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
        uploads.send(texture_job(1, texture));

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
            uploads.send(texture_job(key, texture));
        }
        let started = std::time::Instant::now();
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
