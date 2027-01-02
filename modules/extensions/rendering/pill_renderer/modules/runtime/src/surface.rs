//! The window surface, and the swapchain it presents through.
//!
//! # Responsibilities
//!
//! - Build the GPU bootstrap in the one order that works: instance, surface,
//!   adapter, device, queue, configuration ([`Surface::create`]).
//! - Keep the surface configured at startup, on a resize, and on the recovery
//!   path a lost or outdated swapchain needs. Its present mode is vsync until
//!   the frontend asks for another one ([`Surface::set_present_preference`]).
//! - Hand out frames ([`Surface::acquire`]), and own the colour format every
//!   pipeline that renders to it declares.
//!
//! # Design
//!
//! [`Surface::create`] builds the surface, the device and the queue together,
//! because the adapter and the device are chosen for the surface they have to
//! present to. The type owns the swapchain, its configuration, and the format
//! chosen from the surface's capabilities. It takes the device as an argument
//! wherever it needs one, so a type named for the surface does not quietly
//! become the device's owner.
//!
//! Nothing here names a windowing crate. The surface is built from a
//! [`RawWindowData`], which carries the window's platform handles as plain
//! data, and the sizes that reach it are plain pixels. That is what lets any
//! winit frontend (the standalone host, the editor) attach this renderer.

// External crates
use pill_core::telemetry::telemetry_target;
use pill_core::{info, warn};
use pill_renderer_api::RawWindowData;

// Current crate
use crate::error::{
    capture_gpu_work_errors, capture_gpu_work_errors_now, CapturedGpuErrors, RendererError, Result,
};

// =============================================================================
// Surface
// =============================================================================

/// A window's swapchain, its configuration, and the colour format its
/// pipelines draw in.
///
/// [`Surface::create`] or [`Surface::create_additional_surface`] builds it, and it is
/// reconfigured in place for the rest of its life. It does not hold the device
/// it was configured on: the same device creates every other GPU object in the
/// renderer, so holding it here would make this type look like the device's
/// owner as well as the surface's.
pub struct Surface {
    backing: Backing,
    surface_configuration: wgpu::SurfaceConfiguration,
    /// The render format: what the pipelines render to and what each frame is
    /// drawn through. It is the configured format's sRGB variant, or the
    /// configured format itself when it has none; see [`Surface::create`].
    render_format: wgpu::TextureFormat,
    /// The graphics API the device runs on, which the GPU profiler uses to
    /// label its timeline.
    gpu_backend: wgpu::Backend,
}

/// What [`Surface::create_from`] returns. The instance and adapter are kept for
/// [`Surface::create_additional_surface`].
pub type CreatedSurface = (
    Surface,
    wgpu::Device,
    wgpu::Queue,
    wgpu::Instance,
    wgpu::Adapter,
    crate::providers::ProviderHost,
);

/// The instance and a window's surface, made on the window's thread. Without a
/// window the renderer draws into a texture.
pub(crate) struct SurfaceSeed {
    instance: wgpu::Instance,
    surface: Option<wgpu::Surface<'static>>,
}

/// Where a surface's frames go. The texture exists once the surface is configured.
enum Backing {
    Window(wgpu::Surface<'static>),
    Texture(Option<wgpu::Texture>),
}

/// One frame's image. A frame drawn into a texture has no swapchain image to present.
pub struct FrameImage {
    pub texture: wgpu::Texture,
    swapchain_image: Option<wgpu::SurfaceTexture>,
}

/// What asking a [`Backing`] for its next image came back with.
enum NextImage {
    Ready(FrameImage),
    Occluded,
    LostOrOutdated,
    Refused(String),
}

impl FrameImage {
    /// Hands the image to the window, when there is one.
    pub fn present(self, queue: &wgpu::Queue) {
        if let Some(swapchain_image) = self.swapchain_image {
            queue.present(swapchain_image);
        }
    }
}

impl Backing {
    fn capabilities(&self, adapter: &wgpu::Adapter) -> wgpu::SurfaceCapabilities {
        match self {
            Self::Window(surface) => surface.get_capabilities(adapter),
            Self::Texture(_) => wgpu::SurfaceCapabilities {
                formats: vec![wgpu::TextureFormat::Rgba8UnormSrgb],
                present_modes: vec![wgpu::PresentMode::Fifo],
                alpha_modes: vec![wgpu::CompositeAlphaMode::Opaque],
                usages: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                ..wgpu::SurfaceCapabilities::default()
            },
        }
    }

