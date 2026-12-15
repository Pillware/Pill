//! The providers this renderer hosts: what they declare, which gate decides them,
//! and the report each of them leaves behind.
//!
//! # Responsibilities
//!
//! - Turn what every provider declares into one set of device requirements, before
//!   the device is created ([`ProviderHost::requirements`]).
//! - Ask the compile, project and device gates once at startup, and the update
//!   gate once per frame ([`ProviderHost::ask_update_gate`]).
//! - Keep one row per provider and log one line per provider ([`ProviderHost::log`]).
//!
//! # Design
//!
//! The vocabulary is the contract's (`pill_renderer_api::providers`); this module is
//! the GPU renderer's answer to it. A provider is asked about before there is a
//! device, so it hands in a [`ProviderProbe`]: its declaration, and the decision its
//! own code took from the build and the adapter.
//!
//! Nothing here traces a ray or draws a pixel. A provider's work stays where it
//! already lived, and the host only decides whether it runs and says why not.
//! The gates are asked in order - compile, project, device, update - and the
//! first one that says no is the one the report and the log name.

/// Hardware ray tracing: whether this build, this machine and this run can
/// trace rays, and the device features the path asks for.
pub(crate) mod ray_tracing;

// Standard library — none

// External crates
use pill_core::info;
use pill_core::telemetry::telemetry_target;
use pill_renderer_api::providers::{
    ProviderDecision, ProviderDeclaration, ProviderGate, ProviderReport, ProviderToggles,
};
use wgpu::Features;

// =============================================================================
// Types
// =============================================================================

/// What one provider says about itself before the device exists.
pub(crate) struct ProviderProbe {
    /// The provider's statement about itself.
    pub declaration: ProviderDeclaration,
    /// What its own code and this adapter decided, including the gate that said
    /// no.
    pub decision: ProviderDecision,
}

/// What the providers that can run ask of the device.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct DeviceRequirements {
    /// Every feature they ask for, taken together.
    pub features: Features,
    /// Whether any of them uses wgpu's experimental API, which the device
    /// cannot be asked for without the opt-in token.
    pub has_experimental_feature: bool,
}

/// One provider the host keeps, with the two decisions the host owns.
struct HostedProvider {
    /// The provider's statement about itself.
    declaration: ProviderDeclaration,
    /// The compile, project and device gates, asked once.
    startup: ProviderDecision,
    /// The update gate, re-asked every frame the game's answer changes.
    update: ProviderDecision,
}

/// Every provider the renderer hosts, gated and reported.
pub(crate) struct ProviderHost {
    requirements: DeviceRequirements,
    providers: Vec<HostedProvider>,
    /// The finished commands the providers recorded for the frame in progress.
    ///
    /// A provider's work is recorded into its own encoder - wgpu refuses to mix
    /// raw and its own recording in one - and handed here, so the frame
    /// submits it at one point instead of each pass reaching the queue itself.
    pending_command_buffers: Vec<wgpu::CommandBuffer>,
}

// =============================================================================
// ProviderHost
// =============================================================================

impl ProviderHost {
    /// Takes the providers' probes and settles the gates that need no frame.
    pub(crate) fn new(probes: Vec<ProviderProbe>) -> Self {
        let mut requirements = DeviceRequirements::default();
        let mut providers = Vec::with_capacity(probes.len());
        for probe in probes {
            let mut decision = probe.decision;
            // A provider is only ever asked of the device for what it can run, so a
            // refused provider's features are never requested.
            let mut wanted_requirements = DeviceRequirements::default();
            for feature_name in &probe.declaration.device_features {
                match feature_from_name(feature_name) {
                    Some(feature) => {
                        wanted_requirements.features |= feature;
                        if feature_name.starts_with(EXPERIMENTAL_PREFIX) {
                            wanted_requirements.has_experimental_feature = true;
                        }
                    }
                    // The declaration asked for something this renderer has no
                    // name for, so the provider cannot be given it: the device gate
                    // is where that belongs.
                    None => {
                        decision = ProviderDecision::off(
                            ProviderGate::Device,
                            format!("this renderer has no device feature named '{feature_name}'"),
                        );
                    }
                }
            }
            if decision.is_on() {
                requirements.features |= wanted_requirements.features;
                requirements.has_experimental_feature |=
                    wanted_requirements.has_experimental_feature;
            }
            providers.push(HostedProvider {
                declaration: probe.declaration,
                startup: decision,
                update: ProviderDecision::On,
            });
        }
        Self {
            requirements,
            providers,
            pending_command_buffers: Vec::new(),
        }
    }

