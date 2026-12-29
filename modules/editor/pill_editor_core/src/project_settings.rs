//! The Project Settings tab's shared vocabulary: one row per declared setting,
//! with where each of its values comes from.
//!
//! # Responsibilities
//!
//! - [`ProjectSettingRow`]: one declared setting as a row - its entry, its
//!   dotted path, what it does, its kind and range, when a change takes effect,
//!   its default, the value each settings file holds, an environment override,
//!   and the value in effect.
//! - [`ProjectSettingsView`]: the rows, grouped in entry order, plus the
//!   project directory an edit writes to and the refusal a broken file leaves.
//! - [`SettingProvenance`]: which of those values is the one in effect, which
//!   is what the row's icon and tooltip say.
//! - [`describe_value`]: one value as the row's text.
//! - [`read_file`] and [`write_file`]: the disk half, so the tab's commands and
//!   the scripted verbs write the same way.
//!
//! # Design
//!
//! The rows are built by the editor executable from the host's resolution, and
//! this module only defines what a row is: the shell draws it and the core's
//! commands write it, so both sides have to agree on the type. Nothing here
//! reads a schema or a file on its own - a row carries the texts it shows.

// Standard library
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

// External crates
use pill_engine::settings::{BUILD_TARGET_OVERRIDES_KEY, GENERAL_SECTION};
use pill_engine::{ApplyTiming, SettingKind};

// Current crate
use crate::project_settings_file::{remove_setting, set_setting};

// =============================================================================
// Constants
// =============================================================================

/// The project's settings file, in the project root.
pub const PROJECT_SETTINGS_FILE: &str = "project_settings.yaml";

/// The local override beside it: the same shape, read over the project file,
/// and never committed.
pub const PROJECT_SETTINGS_LOCAL_FILE: &str = "project_settings.local.yaml";

/// The icon a row shows when no settings file holds its value.
pub const ICON_DEFAULT: &str = "default";

/// The icon a row shows when `project_settings.yaml` holds its value.
pub const ICON_PROJECT: &str = "project";

/// The icon a row shows when `project_settings.local.yaml` overrides it.
pub const ICON_LOCAL: &str = "local";

/// The icon a row shows when an environment variable overrides it.
pub const ICON_ENVIRONMENT: &str = "environment";
/// The source an embedded device config's own settings file gives a value.
pub const ICON_EMBEDDED_DEVICE: &str = "embedded_device";
/// The source a build target's overlay gives a value.
pub const ICON_TARGET: &str = "target";

// =============================================================================
// Types
// =============================================================================

/// Where a setting's value in effect comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingProvenance {
    /// Nothing overrides the declaration.
    Default,
    /// `project_settings.yaml` holds it.
    Project,
    /// `project_settings.local.yaml` holds it.
    Local,
    /// An environment variable holds it.
    Environment,
    /// An embedded device config folder holds it, under the embedded device config's name: a capability of the
    /// hardware, which only the embedded device config may state.
    EmbeddedDevice(String),
    /// A build target's overlay holds it, spelled `<frontend>.<name>`.
    Target(String),
}

impl SettingProvenance {
    /// The icon name the row reports in a log or a dump.
    pub fn icon(&self) -> &'static str {
        match self {
            SettingProvenance::Default => ICON_DEFAULT,
            SettingProvenance::Project => ICON_PROJECT,
            SettingProvenance::Local => ICON_LOCAL,
            SettingProvenance::Environment => ICON_ENVIRONMENT,
            SettingProvenance::EmbeddedDevice(_) => ICON_EMBEDDED_DEVICE,
            SettingProvenance::Target(_) => ICON_TARGET,
        }
    }

    /// The glyph the row draws beside its value: a cog for the declaration, a
    /// file for the project's own, a folder for the local override beside it,
    /// and angle brackets for an environment variable.
    pub fn glyph(&self) -> crate::icons::Icon {
        match self {
            SettingProvenance::Default => crate::icons::Icon::Gear,
            SettingProvenance::Project => crate::icons::Icon::File,
            SettingProvenance::Local => crate::icons::Icon::Folder,
            SettingProvenance::Environment => crate::icons::Icon::Code,
            SettingProvenance::EmbeddedDevice(_) => crate::icons::Icon::Folder,
            SettingProvenance::Target(_) => crate::icons::Icon::File,
        }
    }

    /// The row's tooltip: the value's source, and whether a change takes effect
    /// without a restart.
    ///
    /// The two are one tooltip because a row can need both: a local override
    /// that only applies at startup says so in the same breath.
    pub fn tooltip(&self, timing: ApplyTiming) -> String {
        let source = match self {
            SettingProvenance::Default => {
                "defined by the engine, not in project settings".to_string()
            }
            SettingProvenance::Project => "set in project_settings.yaml".to_string(),
            SettingProvenance::Local => "overridden by project_settings.local.yaml".to_string(),
            SettingProvenance::Environment => "overwritten by an environment variable".to_string(),
            SettingProvenance::EmbeddedDevice(name) => {
                format!("set by the embedded device config {name}")
            }
            SettingProvenance::Target(name) => format!("set by the build target {name}"),
        };
        match timing {
            ApplyTiming::Live => format!("{source}; applies live"),
            ApplyTiming::Startup => format!("{source}; needs a restart"),
            ApplyTiming::Build => format!("{source}; needs a rebuild"),
        }
    }
}

