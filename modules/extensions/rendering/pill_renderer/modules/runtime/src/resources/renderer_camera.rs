//! The GPU resources that carry the camera values the shaders read.
//!
//! # Responsibilities
//!
//! - Own the buffers and the bind group every shader reading the camera binds
//!   ([`RendererCamera`]): the camera values, the shadow block, the shadow
//!   mask, the reflection block and the reflected colours, the occlusion block
//!   and its values, the indirect-diffuse block and its values, and the sky
//!   block and its light.
//! - Refill the camera values from the camera and transform components once per
//!   frame, and report an unusable projection input once per change.
//! - Point the shadow, reflection and indirect bindings at the buffers a pass
//!   wrote, or at a stand-in when the pass did not run.
//!
//! # Design
//!
//! The values and the GPU objects are separate. [`CameraParameters`] is the
//! `#[repr(C)]` layout the shaders read, and `pill_rendering_core` defines it
//! so every renderer fills the same one. [`RendererCamera`] holds the buffers
//! and the bind group. The buffers are updated in place, so moving the camera
//! costs one buffer write and no bind group rebuild.
//!
//! When an unusable projection input is replaced, that is reported once per
//! change instead of once per frame, so a value the game never fixes does not
//! fill the log.

// External crates
use pill_core::telemetry::telemetry_target;
// The traced-shadow, reflection and indirect blocks, and their off values, are
// shared: both renderers read the same bytes, so the layout and the code that
// fills it live next to the HLSL header that declares them.
use pill_rendering_shaders::layouts::{
    IndirectDiffuseBlock as IndirectDiffuseParametersData,
    OcclusionBlock as OcclusionParametersData, ReflectionBlock as ReflectionParametersData,
    ShadowBlock as ShadowParametersData, SkyBlock,
};
use wgpu::util::DeviceExt;

// Current crate
use crate::components::{CameraComponent, TransformComponent};
use crate::gpu::texture::create_texture_with_view;
use crate::gpu::uniform_buffer::create_uniform_buffer_with_contents;
use crate::resources::environment_textures::{environment_sampler, EnvironmentTextures};

// The camera values themselves, and the maths that fills them, are shared by
// every renderer; only the GPU objects below belong to this one.
pub use pill_rendering_core::camera::CameraParameters;
// Where each role sits in this bind group, which is the one place a layer's
// value reaches the lit shaders.
use pill_renderer_api::Role;
use pill_rendering_core::roles;

// =============================================================================
// RendererCameraHandle
// =============================================================================

pill_core::define_slot_key!(RendererCameraHandle);

/// What the shadow map and clustered light bindings point at.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PreparedLightBindings {
    pub(crate) sun_values: wgpu::Buffer,
    pub(crate) sun_map: wgpu::TextureView,
    /// In the order of [`roles::CLUSTERED_LIGHT_BINDINGS`].
    pub(crate) clusters: [wgpu::Buffer; 4],
    pub(crate) lamp_shadow_values: wgpu::Buffer,
    pub(crate) lamp_shadow_atlas: wgpu::TextureView,
    pub(crate) occlusion: Option<PixelLightBindings>,
    pub(crate) indirect: Option<PixelLightBindings>,
    /// The lit shaders read black in place of what they mirror.
    pub(crate) reflections_follow: bool,
    /// The lit shaders read nothing that is made for each pixel.
    pub(crate) without_pixel_light: bool,
}

/// A buffer with light for every pixel, which is read where ray tracing made none, and the uniform
/// buffer that says its size.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PixelLightBindings {
    pub(crate) values: wgpu::Buffer,
    pub(crate) size: wgpu::Buffer,
}

impl PreparedLightBindings {
    /// Zeros, which say that no shadow map and no light was prepared. Each buffer holds at least
    /// one element of what the shaders declare.
    fn stand_in(device: &wgpu::Device) -> Self {
        const ELEMENT_BYTES: u64 = 512;
        let zeros = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("prepared light stand-in"),
            size: ELEMENT_BYTES,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let (_, map) = create_texture_with_view(
            device,
            "shadow map stand-in",
            (1, 1),
            wgpu::TextureFormat::Depth16Unorm,
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        );
        Self {
            sun_values: zeros.clone(),
            sun_map: map.clone(),
            clusters: [(); 4].map(|()| zeros.clone()),
            lamp_shadow_values: zeros,
            lamp_shadow_atlas: map,
            occlusion: None,
            indirect: None,
            reflections_follow: false,
            without_pixel_light: false,
        }
    }
}