    fn next_image(&self) -> NextImage {
        let surface = match self {
            Self::Window(surface) => surface,
            Self::Texture(None) => return NextImage::LostOrOutdated,
            Self::Texture(Some(texture)) => {
                return NextImage::Ready(FrameImage {
                    texture: texture.clone(),
                    swapchain_image: None,
                })
            }
        };
        match surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(image)
            | wgpu::CurrentSurfaceTexture::Suboptimal(image) => NextImage::Ready(FrameImage {
                texture: image.texture.clone(),
                swapchain_image: Some(image),
            }),
            wgpu::CurrentSurfaceTexture::Occluded => NextImage::Occluded,
            wgpu::CurrentSurfaceTexture::Lost | wgpu::CurrentSurfaceTexture::Outdated => {
                NextImage::LostOrOutdated
            }
            status => NextImage::Refused(format!("{status:?}")),
        }
    }
}

impl Surface {
    /// The instance and the window's surface, made on the window's thread. `window` must name a
    /// live window that outlives the returned surface: nothing here keeps it alive.
    pub(crate) unsafe fn seed(window: RawWindowData) -> Result<SurfaceSeed> {
        let instance = wgpu::Instance::new(instance_descriptor());
        let (raw_window_handle, raw_display_handle) = window.to_raw()?;
        // SAFETY: the handles name a live window that outlives the surface,
        // which is this function's own contract with its caller.
        let surface = unsafe {
            instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                raw_display_handle: Some(raw_display_handle),
                raw_window_handle,
            })
        }
        .map_err(|error| RendererError::SurfaceCreation {
            detail: error.to_string(),
        })?;
        Ok(SurfaceSeed {
            instance,
            surface: Some(surface),
        })
    }

    /// A seed for a renderer with no window.
    #[cfg(test)]
    pub(crate) fn seed_without_window() -> SurfaceSeed {
        SurfaceSeed {
            instance: wgpu::Instance::new(instance_descriptor()),
            surface: None,
        }
    }

    /// Another surface with no window, drawing in `render_format`.
    #[cfg(test)]
    pub(crate) fn additional_without_window(
        device: &wgpu::Device,
        adapter: &wgpu::Adapter,
        (width, height): (u32, u32),
        render_format: wgpu::TextureFormat,
    ) -> Result<Self> {
        let mut surface = Self {
            backing: Backing::Texture(None),
            surface_configuration: wgpu::SurfaceConfiguration {
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                format: render_format,
                color_space: wgpu::SurfaceColorSpace::Auto,
                width,
                height,
                desired_maximum_frame_latency: crate::renderer::FRAMES_IN_FLIGHT as u32,
                present_mode: wgpu::PresentMode::Fifo,
                alpha_mode: wgpu::CompositeAlphaMode::Opaque,
                view_formats: vec![render_format],
            },
            render_format,
            gpu_backend: adapter.get_info().backend,
        };
        surface.reconfigure(device)?;
        Ok(surface)
    }

    /// The texture a surface without a window draws into.
    #[cfg(test)]
    pub(crate) fn drawn_texture(&self) -> Option<&wgpu::Texture> {
        match &self.backing {
            Backing::Texture(texture) => texture.as_ref(),
            Backing::Window(_) => None,
        }
    }

    /// The adapter, device and surface configuration, built from `seed` on any thread. The
    /// window's thread applies the configuration later in [`Self::apply_first_configuration`].
    pub(crate) async fn create_from(
        seed: SurfaceSeed,
        width: u32,
        height: u32,
    ) -> Result<CreatedSurface> {
        let SurfaceSeed { instance, surface } = seed;
        // Step 1: Clamp the requested size. A zero-sized window still needs a configurable
        // surface; the first resize replaces the clamped size.
        let clamped_width = width.max(1);
        let clamped_height = height.max(1);
        // Step 2: Pick the adapter and the device, asking only for the
        // features the renderer uses.
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::default(),
                compatible_surface: surface.as_ref(),
                force_fallback_adapter: false,
                apply_limit_buckets: false,
            })
            .await
            .map_err(|error| RendererError::Backend {
                detail: format!("no compatible GPU adapter: {error}"),
            })?;
        let adapter_info = adapter.get_info();
        let gpu_backend = adapter_info.backend;
        info!(target: telemetry_target::RENDERING, adapter = adapter_info.name.as_str(), backend = ?adapter_info.backend, "using GPU");
        // The providers are stated before the device exists, because the device has
        // to be opened with the features they need. Their declarations are what
        // the request below is built from.
        let provider_host =
            crate::providers::ProviderHost::new(vec![crate::providers::ray_tracing::probe(
                gpu_backend,
                adapter.features(),
            )]);
        let mut wanted_features = wgpu::Features::DEPTH_CLIP_CONTROL
            | provider_host.device_requirements().device_features;
        // Added only when GPU profiling was asked for: the query features
        // change nothing until a query is recorded, and the renderer asks the
        // device only for what it uses. Occlusion queries need no feature,
        // because wgpu has them built in.
        if crate::profiler::gpu_profiling_requested() {
            wanted_features |= crate::profiler::GPU_PROFILING_FEATURES;
        }
        // Step 3: Decide whether this run traces rays. The answer is logged
        // either way, so a run that expected the path and did not get it can
        // read the reason in the log.
        let ray_tracing_decision = provider_host
            .startup_decision(crate::providers::ray_tracing::PROVIDER_NAME)
            .cloned()
            .ok_or_else(|| RendererError::Backend {
                detail: "the provider host does not carry the ray tracing provider".to_owned(),
            })?;
        match ray_tracing_decision.reason() {
            None => info!(
                target: telemetry_target::RENDERING,
                state = "on",
                backend = ?gpu_backend,
                "ray tracing"
            ),
            Some(reason) => info!(
                target: telemetry_target::RENDERING,
                state = "off",
                reason,
                backend = ?gpu_backend,
                "ray tracing"
            ),
        }
        // One generic line per provider, beside the line above: the report a run
        // reads when it expected a provider and did not get it.
        provider_host.log_provider_decisions();
        let mut required_limits = wgpu::Limits::default().using_resolution(adapter.limits());
        // The temporal accumulation dispatch binds eleven storage buffers in its indirect stage; ask
        // for 16, capped at the adapter's limit, which a browser's WebGPU keeps lower (10 in Chrome).
        required_limits.max_storage_buffers_per_shader_stage = adapter
            .limits()
            .max_storage_buffers_per_shader_stage
            .min(16);
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("pill renderer device"),
                required_features: wanted_features & adapter.features(),
                required_limits,
                memory_hints: wgpu::MemoryHints::default(),
                trace: wgpu::Trace::default(),
                // The ray tracing features are experimental in wgpu 31, so the
                // device cannot ask for them without the token that says the
                // caller accepted an in-progress API. The path is opt-in and
                // its own code is behind the `ray_tracing` feature, so the
                // token is only taken when a provider asked for an experimental
                // feature and can run.
                experimental_features: if provider_host
                    .device_requirements()
                    .has_experimental_feature
                {
                    // SAFETY: the opt-in token for wgpu's experimental features.
                    // The ray tracing path asked for it: the build carries the
                    // feature and the adapter reports the extensions.
                    unsafe { wgpu::ExperimentalFeatures::enabled() }
                } else {
                    wgpu::ExperimentalFeatures::disabled()
                },
                default_queue: wgpu::QueueDescriptor::default(),
            })
            .await
            .map_err(|error| RendererError::Backend {
                detail: format!("no GPU device from the adapter: {error}"),
            })?;
        crate::error::report_uncaptured_errors(&device);
        crate::error::latch_device_loss(&device);
        // Step 4: Choose the format and the alpha mode, then configure the
        // surface.
        let backing = surface.map_or(Backing::Texture(None), Backing::Window);
        let surface_capabilities = backing.capabilities(&adapter);
        let color_format = pick_color_format(&surface_capabilities.formats).ok_or_else(|| {
            RendererError::Backend {
                detail: "the surface offers no texture format to render into".to_owned(),
            }
        })?;
        // Pipelines draw through an sRGB view, so the hardware encodes the
        // linear colours they write. A surface with no sRGB format of its own
        // (a WebGPU canvas has none) is configured in its plain format, and
        // its sRGB variant is allowed as a view format. Drawing straight into
        // the plain format would put linear values on screen, which looks far
        // too dark.
        let render_format = color_format.add_srgb_suffix();
        let alpha_mode = pick_alpha_mode(&surface_capabilities.alpha_modes).ok_or_else(|| {
            RendererError::Backend {
                detail: "the surface offers no alpha mode to present with".to_owned(),
            }
        })?;
        // `Fifo` is the one present mode a surface is required to support, so
        // the surface starts with it. A frontend that wants another mode asks
        // for it after the attach ([`Self::set_present_preference`]), which
        // falls back to `Fifo` when the driver refuses the mode.
        let present_mode = wgpu::PresentMode::Fifo;
        let mut usage = wgpu::TextureUsages::RENDER_ATTACHMENT;
        if matches!(backing, Backing::Texture(_)) {
            usage |= wgpu::TextureUsages::COPY_SRC;
        }
        if crate::gpu::screenshot::requested_path().is_some() {
            if crate::gpu::screenshot::is_supported(color_format) {
                usage |= wgpu::TextureUsages::COPY_SRC & surface_capabilities.usages;
            }
            if !usage.contains(wgpu::TextureUsages::COPY_SRC) {
                warn!(target: telemetry_target::RENDERING, "no screenshot: this window's images cannot be copied");
            }
        }
        let surface_configuration = wgpu::SurfaceConfiguration {
            usage,
            format: color_format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width: clamped_width,
            height: clamped_height,
            desired_maximum_frame_latency: crate::renderer::FRAMES_IN_FLIGHT as u32,
            present_mode,
            alpha_mode,
            view_formats: vec![render_format],
        };
        Ok((
            Self {
                backing,
                surface_configuration,
                render_format,
                gpu_backend,
            },
            device,
            queue,
            instance,
            adapter,
            provider_host,
        ))
    }

    /// Configures the surface the first time, falling back through the alpha modes the driver
    /// refuses. Runs on the window's thread.
    pub(crate) async fn apply_first_configuration(&mut self, device: &wgpu::Device) -> Result<()> {
        configure_first(&mut self.backing, device, &mut self.surface_configuration).await?;
        info!(target: telemetry_target::RENDERING, present_mode = ?self.surface_configuration.present_mode, "present mode chosen");
        Ok(())
    }

    /// Builds a surface for another window on the device the first surface
    /// created, drawing in that surface's format.
    ///
    /// The format has to match. Every pass pipeline declares the first
    /// surface's format, and a pipeline cannot draw into another one. A window
    /// whose surface cannot offer that format is refused. The present mode
    /// follows `present`: the preferred mode where the surface lists it, and
    /// `Fifo` otherwise or when the driver refuses it.
    ///
    /// # Errors
    ///
    /// Returns [`RendererError::SurfaceCreation`] when the window's surface
    /// cannot be created or the adapter cannot present to it,
    /// [`RendererError::UnsupportedSurface`] when it cannot draw in
    /// `render_format`, [`RendererError::Backend`] when it offers no alpha
    /// mode, and the configuration errors of [`configure`].
    ///
    /// # Safety
    ///
    /// `window` must name a live window that outlives the returned surface.
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn create_additional_surface(
        instance: &wgpu::Instance,
        adapter: &wgpu::Adapter,
        device: &wgpu::Device,
        window: RawWindowData,
        width: u32,
        height: u32,
        render_format: wgpu::TextureFormat,
        present_preference: pill_renderer_api::PresentPreference,
    ) -> Result<Self> {
        // Step 1: Create the window's surface and check that the adapter can
        // present to it.
        let (raw_window_handle, raw_display_handle) = window.to_raw()?;
        // SAFETY: the handles name a live window that outlives the surface,
        // which is this function's own contract with its caller.
        let surface = unsafe {
            instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                raw_display_handle: Some(raw_display_handle),
                raw_window_handle,
            })
        }
        .map_err(|error| RendererError::SurfaceCreation {
            detail: error.to_string(),
        })?;
        if !adapter.is_surface_supported(&surface) {
            return Err(RendererError::SurfaceCreation {
                detail: "the renderer's GPU cannot present to this window".to_string(),
            });
        }
        // Step 2: Find the configured format whose sRGB view is the render
        // format, and pick an alpha mode.
        let surface_capabilities = surface.get_capabilities(adapter);
        // The same format, or its plain variant, whose sRGB view is the one the
        // pipelines declare.
        let color_format = surface_capabilities
            .formats
            .iter()
            .copied()
            .find(|format| format.add_srgb_suffix() == render_format)
            .ok_or_else(|| RendererError::UnsupportedSurface {
                detail: format!(
                    "the window offers no format drawable as {render_format:?} ({:?})",
                    surface_capabilities.formats
                ),
            })?;
        let alpha_mode = pick_alpha_mode(&surface_capabilities.alpha_modes).ok_or_else(|| {
            RendererError::Backend {
                detail: "the surface offers no alpha mode to present with".to_owned(),
            }
        })?;
        let present_mode =
            preferred_present_mode(present_preference, &surface_capabilities.present_modes);
        let mut backing = Backing::Window(surface);
        let mut surface_configuration = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: color_format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width: width.max(1),
            height: height.max(1),
            desired_maximum_frame_latency: crate::renderer::FRAMES_IN_FLIGHT as u32,
            present_mode,
            alpha_mode,
            view_formats: vec![render_format],
        };
        // Step 3: Configure the surface. A preferred mode the driver refuses
        // falls back to vsync rather than failing the surface.
        if let Err(error) = configure(&mut backing, device, &mut surface_configuration) {
            if surface_configuration.present_mode == wgpu::PresentMode::Fifo {
                return Err(error);
            }
            warn!(
                target: telemetry_target::RENDERING,
                "present mode {:?} was refused for an additional surface ({error}); falling back to Fifo",
                surface_configuration.present_mode
            );
            surface_configuration.present_mode = wgpu::PresentMode::Fifo;
            configure(&mut backing, device, &mut surface_configuration)?;
        }
        Ok(Self {
            backing,
            surface_configuration,
            render_format,
            gpu_backend: adapter.get_info().backend,
        })
    }

    /// The graphics API the device behind this surface runs on.
    pub fn gpu_backend(&self) -> wgpu::Backend {
        self.gpu_backend
    }

    /// The colour format every pipeline rendering to this surface declares,
    /// and the format of the view each frame is drawn through: the configured
    /// format's sRGB variant, or the configured format itself where the
    /// surface has no sRGB variant.
    pub fn render_format(&self) -> wgpu::TextureFormat {
        self.render_format
    }

    /// The configured size, in physical pixels.
    pub fn size(&self) -> (u32, u32) {
        (
            self.surface_configuration.width,
            self.surface_configuration.height,
        )
    }

    /// Whether the swapchain image's alpha reaches the compositor.
    ///
    /// A transparent pixel either lets whatever else paints this window show
    /// through, or becomes opaque black. Only a compositing mode carries alpha
    /// out of the image. [`configure`] keeps the mode the surface accepted, so
    /// a fallback to `Opaque` is visible here instead of being assumed away.
    pub fn composites(&self) -> bool {
        matches!(
            self.surface_configuration.alpha_mode,
            wgpu::CompositeAlphaMode::PreMultiplied | wgpu::CompositeAlphaMode::PostMultiplied
        )
    }

    /// Reconfigures the surface for a new size.
    ///
    /// The new size goes through [`configure`], with its `Opaque` fallback, and
    /// is stored only once the surface accepted it. A refused size therefore
    /// leaves the previous configuration in place instead of storing one that
    /// nothing accepted.
    ///
    /// # Errors
    ///
    /// Returns [`RendererError::Backend`] when every candidate configuration
    /// was refused, with each refusal collected.
    pub fn resize(&mut self, device: &wgpu::Device, width: u32, height: u32) -> Result<()> {
        let mut candidate_configuration = self.surface_configuration.clone();
        candidate_configuration.width = width;
        candidate_configuration.height = height;
        configure(&mut self.backing, device, &mut candidate_configuration)?;
        self.surface_configuration = candidate_configuration;
        Ok(())
    }

    /// Acquires the next frame, recovering a lost or outdated swapchain once.
    ///
    /// Returns `None` when the window is occluded, so there is nothing to draw.
    ///
    /// # Errors
    ///
    /// Returns [`RendererError::Backend`] when the swapchain is still lost or
    /// outdated after one reconfiguration, and again with wgpu's status for any
    /// other acquisition failure.
    pub fn acquire(&mut self, device: &wgpu::Device) -> Result<Option<FrameImage>> {
        let mut next_image = self.backing.next_image();
        // Retried once: waiting for a later resize would leave the window blank until then.
        if matches!(next_image, NextImage::LostOrOutdated) {
            self.reconfigure(device)?;
            next_image = self.backing.next_image();
        }
        match next_image {
            NextImage::Ready(image) => Ok(Some(image)),
            NextImage::Occluded => Ok(None),
            NextImage::LostOrOutdated => Err(RendererError::Backend {
                detail: "the swapchain stayed lost or outdated after reconfiguring".to_owned(),
            }),
            NextImage::Refused(status) => Err(RendererError::Backend {
                detail: format!("no surface texture: {status}"),
            }),
        }
    }

    /// Presents the way `present_preference` names from the next frame on.
    ///
    /// The mode is used when `adapter` lists it for this surface and the driver
    /// creates it. A mode listed by `Surface::get_capabilities` is not
    /// necessarily one the driver can create: the NVIDIA Vulkan driver on
    /// Windows advertises `Mailbox` and then fails the flip-model swapchain
    /// with "Not enough memory left". A refused mode is logged and the surface
    /// keeps the configuration it had, so the request never fails the renderer.
    pub fn set_present_preference(
        &mut self,
        adapter: &wgpu::Adapter,
        device: &wgpu::Device,
        present_preference: pill_renderer_api::PresentPreference,
    ) {
        // Step 1: Choose the mode the surface lists, or vsync.
        let available_present_modes = self.backing.capabilities(adapter).present_modes;
        let present_mode = preferred_present_mode(present_preference, &available_present_modes);
        if present_mode == self.surface_configuration.present_mode {
            return;
        }
        if present_mode == wgpu::PresentMode::Fifo
            && present_preference != pill_renderer_api::PresentPreference::Vsync
        {
            warn!(
                target: telemetry_target::RENDERING,
                requested = ?present_preference,
                available = %available_present_modes
                    .iter()
                    .map(|mode| format!("{mode:?}"))
                    .collect::<Vec<_>>()
                    .join(", "),
                "the window does not offer the present mode engine.present_mode asks for; presenting with Fifo"
            );
        }
        // Step 2: Configure the surface with it, and keep the previous
        // configuration when the driver refuses the mode.
        let mut candidate_configuration = self.surface_configuration.clone();
        candidate_configuration.present_mode = present_mode;
        match configure(&mut self.backing, device, &mut candidate_configuration) {
            Ok(()) => {
                self.surface_configuration = candidate_configuration;
                info!(target: telemetry_target::RENDERING, present_mode = ?present_mode, "present mode chosen");
            }
            Err(error) => {
                warn!(
                    target: telemetry_target::RENDERING,
                    "present mode {present_mode:?} was refused ({error}); keeping {:?}",
                    self.surface_configuration.present_mode
                );
                if let Err(error) = self.reconfigure(device) {
                    warn!(
                        target: telemetry_target::RENDERING,
                        "the surface could not be configured again after a refused present mode: {error}"
                    );
                }
            }
        }
    }

    /// Reconfigures the surface from its current settings.
    ///
    /// The recovery path for a lost or outdated swapchain: the configuration is
    /// still what the window wants, and only the platform-side swapchain needs
    /// creating again.
    ///
    /// # Errors
    ///
    /// Returns [`RendererError::Backend`] when every candidate alpha mode was
    /// refused, as [`configure`] reports it.
    fn reconfigure(&mut self, device: &wgpu::Device) -> Result<()> {
        configure(&mut self.backing, device, &mut self.surface_configuration)
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Leaves OpenGL out unless `WGPU_BACKEND` asks for it: on Windows its hidden window calls
/// into this DLL after a reload unloaded it, which kills the process.
fn instance_descriptor() -> wgpu::InstanceDescriptor {
    // Off by default, because the layer ships with the Vulkan SDK and warns without it.
    let flags = wgpu::InstanceFlags::from_build_config()
        .difference(wgpu::InstanceFlags::VALIDATION)
        .with_env();
    wgpu::InstanceDescriptor {
        backends: wgpu::Backends::from_env().unwrap_or(wgpu::Backends::PRIMARY),
        flags,
        backend_options: wgpu::BackendOptions::default(),
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    }
}

/// The present mode to give a surface that asks for `present_preference`: that
/// mode when the surface lists it, and vsync otherwise.
fn preferred_present_mode(
    present_preference: pill_renderer_api::PresentPreference,
    available_present_modes: &[wgpu::PresentMode],
) -> wgpu::PresentMode {
    let wanted_present_mode = match present_preference {
        pill_renderer_api::PresentPreference::Vsync => wgpu::PresentMode::Fifo,
        pill_renderer_api::PresentPreference::LowLatency => wgpu::PresentMode::Mailbox,
        pill_renderer_api::PresentPreference::Immediate => wgpu::PresentMode::Immediate,
    };
    if available_present_modes.contains(&wanted_present_mode) {
        wanted_present_mode
    } else {
        wgpu::PresentMode::Fifo
    }
}

/// The configured colour format to ask a surface for.
///
/// An sRGB format comes first, Rgba ahead of Bgra because it needs no channel
/// swizzle, then plain Bgra, which can still be viewed as sRGB. Any other
/// format is taken only when the surface offers none of those, because a poor
/// format beats refusing to start.
fn pick_color_format(
    available_color_formats: &[wgpu::TextureFormat],
) -> Option<wgpu::TextureFormat> {
    [
        wgpu::TextureFormat::Rgba8UnormSrgb,
        wgpu::TextureFormat::Bgra8UnormSrgb,
        wgpu::TextureFormat::Bgra8Unorm,
    ]
    .into_iter()
    .find(|format| available_color_formats.contains(format))
    .or_else(|| available_color_formats.first().copied())
}

/// The alpha mode to ask a new surface for.
///
/// A compositing mode comes first: the editor paints its panels over the same
/// window the scene viewport lives in, which needs the swapchain image to carry
/// alpha. A window created transparent provides that. The renderer's own
/// shaders write opaque pixels, so a window with nothing behind it stays opaque
/// either way, and [`configure`] and [`configure_first`] fall back to `Opaque`
/// when the compositor refuses.
fn pick_alpha_mode(
    available_alpha_modes: &[wgpu::CompositeAlphaMode],
) -> Option<wgpu::CompositeAlphaMode> {
    [
        wgpu::CompositeAlphaMode::PreMultiplied,
        wgpu::CompositeAlphaMode::PostMultiplied,
    ]
    .into_iter()
    .find(|mode| available_alpha_modes.contains(mode))
    .or_else(|| available_alpha_modes.first().copied())
}

/// The alpha modes to try, in order: the requested one, then `Opaque`.
///
/// A compositing alpha mode needs a compositing window, and a capability list
/// does not promise one. `Opaque` is the mode every surface must support, so
/// it is the fallback. When `Opaque` was requested, there is no second
/// candidate.
fn alpha_mode_candidates(
    requested_alpha_mode: wgpu::CompositeAlphaMode,
) -> Vec<wgpu::CompositeAlphaMode> {
    let mut alpha_modes = vec![requested_alpha_mode];
    if requested_alpha_mode != wgpu::CompositeAlphaMode::Opaque {
        alpha_modes.push(wgpu::CompositeAlphaMode::Opaque);
    }
    alpha_modes
}

/// Configures the surface for the first time, dropping the compositing alpha
/// mode when the driver refuses it.
///
/// wgpu's `Surface::configure` returns nothing: a refused configuration only
/// reaches the device's error handler, which logs it, so the call looks like it
/// worked. A refusal is realistic because a compositing alpha mode needs a
/// compositing window, and a capability list does not promise one. Each
/// candidate is therefore applied inside its own error scopes, with `Opaque`
/// (the mode every surface must support) as the fallback. The scopes are
/// awaited, because the renderer is built asynchronously and every target can
/// wait for them.
///
/// # Errors
///
/// Returns [`RendererError::Backend`] when the driver refused the
/// configuration in every candidate alpha mode, with each refusal in the text.
async fn configure_first(
    backing: &mut Backing,
    device: &wgpu::Device,
    surface_configuration: &mut wgpu::SurfaceConfiguration,
) -> Result<()> {
    let mut failures = Vec::new();
    for alpha_mode in alpha_mode_candidates(surface_configuration.alpha_mode) {
        surface_configuration.alpha_mode = alpha_mode;
        let (probe_outcome, captured_errors) = capture_gpu_work_errors(device, || {
            configure_and_probe(backing, device, surface_configuration)
        })
        .await;
        match configuration_attempt_failure(probe_outcome, captured_errors) {
            None => {
                info!(target: telemetry_target::RENDERING, alpha_mode = ?alpha_mode, "surface configured");
                return Ok(());
            }
            Some(failure) => failures.push(format!("{alpha_mode:?} ({failure})")),
        }
    }
    Err(RendererError::Backend {
        detail: format!(
            "no surface configuration was accepted by the driver: {}",
            failures.join("; ")
        ),
    })
}

/// Reconfigures the surface during a frame (on a resize, or for a lost
/// swapchain), with the same `Opaque` fallback as [`configure_first`].
///
/// A frame cannot wait, so the error scopes are only waited on in a native
/// development build. Elsewhere a refusal reaches the device's error handler,
/// which logs it, and the frame probe still reports it here. The alpha mode
/// starts as the one the first configuration proved, so a fallback is rare.
///
/// # Errors
///
/// Returns [`RendererError::Backend`] when the driver refused the
/// configuration in every alpha mode it tried, with each refusal in the text.
fn configure(
    backing: &mut Backing,
    device: &wgpu::Device,
    surface_configuration: &mut wgpu::SurfaceConfiguration,
) -> Result<()> {
    let mut failures = Vec::new();
    for alpha_mode in alpha_mode_candidates(surface_configuration.alpha_mode) {
        surface_configuration.alpha_mode = alpha_mode;
        let (probe_outcome, captured_errors) = capture_gpu_work_errors_now(device, || {
            configure_and_probe(backing, device, surface_configuration)
        });
        match configuration_attempt_failure(probe_outcome, captured_errors) {
            None => return Ok(()),
            Some(failure) => failures.push(format!("{alpha_mode:?} ({failure})")),
        }
    }
    Err(RendererError::Backend {
        detail: format!(
            "no surface configuration was accepted by the driver: {}",
            failures.join("; ")
        ),
    })
}

/// Configures the surface and acquires a frame from it.
///
/// Acquiring a frame is what creates the swapchain for real: wgpu-core
/// accepting the configuration does not mean the driver created one, and a
/// refusal only shows up here.
///
/// # Errors
///
/// Returns the swapchain status as text when no frame could be acquired.
fn configure_and_probe(
    backing: &mut Backing,
    device: &wgpu::Device,
    surface_configuration: &wgpu::SurfaceConfiguration,
) -> std::result::Result<Option<FrameImage>, String> {
    match backing {
        Backing::Window(surface) => surface.configure(device, surface_configuration),
        Backing::Texture(texture) => {
            let frame_texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("frame without a window"),
                size: wgpu::Extent3d {
                    width: surface_configuration.width,
                    height: surface_configuration.height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: surface_configuration.format,
                usage: surface_configuration.usage,
                view_formats: &surface_configuration.view_formats,
                texture_binding_view_dimension: None,
            });
            *texture = Some(frame_texture);
        }
    }
    match backing.next_image() {
        NextImage::Ready(image) => Ok(Some(image)),
        NextImage::Occluded => Ok(None),
        NextImage::LostOrOutdated => Err("lost or outdated".to_owned()),
        NextImage::Refused(status) => Err(status),
    }
}

