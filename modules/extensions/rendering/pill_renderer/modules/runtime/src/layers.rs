//! The layers this renderer hosts: what they declare, which gate decides them,
//! and the report each of them leaves behind.
//!
//! # Responsibilities
//!
//! - Turn what every layer declares into one set of device requirements, before
//!   the device is created ([`LayerHost::requirements`]).
//! - Ask the compile, project and device gates once at startup, and the update
//!   gate once per frame ([`LayerHost::gate_update`]).
//! - Keep one row per layer and log one line per layer ([`LayerHost::log`]).
//!
//! # Design
//!
//! The vocabulary is the contract's (`pill_renderer_api::layers`); this module is
//! the GPU renderer's answer to it. A layer is asked about before there is a
//! device, so it hands in a [`LayerProbe`]: its declaration, and the decision its
//! own code took from the build and the adapter.
//!
//! Nothing here traces a ray or draws a pixel. A layer's work stays where it
//! already lived, and the host only decides whether it runs and says why not.
//! The gates are asked in order - compile, project, device, update - and the
//! first one that says no is the one the report and the log name.

// Standard library — none

// External crates
use pill_core::info;
use pill_core::telemetry::telemetry_target;
use pill_renderer_api::layers::{
    LayerDecision, LayerDeclaration, LayerGate, LayerReport, LayerToggles,
};
use wgpu::Features;

// =============================================================================
// Types
// =============================================================================

/// What one layer says about itself before the device exists.
pub(crate) struct LayerProbe {
    /// The layer's statement about itself.
    pub declaration: LayerDeclaration,
    /// What its own code and this adapter decided, including the gate that said
    /// no.
    pub decision: LayerDecision,
}

/// What the layers that can run ask of the device.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct DeviceRequirements {
    /// Every feature they ask for, taken together.
    pub features: Features,
    /// Whether any of them uses wgpu's experimental API, which the device
    /// cannot be asked for without the opt-in token.
    pub experimental: bool,
}

/// One layer the host keeps, with the two decisions the host owns.
struct HostedLayer {
    /// The layer's statement about itself.
    declaration: LayerDeclaration,
    /// The compile, project and device gates, asked once.
    startup: LayerDecision,
    /// The update gate, re-asked every frame the game's answer changes.
    update: LayerDecision,
}

/// Every layer the renderer hosts, gated and reported.
pub(crate) struct LayerHost {
    requirements: DeviceRequirements,
    layers: Vec<HostedLayer>,
    /// The finished commands the layers recorded for the frame in progress.
    ///
    /// A layer's work is recorded into its own encoder - wgpu refuses to mix
    /// raw and its own recording in one - and handed here, so the frame
    /// submits it at one point instead of each pass reaching the queue itself.
    pending: Vec<wgpu::CommandBuffer>,
}

// =============================================================================
// LayerHost
// =============================================================================

impl LayerHost {
    /// Takes the layers' probes and settles the gates that need no frame.
    pub(crate) fn new(probes: Vec<LayerProbe>) -> Self {
        let mut requirements = DeviceRequirements::default();
        let mut layers = Vec::with_capacity(probes.len());
        for probe in probes {
            let mut decision = probe.decision;
            // A layer is only ever asked of the device for what it can run, so a
            // refused layer's features are never requested.
            let mut wanted = DeviceRequirements::default();
            for name in &probe.declaration.device_features {
                match feature_from_name(name) {
                    Some(feature) => {
                        wanted.features |= feature;
                        if name.starts_with(EXPERIMENTAL_PREFIX) {
                            wanted.experimental = true;
                        }
                    }
                    // The declaration asked for something this renderer has no
                    // name for, so the layer cannot be given it: the device gate
                    // is where that belongs.
                    None => {
                        decision = LayerDecision::off(
                            LayerGate::Device,
                            format!("this renderer has no device feature named '{name}'"),
                        );
                    }
                }
            }
            if decision.is_on() {
                requirements.features |= wanted.features;
                requirements.experimental |= wanted.experimental;
            }
            layers.push(HostedLayer {
                declaration: probe.declaration,
                startup: decision,
                update: LayerDecision::On,
            });
        }
        Self {
            requirements,
            layers,
            pending: Vec::new(),
        }
    }