/// Reads a shadow map: 1 where the compared depth is not behind the stored one, blended between
/// the four texels around.
fn shadow_sampler(device: &wgpu::Device) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("shadow sampler"),
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        compare: Some(wgpu::CompareFunction::LessEqual),
        ..Default::default()
    })
}

// =============================================================================
// RendererCamera
// =============================================================================

/// The GPU-side resources of one camera: the camera values and their buffer,
/// the shadow, reflection and indirect blocks the lit shaders read, and the
/// bind group that binds all of them.
///
/// It is built once and then only updated in place. [`RendererCamera::update`]
/// rewrites the camera values on every frame, so moving the camera costs one
/// buffer write and no bind group rebuild.
#[derive(Debug)]
pub struct RendererCamera {
    /// The values for the current frame. [`RendererCamera::update`] rebuilds
    /// them before it writes them to the buffer.
    pub parameters_data: CameraParameters,
    /// The uniform buffer that holds `parameters_data`.
    pub parameters_uniform_buffer: wgpu::Buffer,
    /// The layout the bind group was built from, kept beside it.
    pub bind_group_layout: wgpu::BindGroupLayout,
    /// The bind group every shader that reads the camera binds: at group 1 in
    /// the passes' pipelines, at group 0 in the overlay's.
    pub bind_group: wgpu::BindGroup,
    /// The shadow block the shaders read: whether the ray tracing shadow pass
    /// ran for this surface, and the mask's size.
    shadow_parameters_uniform_buffer: wgpu::Buffer,
    /// The target the mask binding points at: the mask's size while the pass
    /// runs, and `None` while it does not.
    shadow_binding_size: Option<(u32, u32)>,
    /// The mask the bind group currently points at, kept so the group can be
    /// rebuilt when the other binding changes.
    shadow_mask_buffer: Option<wgpu::Buffer>,
    /// One readable value, bound in the mask's place while the pass does not
    /// run, so a shader never reads a buffer that does not exist.
    shadow_mask_stand_in: wgpu::Buffer,
    /// The reflection block the shaders read: whether the reflection pass ran
    /// for this surface, and the buffer's size.
    reflection_parameters_uniform_buffer: wgpu::Buffer,
    /// The target the reflection binding points at: the buffer's size while the
    /// pass runs, and `None` while it does not.
    reflection_binding_size: Option<(u32, u32)>,
    /// The colours the bind group currently points at, kept for the same
    /// reason as `shadow_mask_buffer`.
    reflection_colour_buffer: Option<wgpu::Buffer>,
    /// One zero value, bound in the reflection buffer's place while the pass
    /// does not run.
    reflection_colour_stand_in: wgpu::Buffer,
    black_reflection_parameters: wgpu::Buffer,
    /// The occlusion block the shaders read: whether the occlusion rays ran
    /// for this surface, and the buffer's size.
    occlusion_parameters_uniform_buffer: wgpu::Buffer,
    /// The target the occlusion binding points at: the buffer's size while the
    /// pass runs, and `None` while it does not.
    occlusion_binding_size: Option<(u32, u32)>,
    /// The occlusion values the bind group currently points at, kept so the
    /// group can be rebuilt when the other binding changes.
    occlusion_buffer: Option<wgpu::Buffer>,
    /// One open pixel, bound in the occlusion buffer's place while the pass
    /// does not run.
    occlusion_stand_in: wgpu::Buffer,
    /// The indirect-diffuse block the shaders read: whether the indirect rays
    /// ran for this surface, and the buffer's size.
    indirect_diffuse_parameters_uniform_buffer: wgpu::Buffer,
    /// The target the indirect-diffuse binding points at: the buffer's size
    /// while the pass runs, and `None` while it does not.
    indirect_diffuse_binding_size: Option<(u32, u32)>,
    /// The indirect-diffuse values the bind group currently points at, kept
    /// for the same reason as `occlusion_buffer`.
    indirect_diffuse_buffer: Option<wgpu::Buffer>,
    /// One black pixel, bound in the indirect-diffuse buffer's place while the
    /// pass does not run.
    indirect_diffuse_stand_in: wgpu::Buffer,
    /// The sky block the lit shaders read: whether the scene stands in a sky,
    /// how its pass draws the panorama, and the average radiance the ambient
    /// term already carries.
    sky_parameters_uniform_buffer: wgpu::Buffer,
    environment: Option<EnvironmentTextures>,
    sky_generation: u32,
    environment_stand_in: EnvironmentTextures,
    environment_sampler: wgpu::Sampler,
    prepared_light_stand_in: PreparedLightBindings,
    shadow_sampler: wgpu::Sampler,
    lit_bind_groups: [Option<(PreparedLightBindings, wgpu::BindGroup)>; 2],
    pixel_light_sizes: Option<((u32, u32), [wgpu::Buffer; 2])>,
    /// Whether the last update already found unusable projection values and
    /// warned about them. It keeps that warning to once per change instead of
    /// once per frame, and clears when the values become usable.
    unusable_projection_reported: bool,
}

