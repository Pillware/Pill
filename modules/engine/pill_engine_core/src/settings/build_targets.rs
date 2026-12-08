//! Build targets: the per-build overrides a project writes, and the layers that
//! one build resolves.
//!
//! # Responsibilities
//!
//! - Reads `build_target_overrides:` ([`BuildTargetOverrides`]): the three
//!   frontends, each holding the settings every build of it shares
//!   (`general:`) and one document per named target (`targets:`).
//! - Holds one project file as a base document plus the overrides beside it
//!   ([`ProjectSettingsDocument`]).
//! - Names a build ([`BuildTargetId`]): a frontend, plus the target's name when
//!   one is selected. The spelling is `<frontend>` or `<frontend>.<name>`.
//! - Reads the `device:` entry ([`DeviceSettings`]) that a device build writes.
//!   That entry picks the embedded device config folder the build resolves against.
//!
//! # Design
//!
//! An overlay is a settings document that sets only some of its keys, so it is
//! a [`SettingsDocument`] like any other file. `host:`, `engine:`, `editor:`
//! and `modules:` mean under an overlay what they mean in the base file, and
//! the resolution merges the two key by key.
//!
//! What this module adds is the structure around those documents: which
//! frontend a document belongs to, which target, and the `device:` entry that
//! only a device build may write. It also refuses the file shapes that would
//! give one thing two spellings, such as a top-level `targets:`.
//!
//! Nothing here reads a file: a caller hands in the parsed YAML. The lookup
//! that turns `device.embedded_device` into a document lives in the host, because the
//! host knows where the engine's embedded device config folders are.

// Standard library
use std::fmt;

// Current crate
use super::project::{SettingsDocument, SettingsDocumentError};

// =============================================================================
// Constants
// =============================================================================

/// The key that holds a project's per-build overrides.
pub const BUILD_TARGET_OVERRIDES_KEY: &str = "build_target_overrides";

/// The `targets:` key: one frontend's named targets live under it, and a
/// top-level `targets:` is refused.
pub const LEGACY_TARGETS_KEY: &str = "targets";

/// The entry a device build writes to name its embedded device config.
pub const DEVICE_ENTRY: &str = "device";

/// The two keys a frontend section holds.
pub const FRONTEND_SECTION_KEYS: [&str; 2] = ["general", "targets"];

/// The name a target may not take, because it already means the frontend's
/// shared settings.
pub const GENERAL_SECTION: &str = "general";

// =============================================================================
// Frontend
// =============================================================================

/// The frontend a build runs on, one for each kind of artifact a project makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Frontend {
    /// A native program and the development host: the default build.
    Standalone,
    /// A WebAssembly module and the page that loads it.
    Web,
    /// An ESP-IDF image for an embedded device.
    EmbeddedDevice,
}

impl Frontend {
    /// Every frontend, in the order a generated settings file lists them.
    pub const ALL: [Frontend; 3] = [
        Frontend::Standalone,
        Frontend::Web,
        Frontend::EmbeddedDevice,
    ];

    /// The frontend's name, which is also its key under
    /// `build_target_overrides:`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Frontend::Standalone => "standalone",
            Frontend::Web => "web",
            Frontend::EmbeddedDevice => "embedded_device",
        }
    }

    /// The frontend a name spells, or `None` when it is another word.
    pub fn parse(text: &str) -> Option<Self> {
        Frontend::ALL
            .into_iter()
            .find(|frontend| frontend.as_str() == text)
    }
}

impl fmt::Display for Frontend {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

// =============================================================================
// BuildTargetId
// =============================================================================

/// One build a project can make: a frontend, and a named target under it when
/// one is selected.
///
/// A build is written `<frontend>` for the frontend's shared settings, or
/// `<frontend>.<name>` for one named target. That is the spelling a
/// `--build-target` argument takes.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BuildTargetId {
    /// The frontend this build runs on.
    frontend: Frontend,
    /// The named target, or `None` for the frontend's shared settings.
    name: Option<String>,
}

impl BuildTargetId {
    /// A build of `frontend`, for the named target `name` when one is given.
    pub fn new(frontend: Frontend, name: Option<String>) -> Self {
        Self { frontend, name }
    }

    /// The build a `<frontend>[.<name>]` spelling names.
    ///
    /// # Errors
    ///
    /// Returns a message when the spelling does not start with a frontend, when
    /// nothing follows the dot, or when the target is named `general`.
    pub fn parse(text: &str) -> Result<Self, String> {
        let spelling = text.trim();
        let (frontend_name, target_name) = match spelling.split_once('.') {
            Some((frontend_name, target_name)) => (frontend_name, Some(target_name)),
            None => (spelling, None),
        };
        let Some(frontend) = Frontend::parse(frontend_name) else {
            return Err(format!(
                "`{spelling}` does not name a frontend; a build target is `{}`, `{}`, `{}`, or \
                 one of them followed by `.<target>`",
                Frontend::Standalone.as_str(),
                Frontend::Web.as_str(),
                Frontend::EmbeddedDevice.as_str()
            ));
        };
        let name = match target_name {
            Some(name) if name.trim().is_empty() => {
                return Err(format!("`{spelling}` names no target after the dot"));
            }
            Some(name) => {
                if name == GENERAL_SECTION {
                    return Err(format!(
                        "`{spelling}` names `{GENERAL_SECTION}`, which is the frontend's shared \
                         settings; write `{frontend}` for those"
                    ));
                }
                Some(name.to_string())
            }
            None => None,
        };
        Ok(Self { frontend, name })
    }

