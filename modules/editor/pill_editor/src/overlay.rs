//! The editor's overlay: the UI layer drawn above the scene's own child
//! window.
//!
//! # Responsibilities
//!
//! - [`OverlaySurface`]: the surface the UI is drawn on, in whichever posture
//!   the platform can provide. It keeps the swapchain the size of the window
//!   and skips a frame that would draw nothing.
//! - [`OverlayMode`]: the three postures, and whether the scene shows through
//!   the surface.
//!
//! # Design
//!
//! A flip-model swapchain on the window's `HWND` cannot be transparent over
//! the scene's child window. A DirectComposition visual on a `topmost` target
//! can: the desktop compositor draws it above every child surface, so each
//! overlay pixel blends with the scene by its own alpha. `wgpu` draws into the
//! overlay through `SurfaceTargetUnsafe::CompositionVisual`, and its DX12
//! backend makes the swapchain the visual's content. That is why the tree is
//! committed after every configure, and why the visual outlives the surface.
//!
//! The content is the shell's `EditorShellFrame`. `egui-wgpu`'s renderer
//! draws it on the editor's own device with premultiplied alpha (every colour
//! already multiplied by its alpha), which is the form the compositor
//! expects.
//!
//! Only the editor binary creates the DirectComposition device, through the
//! `windows` crate. A shared dylib must not: every hot patch of it would
//! otherwise import `dcomp.dll`.

// Standard library
use std::sync::Arc;

// External crates
// Only the composition path logs through the editor target: `resize` reports a
// failed commit there, and no other posture reports anything. The import is
// therefore gated to Windows as well.
#[cfg(windows)]
use pill_core::telemetry::telemetry_target;
use pill_editor_core::egui::epaint::ClippedPrimitive;
use pill_editor_core::egui::TexturesDelta;
use winit::window::Window;

// =============================================================================
// Constants
// =============================================================================

/// The colour the window posture clears to: a dark neutral, so any part of the
/// window the UI leaves empty is dark grey and not black.
const WINDOW_CLEAR_COLOR: wgpu::Color = wgpu::Color {
    r: 0.09,
    g: 0.10,
    b: 0.12,
    a: 1.0,
};

// =============================================================================
// Overlay types
// =============================================================================

/// Why an overlay could not be created. The executable logs it and falls back
/// to the window surface. When no overlay exists at all, the composition
/// overlay is tried again, at most once every 120 frames.
pub type OverlayError = String;

/// Where the UI's pixels go.
///
/// `Composition` is only built by the Windows posture and `Floating` only by
/// the Unix posture other than macOS, so on every platform the variants it
/// cannot build still exist but are never built. The runner still matches on
/// all three.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayMode {
    /// The composition visual above the scene: transparent where the shell
    /// drew nothing, so the scene shows through the UI's gaps.
    #[cfg_attr(not(windows), allow(dead_code))]
    Composition,
    /// A window of the editor's own. The desktop draws it above the scene's
    /// child windows, and it is transparent where the shell drew nothing.
    ///
    /// It is the Unix counterpart of [`Self::Composition`], which needs
    /// DirectComposition. On Unix a child window is always drawn *above* its
    /// parent, so UI drawn on the editor's own surface can never cover a scene
    /// viewport. A window of its own can.
    #[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
    Floating,
    /// The window's own surface, with no composition: `editor.ui_overlay: false`
    /// asked for it, or a refused overlay fell back to it. The UI is opaque,
    /// and a scene view window is always drawn above its parent, so the view
    /// hides whatever the UI draws under it.
    WindowSurface,
}

impl OverlayMode {
    /// Returns whether the surface lets the scene show through where the UI
    /// drew nothing.
    pub fn clears_transparent(self) -> bool {
        matches!(self, OverlayMode::Composition | OverlayMode::Floating)
    }
}

// =============================================================================
// OverlaySurface
// =============================================================================