/// One declared setting, as the Project Settings tab lists it.
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectSettingRow {
    /// The entry the setting belongs to: a module's crate name, or `engine`,
    /// `host` or `editor`.
    pub entry: String,
    /// The setting's own group, empty when it sits directly under the entry.
    pub group: String,
    /// The setting's path inside its entry: `group.key`, or just the key.
    pub path: String,
    /// The setting's full dotted path, entry first: what an edit names.
    pub full_path: String,
    /// One line saying what the setting does.
    pub description: String,
    /// The kind of value it holds.
    pub kind: SettingKind,
    /// The smallest accepted value, for a number.
    pub minimum: Option<f64>,
    /// The largest accepted value, for a number.
    pub maximum: Option<f64>,
    /// When a changed value takes effect.
    pub timing: ApplyTiming,
    /// The declared default, as row text.
    pub default_text: String,
    /// What `project_settings.yaml` holds, when it holds anything.
    pub project_text: Option<String>,
    /// What `project_settings.local.yaml` holds, when it does.
    pub local_text: Option<String>,
    /// The environment variable that overrides it, with the value it carries,
    /// when one does.
    pub environment: Option<String>,
    /// The value in effect, as row text.
    pub effective_text: String,
    /// Where the value in effect comes from.
    pub provenance: SettingProvenance,
    /// Whether only an embedded device config may set this value: a property of the hardware,
    /// which the tab shows but never lets a file write.
    pub embedded_device_only: bool,
}

impl ProjectSettingRow {
    /// The row's label: the setting's path under the group it sits in.
    pub fn label(&self) -> &str {
        self.path.as_str()
    }

    /// The tooltip the row's icon shows.
    pub fn tooltip(&self) -> String {
        let mut text = self.provenance.tooltip(self.timing);
        if !self.description.is_empty() {
            text.push_str(": ");
            text.push_str(self.description.as_str());
        }
        if let Some(range) = self.range_text() {
            text.push(' ');
            text.push_str(range.as_str());
        }
        if let Some(environment) = self.environment.as_deref() {
            text.push_str(" (");
            text.push_str(environment);
            text.push(')');
        }
        if self.embedded_device_only {
            text.push_str(" Only the embedded device config sets this value.");
        }
        text
    }

    /// The accepted range, in words, for a number; `None` for any other kind.
    pub fn range_text(&self) -> Option<String> {
        match (self.minimum, self.maximum) {
            (Some(minimum), Some(maximum)) => Some(format!("Range {minimum}..{maximum}.")),
            (Some(minimum), None) => Some(format!("At least {minimum}.")),
            (None, Some(maximum)) => Some(format!("At most {maximum}.")),
            (None, None) => None,
        }
    }
}

/// The tab's whole view: every row, the directory an edit writes to, and what
/// the last read refused.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProjectSettingsView {
    /// The project root the two settings files live in.
    pub directory: Option<String>,
    /// One row per declared setting, in entry order then declaration order.
    pub rows: Vec<ProjectSettingRow>,
    /// Every layer an edit can be written to, in the order the picker offers
    /// them: each file's base document, each frontend's `general` settings and
    /// each named target.
    pub layers: Vec<SettingsLayerChoice>,
    /// The embedded device configs a device build can name, as
    /// [`embedded_device_config_names`] lists them.
    pub embedded_device_configs: Vec<String>,
    /// Why the files could not be read, when they could not.
    pub refusal: Option<String>,
}