    /// The frontend this build runs on.
    pub fn frontend(&self) -> Frontend {
        self.frontend
    }

    /// The named target, when one is selected.
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// This build without its target name: the frontend's shared settings.
    pub fn shared(&self) -> Self {
        Self {
            frontend: self.frontend,
            name: None,
        }
    }
}

impl fmt::Display for BuildTargetId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.frontend.as_str())?;
        if let Some(name) = &self.name {
            write!(formatter, ".{name}")?;
        }
        Ok(())
    }
}

// =============================================================================
// DeviceSettings
// =============================================================================

/// The `device:` entry: which embedded device a device build is for, and how full its
/// flash may get.
///
/// Only a device build writes one, and only under
/// `build_target_overrides.embedded_device`, so a host build cannot name an embedded device config the
/// build would never read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeviceSettings {
    /// The embedded device config folder under `modules/frontends/pill_embedded/res/embedded_device_configs/`
    /// whose settings this build resolves with.
    embedded_device: Option<String>,
    /// The percentage of the embedded device's flash the image may fill before the build
    /// fails.
    flash_use_limit_percent: Option<u8>,
}

impl DeviceSettings {
    /// The limit a build applies when the project names none: the same 90% the
    /// shipping build enforces.
    pub const DEFAULT_FLASH_USE_LIMIT_PERCENT: u8 = 90;

    /// The embedded device config this build is for, when it names one.
    pub fn embedded_device(&self) -> Option<&str> {
        self.embedded_device.as_deref()
    }

    /// The flash limit this build applies: the project's, or the default.
    pub fn flash_use_limit_percent(&self) -> u8 {
        self.flash_use_limit_percent
            .unwrap_or(Self::DEFAULT_FLASH_USE_LIMIT_PERCENT)
    }

    /// Whether this entry sets anything.
    pub fn is_empty(&self) -> bool {
        self.embedded_device.is_none() && self.flash_use_limit_percent.is_none()
    }

    /// Reads one `device:` mapping.
    fn from_yaml_value(
        path: &str,
        value: serde_norway::Value,
    ) -> Result<Self, SettingsDocumentError> {
        let serde_norway::Value::Mapping(mapping) = value else {
            return Err(SettingsDocumentError::new(format!(
                "{path}: `{DEVICE_ENTRY}:` must be a mapping of `embedded_device:` and \
                 `flash_use_limit_percent:`"
            )));
        };
        let mut device = Self::default();
        for (key, item) in mapping {
            let serde_norway::Value::String(key) = key else {
                return Err(SettingsDocumentError::new(format!(
                    "{path}: a key under `{DEVICE_ENTRY}:` is not text"
                )));
            };
            match key.as_str() {
                "embedded_device" => {
                    let serde_norway::Value::String(embedded_device) = item else {
                        return Err(SettingsDocumentError::new(format!(
                            "{path}.{DEVICE_ENTRY}.embedded_device: must be the name of an embedded device config folder"
                        )));
                    };
                    if embedded_device.trim().is_empty() {
                        return Err(SettingsDocumentError::new(format!(
                            "{path}.{DEVICE_ENTRY}.embedded_device: names no embedded device config"
                        )));
                    }
                    device.embedded_device = Some(embedded_device);
                }
                "flash_use_limit_percent" => {
                    let percent = match item {
                        serde_norway::Value::Number(number) => number.as_u64(),
                        _ => None,
                    };
                    let Some(percent) = percent.filter(|percent| (1..=100).contains(percent))
                    else {
                        return Err(SettingsDocumentError::new(format!(
                            "{path}.{DEVICE_ENTRY}.flash_use_limit_percent: must be a whole \
                             number from 1 to 100"
                        )));
                    };
                    device.flash_use_limit_percent = Some(percent as u8);
                }
                unknown => {
                    return Err(SettingsDocumentError::new(format!(
                        "{path}.{DEVICE_ENTRY}.{unknown}: `{DEVICE_ENTRY}:` holds `embedded_device:` and \
                         `flash_use_limit_percent:`"
                    )));
                }
            }
        }
        Ok(device)
    }
}

// =============================================================================
// Overlay
// =============================================================================

/// One layer a project writes for a frontend or a target.
///
/// It holds the layer's settings, plus the `device:` entry a device build
/// writes, which picks that build's embedded device config.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Overlay {
    /// The settings this layer sets.
    settings: SettingsDocument,
    /// The `device:` entry, which only an embedded device config overlay may write.
    device: DeviceSettings,
}

impl Overlay {
    /// An overlay that sets nothing.
    pub fn empty() -> Self {
        Self::default()
    }

    /// The settings this layer sets.
    pub fn settings(&self) -> &SettingsDocument {
        &self.settings
    }

    /// The `device:` entry this layer writes.
    pub fn device(&self) -> &DeviceSettings {
        &self.device
    }

    /// Whether this layer sets nothing.
    pub fn is_empty(&self) -> bool {
        self.settings.is_empty() && self.device.is_empty()
    }

