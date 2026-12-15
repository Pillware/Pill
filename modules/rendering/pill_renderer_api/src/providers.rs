//! The roles a rendering provider can fill, what a provider declares, the gates
//! it passes through, and the report it leaves behind.
//!
//! # Responsibilities
//!
//! - Name the roles ([`Role`]) and the value a shader uses when no provider
//!   supplies one ([`RoleStandIn`]).
//! - Describe what a provider states before a graphics device exists
//!   ([`ProviderDeclaration`]): its name, the backend it needs, the device features
//!   it wants, the roles it fills and reads, and how finely it can work.
//! - Carry the game's per-update answer for what each provider supplies
//!   ([`ProviderToggles`]).
//! - Record which gate decided a provider runs or not ([`ProviderGate`],
//!   [`ProviderDecision`]) and collect one row per provider ([`ProviderReport`]).
//!
//! # Design
//!
//! This is vocabulary, not machinery. It holds no handle, names no graphics
//! library and does nothing. `pill_rendering_core` gives each role its binding
//! in the camera bind group, a renderer's own module gates the providers against
//! its device, and this crate is only where the two meet so both speak the same
//! names.
//!
//! A provider's device features are plain names rather than a GPU library's
//! feature set, for the same reason: the contract cannot depend on wgpu, and a
//! renderer that draws on the CPU has no device features at all. A GPU renderer
//! maps a name to what it has, and reports the gate with the reason when it
//! cannot.
//!
//! Every role has a stand-in, so a shader always has a value to draw with. When
//! no provider filled a role, the role's parameters say so and the shader uses
//! the stand-in instead of reading the role's buffer. The stand-ins are the
//! values the shaders fall back to with no provider: a fully lit mask, and black
//! reflections.

// Standard library
use std::collections::BTreeMap;

// =============================================================================
// Role
// =============================================================================

/// A value a rendering provider can supply for the lit shaders to read.
///
/// A role names the question, not the technique that answers it. A
/// `ShadowVisibility` may come from traced rays, from a shadow map, or from no
/// provider at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Role {
    /// How much of each directional light reaches each pixel, one channel per
    /// light.
    ShadowVisibility,
    /// What a smooth, metallic pixel reflects.
    ReflectionColour,
    /// How much indirect light reaches each pixel, in creases and under edges.
    AmbientOcclusion,
    /// Light bounced back onto a diffuse surface.
    IndirectDiffuse,
    /// Light bounced back onto a glossy surface.
    IndirectSpecular,
    /// The picture the post-processing passes read at display size.
    UpscaledColour,
    /// Which lights reach a drawable or a pixel.
    ///
    /// A planning role. It is answered while the rendering chain is planned, not written
    /// per pixel.
    LightSelection,
    /// Which instance slots each view draws.
    ///
    /// A planning role, for the same reason as [`Self::LightSelection`].
    VisibleInstanceSet,
}

impl Role {
    /// Every role, in binding order.
    ///
    /// The roles a shader reads come first, in the order their bindings take in
    /// the camera bind group, so this list reads the same way the shader sources
    /// do.
    pub const ALL: [Self; 8] = [
        Self::ShadowVisibility,
        Self::ReflectionColour,
        Self::AmbientOcclusion,
        Self::IndirectDiffuse,
        Self::IndirectSpecular,
        Self::UpscaledColour,
        Self::LightSelection,
        Self::VisibleInstanceSet,
    ];

    /// The role's name, which keys the game's provider toggles.
    pub fn name(self) -> &'static str {
        match self {
            Self::ShadowVisibility => "shadow_visibility",
            Self::ReflectionColour => "reflection_colour",
            Self::AmbientOcclusion => "ambient_occlusion",
            Self::IndirectDiffuse => "indirect_diffuse",
            Self::IndirectSpecular => "indirect_specular",
            Self::UpscaledColour => "upscaled_colour",
            Self::LightSelection => "light_selection",
            Self::VisibleInstanceSet => "visible_instance_set",
        }
    }

    /// Whether the role is answered while the rendering chain is planned, before
    /// any pixel is written.
    pub fn is_planning(self) -> bool {
        matches!(self, Self::LightSelection | Self::VisibleInstanceSet)
    }

    /// What a shader uses for this role when no provider supplies it.
    pub fn stand_in(self) -> RoleStandIn {
        match self {
            Self::ShadowVisibility => RoleStandIn::Lit,
            Self::ReflectionColour | Self::IndirectDiffuse | Self::IndirectSpecular => {
                RoleStandIn::Black
            }
            Self::AmbientOcclusion => RoleStandIn::Clear,
            Self::UpscaledColour => RoleStandIn::NativePicture,
            Self::LightSelection | Self::VisibleInstanceSet => RoleStandIn::Planning,
        }
    }
}