impl ProjectSettingsView {
    /// The rows of one entry, in declaration order.
    pub fn rows_for<'a>(&'a self, entry: &'a str) -> impl Iterator<Item = &'a ProjectSettingRow> {
        self.rows.iter().filter(move |row| row.entry == entry)
    }

    /// The entries the view holds, in the order they first appear.
    pub fn entries(&self) -> Vec<&str> {
        let mut entries: Vec<&str> = Vec::new();
        for row in &self.rows {
            if !entries.contains(&row.entry.as_str()) {
                entries.push(row.entry.as_str());
            }
        }
        entries
    }

    /// The row at `full_path`, when the view holds one.
    pub fn row(&self, full_path: &str) -> Option<&ProjectSettingRow> {
        self.rows.iter().find(|row| row.full_path == full_path)
    }

    /// Whether either settings file holds a value for the row, which is what a
    /// reset removes.
    pub fn is_set(&self, full_path: &str) -> bool {
        self.row(full_path)
            .is_some_and(|row| row.project_text.is_some() || row.local_text.is_some())
    }

    /// The named targets one file holds under `frontend`, in the file's order.
    pub fn targets(&self, file: SettingsFile, frontend: &str) -> Vec<&str> {
        self.layers
            .iter()
            .filter(|layer| {
                layer.file == file
                    && layer.frontend.as_deref() == Some(frontend)
                    && layer.target.is_some()
            })
            .filter_map(|layer| layer.target.as_deref())
            .collect()
    }

    /// The layer one file holds for a named target, which carries its embedded device config.
    pub fn target_layer(
        &self,
        file: SettingsFile,
        frontend: &str,
        target: &str,
    ) -> Option<&SettingsLayerChoice> {
        self.layers.iter().find(|layer| {
            layer.file == file
                && layer.frontend.as_deref() == Some(frontend)
                && layer.target.as_deref() == Some(target)
        })
    }
}

// =============================================================================
// Layers
// =============================================================================

/// Which settings file a layer is written to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsFile {
    /// `project_settings.yaml`, the file every project commits.
    Project,
    /// `project_settings.local.yaml`, the override beside it that never commits.
    Local,
}

impl SettingsFile {
    /// The file's name, as the tab names it.
    pub fn name(self) -> &'static str {
        match self {
            SettingsFile::Project => PROJECT_SETTINGS_FILE,
            SettingsFile::Local => PROJECT_SETTINGS_LOCAL_FILE,
        }
    }
}

/// One layer the tab can write: a file's base document, a frontend's `general`
/// overlay, or one named target's overlay.
///
/// A layer is where a value is written, not where it is read: the rows show the
/// value in effect and the layer its source names, and an edit lands in the
/// layer the person picked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsLayerChoice {
    /// The file the layer lives in.
    pub file: SettingsFile,
    /// The frontend the layer belongs to; `None` for the file's base document.
    pub frontend: Option<String>,
    /// The target's name, when the layer is one named target rather than the
    /// frontend's shared `general` settings.
    pub target: Option<String>,
    /// What the picker shows: the file's name, `<frontend>.general` or
    /// `<frontend>.<name>`.
    pub label: String,
    /// The embedded device config the layer's target names in this file, when it names one.
    pub embedded_device: Option<String>,
}

impl SettingsLayerChoice {
    /// The file's base document, which is what a development run reads.
    pub fn base(file: SettingsFile) -> Self {
        Self {
            file,
            frontend: None,
            target: None,
            label: file.name().to_string(),
            embedded_device: None,
        }
    }

    /// A frontend's shared settings, spelled `<frontend>.general`.
    pub fn general(file: SettingsFile, frontend: &str) -> Self {
        Self {
            file,
            frontend: Some(frontend.to_string()),
            target: None,
            label: format!("{frontend}.{GENERAL_SECTION}"),
            embedded_device: None,
        }
    }

    /// One named target, spelled `<frontend>.<name>`.
    pub fn target(file: SettingsFile, frontend: &str, name: &str) -> Self {
        Self {
            file,
            frontend: Some(frontend.to_string()),
            target: Some(name.to_string()),
            label: format!("{frontend}.{name}"),
            embedded_device: None,
        }
    }