/// The surface the editor's UI is drawn on.
///
/// The [`OverlayMode`] it was created with decides where its pixels go: a
/// composition visual, a window of its own, or the editor window's surface.
pub struct OverlaySurface {
    /// The posture this surface was created in.
    mode: OverlayMode,
    /// The DirectComposition tree the surface is set on, committed again after
    /// every configure. It is kept for as long as the surface, because dropping
    /// it would detach the visual from the window. Only the composition posture
    /// has one.
    #[cfg(windows)]
    composition: Option<composition::Tree>,
    /// The swapchain the UI is drawn into.
    surface: wgpu::Surface<'static>,
    /// The window the floating posture draws into. Only that posture has one:
    /// the other two draw into a window the editor already owns, which the
    /// overlay does not place.
    floating_window: Option<Arc<Window>>,
    /// The swapchain's configuration: the window's client area in physical
    /// pixels, the editor's format and the posture's alpha mode.
    surface_configuration: wgpu::SurfaceConfiguration,
    /// Whether the last frame drew anything. The first empty frame after
    /// content still clears the swapchain, so the old content disappears; empty
    /// frames after that are skipped and cost no GPU work.
    has_drawn_content: bool,
    /// Overlay frames presented since startup.
    frame_count: u64,
}

impl OverlaySurface {
    /// Create the composition overlay for `window`.
    ///
    /// DirectComposition and the `CompositionVisual` surface target that `wgpu`
    /// takes from it exist only on Windows, so this posture is built there
    /// alone. Unix other than macOS starts with the floating posture; macOS
    /// and a refused overlay fall back to [`Self::new_window_surface`].
    ///
    /// # Errors
    ///
    /// Returns the reason, which the executable logs, when:
    ///
    /// - the adapter is not DX12,
    /// - the composition tree cannot be built or committed,
    /// - the surface cannot be created from the visual,
    /// - the swapchain does not offer the given format and premultiplied
    ///   alpha.
    #[cfg(windows)]
    pub fn new_composition(
        instance: &wgpu::Instance,
        adapter: &wgpu::Adapter,
        device: &wgpu::Device,
        window: Arc<Window>,
        surface_format: wgpu::TextureFormat,
        window_size: (u32, u32),
    ) -> Result<OverlaySurface, OverlayError> {
        // Step 1: the composition visual comes first. It needs the DX12
        // backend, because `SurfaceTargetUnsafe::CompositionVisual` is DX12
        // only. The surface is created from the visual, and wgpu takes its own
        // reference, so the visual stays alive as long as the surface.
        if adapter.get_info().backend != wgpu::Backend::Dx12 {
            return Err(format!(
                "the overlay needs the DX12 backend (CompositionVisual is DX12-only), the adapter is {:?}",
                adapter.get_info().backend
            ));
        }
        let composition = composition::Tree::new(&window)?;
        // Step 2: the surface, from the visual's COM pointer. The DX12 backend
        // borrows that pointer and clones the interface, so the surface keeps
        // its own reference to the visual.
        // SAFETY: the pointer is the interface pointer of a live
        // `IDCompositionVisual` owned by `composition`, which is alive for the
        // whole call.
        let surface = unsafe {
            instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::CompositionVisual(
                composition.visual_pointer(),
            ))
        }
        .map_err(|error| format!("the composition surface was refused: {error}"))?;
        // Step 3: the swapchain must carry the editor's format and
        // premultiplied composition, because the visual is composited over the
        // scene.
        let capabilities = surface.get_capabilities(adapter);
        if !capabilities.formats.contains(&surface_format) {
            return Err(format!(
                "the overlay surface does not offer the editor's format {surface_format:?}"
            ));
        }
        if !capabilities
            .alpha_modes
            .contains(&wgpu::CompositeAlphaMode::PreMultiplied)
        {
            return Err("the overlay surface does not offer premultiplied composition".to_string());
        }
        let surface_configuration = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: surface_format,
            width: window_size.0.max(1),
            height: window_size.1.max(1),
            present_mode: wgpu::PresentMode::Fifo,
            desired_maximum_frame_latency: 2,
            alpha_mode: wgpu::CompositeAlphaMode::PreMultiplied,
            view_formats: vec![],
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        surface.configure(device, &surface_configuration);
        // Step 4: `configure` made the swapchain the visual's content, so the
        // tree only shows it once committed.
        composition.commit()?;
        Ok(OverlaySurface {
            mode: OverlayMode::Composition,
            #[cfg(windows)]
            composition: Some(composition),
            surface,
            floating_window: None,
            surface_configuration,
            has_drawn_content: false,
            frame_count: 0,
        })
    }

    /// Create the overlay in the window posture: the UI's frames go to the
    /// window's own surface, with no composition and no transparency.
    ///
    /// This is the posture `editor.ui_overlay: false` asks for, and the one a
    /// refused overlay falls back to. It needs neither composition nor
    /// transparency, so any backend can provide it.
    ///
    /// # Errors
    ///
    /// Returns the reason, which the executable logs, when the window surface
    /// cannot be created or does not offer the editor's format.
    pub fn new_window_surface(
        instance: &wgpu::Instance,
        adapter: &wgpu::Adapter,
        device: &wgpu::Device,
        window: Arc<Window>,
        surface_format: wgpu::TextureFormat,
        window_size: (u32, u32),
    ) -> Result<OverlaySurface, OverlayError> {
        // Step 1: a plain surface on the window.
        let surface = instance
            .create_surface(window)
            .map_err(|error| format!("the window surface was refused: {error}"))?;
        let capabilities = surface.get_capabilities(adapter);
        if !capabilities.formats.contains(&surface_format) {
            return Err(format!(
                "the window surface does not offer the editor's format {surface_format:?}"
            ));
        }
        // Step 2: pick the first alpha mode that is not premultiplied, because
        // the window posture draws an opaque UI. `Auto` is used when every mode
        // is premultiplied.
        let alpha_mode = capabilities
            .alpha_modes
            .iter()
            .copied()
            .find(|mode| *mode != wgpu::CompositeAlphaMode::PreMultiplied)
            .unwrap_or(wgpu::CompositeAlphaMode::Auto);
        let surface_configuration = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: surface_format,
            width: window_size.0.max(1),
            height: window_size.1.max(1),
            present_mode: wgpu::PresentMode::Fifo,
            desired_maximum_frame_latency: 2,
            alpha_mode,
            view_formats: vec![],
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        surface.configure(device, &surface_configuration);
        Ok(OverlaySurface {
            mode: OverlayMode::WindowSurface,
            #[cfg(windows)]
            composition: None,
            surface,
            floating_window: None,
            surface_configuration,
            has_drawn_content: false,
            frame_count: 0,
        })
    }

    /// Create the overlay in the floating posture: a window of the editor's
    /// own, transparent where the shell drew nothing.
    ///
    /// Unix has no composition visual, and a child window is always drawn above
    /// its parent, so UI drawn on the editor's own surface can never cover a
    /// scene viewport. A window of its own, which the desktop compositor paints
    /// above the editor, can. The window takes no input, so every pointer event
    /// still reaches the window underneath.
    ///
    /// # Errors
    ///
    /// Returns the reason, which the executable logs, when:
    ///
    /// - the window surface cannot be created,
    /// - it does not offer the editor's format, or
    /// - it does not offer premultiplied composition. Without that, the window
    ///   would paint a black rectangle over the scene.
    #[cfg(all(unix, not(target_os = "macos")))]
    pub fn new_floating(
        instance: &wgpu::Instance,
        adapter: &wgpu::Adapter,
        device: &wgpu::Device,
        window: Arc<Window>,
        surface_format: wgpu::TextureFormat,
        window_size: (u32, u32),
    ) -> Result<OverlaySurface, OverlayError> {
        // Step 1: the surface, with the format and alpha mode the posture
        // needs.
        let surface = instance
            .create_surface(Arc::clone(&window))
            .map_err(|error| format!("the floating surface was refused: {error}"))?;
        let capabilities = surface.get_capabilities(adapter);
        if !capabilities.formats.contains(&surface_format) {
            return Err(format!(
                "the floating surface does not offer the editor's format {surface_format:?}"
            ));
        }
        if !capabilities
            .alpha_modes
            .contains(&wgpu::CompositeAlphaMode::PreMultiplied)
        {
            return Err(
                "the floating surface does not offer premultiplied composition".to_string(),
            );
        }
        let surface_configuration = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: surface_format,
            width: window_size.0.max(1),
            height: window_size.1.max(1),
            present_mode: wgpu::PresentMode::Fifo,
            desired_maximum_frame_latency: 2,
            alpha_mode: wgpu::CompositeAlphaMode::PreMultiplied,
            view_formats: vec![],
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        surface.configure(device, &surface_configuration);
        Ok(OverlaySurface {
            mode: OverlayMode::Floating,
            #[cfg(windows)]
            composition: None,
            surface,
            floating_window: Some(window),
            surface_configuration,
            has_drawn_content: false,
            frame_count: 0,
        })
    }

    /// Returns the posture this surface draws in.
    pub fn mode(&self) -> OverlayMode {
        self.mode
    }

    /// The window the floating posture draws into, if this is that posture.
    pub fn floating_window(&self) -> Option<&Arc<Window>> {
        self.floating_window.as_ref()
    }

    /// Resize the swapchain to `window_size`, the window's client area in
    /// physical pixels, and commit the composition tree when there is one.
    pub fn resize(&mut self, device: &wgpu::Device, window_size: (u32, u32)) {
        let width_pixels = window_size.0.max(1);
        let height_pixels = window_size.1.max(1);
        if self.surface_configuration.width == width_pixels
            && self.surface_configuration.height == height_pixels
        {
            return;
        }
        self.surface_configuration.width = width_pixels;
        self.surface_configuration.height = height_pixels;
        self.surface.configure(device, &self.surface_configuration);
        #[cfg(windows)]
        if let Some(composition) = &self.composition {
            if let Err(error) = composition.commit() {
                pill_core::warn!(
                    target: telemetry_target::EDITOR,
                    "overlay commit failed after resize: {error}"
                );
            }
        }
    }

    /// Returns the number of overlay frames presented since startup.
    pub fn frame_count(&self) -> u64 {
        self.frame_count
    }

    /// Draw the shell frame's meshes and present them.
    ///
    /// The first empty mesh list after a frame with content still clears the
    /// overlay and presents once, so the previous frame's content disappears.
    /// The composition and floating postures clear to fully transparent; the
    /// window posture clears to `WINDOW_CLEAR_COLOR`. Empty lists after that
    /// are skipped without drawing. Returns whether a frame was presented.
    ///
    /// # Errors
    ///
    /// Returns the reason when the swapchain gives no frame this time; the
    /// caller logs it and tries again on the next frame.
    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &mut egui_wgpu::Renderer,
        meshes: &[ClippedPrimitive],
        mut textures: TexturesDelta,
        pixels_per_point: f32,
    ) -> Result<bool, OverlayError> {
        // One profiled scope covers the paint and the present together: the
        // texture uploads, the recorded pass, its submission and the present.
        let _scope = pill_core::profile_scope!("overlay paint and present");
        let has_content = !meshes.is_empty();
        if !has_content && !self.has_drawn_content {
            // Nothing would be drawn, so none of the textures the shell
            // uploaded are used. The delta is cleared rather than dropped,
            // because dropping one that still holds changes fails epaint's
            // debug assertion.
            textures.clear();
            return Ok(false);
        }
        // Step 1: apply this frame's texture updates before drawing with them.
        // One texture may carry several deltas in one frame. They are applied
        // before the swapchain check below, because the renderer has to take
        // them even when no frame comes back: dropping a delta unapplied fails
        // epaint's debug assertion.
        apply_texture_changes(device, queue, renderer, textures);
        // Step 2: acquire the frame. A suboptimal one can still be drawn. An
        // occluded window draws nothing, and any other status is returned as an
        // error, which the caller logs before it skips the UI for this frame.
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame)
            | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
            wgpu::CurrentSurfaceTexture::Occluded => return Ok(false),
            other => return Err(format!("the overlay swapchain is unavailable: {other:?}")),
        };
        let texture_view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let screen_descriptor = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [
                self.surface_configuration.width,
                self.surface_configuration.height,
            ],
            pixels_per_point: pixels_per_point.max(0.01),
        };
        // Step 3: record the draw commands. `update_buffers` may also produce
        // command buffers of its own, which are submitted together with the
        // pass.
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("pill_editor overlay"),
        });
        let renderer_command_buffers =
            renderer.update_buffers(device, queue, &mut encoder, meshes, &screen_descriptor);
        {
            let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("pill_editor overlay pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &texture_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        // The composition and floating postures clear to
                        // fully transparent, because something else is behind
                        // the UI there and whatever the meshes leave out must
                        // show through it. The window posture owns every pixel
                        // of its surface, so it clears to `WINDOW_CLEAR_COLOR`.
                        load: wgpu::LoadOp::Clear(if self.mode.clears_transparent() {
                            wgpu::Color::TRANSPARENT
                        } else {
                            WINDOW_CLEAR_COLOR
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            // `forget_lifetime` widens the pass's borrows to `'static`. The
            // pass is dropped at the end of this block, so nothing here
            // outlives `texture_view` or the encoder.
            let mut static_lifetime_pass = pass.forget_lifetime();
            renderer.render(&mut static_lifetime_pass, meshes, &screen_descriptor);
        }
        // Step 4: submit the command buffers and present the frame.
        queue.submit(
            renderer_command_buffers
                .into_iter()
                .chain(Some(encoder.finish())),
        );
        queue.present(frame);
        self.has_drawn_content = has_content;
        self.frame_count += 1;
        Ok(true)
    }
}

/// Gives the renderer the texture changes of one egui frame.
///
/// Every frame's changes must be applied, including those of a frame that is
/// never presented: later frames draw with the same textures.
pub fn apply_texture_changes(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut egui_wgpu::Renderer,
    mut textures: TexturesDelta,
) {
    for (texture_id, deltas) in &textures.set {
        for image_delta in deltas {
            renderer.update_texture(device, queue, *texture_id, image_delta);
        }
    }
    for texture_id in &textures.free {
        renderer.free_texture(texture_id);
    }
    textures.clear();
}

// =============================================================================
// Window handle
// =============================================================================

/// Returns the window's `HWND`, the handle the composition target needs, or
/// `None` when the window reports no handle or one that is not Win32.
#[cfg(windows)]
pub fn to_hwnd(window: &Window) -> Option<windows::Win32::Foundation::HWND> {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let window_handle = window.window_handle().ok()?;
    match window_handle.as_raw() {
        RawWindowHandle::Win32(win32) => Some(windows::Win32::Foundation::HWND(
            win32.hwnd.get() as *mut std::ffi::c_void
        )),
        _ => None,
    }
}

// =============================================================================
// DirectComposition
// =============================================================================

/// The DirectComposition part of the overlay, using the Windows API's own names.
#[cfg(windows)]
mod composition {
    // Standard library
    use std::ffi::c_void;

    // External crates
    use windows::core::IUnknown;
    use windows::Win32::Graphics::DirectComposition::{
        DCompositionCreateDevice3, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
    };
    use winit::window::Window;

    // Current crate
    use crate::overlay::to_hwnd;

    /// One window's composition tree: the composition device, a `topmost`
    /// target on the window, and the visual whose content becomes the
    /// overlay's swapchain.
    pub struct Tree {
        /// The composition device; every tree change is committed through it.
        device: IDCompositionDevice,
        /// The target on the window: the root the visual is set on. Held for
        /// as long as the tree, so the root stays alive.
        _target: IDCompositionTarget,
        /// The visual whose content becomes the overlay's swapchain.
        visual: IDCompositionVisual,
    }

    impl Tree {
        /// Create the tree over `window`, with the visual on top of the
        /// window's child surfaces.
        ///
        /// # Errors
        ///
        /// Returns a message when:
        ///
        /// - the window has no Win32 handle,
        /// - the composition device, the target or the visual cannot be
        ///   created,
        /// - the visual cannot be set as the target's root,
        /// - the first commit fails.
        pub fn new(window: &Window) -> Result<Tree, String> {
            let hwnd = to_hwnd(window).ok_or("the window has no Win32 handle")?;
            let device: IDCompositionDevice =
                // SAFETY: no rendering device is passed (the composition device
                // makes its own), and the returned interface is fresh and owned
                // by `device`.
                unsafe { DCompositionCreateDevice3(None::<&IUnknown>) }
                    .map_err(|error| format!("DCompositionCreateDevice3 failed: {error}"))?;
            // SAFETY: the handle is live and the device is alive; `true` asks
            // for the topmost target, which is what puts the visual above the
            // window's child windows.
            let target = unsafe { device.CreateTargetForHwnd(hwnd, true) }
                .map_err(|error| format!("CreateTargetForHwnd failed: {error}"))?;
            // SAFETY: the device is alive; the visual is a fresh interface the
            // returned value owns.
            let visual = unsafe { device.CreateVisual() }
                .map_err(|error| format!("CreateVisual failed: {error}"))?;
            // SAFETY: the target and the visual are alive and belong to this
            // device, which is the precondition `SetRoot` requires.
            unsafe { target.SetRoot(&visual) }
                .map_err(|error| format!("SetRoot failed: {error}"))?;
            let tree = Tree {
                device,
                _target: target,
                visual,
            };
            tree.commit()?;
            Ok(tree)
        }

        /// Returns the visual's COM interface pointer, which `wgpu`'s DX12
        /// backend borrows to build the overlay surface.
        pub fn visual_pointer(&self) -> *mut c_void {
            windows::core::Interface::as_raw(&self.visual)
        }

        /// Make the tree's changes visible. The composition device only shows a
        /// change after it has been committed.
        ///
        /// # Errors
        ///
        /// Returns a message when the composition device refuses the commit.
        pub fn commit(&self) -> Result<(), String> {
            // SAFETY: the device is alive for as long as the tree is.
            unsafe { self.device.Commit() }.map_err(|error| format!("Commit failed: {error}"))
        }
    }
}
