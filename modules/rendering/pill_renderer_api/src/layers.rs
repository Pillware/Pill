//! The roles a rendering layer fills, what a layer declares, the gates it
//! passes through and the report it leaves behind.
//!
//! # Responsibilities
//!
//! - Name the roles ([`Role`]) and the value a shader reads when no layer
//!   supplies one ([`RoleStandIn`]).
//! - Describe what a layer states before a graphics device exists
//!   ([`LayerDeclaration`]): its name, the backend it needs, the device features
//!   it wants, the roles it fills and reads, and how finely it can work.
//! - Carry the game's per-update answer for each layer ([`LayerToggles`]).
//! - Record which gate decided a layer runs or not ([`LayerGate`],
//!   [`LayerDecision`]) and collect one row per layer ([`LayerReport`]).
//!
//! # Design
//!
//! This is vocabulary, not machinery. It holds no handle, names no graphics
//! library and does nothing: `pill_rendering_core` resolves roles and orders
//! layers, a renderer's own module gates them against its device, and this
//! crate is only where the two meet so both speak the same names.
//!
//! A layer's device features are plain names rather than a GPU library's
//! feature set, for the same reason: the contract cannot depend on wgpu, and a
//! processor renderer has no device features at all. A GPU renderer maps a name
//! to what it has, and reports the gate with the reason when it cannot.
//!
//! Every role has a stand-in, so a shader reads one binding whether a layer ran
//! or not and never branches on it. The stand-ins are the values the shaders
//! already fall back to: a fully lit mask, and black reflections.

// Standard library
use std::collections::BTreeMap;

// =============================================================================
// Role
// =============================================================================

/// A value a rendering layer can supply for the lit shaders to read.
///
/// A role names the question, never the technique that answers it: a
/// `ShadowVisibility` may come from traced rays, from a shadow map or from
/// nothing at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Role {
    /// How much of the key light reaches each pixel.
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
    /// A planning role: it is answered before the chain is planned, not written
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
    /// The order is the contract: a GPU renderer binds the roles in a fixed
    /// place in the camera bind group, so this list is also the order a shader
    /// source sees them in.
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

    /// The role's name, as a log line and a shader source spell it.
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

    /// Whether the role is answered before the chain is planned, rather than
    /// written per pixel.
    pub fn is_planning(self) -> bool {
        matches!(self, Self::LightSelection | Self::VisibleInstanceSet)
    }

    /// What a shader reads for this role when no layer supplies it.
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

/// The value a shader reads for a role no layer supplied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoleStandIn {
    /// One `1.0` per pixel: the light reaches everything.
    Lit,
    /// One `0.0` per pixel, which reads as black: the surface keeps its own
    /// shading.
    Black,
    /// One `1.0` per pixel: nothing is darkened.
    Clear,
    /// The chain's own picture at native size, which is what a project without
    /// an upscaler already draws.
    NativePicture,
    /// No value per pixel: a planning role answered before the chain is planned.
    Planning,
}

impl RoleStandIn {
    /// The value written per pixel, for the roles that hold one.
    ///
    /// Returns `None` for a planning role and for a picture a layer has to
    /// produce itself.
    pub fn scalar(self) -> Option<f32> {
        match self {
            Self::Lit | Self::Clear => Some(1.0),
            Self::Black => Some(0.0),
            Self::NativePicture | Self::Planning => None,
        }
    }

    /// What the stand-in means, for a report a person reads.
    pub fn describe(self) -> &'static str {
        match self {
            Self::Lit => "fully lit",
            Self::Black => "black",
            Self::Clear => "nothing darkened",
            Self::NativePicture => "the chain's picture at native size",
            Self::Planning => "answered before the chain is planned",
        }
    }
}

// =============================================================================
// LayerDeclaration
// =============================================================================

/// The backend a layer's code runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LayerBackend {
    /// Runs wherever the renderer runs.
    #[default]
    Any,
    /// Needs the renderer's Vulkan backend.
    Vulkan,
}

impl LayerBackend {
    /// The backend's name, as a log line spells it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Any => "any",
            Self::Vulkan => "vulkan",
        }
    }
}