    /// The dotted path an edit of `full_path` writes in this layer.
    ///
    /// `full_path` is the resolved path a row names: `entry.path`. A base
    /// layer writes a module's value under `modules:` and a host entry's at the
    /// top level, exactly as the file spells them; an overlay writes the same
    /// two shapes inside its own block.
    pub fn write_path(&self, full_path: &str) -> String {
        let inside = base_write_path(full_path);
        match (&self.frontend, &self.target) {
            (None, _) => inside,
            (Some(frontend), None) => {
                format!("{BUILD_TARGET_OVERRIDES_KEY}.{frontend}.{GENERAL_SECTION}.{inside}")
            }
            (Some(frontend), Some(target)) => {
                format!("{BUILD_TARGET_OVERRIDES_KEY}.{frontend}.targets.{target}.{inside}")
            }
        }
    }

    /// What the picker shows: the layer's label, and that it is the file's
    /// local override when it is, since the two files offer the same layers.
    pub fn picker_label(&self) -> String {
        match self.file {
            SettingsFile::Project => self.label.clone(),
            SettingsFile::Local => format!("{} (local)", self.label),
        }
    }

    /// The block the layer holds, in the file's own words, for the tab's hint
    /// above the rows.
    pub fn block_text(&self) -> String {
        match (&self.frontend, &self.target) {
            (None, _) => "the file's own settings".to_string(),
            (Some(frontend), None) => {
                format!("{BUILD_TARGET_OVERRIDES_KEY}.{frontend}.{GENERAL_SECTION}")
            }
            (Some(frontend), Some(target)) => {
                format!("{BUILD_TARGET_OVERRIDES_KEY}.{frontend}.targets.{target}")
            }
        }
    }
}

/// The path a settings file writes one row's value at, in the file's base
/// document: `modules.<full_path>` for a module's entry, and the row's own path
/// for `engine`, `host` and `editor`, which sit at the top level.
pub fn base_write_path(full_path: &str) -> String {
    let entry = full_path.split('.').next().unwrap_or_default();
    if pill_engine::settings::is_host_entry(entry) {
        full_path.to_string()
    } else {
        format!("modules.{full_path}")
    }
}

/// Every layer the two files offer, in the order the picker shows them: each
/// file's base document, then each frontend's shared settings, then each named
/// target, with the project file before the local one.
pub fn offered_layers(
    project: &pill_engine::settings::BuildTargetOverrides,
    local: &pill_engine::settings::BuildTargetOverrides,
) -> Vec<SettingsLayerChoice> {
    let mut layers = Vec::new();
    for (file, overrides) in [
        (SettingsFile::Project, project),
        (SettingsFile::Local, local),
    ] {
        layers.push(SettingsLayerChoice::base(file));
        for (frontend, frontend_overrides) in overrides.frontends() {
            let name = frontend.to_string();
            layers.push(SettingsLayerChoice::general(file, name.as_str()));
            for (target, overlay) in frontend_overrides.targets() {
                let mut layer = SettingsLayerChoice::target(file, name.as_str(), target);
                layer.embedded_device = overlay.device().embedded_device().map(str::to_string);
                layers.push(layer);
            }
        }
    }
    layers
}

// =============================================================================
// Row text
// =============================================================================

/// One value as the row's text: a flag reads `on`/`off`, a number keeps its
/// digits, a list its items, a table its key count.
pub fn describe_value(value: &pill_engine::SettingsValue) -> String {
    value.describe()
}

// =============================================================================
// Disk
// =============================================================================

/// The path of one of a project's two settings files.
pub fn settings_path(directory: &Path, local: bool) -> PathBuf {
    directory.join(if local {
        PROJECT_SETTINGS_LOCAL_FILE
    } else {
        PROJECT_SETTINGS_FILE
    })
}

/// The folder the embedded device configs sit in, below the checkout: one folder per embedded device config, and
/// each holds its embedded device config's settings file.
pub const EMBEDDED_DEVICE_CONFIGS_DIRECTORY: &str =
    "modules/frontends/pill_embedded/res/embedded_device_configs";