    /// Reads one layer: a mapping of settings, or null for a layer that sets
    /// nothing.
    fn from_yaml_value(
        path: &str,
        frontend: Frontend,
        value: serde_norway::Value,
    ) -> Result<Self, SettingsDocumentError> {
        if value.is_null() {
            return Ok(Self::empty());
        }
        let serde_norway::Value::Mapping(mut mapping) = value else {
            return Err(SettingsDocumentError::new(format!(
                "{path}: must be a mapping of settings"
            )));
        };
        // Step 1: the project's own keys, which no overlay may change.
        for key in ["name", "build_binary_name"] {
            if mapping.contains_key(serde_norway::Value::String(key.to_string())) {
                return Err(SettingsDocumentError::new(format!(
                    "{path}.{key}: the project's identity is not overridden per build"
                )));
            }
        }
        // Step 2: keys that would restructure the file instead of setting
        // values.
        for restructuring_key in [BUILD_TARGET_OVERRIDES_KEY, LEGACY_TARGETS_KEY] {
            if mapping.contains_key(serde_norway::Value::String(restructuring_key.to_string())) {
                return Err(SettingsDocumentError::new(format!(
                    "{path}.{restructuring_key}: overrides do not nest; write the build under \
                     `{BUILD_TARGET_OVERRIDES_KEY}:` at the top of the file"
                )));
            }
        }
        // Step 3: the `device:` entry, which only a device build reads.
        let device = match mapping.remove(serde_norway::Value::String(DEVICE_ENTRY.to_string())) {
            Some(item) if frontend == Frontend::EmbeddedDevice => {
                DeviceSettings::from_yaml_value(path, item)?
            }
            Some(_) => {
                return Err(SettingsDocumentError::new(format!(
                    "{path}.{DEVICE_ENTRY}: only an embedded device build names a device; move it under \
                     `{BUILD_TARGET_OVERRIDES_KEY}.{}`",
                    Frontend::EmbeddedDevice.as_str()
                )));
            }
            None => DeviceSettings::default(),
        };
        let settings = SettingsDocument::from_yaml_value(serde_norway::Value::Mapping(mapping))
            .map_err(|error| SettingsDocumentError::new(format!("{path}: {error}")))?;
        Ok(Self { settings, device })
    }
}

// =============================================================================
// FrontendOverrides
// =============================================================================

/// The overrides of one frontend: the settings every build of it shares, and
/// one overlay per named target.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FrontendOverrides {
    /// What `general:` sets.
    general: Overlay,
    /// What `targets:` sets, one overlay per name the project chose, in the
    /// order the file lists them.
    targets: Vec<(String, Overlay)>,
}

impl FrontendOverrides {
    /// What every build of this frontend shares.
    pub fn general(&self) -> &Overlay {
        &self.general
    }

    /// One named target's overlay, when the project declares it.
    pub fn target(&self, name: &str) -> Option<&Overlay> {
        self.targets
            .iter()
            .find(|(target, _)| target == name)
            .map(|(_, overlay)| overlay)
    }

    /// Every named target, in the order the file lists them.
    pub fn targets(&self) -> impl Iterator<Item = (&str, &Overlay)> {
        self.targets
            .iter()
            .map(|(name, overlay)| (name.as_str(), overlay))
    }

    /// Whether this frontend sets nothing.
    pub fn is_empty(&self) -> bool {
        self.general.is_empty() && self.targets.is_empty()
    }

    /// Reads one frontend's section, which holds `general:` and `targets:`.
    fn from_yaml_value(
        path: &str,
        frontend: Frontend,
        value: serde_norway::Value,
    ) -> Result<Self, SettingsDocumentError> {
        if value.is_null() {
            return Ok(Self::default());
        }
        let serde_norway::Value::Mapping(mapping) = value else {
            return Err(SettingsDocumentError::new(format!(
                "{path}: must be a mapping of `{GENERAL_SECTION}:` and `targets:`"
            )));
        };
        let mut overrides = Self::default();
        for (key, item) in mapping {
            let serde_norway::Value::String(key) = key else {
                return Err(SettingsDocumentError::new(format!(
                    "{path}: a key is not text"
                )));
            };
            match key.as_str() {
                GENERAL_SECTION => {
                    overrides.general = Overlay::from_yaml_value(
                        &format!("{path}.{GENERAL_SECTION}"),
                        frontend,
                        item,
                    )?;
                }
                LEGACY_TARGETS_KEY => {
                    overrides.targets = Self::read_targets(
                        &format!("{path}.{LEGACY_TARGETS_KEY}"),
                        frontend,
                        item,
                    )?;
                }
                other => {
                    return Err(SettingsDocumentError::new(format!(
                        "{path}.{other}: a frontend holds `{GENERAL_SECTION}:` and `targets:`; \
                         the settings of a build go in one of those"
                    )));
                }
            }
        }
        Ok(overrides)
    }