// =============================================================================
// RoleStandIn
// =============================================================================

/// The value a shader uses for a role that no provider supplied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoleStandIn {
    /// Every pixel reads `1.0`: the light reaches all of it.
    Lit,
    /// Every pixel reads `0.0`, so nothing is reflected and the surface keeps
    /// its own shading.
    Black,
    /// Every pixel reads `1.0`, so nothing is darkened.
    Clear,
    /// The rendering chain's own picture at native size, which is what a project without
    /// an upscaler draws anyway.
    NativePicture,
    /// No per-pixel value: the role is answered while the rendering chain is planned.
    Planning,
}

impl RoleStandIn {
    /// The number the shader uses per pixel, for the stand-ins that are one
    /// value.
    ///
    /// Returns `None` for a planning role and for a picture that only a
    /// provider can produce.
    pub fn scalar(self) -> Option<f32> {
        match self {
            Self::Lit | Self::Clear => Some(1.0),
            Self::Black => Some(0.0),
            Self::NativePicture | Self::Planning => None,
        }
    }

    /// The stand-in in words, for a report a person reads.
    pub fn describe(self) -> &'static str {
        match self {
            Self::Lit => "fully lit",
            Self::Black => "black",
            Self::Clear => "nothing darkened",
            Self::NativePicture => "the rendering chain's picture at native size",
            Self::Planning => "answered before the rendering chain is planned",
        }
    }
}

// =============================================================================
// ProviderBackend / ProviderGranularity / ProviderDeclaration
// =============================================================================

/// The backend a provider's code runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProviderBackend {
    /// Runs wherever the renderer runs.
    #[default]
    Any,
    /// Needs the renderer's Vulkan backend.
    Vulkan,
}

impl ProviderBackend {
    /// The backend's name, as a plain word a person reads.
    pub fn name(self) -> &'static str {
        match self {
            Self::Any => "any",
            Self::Vulkan => "vulkan",
        }
    }
}

/// How finely a provider can answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProviderGranularity {
    /// One answer per update, for everything in that update.
    PerUpdate,
    /// One answer per view, with its own screen-sized buffers.
    #[default]
    PerView,
    /// One answer per drawable, so a small device can degrade one asset at a
    /// time.
    PerDrawable,
}

impl ProviderGranularity {
    /// The granularity's name, as a log line spells it.
    pub fn name(self) -> &'static str {
        match self {
            Self::PerUpdate => "per_update",
            Self::PerView => "per_view",
            Self::PerDrawable => "per_drawable",
        }
    }
}

/// What a provider states about itself before a graphics device exists.
///
/// The declaration is separate from the provider because the device is created
/// with the features the providers need. The answer therefore has to exist
/// before there is a device to ask.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProviderDeclaration {
    /// The provider's name, which its log line prints.
    pub name: String,
    /// The backend its code needs.
    pub backend: ProviderBackend,
    /// The device features it asks for, each written as a plain name.
    pub device_features: Vec<String>,
    /// The roles it fills.
    pub provides: Vec<Role>,
    /// The roles it reads, which another provider has to have filled already.
    pub reads: Vec<Role>,
    /// How finely it can answer.
    pub granularity: ProviderGranularity,
}

impl ProviderDeclaration {
    /// A declaration for a provider called `name` that runs anywhere and fills
    /// `provides`.
    ///
    /// Everything else starts empty, the backend is [`ProviderBackend::Any`] and
    /// the granularity is [`ProviderGranularity::PerView`]. A provider states
    /// what it needs on top of this.
    pub fn new(name: impl Into<String>, provides: Vec<Role>) -> Self {
        Self {
            name: name.into(),
            provides,
            ..Self::default()
        }
    }
}