    /// Hands the host the commands a provider recorded for this frame.
    ///
    /// Only the providers this build carries record anything: a build without one
    /// submits an empty list and the frame draws exactly what it drew before.
    #[cfg(ray_tracing_enabled)]
    pub(crate) fn record_provider_commands(&mut self, encoder: wgpu::CommandEncoder) {
        self.pending_command_buffers.push(encoder.finish());
    }

    /// Submits what the providers recorded, in the order they recorded it.
    ///
    /// The renderer calls this once per surface frame, before the frame's own
    /// commands: one queue keeps the order the passes need, and one submission
    /// point is what makes a provider's dispatch part of the frame rather than a
    /// submit racing it from the middle of the surface's recording.
    pub(crate) fn submit_recorded_commands(&mut self, queue: &wgpu::Queue) {
        if self.pending_command_buffers.is_empty() {
            return;
        }
        queue.submit(self.pending_command_buffers.drain(..));
    }

    /// What the providers that can run ask of the device.
    pub(crate) fn requirements(&self) -> DeviceRequirements {
        self.requirements
    }

    /// What `provider_name`'s own code and this device decided, or `None` when
    /// the renderer does not host a provider of that name.
    pub(crate) fn startup_decision(&self, provider_name: &str) -> Option<&ProviderDecision> {
        self.providers
            .iter()
            .find(|hosted_provider| hosted_provider.declaration.name == provider_name)
            .map(|hosted_provider| &hosted_provider.startup)
    }

    /// Whether `provider_name` runs: it passed its startup gates and the game
    /// wants it.
    ///
    /// A provider the renderer does not host does not run, which keeps a caller
    /// that names a provider in a build without it working the same way.
    pub(crate) fn runs(&self, provider_name: &str) -> bool {
        self.providers
            .iter()
            .find(|hosted_provider| hosted_provider.declaration.name == provider_name)
            .is_some_and(|hosted_provider| {
                hosted_provider.startup.is_on() && hosted_provider.update.is_on()
            })
    }

    /// Asks the update gate, and logs the line when the answer changes.
    ///
    /// The gate only speaks for a provider that passed its startup gates: a provider
    /// this build or this device refused stays refused whatever the game wants.
    /// A provider runs while any role it provides is wanted, and a role the game
    /// says nothing about stays wanted.
    pub(crate) fn ask_update_gate(&mut self, provider_name: &str, toggles: &ProviderToggles) {
        let Some(hosted_provider) = self
            .providers
            .iter_mut()
            .find(|hosted_provider| hosted_provider.declaration.name == provider_name)
        else {
            return;
        };
        if !hosted_provider.startup.is_on() {
            return;
        }
        let wanted = hosted_provider
            .declaration
            .provides
            .iter()
            .any(|role| toggles.resolves(role.name(), true));
        let next_update_decision = if wanted {
            ProviderDecision::On
        } else {
            ProviderDecision::off(ProviderGate::Update, "the game turned it off this update")
        };
        if next_update_decision == hosted_provider.update {
            return;
        }
        hosted_provider.update = next_update_decision;
        log_decision(
            provider_name,
            hosted_provider.declaration.granularity.name(),
            &hosted_provider.update,
        );
    }

    /// What the host decided about every provider, one row each.
    ///
    /// The update gate is the provider's answer once it passed its startup gates,
    /// and the startup decision is its answer until then.
    pub(crate) fn report(&self) -> ProviderReport {
        let mut report = ProviderReport::new();
        for hosted_provider in &self.providers {
            let decision = if hosted_provider.startup.is_on() {
                &hosted_provider.update
            } else {
                &hosted_provider.startup
            };
            report.record(hosted_provider.declaration.name.clone(), decision.clone());
        }
        report
    }