    /// Reads the `targets:` map: one overlay per name the project chose.
    fn read_targets(
        path: &str,
        frontend: Frontend,
        value: serde_norway::Value,
    ) -> Result<Vec<(String, Overlay)>, SettingsDocumentError> {
        if value.is_null() {
            return Ok(Vec::new());
        }
        let serde_norway::Value::Mapping(mapping) = value else {
            return Err(SettingsDocumentError::new(format!(
                "{path}: must be a mapping of target names to their settings"
            )));
        };
        let mut targets: Vec<(String, Overlay)> = Vec::with_capacity(mapping.len());
        for (key, item) in mapping {
            let serde_norway::Value::String(name) = key else {
                return Err(SettingsDocumentError::new(format!(
                    "{path}: a target name is not text"
                )));
            };
            if name.trim().is_empty() {
                return Err(SettingsDocumentError::new(format!(
                    "{path}: a target has no name"
                )));
            }
            if name == GENERAL_SECTION {
                return Err(SettingsDocumentError::new(format!(
                    "{path}.{name}: a target cannot be named `{GENERAL_SECTION}`; that name is \
                     the frontend's shared settings"
                )));
            }
            if targets.iter().any(|(existing, _)| *existing == name) {
                return Err(SettingsDocumentError::new(format!(
                    "{path}: `{name}` is declared twice"
                )));
            }
            let overlay = Overlay::from_yaml_value(&format!("{path}.{name}"), frontend, item)?;
            targets.push((name, overlay));
        }
        Ok(targets)
    }
}

// =============================================================================
// BuildTargetOverrides
// =============================================================================

/// A project's `build_target_overrides:`, in the order the file lists it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BuildTargetOverrides {
    /// One section per frontend the project writes overrides for.
    frontends: Vec<(Frontend, FrontendOverrides)>,
}

impl BuildTargetOverrides {
    /// Overrides that change nothing.
    pub fn empty() -> Self {
        Self::default()
    }

    /// One frontend's overrides, when the project declares any.
    pub fn frontend(&self, frontend: Frontend) -> Option<&FrontendOverrides> {
        self.frontends
            .iter()
            .find(|(existing, _)| *existing == frontend)
            .map(|(_, overrides)| overrides)
    }

    /// Every frontend the project writes overrides for, in file order.
    pub fn frontends(&self) -> impl Iterator<Item = (Frontend, &FrontendOverrides)> {
        self.frontends
            .iter()
            .map(|(frontend, overrides)| (*frontend, overrides))
    }

    /// Whether any frontend has overrides.
    pub fn is_empty(&self) -> bool {
        self.frontends.is_empty()
    }

    /// The embedded device config the selected build uses.
    ///
    /// It comes from the target's own `device:` entry, or from the frontend's
    /// shared `device:` entry when the target names no embedded device config.
    pub fn embedded_device(&self, target: &BuildTargetId) -> Option<&str> {
        if target.frontend() != Frontend::EmbeddedDevice {
            return None;
        }
        let overrides = self.frontend(Frontend::EmbeddedDevice)?;
        let target_embedded_device_config = target
            .name()
            .and_then(|name| overrides.target(name))
            .and_then(|overlay| overlay.device().embedded_device());
        target_embedded_device_config.or_else(|| overrides.general().device().embedded_device())
    }

    /// The flash limit the selected build applies.
    pub fn flash_use_limit_percent(&self, target: &BuildTargetId) -> u8 {
        if target.frontend() != Frontend::EmbeddedDevice {
            return DeviceSettings::DEFAULT_FLASH_USE_LIMIT_PERCENT;
        }
        let target_flash_limit = self
            .frontend(Frontend::EmbeddedDevice)
            .and_then(|overrides| {
                target
                    .name()
                    .and_then(|name| overrides.target(name))
                    .and_then(|overlay| overlay.device().flash_use_limit_percent)
            });
        target_flash_limit
            .or_else(|| {
                self.frontend(Frontend::EmbeddedDevice)
                    .and_then(|overrides| overrides.general().device().flash_use_limit_percent)
            })
            .unwrap_or(DeviceSettings::DEFAULT_FLASH_USE_LIMIT_PERCENT)
    }

    /// Reads the `build_target_overrides:` mapping.
    fn from_yaml_value(value: serde_norway::Value) -> Result<Self, SettingsDocumentError> {
        if value.is_null() {
            return Ok(Self::default());
        }
        let serde_norway::Value::Mapping(mapping) = value else {
            return Err(SettingsDocumentError::new(format!(
                "{BUILD_TARGET_OVERRIDES_KEY}: must be a mapping of frontends to their overrides"
            )));
        };
        let mut overrides = Self::default();
        for (key, item) in mapping {
            let serde_norway::Value::String(name) = key else {
                return Err(SettingsDocumentError::new(format!(
                    "{BUILD_TARGET_OVERRIDES_KEY}: a frontend name is not text"
                )));
            };
            let Some(frontend) = Frontend::parse(&name) else {
                return Err(SettingsDocumentError::new(format!(
                    "{BUILD_TARGET_OVERRIDES_KEY}.{name}: `{name}` is not a frontend; use `{}`, \
                     `{}` or `{}`",
                    Frontend::Standalone.as_str(),
                    Frontend::Web.as_str(),
                    Frontend::EmbeddedDevice.as_str()
                )));
            };
            if overrides.frontend(frontend).is_some() {
                return Err(SettingsDocumentError::new(format!(
                    "{BUILD_TARGET_OVERRIDES_KEY}.{name}: the frontend is declared twice"
                )));
            }
            let frontend_overrides = FrontendOverrides::from_yaml_value(
                &format!("{BUILD_TARGET_OVERRIDES_KEY}.{name}"),
                frontend,
                item,
            )?;
            overrides.frontends.push((frontend, frontend_overrides));
        }
        Ok(overrides)
    }
}