/// The embedded device configs a device build can name: the folders under
/// [`EMBEDDED_DEVICE_CONFIGS_DIRECTORY`], in name order.
///
/// A checkout without the folder lists none, which is what a caller shows as
/// "no embedded device config to pick".
pub fn embedded_device_config_names(workspace_root: &Path) -> Vec<String> {
    let directory = workspace_root.join(EMBEDDED_DEVICE_CONFIGS_DIRECTORY);
    let Ok(entries) = std::fs::read_dir(&directory) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.path().is_dir())
        .filter_map(|entry| entry.file_name().to_str().map(str::to_string))
        .collect();
    names.sort();
    names
}

/// Reads a settings file, or an empty document when it does not exist.
///
/// # Errors
///
/// Returns a message naming the file when it cannot be read.
pub fn read_file(path: &Path) -> Result<String, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

/// Writes one setting into a project's settings file, keeping the file's
/// comments and layout.
///
/// The write goes to `project_settings.yaml` unless `local` asks for the local
/// override, which is created when it is not there yet. A value the file
/// already holds leaves the file untouched.
///
/// # Errors
///
/// Returns a message naming the file when the setting cannot be written.
pub fn write_setting(
    directory: &Path,
    full_path: &str,
    value_text: &str,
    local: bool,
) -> Result<(), String> {
    edit_file(directory, local, true, |text| {
        set_setting(text, full_path, value_text)
    })
}