    /// Hands the host the commands a layer recorded for this frame.
    ///
    /// Only the layers this build carries record anything: a build without one
    /// submits an empty list and the frame draws exactly what it drew before.
    #[cfg(all(feature = "ray_tracing", not(target_arch = "wasm32")))]
    pub(crate) fn record(&mut self, encoder: wgpu::CommandEncoder) {
        self.pending.push(encoder.finish());
    }

    /// Submits what the layers recorded, in the order they recorded it.
    ///
    /// The renderer calls this once per surface frame, before the frame's own
    /// commands: one queue keeps the order the passes need, and one submission
    /// point is what makes a layer's dispatch part of the frame rather than a
    /// submit racing it from the middle of the surface's recording.
    pub(crate) fn submit(&mut self, queue: &wgpu::Queue) {
        if self.pending.is_empty() {
            return;
        }
        queue.submit(self.pending.drain(..));
    }

    /// What the layers that can run ask of the device.
    pub(crate) fn requirements(&self) -> DeviceRequirements {
        self.requirements
    }

    /// What `layer`'s own code and this device decided, or `None` when the
    /// renderer does not host a layer of that name.
    pub(crate) fn startup_decision(&self, layer: &str) -> Option<&LayerDecision> {
        self.layers
            .iter()
            .find(|hosted| hosted.declaration.name == layer)
            .map(|hosted| &hosted.startup)
    }

    /// Whether `layer` runs: it passed its startup gates and the game wants it.
    ///
    /// A layer the renderer does not host does not run, which keeps a caller
    /// that names a layer in a build without it working the same way.
    pub(crate) fn runs(&self, layer: &str) -> bool {
        self.layers
            .iter()
            .find(|hosted| hosted.declaration.name == layer)
            .is_some_and(|hosted| hosted.startup.is_on() && hosted.update.is_on())
    }

    /// Asks the update gate, and logs the line when the answer changes.
    ///
    /// The gate only speaks for a layer that passed its startup gates: a layer
    /// this build or this device refused stays refused whatever the game wants.
    /// A layer runs while any role it provides is wanted, and a role the game
    /// says nothing about stays wanted.
    pub(crate) fn gate_update(&mut self, layer: &str, toggles: &LayerToggles) {
        let Some(hosted) = self
            .layers
            .iter_mut()
            .find(|hosted| hosted.declaration.name == layer)
        else {
            return;
        };
        if !hosted.startup.is_on() {
            return;
        }
        let wanted = hosted
            .declaration
            .provides
            .iter()
            .any(|role| toggles.resolves(role.name(), true));
        let next = if wanted {
            LayerDecision::On
        } else {
            LayerDecision::off(LayerGate::Update, "the game turned it off this update")
        };
        if next == hosted.update {
            return;
        }
        hosted.update = next;
        log_decision(layer, hosted.declaration.granularity.name(), &hosted.update);
    }

    /// What the host decided about every layer, one row each.
    ///
    /// The update gate is the layer's answer once it passed its startup gates,
    /// and the startup decision is its answer until then.
    pub(crate) fn report(&self) -> LayerReport {
        let mut report = LayerReport::new();
        for hosted in &self.layers {
            let decision = if hosted.startup.is_on() {
                &hosted.update
            } else {
                &hosted.startup
            };
            report.record(hosted.declaration.name.clone(), decision.clone());
        }
        report
    }