// =============================================================================
// ProviderGate / ProviderDecision
// =============================================================================

/// The gates a provider passes through, in the order the host asks them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderGate {
    /// Is the provider's code in this build?
    Compile,
    /// Did this project ask for it?
    Project,
    /// Can this device run it?
    Device,
    /// Does the game want it this update?
    Update,
}

impl ProviderGate {
    /// The gate's name, as the log line spells it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Compile => "compile",
            Self::Project => "project",
            Self::Device => "device",
            Self::Update => "update",
        }
    }
}

/// Whether a provider runs this update, and which gate said no.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderDecision {
    /// The provider runs.
    On,
    /// The provider does not run, and this gate is why.
    Off {
        /// The first gate that answered no.
        gate: ProviderGate,
        /// Why it answered no, in words a person reads in the log.
        reason: String,
    },
}

impl ProviderDecision {
    /// Returns the decision that `gate` turned the provider off for `reason`.
    pub fn off(gate: ProviderGate, reason: impl Into<String>) -> Self {
        Self::Off {
            gate,
            reason: reason.into(),
        }
    }

    /// Whether the provider runs.
    pub fn is_on(&self) -> bool {
        matches!(self, Self::On)
    }

    /// The reason it does not run, or `None` when it does.
    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::On => None,
            Self::Off { reason, .. } => Some(reason.as_str()),
        }
    }

    /// The gate that turned it off, or `None` when it runs.
    pub fn gate(&self) -> Option<ProviderGate> {
        match self {
            Self::On => None,
            Self::Off { gate, .. } => Some(*gate),
        }
    }
}

// =============================================================================
// ProviderToggles
// =============================================================================

/// The game's answer for what a provider supplies this update.
///
/// The answer travels in the render frame, so the renderer never reads the world
/// for it and a project can drop a provider for speed without rebuilding
/// anything. The host keys each answer by role name, and a role the game says
/// nothing about stays wanted, so a provider nobody switched off keeps running.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProviderToggles {
    /// One answer per role the game has an opinion about.
    enabled_by_role: BTreeMap<String, bool>,
}

impl ProviderToggles {
    /// A toggle set in which the game has not said anything yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets what the game wants for the role named `provider`.
    pub fn set(&mut self, provider: impl Into<String>, enabled: bool) {
        self.enabled_by_role.insert(provider.into(), enabled);
    }

    /// What the game wants for the role `provider`, or `None` when it said
    /// nothing.
    pub fn get(&self, provider: &str) -> Option<bool> {
        self.enabled_by_role.get(provider).copied()
    }

    /// Whether the role `provider` is wanted, using `default` when the game said
    /// nothing.
    pub fn resolves(&self, provider: &str, default: bool) -> bool {
        self.get(provider).unwrap_or(default)
    }

    /// Every role the game has an opinion about, with its answer, in name order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, bool)> {
        self.enabled_by_role
            .iter()
            .map(|(provider, enabled)| (provider.as_str(), *enabled))
    }

    /// Whether the game has said nothing about any role.
    pub fn is_empty(&self) -> bool {
        self.enabled_by_role.is_empty()
    }
}

// =============================================================================
// ProviderReport
// =============================================================================

/// One row of the report: a provider and what was decided about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderReportRow {
    /// The provider's name.
    pub name: String,
    /// Whether it ran, and which gate said no when it did not.
    pub decision: ProviderDecision,
}

/// What the host decided about every provider, one row each.
///
/// The host logs a row per provider, so a run that expected a provider and did not get
/// it can read which gate refused it and why.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProviderReport {
    /// One row per provider, in the order the host asked about them.
    rows: Vec<ProviderReportRow>,
}

impl ProviderReport {
    /// A report with no rows yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Records what was decided about `name`.
    pub fn record(&mut self, name: impl Into<String>, decision: ProviderDecision) {
        self.rows.push(ProviderReportRow {
            name: name.into(),
            decision,
        });
    }

    /// Every row, in the order they were recorded.
    pub fn rows(&self) -> &[ProviderReportRow] {
        &self.rows
    }