// =============================================================================
// ProjectSettingsDocument
// =============================================================================

/// One settings file: the base document every build resolves, and the
/// per-build overrides beside it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProjectSettingsDocument {
    /// Everything outside `build_target_overrides:`.
    base: SettingsDocument,
    /// What `build_target_overrides:` holds.
    overrides: BuildTargetOverrides,
}

impl ProjectSettingsDocument {
    /// A file that sets nothing.
    pub fn empty() -> Self {
        Self::default()
    }

    /// Reads one settings file's text.
    ///
    /// # Errors
    ///
    /// Returns a message when the text is not valid YAML, when the top level is
    /// not a mapping, when the file writes a top-level `targets:` or `device:`,
    /// or when an overlay is malformed.
    pub fn from_yaml_text(text: &str) -> Result<Self, SettingsDocumentError> {
        let value: serde_norway::Value = serde_norway::from_str(text)
            .map_err(|error| SettingsDocumentError::new(format!("not valid YAML: {error}")))?;
        Self::from_yaml_value(value)
    }

    /// Reads one settings file that has already been parsed.
    ///
    /// # Errors
    ///
    /// Returns a message when the value is not a mapping, when the file writes
    /// a top-level `targets:` or `device:`, or when an overlay is malformed.
    pub fn from_yaml_value(value: serde_norway::Value) -> Result<Self, SettingsDocumentError> {
        if value.is_null() {
            return Ok(Self::empty());
        }
        let serde_norway::Value::Mapping(mut mapping) = value else {
            return Err(SettingsDocumentError::new(
                "the top level is not a mapping of settings",
            ));
        };
        // Step 1: the shape the file has to use. A top-level `targets:` is
        // refused, because accepting it would let a project keep two spellings
        // of one thing.
        if mapping.contains_key(serde_norway::Value::String(LEGACY_TARGETS_KEY.to_string())) {
            return Err(SettingsDocumentError::new(format!(
                "`{LEGACY_TARGETS_KEY}:` was replaced by `{BUILD_TARGET_OVERRIDES_KEY}:`, which \
                 groups each target under its frontend; move each entry to \
                 `{BUILD_TARGET_OVERRIDES_KEY}.<frontend>.{LEGACY_TARGETS_KEY}.<name>`"
            )));
        }
        // Step 2: `device:` describes one build, so it belongs in that build's
        // overlay rather than in the document every build reads.
        if mapping.contains_key(serde_norway::Value::String(DEVICE_ENTRY.to_string())) {
            return Err(SettingsDocumentError::new(format!(
                "`{DEVICE_ENTRY}:` belongs under `{BUILD_TARGET_OVERRIDES_KEY}.{}`, beside the \
                 build it describes",
                Frontend::EmbeddedDevice.as_str()
            )));
        }
        let overrides = match mapping.remove(serde_norway::Value::String(
            BUILD_TARGET_OVERRIDES_KEY.to_string(),
        )) {
            Some(item) => BuildTargetOverrides::from_yaml_value(item)?,
            None => BuildTargetOverrides::empty(),
        };
        let base = SettingsDocument::from_yaml_value(serde_norway::Value::Mapping(mapping))?;
        Ok(Self { base, overrides })
    }

    /// The document every build resolves.
    pub fn base(&self) -> &SettingsDocument {
        &self.base
    }

    /// The per-build overrides beside it.
    pub fn overrides(&self) -> &BuildTargetOverrides {
        &self.overrides
    }