    /// Logs one line per layer, naming the gate that refused it.
    pub(crate) fn log(&self) {
        let report = self.report();
        for row in report.rows() {
            let granularity = self
                .layers
                .iter()
                .find(|hosted| hosted.declaration.name == row.name)
                .map(|hosted| hosted.declaration.granularity.name())
                .unwrap_or("none");
            log_decision(row.name.as_str(), granularity, &row.decision);
        }
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// The prefix a device feature's name carries when wgpu counts it as
/// experimental.
const EXPERIMENTAL_PREFIX: &str = "experimental_";

/// The wgpu feature a declaration's plain name stands for, or `None` when this
/// renderer has no such feature.
///
/// The contract cannot name wgpu's types, so it names features in words; this is
/// the one place those words become something the device can be asked for.
fn feature_from_name(name: &str) -> Option<Features> {
    match name {
        "experimental_ray_query" => Some(Features::EXPERIMENTAL_RAY_QUERY),
        "experimental_ray_tracing_pipelines" => Some(Features::EXPERIMENTAL_RAY_TRACING_PIPELINES),
        _ => None,
    }
}

/// Logs one line for the layer `name`, naming the first gate that said no.
fn log_decision(name: &str, granularity: &str, decision: &LayerDecision) {
    match decision.reason() {
        None => info!(
            target: telemetry_target::RENDERING,
            layer = name,
            state = "on",
            granularity,
            "rendering layer"
        ),
        Some(reason) => info!(
            target: telemetry_target::RENDERING,
            layer = name,
            state = "off",
            gate = decision.gate().map(LayerGate::name).unwrap_or("none"),
            reason,
            "rendering layer"
        ),
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use pill_renderer_api::layers::{LayerBackend, LayerGranularity, Role};

    fn probe(name: &str, features: &[&str], decision: LayerDecision) -> LayerProbe {
        LayerProbe {
            declaration: LayerDeclaration {
                name: name.to_owned(),
                backend: LayerBackend::Vulkan,
                device_features: features.iter().map(|name| (*name).to_owned()).collect(),
                provides: vec![Role::ShadowVisibility],
                reads: Vec::new(),
                granularity: LayerGranularity::PerView,
            },
            decision,
        }
    }

    /// The device is only asked for what the layers that can run want, and any
    /// experimental name means the opt-in token is needed.
    #[test]
    fn the_requirements_are_the_union_of_the_layers_that_can_run() {
        let host = LayerHost::new(vec![
            probe("first", &["experimental_ray_query"], LayerDecision::On),
            probe(
                "second",
                &["experimental_ray_tracing_pipelines"],
                LayerDecision::Off {
                    gate: LayerGate::Device,
                    reason: "no such device".to_owned(),
                },
            ),
        ]);
        let requirements = host.requirements();
        assert_eq!(requirements.features, Features::EXPERIMENTAL_RAY_QUERY);
        assert!(requirements.experimental);
        assert!(!host.runs("second"));
    }

    /// A feature name this renderer cannot map refuses the layer at the device
    /// gate and says which name it did not know.
    #[test]
    fn a_feature_name_this_renderer_does_not_know_refuses_the_layer() {
        let host = LayerHost::new(vec![probe("odd", &["subgroup_matrix"], LayerDecision::On)]);
        let decision = host.startup_decision("odd").expect("the layer is hosted");
        assert_eq!(decision.gate(), Some(LayerGate::Device));
        assert!(decision
            .reason()
            .unwrap_or_default()
            .contains("subgroup_matrix"));
        assert!(!host.runs("odd"));
        assert_eq!(host.requirements(), DeviceRequirements::default());
    }

    /// The game's answer decides the update gate, silence keeps the layer on, and
    /// a layer the device refused stays refused whatever the game wants.
    #[test]
    fn the_update_gate_follows_the_game_and_cannot_revive_a_refused_layer() {
        let mut host = LayerHost::new(vec![
            probe("live", &[], LayerDecision::On),
            probe(
                "refused",
                &[],
                LayerDecision::Off {
                    gate: LayerGate::Compile,
                    reason: "feature not compiled".to_owned(),
                },
            ),
        ]);
        assert!(host.runs("live"), "silence keeps the layer on");

        // Every layer in these tests provides `ShadowVisibility`, so one role's
        // answer speaks for all of them.
        let mut toggles = LayerToggles::new();
        toggles.set(Role::ShadowVisibility.name(), false);
        host.gate_update("live", &toggles);
        host.gate_update("refused", &toggles);
        assert!(!host.runs("live"));
        assert!(!host.runs("refused"));
        assert_eq!(
            host.startup_decision("refused")
                .and_then(LayerDecision::gate),
            Some(LayerGate::Compile)
        );
        assert_eq!(host.report().rows().len(), 2, "one row per layer");
    }

    /// A layer runs while any role it provides is wanted: one role switched off
    /// does not stop a layer that still has another to fill.
    #[test]
    fn a_layer_runs_while_any_provided_role_is_wanted() {
        let mut host = LayerHost::new(vec![LayerProbe {
            declaration: LayerDeclaration {
                provides: vec![Role::ShadowVisibility, Role::ReflectionColour],
                ..LayerDeclaration::new("both", Vec::new())
            },
            decision: LayerDecision::On,
        }]);
        let mut toggles = LayerToggles::new();
        toggles.set(Role::ShadowVisibility.name(), false);
        host.gate_update("both", &toggles);
        assert!(host.runs("both"), "one role is still wanted");

        toggles.set(Role::ReflectionColour.name(), false);
        host.gate_update("both", &toggles);
        assert!(!host.runs("both"), "no role is wanted");
    }
}