/// Why one configuration attempt failed, or `None` when it succeeded.
///
/// A captured error is reported first; the probe's own failure is used when
/// nothing was captured.
fn configuration_attempt_failure(
    probe_outcome: std::result::Result<Option<FrameImage>, String>,
    captured_errors: CapturedGpuErrors,
) -> Option<String> {
    let reported_error = captured_errors
        .internal
        .or(captured_errors.out_of_memory)
        .or(captured_errors.validation)
        .map(|error| error.to_string());
    match probe_outcome {
        Ok(frame) => {
            // Dropped rather than presented: the frame loop acquires its own.
            drop(frame);
            reported_error
        }
        Err(error) => Some(reported_error.unwrap_or(error)),
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    // External crates
    use pill_renderer_api::PresentPreference;

    // Current crate
    use super::*;

    /// A preferred present mode is used when the surface lists it, and vsync
    /// otherwise.
    #[test]
    fn a_present_preference_falls_back_to_vsync() {
        let all_present_modes = [
            wgpu::PresentMode::Fifo,
            wgpu::PresentMode::Mailbox,
            wgpu::PresentMode::Immediate,
        ];
        assert_eq!(
            preferred_present_mode(PresentPreference::LowLatency, &all_present_modes),
            wgpu::PresentMode::Mailbox
        );
        assert_eq!(
            preferred_present_mode(PresentPreference::Immediate, &[wgpu::PresentMode::Fifo]),
            wgpu::PresentMode::Fifo
        );
        assert_eq!(
            preferred_present_mode(PresentPreference::Vsync, &all_present_modes),
            wgpu::PresentMode::Fifo
        );
    }

    #[test]
    fn an_srgb_format_is_preferred_where_the_surface_offers_one() {
        assert_eq!(
            pick_color_format(&[
                wgpu::TextureFormat::Bgra8Unorm,
                wgpu::TextureFormat::Bgra8UnormSrgb,
            ]),
            Some(wgpu::TextureFormat::Bgra8UnormSrgb)
        );
    }

    #[test]
    fn rgba_is_preferred_over_bgra_because_it_needs_no_swizzle() {
        assert_eq!(
            pick_color_format(&[
                wgpu::TextureFormat::Bgra8UnormSrgb,
                wgpu::TextureFormat::Rgba8UnormSrgb,
            ]),
            Some(wgpu::TextureFormat::Rgba8UnormSrgb)
        );
    }

    #[test]
    fn a_surface_offering_none_of_the_preferred_formats_still_starts() {
        assert_eq!(
            pick_color_format(&[wgpu::TextureFormat::Rgb10a2Unorm]),
            Some(wgpu::TextureFormat::Rgb10a2Unorm),
            "the first advertised format beats refusing to start"
        );
        assert_eq!(pick_color_format(&[]), None, "no formats is an error");
    }

    #[test]
    fn a_compositing_alpha_mode_is_preferred_where_the_surface_offers_one() {
        assert_eq!(
            pick_alpha_mode(&[
                wgpu::CompositeAlphaMode::Opaque,
                wgpu::CompositeAlphaMode::Auto,
                wgpu::CompositeAlphaMode::PreMultiplied,
            ]),
            Some(wgpu::CompositeAlphaMode::PreMultiplied),
            "the scene shares its window with the editor's panels, so the image has to carry alpha"
        );
        assert_eq!(
            pick_alpha_mode(&[
                wgpu::CompositeAlphaMode::Auto,
                wgpu::CompositeAlphaMode::PostMultiplied,
            ]),
            Some(wgpu::CompositeAlphaMode::PostMultiplied),
            "the other compositing mode is taken when it is the only one on offer"
        );
        assert_eq!(
            pick_alpha_mode(&[wgpu::CompositeAlphaMode::Opaque]),
            Some(wgpu::CompositeAlphaMode::Opaque)
        );
        assert_eq!(
            pick_alpha_mode(&[]),
            None,
            "no alpha modes advertised is an error, not a mode"
        );
    }

    #[test]
    fn opaque_is_the_only_alpha_fallback_and_is_not_retried_against_itself() {
        assert_eq!(
            alpha_mode_candidates(wgpu::CompositeAlphaMode::Auto),
            [
                wgpu::CompositeAlphaMode::Auto,
                wgpu::CompositeAlphaMode::Opaque,
            ]
        );
        assert_eq!(
            alpha_mode_candidates(wgpu::CompositeAlphaMode::Opaque),
            [wgpu::CompositeAlphaMode::Opaque]
        );
    }
}