/// The text a settings file holds, or `None` when there is no file.
///
/// A settings edit keeps what it found so its undo can put it back, which is
/// what this reads for.
///
/// # Errors
///
/// Returns a message naming the file when it exists but cannot be read.
pub fn file_text(directory: &Path, local: bool) -> Result<Option<String>, String> {
    let path = settings_path(directory, local);
    match std::fs::read_to_string(&path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

/// Puts a settings file back to `text`, or removes it when `text` is `None`.
///
/// This is what undoing a settings edit runs: the text is the whole file as it
/// was before the edit, so the file comes back byte for byte.
///
/// # Errors
///
/// Returns a message naming the file when it cannot be written or removed.
pub fn restore_file(directory: &Path, local: bool, text: &Option<String>) -> Result<(), String> {
    let path = settings_path(directory, local);
    match text {
        Some(text) => {
            std::fs::write(&path, text).map_err(|error| format!("{}: {error}", path.display()))
        }
        None => match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(format!("{}: {error}", path.display())),
        },
    }
}

/// Edits one of the project's settings files with a text transform that keeps
/// every byte the transform does not touch, and writes it back only when the
/// transform changed something.
///
/// A missing file is left alone unless `create_if_missing` is set, in which
/// case the transform runs on empty text and its result is created.
///
/// # Errors
///
/// Returns a message naming the file when the setting cannot be written, or the
/// transform's own message when it refuses the edit.
pub fn edit_file(
    directory: &Path,
    local: bool,
    create_if_missing: bool,
    edit: impl FnOnce(&str) -> Result<String, String>,
) -> Result<(), String> {
    let path = settings_path(directory, local);
    if !create_if_missing && !path.is_file() {
        return Ok(());
    }
    let text = read_file(&path)?;
    let written = edit(&text).map_err(|message| format!("{}: {message}", path.display()))?;
    if written == text {
        return Ok(());
    }
    std::fs::write(&path, written).map_err(|error| format!("{}: {error}", path.display()))
}

/// Removes one setting from one of the project's settings files, keeping the
/// file's comments and layout and pruning the groups the removal empties.
///
/// A file that does not exist is left alone, so a reset on a project with no
/// local override writes nothing.
///
/// # Errors
///
/// Returns a message naming the file when the setting cannot be removed.
pub fn remove_setting_from(directory: &Path, local: bool, write_path: &str) -> Result<(), String> {
    edit_file(directory, local, false, |text| {
        remove_setting(text, write_path)
    })
}

/// Removes one setting from whichever of the project's settings files holds
/// it, and from the other when both do.
///
/// A file that does not exist is left alone, so a reset on a project with no
/// local override writes nothing.
///
/// # Errors
///
/// Returns a message naming the file when the setting cannot be removed.
pub fn remove_setting_everywhere(directory: &Path, full_path: &str) -> Result<(), String> {
    for local in [false, true] {
        remove_setting_from(directory, local, full_path)?;
    }
    Ok(())
}

/// Every file a reset of these rows would change, for a message.
pub fn files_holding(rows: &[ProjectSettingRow]) -> BTreeMap<&'static str, usize> {
    let mut counts: BTreeMap<&'static str, usize> = BTreeMap::new();
    for row in rows {
        if row.project_text.is_some() {
            *counts.entry(PROJECT_SETTINGS_FILE).or_default() += 1;
        }
        if row.local_text.is_some() {
            *counts.entry(PROJECT_SETTINGS_LOCAL_FILE).or_default() += 1;
        }
    }
    counts
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod layer_tests {
    use super::*;
    use crate::project_settings_file::target_embedded_device_config_path;
    use pill_engine::settings::{BuildTargetId, Frontend, ProjectSettingsDocument};

    const PROJECT: &str = "name: \"Probe\"

build_target_overrides:
  embedded_device:
    general:
      engine:
        debug_draw: true
    targets:
      esp32_c6:
        device:
          embedded_device: esp32_c6_devkitc_1_n8
      esp32_s3: {}
  standalone:
    targets:
      desktop:
        engine:
          frame_breakdown: true
";

    const LOCAL: &str = "build_target_overrides:
  standalone:
    targets:
      desktop:
        engine:
          debug_draw: true
";

    fn layers() -> Vec<SettingsLayerChoice> {
        let project = ProjectSettingsDocument::from_yaml_text(PROJECT).expect("the project reads");
        let local = ProjectSettingsDocument::from_yaml_text(LOCAL).expect("the local reads");
        offered_layers(project.overrides(), local.overrides())
    }

    #[test]
    fn the_picker_offers_every_layer_in_order() {
        let labels: Vec<String> = layers().into_iter().map(|layer| layer.label).collect();

        assert_eq!(
            vec![
                "project_settings.yaml",
                "embedded_device.general",
                "embedded_device.esp32_c6",
                "embedded_device.esp32_s3",
                "standalone.general",
                "standalone.desktop",
                "project_settings.local.yaml",
                "standalone.general",
                "standalone.desktop",
            ],
            labels
        );
    }

    #[test]
    fn each_layer_writes_where_its_file_spells_it() {
        let by_label = |label: &str, file: SettingsFile| {
            layers()
                .into_iter()
                .find(|layer| layer.label == label && layer.file == file)
                .expect("the layer is offered")
        };

        assert_eq!(
            "modules.pill_physics.physics.gravity_y",
            by_label("project_settings.yaml", SettingsFile::Project)
                .write_path("pill_physics.physics.gravity_y")
        );
        assert_eq!(
            "engine.debug_draw",
            by_label("project_settings.yaml", SettingsFile::Project)
                .write_path("engine.debug_draw")
        );
        assert_eq!(
            "build_target_overrides.embedded_device.targets.esp32_c6.modules.pill_physics.physics.gravity_y",
            by_label("embedded_device.esp32_c6", SettingsFile::Project)
                .write_path("pill_physics.physics.gravity_y")
        );
        assert_eq!(
            "build_target_overrides.embedded_device.general.engine.debug_draw",
            by_label("embedded_device.general", SettingsFile::Project)
                .write_path("engine.debug_draw")
        );
        assert_eq!(
            "build_target_overrides.standalone.targets.desktop.engine.frame_breakdown",
            by_label("standalone.desktop", SettingsFile::Local)
                .write_path("engine.frame_breakdown"),
            "the local file is a file of its own"
        );
    }

    #[test]
    fn the_picker_names_the_local_file_and_the_block_a_layer_holds() {
        let local_general = SettingsLayerChoice::general(SettingsFile::Local, "standalone");
        assert_eq!("standalone.general (local)", local_general.picker_label());
        assert_eq!(
            "build_target_overrides.standalone.general",
            local_general.block_text()
        );
        assert_eq!(
            "standalone.desktop",
            SettingsLayerChoice::target(SettingsFile::Project, "standalone", "desktop").label
        );
        assert_eq!(
            "the file's own settings",
            SettingsLayerChoice::base(SettingsFile::Project).block_text()
        );
    }

    #[test]
    fn a_target_write_and_an_embedded_device_config_read_back_through_the_model() {
        let layer =
            SettingsLayerChoice::target(SettingsFile::Project, "embedded_device", "esp32_c6");
        let written = set_setting("", layer.write_path("engine.debug_draw").as_str(), "true")
            .expect("the write lands");
        let embedded_device_config_path =
            target_embedded_device_config_path("embedded_device", "esp32_c6");
        let written = set_setting(
            &written,
            embedded_device_config_path.as_str(),
            "esp32_c6_devkitc_1_n8",
        )
        .expect("the embedded device config lands");

        let document = ProjectSettingsDocument::from_yaml_text(&written).expect("it reads back");
        let overrides = document.overrides();
        let target = overrides
            .frontend(Frontend::parse("embedded_device").expect("a known frontend"))
            .and_then(|frontend| frontend.target("esp32_c6"))
            .expect("the target reads back");
        assert_eq!(
            target
                .settings()
                .value_at("engine", "debug_draw")
                .expect("the setting reads back")
                .describe(),
            "true"
        );
        assert_eq!(
            overrides.embedded_device(&BuildTargetId::new(
                Frontend::parse("embedded_device").unwrap(),
                Some("esp32_c6".to_string())
            )),
            Some("esp32_c6_devkitc_1_n8")
        );
    }

    #[test]
    fn the_embedded_device_config_picker_lists_the_folders_in_name_order() {
        let root = std::env::temp_dir().join("pill-editor-embedded-device-list-test");
        let _ = std::fs::remove_dir_all(&root);
        let embedded_device_configs = root.join(EMBEDDED_DEVICE_CONFIGS_DIRECTORY);
        std::fs::create_dir_all(embedded_device_configs.join("esp32_s3")).unwrap();
        std::fs::create_dir_all(embedded_device_configs.join("esp32_c6")).unwrap();
        std::fs::write(
            embedded_device_configs.join("README.md"),
            "not an embedded device config",
        )
        .unwrap();

        assert_eq!(
            vec!["esp32_c6", "esp32_s3"],
            embedded_device_config_names(&root)
        );
        assert!(embedded_device_config_names(&root.join("nowhere")).is_empty());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_module_row_writes_under_modules_and_a_host_row_at_the_top() {
        assert_eq!(
            "modules.pill_audio.audio.ambient_sinks",
            base_write_path("pill_audio.audio.ambient_sinks")
        );
        assert_eq!("host.logging.level", base_write_path("host.logging.level"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A row whose value comes from the project's file.
    fn project_row() -> ProjectSettingRow {
        ProjectSettingRow {
            entry: "pill_audio".to_string(),
            group: "audio".to_string(),
            path: "audio.ambient_sinks".to_string(),
            full_path: "pill_audio.audio.ambient_sinks".to_string(),
            description: "Ambient inputs the device opens.".to_string(),
            kind: SettingKind::Integer,
            minimum: Some(1.0),
            maximum: Some(64.0),
            timing: ApplyTiming::Startup,
            default_text: "16".to_string(),
            project_text: Some("32".to_string()),
            local_text: None,
            environment: None,
            effective_text: "32".to_string(),
            provenance: SettingProvenance::Project,
            embedded_device_only: false,
        }
    }

    #[test]
    fn a_row_names_its_source_and_its_restart() {
        let row = project_row();
        let tooltip = row.tooltip();
        assert!(tooltip.contains("set in project_settings.yaml"));
        assert!(tooltip.contains("needs a restart"));
        assert!(tooltip.contains("Ambient inputs the device opens."));
        assert!(tooltip.contains("Range 1..64."));
        assert_eq!(row.provenance.icon(), ICON_PROJECT);
    }

    #[test]
    fn a_local_value_says_so_before_its_timing() {
        let mut row = project_row();
        row.provenance = SettingProvenance::Local;
        row.timing = ApplyTiming::Live;
        row.environment = Some("PILL__PILL_AUDIO__AUDIO__AMBIENT_SINKS=64".to_string());
        let tooltip = row.tooltip();
        assert!(tooltip.contains("overridden by project_settings.local.yaml"));
        assert!(tooltip.contains("applies live"));
        assert!(tooltip.contains("PILL__PILL_AUDIO__AUDIO__AMBIENT_SINKS=64"));
        assert_eq!(row.provenance.icon(), ICON_LOCAL);
    }

    #[test]
    fn an_embedded_device_only_row_says_the_embedded_device_config_is_the_only_writer() {
        let mut row = project_row();
        assert!(!row
            .tooltip()
            .contains("Only the embedded device config sets this value."));
        row.embedded_device_only = true;
        assert!(row
            .tooltip()
            .contains("Only the embedded device config sets this value."));
    }

    #[test]
    fn the_view_groups_rows_by_entry_in_first_seen_order() {
        let mut second = project_row();
        second.entry = "host".to_string();
        second.full_path = "host.hot_reloading".to_string();
        second.project_text = None;
        second.local_text = None;
        let view = ProjectSettingsView {
            rows: vec![project_row(), second, project_row()],
            ..ProjectSettingsView::default()
        };
        assert_eq!(view.entries(), vec!["pill_audio", "host"]);
        assert_eq!(view.rows_for("pill_audio").count(), 2);
        assert!(view.is_set("pill_audio.audio.ambient_sinks"));
        assert!(!view.is_set("host.hot_reloading"));
    }

    #[test]
    fn an_overlay_write_lands_in_one_file_and_a_reset_clears_that_file_only() {
        let directory = std::env::temp_dir().join("pill-editor-settings-overlay-test");
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(
            settings_path(&directory, false),
            "build_target_overrides:\n  embedded_device:\n    targets:\n      esp32_c6: {}\n",
        )
        .unwrap();

        let layer = SettingsLayerChoice::target(SettingsFile::Local, "embedded_device", "esp32_c6");
        let write_path = layer.write_path("engine.debug_draw");
        write_setting(&directory, &write_path, "true", true).unwrap();
        let local = std::fs::read_to_string(settings_path(&directory, true)).unwrap();
        assert!(
            local.contains("build_target_overrides:\n  embedded_device:\n    targets:\n      esp32_c6:\n        engine:\n          debug_draw: true"),
            "{local}"
        );

        remove_setting_from(&directory, true, &write_path).unwrap();
        assert_eq!(
            "build_target_overrides:\n  embedded_device:\n    targets:\n      esp32_c6: {}\n",
            std::fs::read_to_string(settings_path(&directory, false)).unwrap(),
            "the project file is untouched"
        );

        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_write_lands_in_the_file_and_a_reset_takes_it_out() {
        let directory = std::env::temp_dir().join("pill-editor-settings-view-test");
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(
            settings_path(&directory, false),
            "# a comment worth keeping\nhost:\n  hot_reloading: true\n",
        )
        .unwrap();

        write_setting(&directory, "host.logging.level", "debug", false).unwrap();
        let written = std::fs::read_to_string(settings_path(&directory, false)).unwrap();
        assert!(written.contains("# a comment worth keeping"));
        assert!(written.contains("  logging:\n    level: debug\n"));

        write_setting(&directory, "host.logging.level", "trace", true).unwrap();
        let local = std::fs::read_to_string(settings_path(&directory, true)).unwrap();
        assert!(local.contains("level: trace"));

        remove_setting_everywhere(&directory, "host.logging.level").unwrap();
        assert!(!std::fs::read_to_string(settings_path(&directory, false))
            .unwrap()
            .contains("logging"));
        assert!(!std::fs::read_to_string(settings_path(&directory, true))
            .unwrap()
            .contains("logging"));

        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_write_of_the_value_already_in_the_file_does_not_rewrite_it() {
        let directory = std::env::temp_dir().join("pill-editor-settings-unchanged-test");
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        write_setting(&directory, "host.logging.level", "debug", false).unwrap();
        let path = settings_path(&directory, false);
        std::thread::sleep(std::time::Duration::from_millis(20));
        let modified_before = std::fs::metadata(&path).unwrap().modified().unwrap();

        write_setting(&directory, "host.logging.level", "debug", false).unwrap();

        let modified_after = std::fs::metadata(&path).unwrap().modified().unwrap();
        assert_eq!(
            modified_before, modified_after,
            "writing the value already in the file rewrote it"
        );
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_reset_on_a_project_with_no_settings_file_leaves_no_file() {
        let directory = std::env::temp_dir().join("pill-editor-settings-missing-reset-test");
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();

        remove_setting_everywhere(&directory, "host.logging.level").unwrap();

        assert!(!settings_path(&directory, false).exists());
        assert!(!settings_path(&directory, true).exists());
        let _ = std::fs::remove_dir_all(&directory);
    }
}