impl RendererCamera {
    /// Creates a camera on `device`, with its bind group built from
    /// `camera_bind_group_layout`.
    ///
    /// `camera_bind_group_layout` is the layout the renderer creates at
    /// startup and hands to the camera and to every shader that reads the
    /// camera. Sharing it is what makes the bind group compatible with those
    /// pipelines.
    pub fn new(device: &wgpu::Device, camera_bind_group_layout: wgpu::BindGroupLayout) -> Self {
        let parameters_data = CameraParameters::new();

        let parameters_uniform_buffer = create_uniform_buffer_with_contents(
            device,
            "camera_parameters_buffer",
            bytemuck::cast_slice(&[parameters_data]),
        );

        // The shadow parameters start with the pass off, so the lit shaders
        // shade as if no shadow mask were bound.
        let shadow_parameters = ShadowParametersData::off();
        let shadow_parameters_uniform_buffer = create_uniform_buffer_with_contents(
            device,
            "shadow_parameters_buffer",
            bytemuck::bytes_of(&shadow_parameters),
        );
        // A stand-in the shader can always read: one pixel of four 16-bit
        // values, all of them fully lit.
        let shadow_mask_stand_in = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("shadow_mask_stand_in"),
            contents: bytemuck::cast_slice(&[0x3C00_3C00_u32, 0x3C00_3C00_u32]),
            usage: wgpu::BufferUsages::STORAGE,
        });

        // The reflection values start with the pass off, for the same reason.
        let reflection_parameters = ReflectionParametersData::off();
        let reflection_parameters_uniform_buffer = create_uniform_buffer_with_contents(
            device,
            "reflection_parameters_buffer",
            bytemuck::bytes_of(&reflection_parameters),
        );
        // One black packed pixel, so a shader that reads it blends in nothing.
        let reflection_colour_stand_in =
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("reflection_colour_stand_in"),
                contents: bytemuck::cast_slice(&[[0u32; 2]]),
                usage: wgpu::BufferUsages::STORAGE,
            });

        let black_reflection = ReflectionParametersData::with_traced_buffer(1, 1);
        let black_reflection_parameters = create_uniform_buffer_with_contents(
            device,
            "black reflection parameters",
            bytemuck::bytes_of(&black_reflection),
        );

        // The occlusion values start with the pass off, for the same reason.
        let occlusion_parameters = OcclusionParametersData::off();
        let occlusion_parameters_uniform_buffer = create_uniform_buffer_with_contents(
            device,
            "occlusion_parameters_buffer",
            bytemuck::bytes_of(&occlusion_parameters),
        );
        // One open packed pixel: black radiance and sky visibility 1.
        let occlusion_stand_in = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("occlusion_stand_in"),
            contents: bytemuck::cast_slice(&[[0u32, 0x3C00_0000u32]]),
            usage: wgpu::BufferUsages::STORAGE,
        });

        // The indirect-diffuse values start with the pass off too.
        let indirect_diffuse_parameters = IndirectDiffuseParametersData::off();
        let indirect_diffuse_parameters_uniform_buffer = create_uniform_buffer_with_contents(
            device,
            "indirect_diffuse_parameters_buffer",
            bytemuck::bytes_of(&indirect_diffuse_parameters),
        );
        // One open packed pixel, so a shader that reads it adds no light.
        let indirect_diffuse_stand_in =
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("indirect_diffuse_stand_in"),
                contents: bytemuck::cast_slice(&[[0u32, 0x3C00_0000u32]]),
                usage: wgpu::BufferUsages::STORAGE,
            });

        // The sky starts off: a block with no panorama and no average light, and
        // black textures for the bindings to point at.
        let sky_parameters_uniform_buffer = create_uniform_buffer_with_contents(
            device,
            "sky_parameters_buffer",
            bytemuck::bytes_of(&SkyBlock::off()),
        );
        let environment_stand_in = EnvironmentTextures::black(device);
        let environment_sampler = environment_sampler(device);
        let prepared_light_stand_in = PreparedLightBindings::stand_in(device);
        let shadow_sampler = shadow_sampler(device);

        let bind_group = Self::create_bind_group(
            device,
            &camera_bind_group_layout,
            &parameters_uniform_buffer,
            [
                (
                    Role::ShadowVisibility,
                    &shadow_parameters_uniform_buffer,
                    &shadow_mask_stand_in,
                ),
                (
                    Role::ReflectionColour,
                    &reflection_parameters_uniform_buffer,
                    &reflection_colour_stand_in,
                ),
                (
                    Role::AmbientOcclusion,
                    &occlusion_parameters_uniform_buffer,
                    &occlusion_stand_in,
                ),
                (
                    Role::IndirectDiffuse,
                    &indirect_diffuse_parameters_uniform_buffer,
                    &indirect_diffuse_stand_in,
                ),
            ],
            &sky_parameters_uniform_buffer,
            (&environment_stand_in, &environment_sampler),
            (&prepared_light_stand_in, &shadow_sampler),
        );

        Self {
            parameters_data,
            parameters_uniform_buffer,
            bind_group_layout: camera_bind_group_layout,
            bind_group,
            shadow_parameters_uniform_buffer,
            shadow_binding_size: None,
            shadow_mask_buffer: None,
            shadow_mask_stand_in,
            reflection_parameters_uniform_buffer,
            reflection_binding_size: None,
            reflection_colour_buffer: None,
            reflection_colour_stand_in,
            black_reflection_parameters,
            occlusion_parameters_uniform_buffer,
            occlusion_binding_size: None,
            occlusion_buffer: None,
            occlusion_stand_in,
            indirect_diffuse_parameters_uniform_buffer,
            indirect_diffuse_binding_size: None,
            indirect_diffuse_buffer: None,
            indirect_diffuse_stand_in,
            sky_parameters_uniform_buffer,
            environment: None,
            sky_generation: 0,
            environment_stand_in,
            environment_sampler,
            prepared_light_stand_in,
            shadow_sampler,
            lit_bind_groups: [None, None],
            pixel_light_sizes: None,
            unusable_projection_reported: false,
        }
    }

    /// Points the lit shaders at the sky's light, or at black without one. The block is written
    /// every frame; the bind group is rebuilt only when the light's textures change.
    pub fn bind_sky(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        sky: Option<(&EnvironmentTextures, SkyBlock)>,
    ) {
        let (environment, sky_block) = match sky {
            Some((environment, sky_block)) => (Some(environment), sky_block),
            None => (None, SkyBlock::off()),
        };
        queue.write_buffer(
            &self.sky_parameters_uniform_buffer,
            0,
            bytemuck::bytes_of(&sky_block),
        );
        if environment != self.environment.as_ref() {
            self.environment = environment.cloned();
            self.sky_generation = self.sky_generation.wrapping_add(1);
            self.rebuild_bind_group(device);
        }
    }

    /// How many times the sky's light was replaced by another.
    pub(crate) fn sky_generation(&self) -> u32 {
        self.sky_generation
    }

    /// Where the sky is and how strong, its light, and what samples that.
    pub(crate) fn sky_light(&self) -> (&wgpu::Buffer, &EnvironmentTextures, &wgpu::Sampler) {
        let stand_in = &self.environment_stand_in;
        (
            &self.sky_parameters_uniform_buffer,
            self.environment.as_ref().unwrap_or(stand_in),
            &self.environment_sampler,
        )
    }

    /// Points the shaders at `mask` for `mask_size`, or back at the stand-in.
    ///
    /// `None` turns the pass off: the shaders read the stand-in and the
    /// `enabled` flag says not to. The bind group is rebuilt only when what it
    /// should point at changed, so a frame that draws the same surface again
    /// costs nothing. Reached through [`Self::bind_role`], which is the seam
    /// every layer uses.
    fn bind_shadow_mask(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mask: Option<&wgpu::Buffer>,
        mask_size: (u32, u32),
    ) {
        let wanted_binding_size = mask.map(|_| mask_size);
        if wanted_binding_size == self.shadow_binding_size
            && mask == self.shadow_mask_buffer.as_ref()
        {
            return;
        }
        let role_fill = roles::RoleFill::from_size(wanted_binding_size);
        let shadow_parameters = if role_fill.is_filled() {
            ShadowParametersData::with_traced_mask(role_fill.size().0, role_fill.size().1)
        } else {
            ShadowParametersData::off()
        };
        queue.write_buffer(
            &self.shadow_parameters_uniform_buffer,
            0,
            bytemuck::bytes_of(&shadow_parameters),
        );
        self.shadow_mask_buffer = mask.cloned();
        self.shadow_binding_size = wanted_binding_size;
        self.rebuild_bind_group(device);
    }

    /// Points the shaders at `colour` for `reflection_size`, or back at the
    /// stand-in.
    ///
    /// `None` turns the pass off, the same way [`Self::bind_shadow_mask`] does
    /// for the mask. The bind group is rebuilt only when what it points at
    /// changed. Reached through [`Self::bind_role`].
    fn bind_reflection_colour(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        colour: Option<&wgpu::Buffer>,
        reflection_size: (u32, u32),
    ) {
        let wanted_binding_size = colour.map(|_| reflection_size);
        if wanted_binding_size == self.reflection_binding_size
            && colour == self.reflection_colour_buffer.as_ref()
        {
            return;
        }
        let role_fill = roles::RoleFill::from_size(wanted_binding_size);
        let reflection_parameters = if role_fill.is_filled() {
            ReflectionParametersData::with_traced_buffer(role_fill.size().0, role_fill.size().1)
        } else {
            ReflectionParametersData::off()
        };
        queue.write_buffer(
            &self.reflection_parameters_uniform_buffer,
            0,
            bytemuck::bytes_of(&reflection_parameters),
        );
        self.reflection_colour_buffer = colour.cloned();
        self.reflection_binding_size = wanted_binding_size;
        self.rebuild_bind_group(device);
    }

    /// Points the shaders at `values` for `occlusion_size`, or back at the
    /// stand-in.
    ///
    /// `None` turns the pass off, the same way [`Self::bind_shadow_mask`] does
    /// for the mask. The bind group is rebuilt only when what it points at
    /// changed. Reached through [`Self::bind_role`].
    fn bind_occlusion(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        values: Option<&wgpu::Buffer>,
        occlusion_size: (u32, u32),
    ) {
        let wanted_binding_size = values.map(|_| occlusion_size);
        if wanted_binding_size == self.occlusion_binding_size
            && values == self.occlusion_buffer.as_ref()
        {
            return;
        }
        let role_fill = roles::RoleFill::from_size(wanted_binding_size);
        let occlusion_parameters = if role_fill.is_filled() {
            OcclusionParametersData::with_traced_buffer(role_fill.size().0, role_fill.size().1)
        } else {
            OcclusionParametersData::off()
        };
        queue.write_buffer(
            &self.occlusion_parameters_uniform_buffer,
            0,
            bytemuck::bytes_of(&occlusion_parameters),
        );
        self.occlusion_buffer = values.cloned();
        self.occlusion_binding_size = wanted_binding_size;
        self.rebuild_bind_group(device);
    }

    /// Points the shaders at `values` for `indirect_size`, or back at the
    /// stand-in.
    ///
    /// `None` turns the pass off, the same way [`Self::bind_shadow_mask`] does
    /// for the mask. The bind group is rebuilt only when what it points at
    /// changed. Reached through [`Self::bind_role`].
    fn bind_indirect_diffuse(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        values: Option<&wgpu::Buffer>,
        indirect_size: (u32, u32),
    ) {
        let wanted_binding_size = values.map(|_| indirect_size);
        if wanted_binding_size == self.indirect_diffuse_binding_size
            && values == self.indirect_diffuse_buffer.as_ref()
        {
            return;
        }
        let role_fill = roles::RoleFill::from_size(wanted_binding_size);
        let indirect_diffuse_parameters = if role_fill.is_filled() {
            IndirectDiffuseParametersData::with_traced_buffer(
                role_fill.size().0,
                role_fill.size().1,
            )
        } else {
            IndirectDiffuseParametersData::off()
        };
        queue.write_buffer(
            &self.indirect_diffuse_parameters_uniform_buffer,
            0,
            bytemuck::bytes_of(&indirect_diffuse_parameters),
        );
        self.indirect_diffuse_buffer = values.cloned();
        self.indirect_diffuse_binding_size = wanted_binding_size;
        self.rebuild_bind_group(device);
    }

    /// Points a role at `value` for `size`, or back at its stand-in.
    ///
    /// This is the seam every layer goes through: a provider hands the role its
    /// buffer, and the binding the shaders read is the one
    /// [`pill_rendering_core::roles`] states for it. `None` turns the role off,
    /// which writes the layer's parameters as off and binds the stand-in, so the
    /// shaders read a value that changes no pixel.
    pub fn bind_role(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        role: Role,
        value: Option<&wgpu::Buffer>,
        size: (u32, u32),
    ) {
        match role {
            Role::ShadowVisibility => self.bind_shadow_mask(device, queue, value, size),
            Role::ReflectionColour => self.bind_reflection_colour(device, queue, value, size),
            Role::AmbientOcclusion => self.bind_occlusion(device, queue, value, size),
            Role::IndirectDiffuse => self.bind_indirect_diffuse(device, queue, value, size),
            // A role this renderer does not carry has no binding to point at;
            // the contract's table is what decides that, not this match.
            _ => debug_assert!(
                roles::slot(role).is_none(),
                "a bound role has no binding in this camera"
            ),
        }
    }

    /// The stand-ins, for what a pass did not prepare.
    pub(crate) fn prepared_light_stand_in(&self) -> &PreparedLightBindings {
        &self.prepared_light_stand_in
    }

    /// The size blocks of light that passes prepared for every pixel of a surface this large:
    /// for how open each is, and for the light it gathers.
    pub(crate) fn pixel_light_sizes(
        &mut self,
        device: &wgpu::Device,
        size: (u32, u32),
    ) -> &[wgpu::Buffer; 2] {
        let made = self.pixel_light_sizes.take();
        let made = made.filter(|(made_for, _)| *made_for == size);
        let (_, buffers) = self.pixel_light_sizes.insert(made.unwrap_or_else(|| {
            let (width, height) = size;
            let occlusion = OcclusionParametersData::with_traced_buffer(width, height);
            let indirect = IndirectDiffuseParametersData::with_gathered_buffer(width, height);
            let blocks = [
                bytemuck::bytes_of(&occlusion),
                bytemuck::bytes_of(&indirect),
            ];
            let buffers = blocks.map(|contents| {
                create_uniform_buffer_with_contents(device, "pixel light size", contents)
            });
            (size, buffers)
        }));
        buffers
    }

    /// The bind group with `light` in it. [`Self::bind_group`] stays without it, because the pass
    /// that draws the shadow map binds that one and may not read what it draws into.
    pub(crate) fn bind_prepared_light(
        &mut self,
        device: &wgpu::Device,
        light: &PreparedLightBindings,
    ) -> &wgpu::BindGroup {
        let place = usize::from(light.without_pixel_light);
        let built = self.lit_bind_groups[place].take();
        let built = built.filter(|(bound, _)| bound == light);
        let built = built.unwrap_or_else(|| {
            let group = self.build_bind_group(device, &self.parameters_uniform_buffer, light);
            (light.clone(), group)
        });
        &self.lit_bind_groups[place].insert(built).1
    }

    /// The bind group of another view, whose camera values `values` holds. Everything else in it
    /// is a stand-in, so it keeps none of this surface's buffers and textures alive.
    pub(crate) fn bind_group_of_view(
        &self,
        device: &wgpu::Device,
        values: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        Self::create_bind_group(
            device,
            &self.bind_group_layout,
            values,
            self.no_pixel_light(),
            &self.prepared_light_stand_in.sun_values,
            (&self.environment_stand_in, &self.environment_sampler),
            (&self.prepared_light_stand_in, &self.shadow_sampler),
        )
    }

    fn rebuild_bind_group(&mut self, device: &wgpu::Device) {
        self.lit_bind_groups = [None, None];
        self.bind_group = self.build_bind_group(
            device,
            &self.parameters_uniform_buffer,
            &self.prepared_light_stand_in,
        );
    }

    /// The bind group with whatever the ray tracing bindings currently point at, or their
    /// stand-ins.
    fn build_bind_group(
        &self,
        device: &wgpu::Device,
        camera_values: &wgpu::Buffer,
        light: &PreparedLightBindings,
    ) -> wgpu::BindGroup {
        let environment = self
            .environment
            .as_ref()
            .unwrap_or(&self.environment_stand_in);
        let environment = (environment, &self.environment_sampler);
        if light.without_pixel_light {
            return Self::create_bind_group(
                device,
                &self.bind_group_layout,
                camera_values,
                self.no_pixel_light(),
                &self.sky_parameters_uniform_buffer,
                environment,
                (light, &self.shadow_sampler),
            );
        }
        let shadow_mask = self
            .shadow_mask_buffer
            .as_ref()
            .unwrap_or(&self.shadow_mask_stand_in);
        let (reflection_parameters, reflection_colour) = match &self.reflection_colour_buffer {
            Some(traced) => (&self.reflection_parameters_uniform_buffer, traced),
            None => (
                match light.reflections_follow {
                    true => &self.black_reflection_parameters,
                    false => &self.reflection_parameters_uniform_buffer,
                },
                &self.reflection_colour_stand_in,
            ),
        };
        let (occlusion_parameters, occlusion) = match (&self.occlusion_buffer, &light.occlusion) {
            (Some(traced), _) => (&self.occlusion_parameters_uniform_buffer, traced),
            (None, Some(prepared)) => (&prepared.size, &prepared.values),
            (None, None) => (
                &self.occlusion_parameters_uniform_buffer,
                &self.occlusion_stand_in,
            ),
        };
        let indirect = (&self.indirect_diffuse_buffer, &light.indirect);
        let (indirect_parameters, indirect_diffuse) = match indirect {
            (None, Some(prepared)) => (&prepared.size, &prepared.values),
            (traced, _) => (
                &self.indirect_diffuse_parameters_uniform_buffer,
                traced.as_ref().unwrap_or(&self.indirect_diffuse_stand_in),
            ),
        };
        Self::create_bind_group(
            device,
            &self.bind_group_layout,
            camera_values,
            [
                (
                    Role::ShadowVisibility,
                    &self.shadow_parameters_uniform_buffer,
                    shadow_mask,
                ),
                (
                    Role::ReflectionColour,
                    reflection_parameters,
                    reflection_colour,
                ),
                (Role::AmbientOcclusion, occlusion_parameters, occlusion),
                (Role::IndirectDiffuse, indirect_parameters, indirect_diffuse),
            ],
            &self.sky_parameters_uniform_buffer,
            environment,
            (light, &self.shadow_sampler),
        )
    }

    /// The roles at zero, which says that nothing made them.
    fn no_pixel_light(&self) -> [(Role, &wgpu::Buffer, &wgpu::Buffer); 4] {
        let zeros = &self.prepared_light_stand_in.sun_values;
        [
            Role::ShadowVisibility,
            Role::ReflectionColour,
            Role::AmbientOcclusion,
            Role::IndirectDiffuse,
        ]
        .map(|role| (role, zeros, zeros))
    }

    /// The bind group of the lit shaders, in the order of the contract's role table.
    fn create_bind_group(
        device: &wgpu::Device,
        bind_group_layout: &wgpu::BindGroupLayout,
        parameters_uniform_buffer: &wgpu::Buffer,
        role_bindings: [(Role, &wgpu::Buffer, &wgpu::Buffer); 4],
        sky_parameters: &wgpu::Buffer,
        (environment, environment_sampler): (&EnvironmentTextures, &wgpu::Sampler),
        (light, shadow_sampler): (&PreparedLightBindings, &wgpu::Sampler),
    ) -> wgpu::BindGroup {
        let mut bind_group_entries = vec![wgpu::BindGroupEntry {
            binding: roles::CAMERA_VALUES_BINDING,
            resource: parameters_uniform_buffer.as_entire_binding(),
        }];
        for (role, role_parameters, role_value_buffer) in role_bindings {
            let role_slot = roles::slot(role)
                .unwrap_or_else(|| panic!("{} has no binding in the camera", role.name()));
            bind_group_entries.push(wgpu::BindGroupEntry {
                binding: role_slot.parameters_binding,
                resource: role_parameters.as_entire_binding(),
            });
            bind_group_entries.push(wgpu::BindGroupEntry {
                binding: role_slot.value_binding,
                resource: role_value_buffer.as_entire_binding(),
            });
        }
        bind_group_entries.push(wgpu::BindGroupEntry {
            binding: roles::SKY_PARAMETERS_BINDING,
            resource: sky_parameters.as_entire_binding(),
        });
        bind_group_entries.push(wgpu::BindGroupEntry {
            binding: roles::ENVIRONMENT_DIFFUSE_BINDING,
            resource: wgpu::BindingResource::TextureView(&environment.diffuse),
        });
        bind_group_entries.push(wgpu::BindGroupEntry {
            binding: roles::ENVIRONMENT_SPECULAR_BINDING,
            resource: wgpu::BindingResource::TextureView(&environment.specular),
        });
        bind_group_entries.push(wgpu::BindGroupEntry {
            binding: roles::ENVIRONMENT_SAMPLER_BINDING,
            resource: wgpu::BindingResource::Sampler(environment_sampler),
        });
        bind_group_entries.push(wgpu::BindGroupEntry {
            binding: roles::SUN_SHADOW_PARAMETERS_BINDING,
            resource: light.sun_values.as_entire_binding(),
        });
        bind_group_entries.push(wgpu::BindGroupEntry {
            binding: roles::SUN_SHADOW_MAP_BINDING,
            resource: wgpu::BindingResource::TextureView(&light.sun_map),
        });
        bind_group_entries.push(wgpu::BindGroupEntry {
            binding: roles::SUN_SHADOW_SAMPLER_BINDING,
            resource: wgpu::BindingResource::Sampler(shadow_sampler),
        });
        for (binding, buffer) in roles::CLUSTERED_LIGHT_BINDINGS
            .into_iter()
            .zip(&light.clusters)
        {
            bind_group_entries.push(wgpu::BindGroupEntry {
                binding,
                resource: buffer.as_entire_binding(),
            });
        }
        bind_group_entries.push(wgpu::BindGroupEntry {
            binding: roles::LAMP_SHADOW_VALUES_BINDING,
            resource: light.lamp_shadow_values.as_entire_binding(),
        });
        bind_group_entries.push(wgpu::BindGroupEntry {
            binding: roles::LAMP_SHADOW_ATLAS_BINDING,
            resource: wgpu::BindingResource::TextureView(&light.lamp_shadow_atlas),
        });
        bind_group_entries.sort_by_key(|entry| entry.binding);
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            layout: bind_group_layout,
            entries: &bind_group_entries,
            label: Some("camera_parameters_bind_group"),
        })
    }

    /// Uploads the camera's values for this frame to the uniform buffer.
    ///
    /// Called once for each frame the surface draws, with the drawing
    /// viewport's aspect ratio. An unusable projection value is reported when
    /// it first appears, not on every frame it persists, so a broken camera
    /// produces one warning instead of a stream of them.
    pub fn update(
        &mut self,
        queue: &wgpu::Queue,
        camera_component: &CameraComponent,
        transform_component: &TransformComponent,
        aspect: f32,
    ) {
        // Step 1: Rebuild the values for this frame.
        let projection_substitution_report = self.parameters_data.update_from_components(
            camera_component,
            transform_component,
            aspect,
        );
        // Step 2: Warn once for each change, not once per frame.
        match projection_substitution_report {
            Some(reason) if !self.unusable_projection_reported => {
                pill_core::warn!(
                    target: telemetry_target::RENDERING,
                    "camera projection has unusable values ({reason}); the renderer substitutes defaults"
                );
                self.unusable_projection_reported = true;
            }
            None => self.unusable_projection_reported = false,
            Some(_) => {}
        }
        // Step 3: Upload the values. This write is ordered before every
        // command buffer submitted after it, so this frame's passes read them.
        queue.write_buffer(
            &self.parameters_uniform_buffer,
            0,
            bytemuck::cast_slice(&[self.parameters_data]),
        );
    }

    /// Uploads camera values given as a position and a combined
    /// view-projection matrix.
    ///
    /// A renderer that draws an off-screen snapshot is handed its camera this
    /// way, because a pick crops the projection to the neighbourhood of one
    /// pixel and no camera component can express that.
    pub fn update_from_matrices(
        &mut self,
        queue: &wgpu::Queue,
        position: [f32; 3],
        view_projection: pill_core::math::Matrix4f,
    ) {
        self.parameters_data
            .update_from_matrices(position, view_projection);
        self.unusable_projection_reported = false;
        queue.write_buffer(
            &self.parameters_uniform_buffer,
            0,
            bytemuck::cast_slice(&[self.parameters_data]),
        );
    }
}
