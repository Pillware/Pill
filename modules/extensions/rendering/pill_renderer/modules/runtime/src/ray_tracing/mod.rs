//! Hardware ray tracing: whether this build and this machine can trace rays.
//!
//! # Responsibilities
//!
//! - Decide whether the path can run - the build must carry the feature, the
//!   backend must be Vulkan and the adapter must offer the wgpu features the
//!   path needs - and name the reason when it cannot.
//! - Name the extra device features the renderer asks for when it runs.
//!
//! # Design
//!
//! wgpu-hal 30 already knows how to open a Vulkan device for ray tracing. When
//! `Features::EXPERIMENTAL_RAY_TRACING_PIPELINES` is requested, with wgpu's
//! experimental token, it enables `VK_KHR_deferred_host_operations`,
//! `VK_KHR_acceleration_structure`, `VK_KHR_buffer_device_address` and
//! `VK_KHR_ray_tracing_pipeline`, together with the feature struct that
//! extension needs. It reports the feature only when the driver supports the
//! extension. So the renderer asks for wgpu features instead of building a
//! `VkDeviceCreateInfo` itself, and there is no hand-written extension list to
//! keep right.
//!
//! The decision is one value with its reason, so the startup line and the
//! tests read the same answer and a session can say why the path did not run.
//! Nothing at runtime asks for the path: a build compiled with the
//! `ray_tracing` feature takes it whenever its adapter supports it, and a game
//! turns the shadows it produces on and off with
//! [`pill_renderer_api::RayTracedShadows`].

// External crates
use pill_renderer_api::providers::{
    ProviderBackend, ProviderDecision, ProviderDeclaration, ProviderGate, ProviderGranularity, Role,
};
use wgpu::Features;

// =============================================================================
// Modules
// =============================================================================

/// The acceleration structures: one bottom-level structure per mesh, one
/// top-level structure per frame in flight.
#[cfg(all(feature = "ray_tracing", not(target_arch = "wasm32")))]
pub(crate) mod acceleration;
/// The raw Vulkan handles behind wgpu's device, and the functions loaded from
/// them.
#[cfg(all(feature = "ray_tracing", not(target_arch = "wasm32")))]
pub(crate) mod device;
/// The packed primary G-buffer layout and its CPU-side packing helpers.
#[cfg(all(feature = "ray_tracing", not(target_arch = "wasm32")))]
pub(crate) mod gbuffer;
/// The indirect lighting pass: the raw pipeline that fills each surface's
/// bounced radiance and its ambient occlusion.
#[cfg(all(feature = "ray_tracing", not(target_arch = "wasm32")))]
pub(crate) mod indirect_pass;
/// Buffers with an allocation of their own, for the uses wgpu's usage flags do
/// not cover.
#[cfg(all(feature = "ray_tracing", not(target_arch = "wasm32")))]
pub(crate) mod memory;
/// Last frame's model rows per entity, for the traced motion vectors.
#[cfg(all(feature = "ray_tracing", not(target_arch = "wasm32")))]
pub(crate) mod previous_transforms;
/// The primary G-buffer pass: the raw pipeline that traces the camera ray once
/// per pixel.
#[cfg(all(feature = "ray_tracing", not(target_arch = "wasm32")))]
pub(crate) mod primary_pass;
/// The reflection pass: the raw pipeline its dispatch is recorded with.
#[cfg(all(feature = "ray_tracing", not(target_arch = "wasm32")))]
pub(crate) mod reflection_pass;
/// The raw ray tracing pipeline whose dispatch fills each surface's shadow
/// mask.
#[cfg(all(feature = "ray_tracing", not(target_arch = "wasm32")))]
pub(crate) mod shadow_pass;
/// The temporal accumulation's pure helpers: history sizes, resets, camera
/// cuts, relights and the R2 sampling sequence.
#[cfg(all(feature = "ray_tracing", not(target_arch = "wasm32")))]
pub(crate) mod temporal;
/// The temporal accumulation compute pipelines and their parameters.
#[cfg(all(feature = "ray_tracing", not(target_arch = "wasm32")))]
pub(crate) mod temporal_pass;
/// The shared builder for every traced pass: pipeline, binding table, set
/// layout, pools and per-surface sets.
#[cfg(all(feature = "ray_tracing", not(target_arch = "wasm32")))]
pub(crate) mod trace_pipeline;

/// The acceleration structures the renderer builds alongside its meshes.
#[cfg(all(feature = "ray_tracing", not(target_arch = "wasm32")))]
pub(crate) use acceleration::RayTracingScene;

// =============================================================================
// Constants
// =============================================================================

/// Whether this build carries the `ray_tracing` feature.
pub(crate) const COMPILED: bool = cfg!(feature = "ray_tracing");

/// The provider's name, as its log line, its report row and the game's toggle use
/// it.
pub(crate) const PROVIDER_NAME: &str = "ray_tracing";

// =============================================================================
// Decision
// =============================================================================

/// Whether this run traces rays, and why not when it does not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Decision {
    /// The path runs: the device is opened with the ray tracing features.
    On,
    /// The path does not run: `gate` is the first gate that said no, and
    /// `reason` is what the startup line prints.
    Off {
        /// The gate that refused the path.
        gate: ProviderGate,
        /// The reason the startup line prints.
        reason: &'static str,
    },
}

impl Decision {
    /// The decision that `gate` refused the path for `reason`.
    fn off(gate: ProviderGate, reason: &'static str) -> Self {
        Self::Off { gate, reason }
    }