    /// Whether the file sets nothing.
    pub fn is_empty(&self) -> bool {
        self.base.is_empty() && self.overrides.is_empty()
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::project::{
        build_layers, resolve_layers, ApplyTiming, BuildLayers, DeclaredSchema,
        LayeredResolutionInput, ModuleSettingsSchema, ResolvedSettings, ResolvedValue,
        SettingDefault, SettingSource, SettingSpec, SettingsEnvironment, SettingsValue,
    };

    /// The renderer's small schema: build-time choices, a capability and one
    /// runtime value.
    const RENDERER: ModuleSettingsSchema = ModuleSettingsSchema::new(
        "pill_software_renderer",
        &[
            SettingSpec::enabled(),
            SettingSpec::new(
                "",
                "default_shading_method",
                SettingDefault::Text("flat"),
                "The shading method a material without its own request draws at.",
            )
            .with_timing(ApplyTiming::Build),
            SettingSpec::new(
                "",
                "max_resolution",
                SettingDefault::List(&[]),
                "The largest display the renderer draws.",
            )
            .with_timing(ApplyTiming::Build),
            SettingSpec::new(
                "",
                "shading_methods",
                SettingDefault::List(&["flat"]),
                "The shading methods the hardware can run.",
            )
            .with_embedded_device_only()
            .with_timing(ApplyTiming::Build),
            SettingSpec::new(
                "runtime",
                "watch",
                SettingDefault::Bool(false),
                "Whether the renderer logs a frame every second.",
            ),
        ],
    );

    /// The engine's one setting the test needs: a value the host reads itself.
    const ENGINE: ModuleSettingsSchema = ModuleSettingsSchema::new(
        "engine",
        &[
            SettingSpec::enabled(),
            SettingSpec::new(
                "",
                "frame_breakdown",
                SettingDefault::Bool(false),
                "Whether the run logs a frame breakdown every few seconds.",
            ),
        ],
    );

    /// Resolves the layers of one build against the test's schemas.
    fn resolve_build(
        file: &ProjectSettingsDocument,
        local: Option<&ProjectSettingsDocument>,
        target: Option<&BuildTargetId>,
        embedded_device_document: Option<(&str, &SettingsDocument)>,
    ) -> ResolvedSettings {
        let layers = build_layers(BuildLayers {
            project: Some(file),
            local,
            target,
            embedded_device: embedded_device_document,
        });
        let schemas = [
            DeclaredSchema::Compiled(&RENDERER),
            DeclaredSchema::Compiled(&ENGINE),
        ];
        resolve_layers(LayeredResolutionInput {
            schemas: &schemas,
            loaded_entries: &["pill_software_renderer", "engine"],
            disabled_entries: &[],
            deferred_entries: &[],
            layers: &layers,
            environment: &SettingsEnvironment::empty(),
            strict: false,
        })
        .expect("not strict")
    }

    /// A project file from YAML text.
    fn project(text: &str) -> Result<ProjectSettingsDocument, SettingsDocumentError> {
        ProjectSettingsDocument::from_yaml_text(text)
    }

    /// An embedded device config folder's renderer document: the module body itself, without a
    /// `modules:` wrapper.
    fn embedded_device(text: &str) -> SettingsDocument {
        let value: serde_norway::Value =
            serde_norway::from_str(text).expect("the embedded device config reads");
        let settings =
            SettingsValue::from_yaml(value).expect("the embedded device config holds settings");
        SettingsDocument::from_entries(vec![("pill_software_renderer".to_string(), settings)])
    }

    #[test]
    fn the_three_frontends_parse_and_another_word_is_refused() {
        for frontend in Frontend::ALL {
            assert_eq!(Frontend::parse(frontend.as_str()), Some(frontend));
        }
        let error = project("build_target_overrides:\n  mobile:\n    general: {}\n")
            .expect_err("an unknown frontend");
        assert!(error.message.contains("mobile"), "{}", error.message);
        assert!(
            error.message.contains("embedded_device"),
            "{}",
            error.message
        );
    }

    #[test]
    fn a_frontend_holds_general_and_targets_and_nothing_else() {
        let file = project(
            r#"
build_target_overrides:
  embedded_device:
    general:
      modules:
        pill_software_renderer: { enabled: true }
    targets:
      esp32_c6:
        device: { embedded_device: esp32_c6_devkitc_1_n8 }
"#,
        )
        .expect("a valid file");
        let embedded_device_overrides = file
            .overrides()
            .frontend(Frontend::EmbeddedDevice)
            .expect("the embedded device config section");
        assert!(!embedded_device_overrides.general().is_empty());
        assert!(embedded_device_overrides.target("esp32_c6").is_some());

        let error = project("build_target_overrides:\n  web:\n    settings: {}\n")
            .expect_err("an unknown section");
        assert!(error.message.contains("settings"), "{}", error.message);
        assert!(error.message.contains("general"), "{}", error.message);
    }

    #[test]
    fn the_old_targets_key_is_refused_and_names_its_replacement() {
        let error = project("targets:\n  esp32_c6:\n    embedded_device: esp32_c6_devkitc_1_n8\n")
            .expect_err("the old shape");
        assert!(error.message.contains("targets"), "{}", error.message);
        assert!(
            error.message.contains(BUILD_TARGET_OVERRIDES_KEY),
            "{}",
            error.message
        );
    }

    #[test]
    fn a_device_belongs_to_an_embedded_build_only() {
        let error =
            project("device:\n  embedded_device: xiao_esp32c6\n").expect_err("a top-level device");
        assert!(error.message.contains("device"), "{}", error.message);
        assert!(
            error.message.contains("embedded_device"),
            "{}",
            error.message
        );

        let standalone_error = project(
            "build_target_overrides:\n  standalone:\n    general:\n      device: { embedded_device: xiao_esp32c6 }\n",
        )
        .expect_err("a host build with an embedded device config");
        assert!(
            standalone_error
                .message
                .contains("standalone.general.device"),
            "{}",
            standalone_error.message
        );

        let file = project(
            "build_target_overrides:\n  embedded_device:\n    general:\n      device:\n        embedded_device: xiao_esp32c6\n",
        )
        .expect("an embedded device config");
        let c6 = BuildTargetId::parse("embedded_device.esp32_c6").expect("a build spelling");
        assert_eq!(file.overrides().embedded_device(&c6), Some("xiao_esp32c6"));
    }

    #[test]
    fn a_targets_own_embedded_device_config_wins_over_its_frontends() {
        let file = project(
            r#"
build_target_overrides:
  embedded_device:
    general:
      device: { embedded_device: esp32_c6_devkitc_1_n8 }
    targets:
      esp32_c6_xiao:
        device: { embedded_device: xiao_esp32c6 }
"#,
        )
        .expect("a valid file");
        let xiao = BuildTargetId::parse("embedded_device.esp32_c6_xiao").expect("a spelling");
        let c6 = BuildTargetId::parse("embedded_device.esp32_c6").expect("a spelling");
        assert_eq!(
            file.overrides().embedded_device(&xiao),
            Some("xiao_esp32c6")
        );
        assert_eq!(
            file.overrides().embedded_device(&c6),
            Some("esp32_c6_devkitc_1_n8")
        );
        let standalone = BuildTargetId::parse("standalone").expect("a spelling");
        assert_eq!(file.overrides().embedded_device(&standalone), None);
    }

    #[test]
    fn the_flash_limit_defaults_to_ninety_and_a_target_may_lower_it() {
        let file = project(
            r#"
build_target_overrides:
  embedded_device:
    targets:
      esp32_c6:
        device: { flash_use_limit_percent: 75 }
"#,
        )
        .expect("a valid file");
        let c6 = BuildTargetId::parse("embedded_device.esp32_c6").expect("a spelling");
        let unknown_target = BuildTargetId::parse("embedded_device.other").expect("a spelling");
        assert_eq!(file.overrides().flash_use_limit_percent(&c6), 75);
        assert_eq!(
            file.overrides().flash_use_limit_percent(&unknown_target),
            90
        );

        let error = project(
            "build_target_overrides:\n  embedded_device:\n    general:\n      device: { flash_use_limit_percent: 120 }\n",
        )
        .expect_err("a limit over a hundred");
        assert!(
            error.message.contains("flash_use_limit_percent"),
            "{}",
            error.message
        );
    }

    #[test]
    fn a_target_cannot_be_named_general() {
        let error = project(
            "build_target_overrides:\n  embedded_device:\n    targets:\n      general: {}\n",
        )
        .expect_err("a target named general");
        assert!(error.message.contains("general"), "{}", error.message);
    }

    #[test]
    fn the_project_name_is_not_overridden_per_build() {
        let error = project("build_target_overrides:\n  web:\n    general:\n      name: another\n")
            .expect_err("a renamed build");
        assert!(error.message.contains("name"), "{}", error.message);
        assert!(error.message.contains("identity"), "{}", error.message);
    }

    #[test]
    fn overrides_do_not_nest() {
        let error = project(
            "build_target_overrides:\n  web:\n    general:\n      build_target_overrides: {}\n",
        )
        .expect_err("nested overrides");
        assert!(
            error.message.contains(BUILD_TARGET_OVERRIDES_KEY),
            "{}",
            error.message
        );
    }

    #[test]
    fn a_build_is_spelled_frontend_or_frontend_dot_name() {
        let embedded_device =
            BuildTargetId::parse("embedded_device.esp32_c6_gouraud").expect("a named target");
        assert_eq!(embedded_device.frontend(), Frontend::EmbeddedDevice);
        assert_eq!(embedded_device.name(), Some("esp32_c6_gouraud"));
        assert_eq!(
            embedded_device.to_string(),
            "embedded_device.esp32_c6_gouraud"
        );

        let standalone = BuildTargetId::parse("standalone").expect("a frontend alone");
        assert_eq!(standalone.name(), None);

        assert!(
            BuildTargetId::parse("gouraud").is_err(),
            "the frontend is missing"
        );
        assert!(
            BuildTargetId::parse("web.general").is_err(),
            "general is the shared section"
        );
        assert!(
            BuildTargetId::parse("embedded_device.").is_err(),
            "an empty name"
        );
    }

    #[test]
    fn the_overlays_merge_key_by_key_into_the_base_document() {
        let file = project(
            r#"
modules:
  pill_software_renderer:
    enabled: true
    max_resolution: [240, 240]
build_target_overrides:
  embedded_device:
    general:
      modules:
        pill_software_renderer:
          max_resolution: [240, 280]
    targets:
      esp32_c6_gouraud:
        modules:
          pill_software_renderer:
            default_shading_method: gouraud
"#,
        )
        .expect("a valid file");
        let target = BuildTargetId::parse("embedded_device.esp32_c6_gouraud").expect("a spelling");
        let embedded_device_document = embedded_device("shading_methods: [flat, gouraud]\n");
        let resolved = resolve_build(
            &file,
            None,
            Some(&target),
            Some(("esp32_c6_devkitc_1_n8", &embedded_device_document)),
        );

        assert_eq!(
            resolved.value("pill_software_renderer", "default_shading_method"),
            Some(&ResolvedValue {
                value: SettingsValue::Text("gouraud".to_string()),
                source: SettingSource::Target("embedded_device.esp32_c6_gouraud".to_string()),
            }),
            "the target's shading method wins over the declared default"
        );
        assert_eq!(
            resolved
                .value("pill_software_renderer", "max_resolution")
                .map(|value| value.source.clone()),
            Some(SettingSource::Project),
            "the general section's display replaces the base file's"
        );
        assert_eq!(
            resolved
                .value("pill_software_renderer", "shading_methods")
                .map(|value| value.source.clone()),
            Some(SettingSource::EmbeddedDevice(
                "esp32_c6_devkitc_1_n8".to_string()
            )),
            "the embedded device config supplies the capability"
        );
    }

    #[test]
    fn the_local_file_layers_over_the_project_and_a_dev_run_reads_no_overlay() {
        let file = project(
            r#"
modules:
  pill_software_renderer:
    enabled: true
    default_shading_method: flat
build_target_overrides:
  embedded_device:
    targets:
      esp32_c6:
        modules:
          pill_software_renderer:
            default_shading_method: gouraud
"#,
        )
        .expect("a valid file");
        let local = project(
            r#"
build_target_overrides:
  embedded_device:
    general:
      modules:
        pill_software_renderer:
          default_shading_method: flat
"#,
        )
        .expect("a valid local file");
        let target = BuildTargetId::parse("embedded_device.esp32_c6").expect("a spelling");

        let shipping = resolve_build(&file, Some(&local), Some(&target), None);
        assert_eq!(
            shipping
                .value("pill_software_renderer", "default_shading_method")
                .map(|value| value.source.clone()),
            Some(SettingSource::Local),
            "the local general section sits above the project's target"
        );

        let dev = resolve_build(&file, Some(&local), None, None);
        assert_eq!(
            dev.value("pill_software_renderer", "default_shading_method"),
            Some(&ResolvedValue {
                value: SettingsValue::Text("flat".to_string()),
                source: SettingSource::Project,
            }),
            "a dev run reads the base document only"
        );

        let without_local = resolve_build(&file, None, Some(&target), None);
        assert_eq!(
            without_local
                .value("pill_software_renderer", "default_shading_method")
                .map(|value| value.source.clone()),
            Some(SettingSource::Target(
                "embedded_device.esp32_c6".to_string()
            )),
            "the project's own target applies without the local file"
        );
    }

    #[test]
    fn an_overlay_may_set_a_runtime_value_a_build_bakes() {
        let file = project(
            r#"
build_target_overrides:
  standalone:
    targets:
      desktop_rt:
        modules:
          pill_software_renderer:
            runtime:
              watch: true
"#,
        )
        .expect("a valid file");
        let target = BuildTargetId::parse("standalone.desktop_rt").expect("a spelling");
        let resolved = resolve_build(&file, None, Some(&target), None);

        assert_eq!(
            resolved.value("pill_software_renderer", "runtime.watch"),
            Some(&ResolvedValue {
                value: SettingsValue::Bool(true),
                source: SettingSource::Target("standalone.desktop_rt".to_string()),
            }),
            "the overlay's runtime value is the value the build carries"
        );
        let reported: Vec<String> = resolved
            .diagnostics()
            .iter()
            .map(|diagnostic| diagnostic.to_string())
            .collect();
        assert!(
            !reported
                .iter()
                .any(|message| message.contains("runtime.watch")),
            "a runtime value an overlay sets is not reported: {reported:?}"
        );
    }

    #[test]
    fn an_overlay_may_set_a_setting_the_host_reads_itself() {
        let file = project(
            r#"
build_target_overrides:
  standalone:
    targets:
      debug_build:
        engine:
          frame_breakdown: true
"#,
        )
        .expect("a valid file");
        let target = BuildTargetId::parse("standalone.debug_build").expect("a spelling");
        let resolved = resolve_build(&file, None, Some(&target), None);

        assert_eq!(
            resolved.value("engine", "frame_breakdown"),
            Some(&ResolvedValue {
                value: SettingsValue::Bool(true),
                source: SettingSource::Target("standalone.debug_build".to_string()),
            }),
            "the host reads its own entries out of the build's overlay"
        );
        assert!(
            !resolved
                .diagnostics()
                .iter()
                .any(|diagnostic| diagnostic.to_string().contains("frame_breakdown")),
            "{:?}",
            resolved.diagnostics()
        );
    }

    #[test]
    fn a_capability_set_outside_an_embedded_device_config_is_reported_and_ignored() {
        let file = project(
            r#"
modules:
  pill_software_renderer:
    enabled: true
    shading_methods: [flat, gouraud]
"#,
        )
        .expect("a valid file");
        let resolved = resolve_build(&file, None, None, None);

        assert_eq!(
            resolved
                .value("pill_software_renderer", "shading_methods")
                .map(|value| value.source.clone()),
            Some(SettingSource::Default),
            "the declared default stays"
        );
        assert!(
            resolved
                .diagnostics()
                .iter()
                .any(|diagnostic| diagnostic.to_string().contains("capability")),
            "the file's claim is reported: {:?}",
            resolved.diagnostics()
        );
    }

    #[test]
    fn an_unknown_key_in_an_overlay_is_reported_with_its_build_target() {
        let file = project(
            r#"
build_target_overrides:
  embedded_device:
    targets:
      esp32_c6:
        modules:
          pill_software_renderer:
            default_shading_methodr: gouraud
"#,
        )
        .expect("a valid file");
        let target = BuildTargetId::parse("embedded_device.esp32_c6").expect("a spelling");
        let resolved = resolve_build(&file, None, Some(&target), None);

        let reported: Vec<String> = resolved
            .diagnostics()
            .iter()
            .map(|diagnostic| diagnostic.to_string())
            .collect();
        assert!(
            reported
                .iter()
                .any(|message| message.contains("embedded_device.esp32_c6")
                    && message.contains("default_shading_methodr")),
            "{reported:?}"
        );
    }
}