/// How finely a layer can answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LayerGranularity {
    /// Once per update, over everything the queue holds.
    PerUpdate,
    /// Once per view: its own screen-sized buffers.
    #[default]
    PerView,
    /// Per drawable, which an embedded device uses to degrade one asset at a
    /// time.
    PerDrawable,
}

impl LayerGranularity {
    /// The granularity's name, as a log line spells it.
    pub fn name(self) -> &'static str {
        match self {
            Self::PerUpdate => "per_update",
            Self::PerView => "per_view",
            Self::PerDrawable => "per_drawable",
        }
    }
}

/// What a layer states about itself before a graphics device exists.
///
/// The declaration is separate from the layer because the device has to be
/// created with the features the layer needs: the answer has to exist before
/// there is a device to ask.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LayerDeclaration {
    /// The layer's name, as its own log line and the project's toggle name it.
    pub name: String,
    /// The backend its code needs.
    pub backend: LayerBackend,
    /// The device features it asks for, by the plain name a person reads.
    pub device_features: Vec<String>,
    /// The roles it fills.
    pub provides: Vec<Role>,
    /// The roles it reads, which another layer has to have filled already.
    pub reads: Vec<Role>,
    /// How finely it can answer.
    pub granularity: LayerGranularity,
}

impl LayerDeclaration {
    /// A declaration for a layer of `name` that runs anywhere and fills
    /// `provides`.
    ///
    /// Everything else starts empty or at its widest: a layer states what it
    /// needs on top of this.
    pub fn new(name: impl Into<String>, provides: Vec<Role>) -> Self {
        Self {
            name: name.into(),
            provides,
            ..Self::default()
        }
    }
}

// =============================================================================
// Gates
// =============================================================================

/// The gate a layer passes through, in the order the host asks them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayerGate {
    /// Is the layer's code in this build?
    Compile,
    /// Did this project ask for it?
    Project,
    /// Can this device run it?
    Device,
    /// Does the game want it this update?
    Update,
}

impl LayerGate {
    /// The gate's name, as the report spells it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Compile => "compile",
            Self::Project => "project",
            Self::Device => "device",
            Self::Update => "update",
        }
    }
}

/// Whether a layer runs this update, and which gate said no.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LayerDecision {
    /// The layer runs.
    On,
    /// The layer does not run, and this gate is why.
    Off {
        /// The first gate that answered no.
        gate: LayerGate,
        /// Why it answered no, in words a person reads in the log.
        reason: String,
    },
}

impl LayerDecision {
    /// The decision that the gate `gate` turned the layer off, for `reason`.
    pub fn off(gate: LayerGate, reason: impl Into<String>) -> Self {
        Self::Off {
            gate,
            reason: reason.into(),
        }
    }

    /// Whether the layer runs.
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
    pub fn gate(&self) -> Option<LayerGate> {
        match self {
            Self::On => None,
            Self::Off { gate, .. } => Some(*gate),
        }
    }
}

// =============================================================================
// LayerToggles
// =============================================================================

/// The game's answer for each layer this update.
///
/// The switch travels in the render frame, so a renderer never reads the world
/// for it and a project can drop a layer for speed without rebuilding anything.
/// A layer the game says nothing about keeps the host's default: on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LayerToggles {
    /// One entry per layer the game has an opinion about.
    entries: BTreeMap<String, bool>,
}

impl LayerToggles {
    /// A toggle set in which every layer keeps the host's default.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets what the game wants for `layer`.
    pub fn set(&mut self, layer: impl Into<String>, enabled: bool) {
        self.entries.insert(layer.into(), enabled);
    }

    /// What the game wants for `layer`, or `None` when it said nothing.
    pub fn get(&self, layer: &str) -> Option<bool> {
        self.entries.get(layer).copied()
    }

    /// Whether `layer` is wanted, keeping `default` when the game said nothing.
    pub fn resolves(&self, layer: &str, default: bool) -> bool {
        self.get(layer).unwrap_or(default)
    }

    /// Every layer the game has an opinion about, in name order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, bool)> {
        self.entries.iter().map(|(layer, on)| (layer.as_str(), *on))
    }

    /// Whether the game has said nothing about any layer.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

// =============================================================================
// LayerReport
// =============================================================================

/// One line of the report: a layer and what was decided about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayerReportRow {
    /// The layer's name.
    pub name: String,
    /// Whether it ran, and which gate said no when it did not.
    pub decision: LayerDecision,
}