    /// The names of the providers that run.
    pub fn enabled(&self) -> impl Iterator<Item = &str> {
        self.rows
            .iter()
            .filter(|row| row.decision.is_on())
            .map(|row| row.name.as_str())
    }

    /// What was decided about `provider`, if it was reported.
    pub fn decision(&self, provider: &str) -> Option<&ProviderDecision> {
        self.rows
            .iter()
            .find(|row| row.name == provider)
            .map(|row| &row.decision)
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// Every role has a name and a stand-in, and the two planning roles are the
    /// ones answered before the rendering chain is planned.
    #[test]
    fn every_role_names_itself_and_its_stand_in() {
        for role in Role::ALL {
            assert!(!role.name().is_empty());
            assert_eq!(role.is_planning(), role.stand_in() == RoleStandIn::Planning);
        }
        assert_eq!(
            Role::ShadowVisibility.stand_in().scalar(),
            Some(1.0),
            "an unfilled mask reads as fully lit"
        );
        assert_eq!(
            Role::ReflectionColour.stand_in().scalar(),
            Some(0.0),
            "an unfilled reflection is black"
        );
    }

    /// The mask and the reflection colour use the values the shaders fall back
    /// to with no provider, so binding them changes no pixel.
    #[test]
    fn the_two_bound_roles_keep_the_values_the_shaders_use() {
        assert_eq!(Role::ShadowVisibility.stand_in(), RoleStandIn::Lit);
        assert_eq!(Role::ReflectionColour.stand_in(), RoleStandIn::Black);
        assert_eq!(RoleStandIn::Lit.describe(), "fully lit");
    }

    /// A declaration states its provider and leaves the rest empty or at its
    /// defaults, so a provider only writes what it needs on top.
    #[test]
    fn a_declaration_starts_at_its_defaults() {
        let declaration = ProviderDeclaration::new(
            "ray_tracing",
            vec![Role::ShadowVisibility, Role::ReflectionColour],
        );
        assert_eq!(declaration.name, "ray_tracing");
        assert_eq!(declaration.backend, ProviderBackend::Any);
        assert_eq!(declaration.granularity, ProviderGranularity::PerView);
        assert!(declaration.device_features.is_empty());
        assert!(declaration.reads.is_empty());
        assert_eq!(declaration.provides.len(), 2);
    }

    /// A decision carries the gate and the reason, in the shape the log line
    /// prints.
    #[test]
    fn a_decision_carries_the_gate_and_its_reason() {
        let refused = ProviderDecision::off(ProviderGate::Device, "adapter without tracing");
        assert!(!refused.is_on());
        assert_eq!(refused.gate(), Some(ProviderGate::Device));
        assert_eq!(refused.reason(), Some("adapter without tracing"));
        assert_eq!(ProviderDecision::On.gate(), None);
        assert_eq!(ProviderGate::Device.name(), "device");
    }

    /// A name the game says nothing about keeps the default passed in, and one
    /// it names follows the game.
    #[test]
    fn the_toggles_keep_the_default_where_the_game_says_nothing() {
        let mut toggles = ProviderToggles::new();
        assert!(toggles.is_empty());
        assert!(toggles.resolves("ray_tracing", true));
        assert!(!toggles.resolves("ray_tracing", false));

        toggles.set("ray_tracing", false);
        assert_eq!(toggles.get("ray_tracing"), Some(false));
        assert!(!toggles.resolves("ray_tracing", true));
        assert_eq!(toggles.iter().collect::<Vec<_>>(), [("ray_tracing", false)]);
    }

    /// The report holds one row per provider and names the ones that run.
    #[test]
    fn the_report_names_the_providers_that_run_and_the_gate_that_stopped_the_rest() {
        let mut report = ProviderReport::new();
        report.record("ray_tracing", ProviderDecision::On);
        report.record(
            "shadow_maps",
            ProviderDecision::off(ProviderGate::Compile, "feature not compiled"),
        );

        assert_eq!(report.enabled().collect::<Vec<_>>(), ["ray_tracing"]);
        assert_eq!(
            report
                .decision("shadow_maps")
                .and_then(ProviderDecision::reason),
            Some("feature not compiled")
        );
        assert_eq!(report.rows().len(), 2);
    }
}