    /// Logs one line per provider, naming the gate that refused it.
    pub(crate) fn log(&self) {
        let report = self.report();
        for row in report.rows() {
            let granularity = self
                .providers
                .iter()
                .find(|hosted_provider| hosted_provider.declaration.name == row.name)
                .map(|hosted_provider| hosted_provider.declaration.granularity.name())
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
fn feature_from_name(feature_name: &str) -> Option<Features> {
    match feature_name {
        "experimental_ray_query" => Some(Features::EXPERIMENTAL_RAY_QUERY),
        "experimental_ray_tracing_pipelines" => Some(Features::EXPERIMENTAL_RAY_TRACING_PIPELINES),
        _ => None,
    }
}

/// Logs one line for the provider `provider_name`, naming the first gate that said no.
fn log_decision(provider_name: &str, granularity: &str, decision: &ProviderDecision) {
    match decision.reason() {
        None => info!(
            target: telemetry_target::RENDERING,
            provider = provider_name,
            state = "on",
            granularity,
            "rendering provider"
        ),
        Some(reason) => info!(
            target: telemetry_target::RENDERING,
            provider = provider_name,
            state = "off",
            gate = decision.gate().map(ProviderGate::name).unwrap_or("none"),
            reason,
            "rendering provider"
        ),
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use pill_renderer_api::providers::{ProviderBackend, ProviderGranularity, Role};

    fn probe(provider_name: &str, features: &[&str], decision: ProviderDecision) -> ProviderProbe {
        ProviderProbe {
            declaration: ProviderDeclaration {
                name: provider_name.to_owned(),
                backend: ProviderBackend::Vulkan,
                device_features: features
                    .iter()
                    .map(|feature_name| (*feature_name).to_owned())
                    .collect(),
                provides: vec![Role::ShadowVisibility],
                reads: Vec::new(),
                granularity: ProviderGranularity::PerView,
            },
            decision,
        }
    }

    /// The device is only asked for what the providers that can run want, and any
    /// experimental name means the opt-in token is needed.
    #[test]
    fn the_requirements_are_the_union_of_the_providers_that_can_run() {
        let host = ProviderHost::new(vec![
            probe("first", &["experimental_ray_query"], ProviderDecision::On),
            probe(
                "second",
                &["experimental_ray_tracing_pipelines"],
                ProviderDecision::Off {
                    gate: ProviderGate::Device,
                    reason: "no such device".to_owned(),
                },
            ),
        ]);
        let requirements = host.requirements();
        assert_eq!(requirements.features, Features::EXPERIMENTAL_RAY_QUERY);
        assert!(requirements.has_experimental_feature);
        assert!(!host.runs("second"));
    }

    /// A feature name this renderer cannot map refuses the provider at the device
    /// gate and says which name it did not know.
    #[test]
    fn a_feature_name_this_renderer_does_not_know_refuses_the_provider() {
        let host = ProviderHost::new(vec![probe(
            "odd",
            &["subgroup_matrix"],
            ProviderDecision::On,
        )]);
        let decision = host
            .startup_decision("odd")
            .expect("the provider is hosted");
        assert_eq!(decision.gate(), Some(ProviderGate::Device));
        assert!(decision
            .reason()
            .unwrap_or_default()
            .contains("subgroup_matrix"));
        assert!(!host.runs("odd"));
        assert_eq!(host.requirements(), DeviceRequirements::default());
    }

    /// The game's answer decides the update gate, silence keeps the provider on, and
    /// a provider the device refused stays refused whatever the game wants.
    #[test]
    fn the_update_gate_follows_the_game_and_cannot_revive_a_refused_provider() {
        let mut host = ProviderHost::new(vec![
            probe("live", &[], ProviderDecision::On),
            probe(
                "refused",
                &[],
                ProviderDecision::Off {
                    gate: ProviderGate::Compile,
                    reason: "feature not compiled".to_owned(),
                },
            ),
        ]);
        assert!(host.runs("live"), "silence keeps the provider on");

        // Every provider in these tests provides `ShadowVisibility`, so one role's
        // answer speaks for all of them.
        let mut toggles = ProviderToggles::new();
        toggles.set(Role::ShadowVisibility.name(), false);
        host.ask_update_gate("live", &toggles);
        host.ask_update_gate("refused", &toggles);
        assert!(!host.runs("live"));
        assert!(!host.runs("refused"));
        assert_eq!(
            host.startup_decision("refused")
                .and_then(ProviderDecision::gate),
            Some(ProviderGate::Compile)
        );
        assert_eq!(host.report().rows().len(), 2, "one row per provider");
    }

    /// A provider runs while any role it provides is wanted: one role switched off
    /// does not stop a provider that still has another to fill.
    #[test]
    fn a_provider_runs_while_any_provided_role_is_wanted() {
        let mut host = ProviderHost::new(vec![ProviderProbe {
            declaration: ProviderDeclaration {
                provides: vec![Role::ShadowVisibility, Role::ReflectionColour],
                ..ProviderDeclaration::new("both", Vec::new())
            },
            decision: ProviderDecision::On,
        }]);
        let mut toggles = ProviderToggles::new();
        toggles.set(Role::ShadowVisibility.name(), false);
        host.ask_update_gate("both", &toggles);
        assert!(host.runs("both"), "one role is still wanted");

        toggles.set(Role::ReflectionColour.name(), false);
        host.ask_update_gate("both", &toggles);
        assert!(!host.runs("both"), "no role is wanted");
    }
}