/// What the host decided about every layer, one row each.
///
/// The host logs a row per layer, so a run that expected a layer and did not get
/// it can read which gate refused it and why.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LayerReport {
    /// One row per layer, in the order the host asked about them.
    rows: Vec<LayerReportRow>,
}

impl LayerReport {
    /// A report with no rows yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Records what was decided about `name`.
    pub fn record(&mut self, name: impl Into<String>, decision: LayerDecision) {
        self.rows.push(LayerReportRow {
            name: name.into(),
            decision,
        });
    }

    /// Every row, in the order they were recorded.
    pub fn rows(&self) -> &[LayerReportRow] {
        &self.rows
    }

    /// The names of the layers that run.
    pub fn enabled(&self) -> impl Iterator<Item = &str> {
        self.rows
            .iter()
            .filter(|row| row.decision.is_on())
            .map(|row| row.name.as_str())
    }

    /// The name of the layer `layer`, if it was reported.
    pub fn decision(&self, layer: &str) -> Option<&LayerDecision> {
        self.rows
            .iter()
            .find(|row| row.name == layer)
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
    /// ones answered before the chain is planned.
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

    /// The mask and the reflections keep the stand-ins the shaders fall back to
    /// today, so binding them changes no pixel.
    #[test]
    fn the_two_live_roles_keep_the_values_the_shaders_expect() {
        assert_eq!(Role::ShadowVisibility.stand_in(), RoleStandIn::Lit);
        assert_eq!(Role::ReflectionColour.stand_in(), RoleStandIn::Black);
        assert_eq!(RoleStandIn::Lit.describe(), "fully lit");
    }

    /// A declaration states its layer and fills in the rest with the widest
    /// answer, so a layer only writes what it needs on top.
    #[test]
    fn a_declaration_starts_at_its_widest_answer() {
        let declaration = LayerDeclaration::new(
            "ray_tracing",
            vec![Role::ShadowVisibility, Role::ReflectionColour],
        );
        assert_eq!(declaration.name, "ray_tracing");
        assert_eq!(declaration.backend, LayerBackend::Any);
        assert_eq!(declaration.granularity, LayerGranularity::PerView);
        assert!(declaration.device_features.is_empty());
        assert!(declaration.reads.is_empty());
        assert_eq!(declaration.provides.len(), 2);
    }

    /// A decision carries the gate and the reason, in the shape the log line
    /// prints.
    #[test]
    fn a_decision_carries_the_gate_and_its_reason() {
        let off = LayerDecision::off(LayerGate::Device, "adapter without tracing");
        assert!(!off.is_on());
        assert_eq!(off.gate(), Some(LayerGate::Device));
        assert_eq!(off.reason(), Some("adapter without tracing"));
        assert_eq!(LayerDecision::On.gate(), None);
        assert_eq!(LayerGate::Device.name(), "device");
    }

    /// A layer the game says nothing about keeps the host's default; one it
    /// names follows the game.
    #[test]
    fn the_toggles_keep_the_default_where_the_game_says_nothing() {
        let mut toggles = LayerToggles::new();
        assert!(toggles.is_empty());
        assert!(toggles.resolves("ray_tracing", true));
        assert!(!toggles.resolves("ray_tracing", false));

        toggles.set("ray_tracing", false);
        assert_eq!(toggles.get("ray_tracing"), Some(false));
        assert!(!toggles.resolves("ray_tracing", true));
        assert_eq!(toggles.iter().collect::<Vec<_>>(), [("ray_tracing", false)]);
    }

    /// The report holds one row per layer and names the ones that run.
    #[test]
    fn the_report_names_the_layers_that_run_and_the_gate_that_stopped_the_rest() {
        let mut report = LayerReport::new();
        report.record("ray_tracing", LayerDecision::On);
        report.record(
            "shadow_maps",
            LayerDecision::off(LayerGate::Compile, "feature not compiled"),
        );

        assert_eq!(report.enabled().collect::<Vec<_>>(), ["ray_tracing"]);
        assert_eq!(
            report
                .decision("shadow_maps")
                .and_then(LayerDecision::reason),
            Some("feature not compiled")
        );
        assert_eq!(report.rows().len(), 2);
    }
}