    /// The decision in the contract's own words, for the provider report.
    pub(crate) fn as_provider_decision(self) -> ProviderDecision {
        match self {
            Self::On => ProviderDecision::On,
            Self::Off { gate, reason } => ProviderDecision::off(gate, reason),
        }
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Decides whether the ray tracing path runs, from what the build and the
/// adapter offer.
///
/// The reasons are the ones the startup line prints, so they say what a person
/// can change: compile the feature, use Vulkan, or run on a driver that
/// supports the extension.
pub(crate) fn decide(
    compiled: bool,
    backend: wgpu::Backend,
    adapter_features: Features,
) -> Decision {
    if !compiled {
        return Decision::off(ProviderGate::Compile, "feature not compiled");
    }
    if backend != wgpu::Backend::Vulkan {
        return Decision::off(ProviderGate::Device, "not the Vulkan backend");
    }
    if !adapter_features.contains(device_features()) {
        return Decision::off(
            ProviderGate::Device,
            "adapter without the ray tracing extensions",
        );
    }
    Decision::On
}

/// What the provider says about itself, before there is a device to ask.
///
/// The features are named in words rather than as wgpu flags, because the
/// contract cannot name wgpu's types; the renderer maps the names back to the
/// device request.
pub(crate) fn declaration() -> ProviderDeclaration {
    ProviderDeclaration {
        name: PROVIDER_NAME.to_owned(),
        backend: ProviderBackend::Vulkan,
        device_features: vec![
            "experimental_ray_query".to_owned(),
            "experimental_ray_tracing_pipelines".to_owned(),
        ],
        provides: vec![
            Role::ShadowVisibility,
            Role::ReflectionColour,
            Role::AmbientOcclusion,
            Role::IndirectDiffuse,
        ],
        reads: Vec::new(),
        granularity: ProviderGranularity::PerView,
    }
}

/// The provider's declaration beside its own startup decision, which is what the
/// renderer's host takes for this provider.
pub(crate) fn probe(
    backend: wgpu::Backend,
    adapter_features: Features,
) -> crate::providers::ProviderProbe {
    crate::providers::ProviderProbe {
        declaration: declaration(),
        decision: decide(COMPILED, backend, adapter_features).as_provider_decision(),
    }
}

/// The device features the renderer adds when the path runs.
///
/// `EXPERIMENTAL_RAY_QUERY` gives wgpu's acceleration structures and the buffer
/// device addresses wgpu-hal allocates for them.
/// `EXPERIMENTAL_RAY_TRACING_PIPELINES` is what makes wgpu-hal enable the ray
/// tracing pipeline extension the raw passes are recorded with.
pub(crate) fn device_features() -> Features {
    Features::EXPERIMENTAL_RAY_QUERY | Features::EXPERIMENTAL_RAY_TRACING_PIPELINES
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_build_without_the_feature_says_so_before_anything_else() {
        assert_eq!(
            decide(false, wgpu::Backend::Vulkan, Features::all()),
            Decision::off(ProviderGate::Compile, "feature not compiled")
        );
    }

    #[test]
    fn another_backend_is_refused_and_a_vulkan_one_with_the_extensions_runs() {
        assert_eq!(
            decide(true, wgpu::Backend::Dx12, Features::all()),
            Decision::off(ProviderGate::Device, "not the Vulkan backend")
        );
        assert_eq!(
            decide(true, wgpu::Backend::Vulkan, Features::all()),
            Decision::On
        );
    }

    #[test]
    fn a_vulkan_adapter_without_the_extensions_says_which_part_is_missing() {
        assert_eq!(
            decide(
                true,
                wgpu::Backend::Vulkan,
                Features::EXPERIMENTAL_RAY_QUERY
            ),
            Decision::off(
                ProviderGate::Device,
                "adapter without the ray tracing extensions"
            )
        );
    }

    /// The provider states the names the renderer's host maps back to device
    /// features, and the roles it fills are the four the shaders read.
    #[test]
    fn the_declaration_names_the_features_and_the_roles_it_fills() {
        let declaration = declaration();
        assert_eq!(declaration.name, PROVIDER_NAME);
        assert_eq!(declaration.backend, ProviderBackend::Vulkan);
        assert_eq!(
            declaration.device_features,
            vec![
                "experimental_ray_query".to_owned(),
                "experimental_ray_tracing_pipelines".to_owned()
            ]
        );
        assert_eq!(
            declaration.provides,
            vec![
                Role::ShadowVisibility,
                Role::ReflectionColour,
                Role::AmbientOcclusion,
                Role::IndirectDiffuse,
            ]
        );
        assert!(declaration.reads.is_empty());
        assert_eq!(declaration.granularity, ProviderGranularity::PerView);
    }

    /// The provider's own decision becomes the report's, gate and reason both, so
    /// a refused path names the gate in the log.
    #[test]
    fn the_decision_becomes_the_reports_own_words() {
        assert_eq!(Decision::On.as_provider_decision(), ProviderDecision::On);
        let refused = Decision::off(ProviderGate::Device, "not the Vulkan backend");
        assert_eq!(
            refused.as_provider_decision(),
            ProviderDecision::off(ProviderGate::Device, "not the Vulkan backend")
        );
    }
}

/// The proof that wgpu 31's own ray tracing pipeline API runs the shadow
/// pass's stages, kept out of every build but a test one.
#[cfg(all(test, feature = "ray_tracing", not(target_arch = "wasm32")))]
mod ray_tracing_tests;
