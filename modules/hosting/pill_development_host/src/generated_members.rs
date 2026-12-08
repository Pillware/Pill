//! The generated workspace members: the project's and each extension's
//! wrapper crate.
//!
//! # Responsibilities
//!
//! - Writes the temporary workspace member that builds the native project,
//!   and one wrapper crate per loaded extension and per project editor crate.
//! - Removes the wrappers and members an earlier run left behind.
//! - Answers the manifest questions the rest of the host asks: a crate's
//!   declared pill tag, its editor frontend and its shader crate.
//!
//! # Design
//!
//! Every generated crate is found by a workspace glob, so none needs a
//! manifest entry: a wrapper crate goes into the `generated/` folder beside
//! the crate it builds, and the project's members go into
//! `projects_generated/`, because the project itself lives outside the
//! workspace. A member is rewritten only when its content changed, so an
//! untouched file keeps its modification time and triggers no rebuild. These
//! functions do file I/O and build TOML text; the names and locations they
//! write to are decided in `config`.

// Standard library
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

// External crates
use pill_core::error::ConfigError;
use toml_edit::{value, DocumentMut, Item, Table, Value};

// Current crate
use crate::config::{
    ExtensionConfig, EDITOR_CRATE_SUFFIX, EDITOR_DIRECTORY, EXTENSION_DIRECTORY,
    EXTENSION_MODULES_DIRECTORY, GENERATED_DIRECTORY, HOST_MODULE_MEMBER_PREFIX,
    HOST_PROJECT_MEMBER_PREFIX, LINKING_DEPENDENCY_TABLES, PROJECT_MEMBER_DIRECTORY,
    RETIRED_EDITOR_FRONTEND,
};
use crate::project_settings::ProjectSettings;

// =============================================================================
// Generated members
// =============================================================================

/// Writes the temporary workspace member that builds the native project.
///
/// A type keeps one identity across DLLs only when the project builds as a
/// member of the engine workspace: one `Cargo.lock`, one target directory and
/// one set of crate metadata. The project source lives outside the workspace,
/// so this writes a generated crate under `projects_generated/`, where the
/// workspace glob finds it without an entry in the workspace manifest.
///
/// The generated `Cargo.toml` starts from the project's own manifest, makes
/// every `path` dependency absolute and points the `[lib]` `path` at the
/// project's real `src/lib.rs`, so an edit still triggers a rebuild through
/// the normal watcher. The member is built from the project manifest on every
/// startup and written only when its content changed, so a manifest change
/// always applies.
///
/// # Errors
///
/// Returns a [`ConfigError`] when the project manifest cannot be read, or when
/// the generated member directory or its manifest cannot be written.
pub(crate) fn materialize_host_project_member(
    workspace_root: &Path,
    project_path: &str,
    package_name: &str,
) -> Result<(), ConfigError> {
    let project_root = workspace_root.join(project_path);
    let manifest_path = project_root.join("Cargo.toml");
    let source_manifest = std::fs::read_to_string(&manifest_path).map_err(|source| {
        ConfigError::ProjectManifestReadFailed {
            path: manifest_path.display().to_string(),
            source,
        }
    })?;
    let mut document: DocumentMut =
        source_manifest
            .parse()
            .map_err(
                |source: toml_edit::TomlError| ConfigError::ProjectManifestParseFailed {
                    path: manifest_path.display().to_string(),
                    details: source.to_string(),
                },
            )?;

    // Step 1: Remove the project's own `[workspace]` tables. A standalone
    // project declares itself a workspace root. Inside the engine workspace
    // that table makes Cargo report "multiple workspace roots found in the
    // same workspace" and fail every rebuild. Removing the top-level table
    // also removes `[workspace.dependencies]` and every other nested
    // workspace table.
    document.remove("workspace");

    // Step 2: Give the generated member its own package name.
    //
    // Keeping the project's name would make two packages in one workspace
    // claim it: this member, and the project crate itself for any build that
    // links the project directly. Cargo rejects that with "package collision
    // in the lockfile", and a statically linked shipping binary has to link
    // the project directly, which is the whole point of it.
    //
    // The `[lib]` `name` set below keeps the built artifact named after the
    // project, so nothing downstream of the build changes. Only the package
    // name cargo selects changes, and the build command is generated from the
    // same prefix, so the two cannot drift.
    let member_package_name = format!("{HOST_PROJECT_MEMBER_PREFIX}{package_name}");
    if let Some(package) = document.get_mut("package").and_then(Item::as_table_mut) {
        package.insert("name", value(member_package_name.as_str()));
    }

    // Step 3: Make every `path` dependency absolute against the real project
    // directory, so the generated manifest works from any location. Forward
    // slashes keep the values valid TOML strings on Windows.
    let mut rewritten_paths: Vec<(String, String)> = Vec::new();
    for_each_dependency_table_mut(document.as_table_mut(), &mut |table| {
        for (dependency, item) in table.iter_mut() {
            if let Some(resolved_path) = resolve_dependency_path(project_root.as_path(), item) {
                rewritten_paths.push((dependency.get().to_string(), resolved_path));
            }
        }
    });

    // Step 3a: Refuse to write a member Cargo cannot load. The generated member
    // is picked up by the `projects_generated/*` glob, so one path that does
    // not exist stops Cargo from loading the workspace at all. That breaks
    // every build, test and lint in the repository, including the build that
    // would replace the member. Report the bad path instead, and remove the
    // member an earlier run left behind, so the workspace stays loadable
    // either way.
    if let Some((dependency, resolved_path)) = rewritten_paths
        .into_iter()
        .find(|(_, resolved_path)| !Path::new(resolved_path).exists())
    {
        let member_directory = workspace_root
            .join(PROJECT_MEMBER_DIRECTORY)
            .join(format!("{HOST_PROJECT_MEMBER_PREFIX}{package_name}"));
        let _ = std::fs::remove_dir_all(&member_directory);
        return Err(ConfigError::ProjectDependencyPathMissing {
            manifest_path: manifest_path.display().to_string(),
            dependency,
            resolved_path,
        });
    }

    // Step 3b: Point the generated member's library at the real source file, so
    // the project compiles from its actual location, and pin the library name
    // so the artifact keeps the name the host looks for. A manifest without a
    // `[lib]` section is left alone, because a project that builds a loadable
    // library always declares one.
    let lib_source = project_root.join("src").join("lib.rs");
    if let Some(library_table) = document.get_mut("lib").and_then(Item::as_table_mut) {
        if lib_source.is_file() && library_table.get("path").is_none() {
            library_table.insert("path", value(render_manifest_path(&lib_source)));
        }
        if library_table.get("name").is_none() {
            library_table.insert("name", value(package_name));
        }
        // Step 3c: Add an `rlib` artifact to the library's crate types, which
        // hot patching needs.
        //
        // A generated patch does `use <project>::*`, so it gets the same types
        // the running world holds, with the same layout and the same `TypeId`,
        // and that needs the crate as an rlib. The artifact is added here
        // rather than in the project's own manifest because it slows every
        // project rebuild, and nobody should pay that for a development
        // feature they have not enabled. A `[lib]` without a `crate-type` list
        // already builds an rlib by default.
        if let Some(crate_types) = library_table
            .get_mut("crate-type")
            .and_then(Item::as_array_mut)
        {
            if !crate_types
                .iter()
                .any(|entry| entry.as_str() == Some("rlib"))
            {
                crate_types.push("rlib");
            }
        }
    }

    // Step 3d: Inherit the engine workspace's lint policy.
    //
    // The member is the package Cargo compiles, so the workspace lints apply
    // to it. A project manifest that says nothing about lints would otherwise
    // warn that it inherits none of them. A project that declares lints of its
    // own keeps them.
    if !document.contains_key("lints") {
        let mut lints = Table::new();
        lints.insert("workspace", value(true));
        document.insert("lints", Item::Table(lints));
    }

    let generated_manifest = document.to_string();

    // Step 4: Write the generated member, replacing the previous one.
    //
    // When the generated content is unchanged, the existing file is left
    // untouched. That avoids a pointless rewrite and keeps the file's
    // modification time stable for anything else watching the tree.
    let member_directory = workspace_root
        .join(PROJECT_MEMBER_DIRECTORY)
        .join(format!("{HOST_PROJECT_MEMBER_PREFIX}{package_name}"));
    std::fs::create_dir_all(&member_directory).map_err(|source| {
        ConfigError::HostProjectMemberCreationFailed {
            path: member_directory.display().to_string(),
            source,
        }
    })?;
    prune_stale_host_project_members(workspace_root, &member_directory);
    let member_manifest = member_directory.join("Cargo.toml");
    let content_changed = std::fs::read_to_string(&member_manifest)
        .map(|existing| existing != generated_manifest)
        .unwrap_or(true);
    if content_changed {
        std::fs::write(&member_manifest, generated_manifest).map_err(|source| {
            ConfigError::HostProjectMemberCreationFailed {
                path: member_manifest.display().to_string(),
                source,
            }
        })?;
    }

    Ok(())
}

/// Rewrites one dependency entry's `path` to an absolute location and returns
/// that path.
///
/// Handles both shapes a dependency takes in a `Cargo.toml`: an inline table
/// and its own sub-table. An entry with no `path` (a registry dependency) is
/// left alone and returns `None`.
fn resolve_dependency_path(project_root: &Path, dependency_entry: &mut Item) -> Option<String> {
    match dependency_entry {
        Item::Value(Value::InlineTable(inline_table)) => {
            let relative_path = inline_table.get("path").and_then(Value::as_str)?;
            let resolved_path = absolute_manifest_path(project_root, relative_path);
            inline_table.insert("path", Value::from(resolved_path.as_str()));
            Some(resolved_path)
        }
        Item::Table(sub_table) => {
            let relative_path = sub_table.get("path").and_then(Item::as_str)?;
            let resolved_path = absolute_manifest_path(project_root, relative_path);
            sub_table.insert("path", value(resolved_path.as_str()));
            Some(resolved_path)
        }
        _ => None,
    }
}

/// Makes one manifest `path` value absolute against the project root, and
/// leaves a path that is already absolute as it is.
fn absolute_manifest_path(project_root: &Path, path: &str) -> String {
    if Path::new(path).is_absolute() {
        path.to_string()
    } else {
        render_manifest_path(&project_root.join(path))
    }
}

/// Turns a path into the text stored in a TOML string: characters that are not
/// valid UTF-8 are replaced, and backslashes become forward slashes.
fn render_manifest_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Visits every dependency table a generated member must carry: the three
/// linking tables at the top level and the same three under each
/// `[target.<cfg>]` table.
fn for_each_dependency_table_mut(manifest_table: &mut Table, visit: &mut impl FnMut(&mut Table)) {
    for (section, item) in manifest_table.iter_mut() {
        match section.get() {
            "target" => {
                let Some(targets) = item.as_table_mut() else {
                    continue;
                };
                for (_, target) in targets.iter_mut() {
                    let Some(target_table) = target.as_table_mut() else {
                        continue;
                    };
                    for (section, item) in target_table.iter_mut() {
                        if !LINKING_DEPENDENCY_TABLES.contains(&section.get()) {
                            continue;
                        }
                        if let Some(table) = item.as_table_mut() {
                            visit(table);
                        }
                    }
                }
            }
            name if LINKING_DEPENDENCY_TABLES.contains(&name) => {
                if let Some(table) = item.as_table_mut() {
                    visit(table);
                }
            }
            _ => {}
        }
    }
}

/// Removes the generated workspace members an earlier run left behind.
///
/// Every directory under `projects_generated/` whose name carries
/// [`HOST_PROJECT_MEMBER_PREFIX`] was written by the host, so any one that is
/// not the member being built now belongs to a project the host no longer
/// runs. Leaving it behind breaks more than it looks: the workspace glob still
/// picks it up as a member, and its dependency paths point into the previous
/// project's folder. Once that folder moves or is deleted, Cargo cannot load
/// the workspace, and every build, test and lint in the repository stops.
///
/// Members written straight into `extensions/` are removed too, because no
/// glob reaches that location. Failures are ignored rather than returned: a
/// member the host cannot remove is a housekeeping problem, not a reason to
/// refuse to start.
pub(crate) fn prune_stale_host_project_members(
    workspace_root: &Path,
    kept_member_directory: &Path,
) {
    for directory in [PROJECT_MEMBER_DIRECTORY, EXTENSION_DIRECTORY] {
        let Ok(directory_entries) = std::fs::read_dir(workspace_root.join(directory)) else {
            continue;
        };
        for directory_entry in directory_entries.flatten() {
            let entry_path = directory_entry.path();
            if entry_path == kept_member_directory || !entry_path.is_dir() {
                continue;
            }
            let is_generated = entry_path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(HOST_PROJECT_MEMBER_PREFIX));
            if is_generated {
                let _ = std::fs::remove_dir_all(&entry_path);
            }
        }
    }
}

/// One generated module wrapper: the crate it builds and whether its source
/// also carries the renderer ABI entry points.
#[derive(Debug, Clone)]
pub struct WrapperTarget {
    /// The extension crate the wrapper builds.
    pub extension: ExtensionConfig,
    /// Whether the wrapper also expands the renderer entry-point macro.
    pub is_renderer_module: bool,
}

impl WrapperTarget {
    /// The module's package name.
    pub fn name(&self) -> &str {
        self.extension.name.as_str()
    }
}

/// Rewrites the wrappers whose build options a settings edit changed, and
/// returns the names of the modules whose wrapper text came out different.
///
/// A module whose chosen features did not change keeps its wrapper byte for
/// byte, so cargo has nothing to rebuild for it. The caller reloads only the
/// modules this returns.
///
/// # Errors
///
/// Returns a [`ConfigError`] when a wrapper cannot be written, or when the
/// project now names an option the module does not declare.
pub(crate) fn rewrite_wrappers_for_settings(
    workspace_root: &Path,
    wrappers: &[WrapperTarget],
    previous: &ProjectSettings,
    fresh: &ProjectSettings,
) -> Result<Vec<String>, ConfigError> {
    let mut rebuilt_module_names: Vec<String> = Vec::new();
    for wrapper_target in wrappers {
        let module_name = wrapper_target.name();
        let chosen_build_options = fresh.build_options(module_name);
        if chosen_build_options == previous.build_options(module_name) {
            continue;
        }
        let manifest_path = workspace_root
            .join(&wrapper_target.extension.wrapper_directory)
            .join("Cargo.toml");
        let previous_manifest = std::fs::read_to_string(&manifest_path).ok();
        materialize_host_module_wrapper(
            workspace_root,
            &wrapper_target.extension,
            wrapper_target.is_renderer_module,
            &chosen_build_options,
        )?;
        let regenerated_manifest = std::fs::read_to_string(&manifest_path).ok();
        if previous_manifest != regenerated_manifest {
            rebuilt_module_names.push(module_name.to_string());
        }
    }
    Ok(rebuilt_module_names)
}

/// Writes the wrapper workspace member that builds one extension crate's
/// loadable artifact.
///
/// The wrapper is a generated crate at [`ExtensionConfig::wrapper_directory`]:
/// the `generated/` directory of the extension folder or the editor folder that
/// holds the crate, where the workspace glob finds it. Its `cdylib` is the
/// artifact the host loads, staged and addressed under the extension's own
/// name. The extension stays a plain library inside it, so one rlib serves the
/// module build and every project build.
///
/// The generated manifest turns on every feature the extension declares that no
/// build option covers, plus the build options this project turns on, so the
/// module build and a project build compile the same code. A build option is a
/// row of the manifest's `[package.metadata.pill.settings.build]` table, and a
/// feature that table does not mention is internal to the module and always
/// on. The generated `lib.rs` expands the extension's entry-point macro, and
/// for a renderer module also its renderer ABI macro, because a crate linked
/// into several artifacts cannot define the `#[no_mangle]` symbols itself.
///
/// # Errors
///
/// Returns a [`ConfigError`] when the member directory or either generated file
/// cannot be written, and [`ConfigError::UnknownModuleFeature`] when the
/// project turns on an option the module does not declare.
pub(crate) fn materialize_host_module_wrapper(
    workspace_root: &Path,
    extension: &ExtensionConfig,
    is_renderer_module: bool,
    chosen_build_options: &BTreeMap<String, bool>,
) -> Result<(), ConfigError> {
    let extension_name = extension.name.as_str();
    let member_package_name = extension.wrapper_library_name.as_str();
    let member_directory = workspace_root.join(&extension.wrapper_directory);
    let extension_directory = workspace_root.join(&extension.crate_directory);
    let engine_directory = workspace_root.join("engine").join("pill_engine");

    // Every feature the extension declares, except the `default` key. A feature
    // that a build option covers follows the project; every other one belongs
    // to the module and stays on. If the wrapper enabled fewer features than a
    // project's dependency edge, cargo would compile a second copy of the
    // extension with different features, which is the collision the wrapper
    // exists to prevent.
    let declared_feature_names =
        crate::build_runner::declared_features(workspace_root, extension_name).unwrap_or_default();
    let declared_options =
        crate::build_runner::declared_build_options(workspace_root, extension_name)
            .unwrap_or_default();
    let mut features: Vec<String> = Vec::new();
    for option in chosen_build_options.keys() {
        let is_declared_feature = declared_feature_names
            .iter()
            .any(|feature| feature == option);
        let is_declared_option = declared_options.iter().any(|known| &known.name == option);
        if !is_declared_feature || !is_declared_option {
            return Err(ConfigError::UnknownModuleFeature {
                module: extension_name.to_string(),
                option: option.clone(),
            });
        }
    }
    for feature in &declared_feature_names {
        if feature == "default" {
            continue;
        }
        let matching_option = declared_options.iter().find(|known| &known.name == feature);
        let enabled = match matching_option {
            Some(declared_option) => chosen_build_options
                .get(feature)
                .copied()
                .unwrap_or(declared_option.default_on),
            None => true,
        };
        if enabled {
            features.push(feature.clone());
        }
    }
    features.sort();
    let feature_entry = if features.is_empty() {
        String::new()
    } else {
        let quoted_feature_list = features
            .iter()
            .map(|feature| format!("\"{feature}\""))
            .collect::<Vec<_>>()
            .join(", ");
        format!(", features = [{quoted_feature_list}]")
    };

    let manifest = format!(
        "# Generated by the host for the `{extension_name}` extension; rewritten on every run.\n\
         [package]\n\
         name = \"{member_package_name}\"\n\
         version = \"0.1.0\"\n\
         edition = \"2021\"\n\
         \n\
         [lints]\n\
         workspace = true\n\
         \n\
         [lib]\n\
         name = \"{member_package_name}\"\n\
         crate-type = [\"cdylib\", \"rlib\"]\n\
         \n\
         [dependencies]\n\
         pill_engine = {{ path = \"{engine_path}\" }}\n\
         {extension_name} = {{ path = \"{extension_path}\", default-features = false{feature_entry} }}\n",
        engine_path = render_manifest_path(&engine_directory),
        extension_path = render_manifest_path(&extension_directory),
    );

    let crate_name = extension_name.replace('-', "_");
    let renderer_bullet = if is_renderer_module {
        format!(
            "//! - Also carries the renderer ABI (`pill_renderer_attach` and\n\
             //!   `pill_renderer_detach`) by expanding\n\
             //!   `{crate_name}::__pill_renderer_entry_points!()`.\n"
        )
    } else {
        String::new()
    };
    let renderer_entry = if is_renderer_module {
        format!("{crate_name}::__pill_renderer_entry_points!();\n")
    } else {
        String::new()
    };
    let source = format!(
        "//! Loadable-artifact wrapper for the `{extension_name}` extension.\n\
         //!\n\
         //! # Responsibilities\n\
         //!\n\
         //! - Builds the cdylib the host loads as `{extension_name}`, with the extension\n\
         //!   compiled inside it as a plain library.\n\
         //! - Carries the loadable-artifact entry points by expanding\n\
         //!   `{crate_name}::__pill_module_entry_points!()`.\n\
         {renderer_bullet}\
         //!\n\
         //! Generated by the host on startup; rewritten on every run, never\n\
         //! edited by hand.\n\
         \n\
         {crate_name}::__pill_module_entry_points!();\n\
         {renderer_entry}"
    );

    write_module_member(&member_directory, &manifest, &source)
}

/// The value of `key = "<value>"` under `[package.metadata.pill]` in a crate's
/// manifest, if any.
///
/// The manifest is read with the same TOML parser the rest of the host uses, so
/// a tag written in any legal TOML spelling reads the same. The key must match
/// exactly, so a longer key never answers for a shorter one.
pub(crate) fn declared_pill_tag(directory: &Path, key: &str) -> Option<String> {
    let manifest = std::fs::read_to_string(directory.join("Cargo.toml")).ok()?;
    let document = manifest.parse::<DocumentMut>().ok()?;
    document
        .get("package")?
        .get("metadata")?
        .get("pill")?
        .get(key)?
        .as_str()
        .map(str::to_string)
}

/// The editor frontend a crate's manifest tags itself for, if any.
///
/// `editor_frontend = "<name>"` under `[package.metadata.pill]`.
pub(crate) fn declared_editor_frontend(directory: &Path) -> Option<String> {
    declared_pill_tag(directory, "editor_frontend")
}

/// The crate a renderer's manifest names as holding the shader sources it
/// draws with, if any.
///
/// `shader_crate = "<crate>"` under `[package.metadata.pill]`. When a renderer
/// names a crate, the host watches that crate's `res` folder for shader edits
/// instead of the renderer's own tree, because the shaders both renderers draw
/// with live there.
pub(crate) fn declared_shader_crate(directory: &Path) -> Option<String> {
    declared_pill_tag(directory, "shader_crate")
}

/// Finds the project's own editor crate, when it has one.
///
/// The crate is found by convention: `<project_path>/<package>_editor/`, beside
/// the project's `Cargo.toml`, which is the project-directory version of an
/// extension's `modules/editor` folder. A project without one has no editor
/// part and gets no error, and a crate tagged for a different editor frontend
/// is left out the same way an extension's is.
///
/// The crate's generated wrapper is written here, because nothing else would
/// write it: it lives under `projects_generated/`, where the workspace glob
/// already finds it.
///
/// # Errors
///
/// Returns [`ConfigError::RetiredEditorFrontend`] when the crate is tagged for
/// the `pill_ui` frontend, and
/// [`ConfigError::HostModuleMemberCreationFailed`] when the wrapper cannot be
/// written.
pub(crate) fn resolve_project_editor_crate(
    workspace_root: &Path,
    project_path: &str,
    package_name: &str,
    editor_frontend: &str,
) -> Result<Option<ExtensionConfig>, ConfigError> {
    let editor_configuration = ExtensionConfig::project_editor(project_path, package_name);
    let editor_crate_directory = workspace_root
        .join(project_path)
        .join(editor_configuration.name.as_str());
    if !editor_crate_directory.join("Cargo.toml").is_file() {
        return Ok(None);
    }
    match declared_editor_frontend(&editor_crate_directory) {
        Some(frontend_tag) if frontend_tag == RETIRED_EDITOR_FRONTEND => {
            return Err(ConfigError::RetiredEditorFrontend {
                name: editor_configuration.name,
            });
        }
        Some(frontend_tag) if frontend_tag != editor_frontend => return Ok(None),
        _ => {}
    }
    materialize_project_editor_wrapper(workspace_root, project_path, package_name)?;
    Ok(Some(editor_configuration))
}

/// Writes the wrapper member that builds a project's editor crate.
///
/// The wrapper is the `host_module_<package>_editor` member under
/// `projects_generated/`, found by the same workspace glob as the generated
/// project members, and its `cdylib` is the artifact the host loads. The
/// editor crate stays a plain library inside it.
///
/// # Errors
///
/// Returns a [`ConfigError`] when the member directory or either generated
/// file cannot be written.
fn materialize_project_editor_wrapper(
    workspace_root: &Path,
    project_path: &str,
    package_name: &str,
) -> Result<(), ConfigError> {
    let crate_name = format!("{package_name}{EDITOR_CRATE_SUFFIX}");
    let member_package_name = format!("{HOST_MODULE_MEMBER_PREFIX}{crate_name}");
    let member_directory = workspace_root
        .join(PROJECT_MEMBER_DIRECTORY)
        .join(&member_package_name);
    let crate_directory = workspace_root.join(project_path).join(&crate_name);
    let engine_directory = workspace_root.join("engine").join("pill_engine");
    let manifest = format!(
        "# Generated by the host for the `{crate_name}` project editor crate; \
         rewritten on every run.\n\
         [package]\n\
         name = \"{member_package_name}\"\n\
         version = \"0.1.0\"\n\
         edition = \"2021\"\n\
         \n\
         [lints]\n\
         workspace = true\n\
         \n\
         [lib]\n\
         name = \"{member_package_name}\"\n\
         crate-type = [\"cdylib\", \"rlib\"]\n\
         \n\
         [dependencies]\n\
         pill_engine = {{ path = \"{engine_path}\" }}\n\
         {crate_name} = {{ path = \"{crate_path}\" }}\n",
        engine_path = render_manifest_path(&engine_directory),
        crate_path = render_manifest_path(&crate_directory),
    );
    let source = format!(
        "//! Loadable-artifact wrapper for the `{crate_name}` project editor crate.\n\
         //!\n\
         //! # Responsibilities\n\
         //!\n\
         //! - Builds the cdylib the editor host loads as `{crate_name}`, with the\n\
         //!   editor crate compiled inside it as a plain library.\n\
         //! - Carries the loadable-artifact entry points by expanding\n\
         //!   `{crate_name}::__pill_module_entry_points!()`.\n\
         //!\n\
         //! Generated by the host on startup; rewritten on every run, never\n\
         //! edited by hand.\n\
         \n\
         {crate_name}::__pill_module_entry_points!();\n"
    );
    write_module_member(&member_directory, &manifest, &source)
}

/// Writes one generated wrapper member's `Cargo.toml` and `src/lib.rs`, and
/// leaves a file alone when its content would not change.
///
/// # Errors
///
/// Returns [`ConfigError::HostModuleMemberCreationFailed`] when a directory or
/// file cannot be written.
fn write_module_member(
    member_directory: &Path,
    manifest: &str,
    source: &str,
) -> Result<(), ConfigError> {
    for (relative_path, contents) in [("Cargo.toml", manifest), ("src/lib.rs", source)] {
        let path = member_directory.join(relative_path);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|source| {
                ConfigError::HostModuleMemberCreationFailed {
                    path: parent.display().to_string(),
                    source,
                }
            })?;
        }
        let unchanged = std::fs::read_to_string(&path)
            .map(|existing| existing == contents)
            .unwrap_or(false);
        if unchanged {
            continue;
        }
        std::fs::write(&path, contents).map_err(|source| {
            ConfigError::HostModuleMemberCreationFailed {
                path: path.display().to_string(),
                source,
            }
        })?;
    }
    Ok(())
}

/// Whether the crate a generated wrapper wraps is still on disk.
///
/// Every generated wrapper names the crate it wraps by `path` in its own
/// manifest, next to an engine dependency that is always there. A wrapper whose
/// crate is gone is still picked up by the workspace glob, but its dependency
/// paths no longer resolve, which is why such a wrapper can be removed. One
/// whose crate is still there may belong to another host using the same
/// workspace (an editor host beside a game host), and removing it under that
/// host would leave it unable to rebuild a module it has already loaded.
fn wrapped_crate_exists(workspace_root: &Path, wrapper_directory: &Path) -> bool {
    let Ok(manifest) = std::fs::read_to_string(wrapper_directory.join("Cargo.toml")) else {
        return false;
    };
    let Ok(document) = manifest.parse::<DocumentMut>() else {
        return false;
    };
    for table_name in LINKING_DEPENDENCY_TABLES {
        let Some(table) = document.get(table_name).and_then(Item::as_table) else {
            continue;
        };
        for (dependency, entry) in table {
            // The engine dependency every generated wrapper carries points at
            // a crate that always exists, so it says nothing about the
            // wrapped one.
            if dependency == "pill_engine" {
                continue;
            }
            let crate_path = entry
                .as_inline_table()
                .and_then(|table| table.get("path"))
                .and_then(|path| path.as_str())
                .or_else(|| entry.get("path").and_then(Item::as_str));
            let Some(crate_path) = crate_path else {
                continue;
            };
            let crate_directory = Path::new(crate_path);
            let crate_directory = if crate_directory.is_absolute() {
                crate_directory.to_path_buf()
            } else {
                workspace_root.join(crate_directory)
            };
            if crate_directory.is_dir() {
                return true;
            }
        }
    }
    false
}

/// Removes the project editor wrappers an earlier run left behind.
///
/// Every `host_module_*` member under `projects_generated/` was written by
/// [`materialize_project_editor_wrapper`] for some project. One that the caller
/// does not keep, and whose crate has moved away, belongs to a project the host
/// no longer runs; the workspace glob would still pick it up as a member whose
/// dependency paths no longer resolve. One whose crate is still there belongs
/// to a project another host is running (an editor beside a game host) and
/// stays, so that host can keep rebuilding its editor crate.
///
/// Failures are ignored rather than returned: a member the host cannot remove
/// is a housekeeping problem, not a reason to refuse to start.
pub(crate) fn prune_stale_project_editor_wrappers(
    workspace_root: &Path,
    kept_wrapper: Option<&Path>,
) {
    let Ok(member_entries) = std::fs::read_dir(workspace_root.join(PROJECT_MEMBER_DIRECTORY))
    else {
        return;
    };
    for member_entry in member_entries.flatten() {
        let member_path = member_entry.path();
        let wraps_a_crate = member_path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with(HOST_MODULE_MEMBER_PREFIX));
        if !wraps_a_crate
            || !member_path.is_dir()
            || kept_wrapper == Some(member_path.as_path())
            || wrapped_crate_exists(workspace_root, &member_path)
        {
            continue;
        }
        let _ = std::fs::remove_dir_all(&member_path);
    }
}

/// Removes generated module wrappers whose crate is gone.
///
/// Every directory in an extension folder's `generated/`, or in the editor
/// folder's, whose name carries [`HOST_MODULE_MEMBER_PREFIX`] was written by
/// [`materialize_host_module_wrapper`]. One whose crate has moved to another
/// folder, or no longer exists, is left with dependency paths that do not
/// resolve, and Cargo then fails to load the workspace at all, so that one is
/// removed. One whose crate is still there is kept even when this run does not
/// load it: an editor host and a game host can share one workspace, and each
/// keeps the wrappers the other needs to rebuild a module it has loaded. A
/// wrapper written straight into `extensions/` is removed too.
///
/// A group folder keeps each of its extensions' wrappers in that extension's
/// own `generated/`, so the folders inside a group are searched as well.
///
/// Failures are ignored rather than returned: a stale member the host cannot
/// remove is a housekeeping problem, not a reason to refuse to start.
pub(crate) fn prune_stale_host_module_wrappers(workspace_root: &Path, kept_wrappers: &[PathBuf]) {
    let is_wrapper = |path: &Path| {
        path.is_dir()
            && path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(HOST_MODULE_MEMBER_PREFIX))
    };
    // Every `generated/` folder a wrapper can live in: one per extension folder
    // (the folders inside a group included), then the editor folder's.
    let mut generated_directories = Vec::new();
    if let Ok(folder_entries) = std::fs::read_dir(workspace_root.join(EXTENSION_DIRECTORY)) {
        for folder_entry in folder_entries.flatten() {
            let folder_path = folder_entry.path();
            // A wrapper written straight into `extensions/`.
            if is_wrapper(&folder_path) {
                let _ = std::fs::remove_dir_all(&folder_path);
                continue;
            }
            generated_directories.push(folder_path.join(GENERATED_DIRECTORY));
            if folder_path.join(EXTENSION_MODULES_DIRECTORY).is_dir() {
                continue;
            }
            // A directory without a `modules/` folder is a group folder, and
            // its children are the extension folders.
            let Ok(child_entries) = std::fs::read_dir(&folder_path) else {
                continue;
            };
            for child_entry in child_entries.flatten() {
                let child_path = child_entry.path();
                if child_path.is_dir() {
                    generated_directories.push(child_path.join(GENERATED_DIRECTORY));
                }
            }
        }
    }
    generated_directories.push(
        workspace_root
            .join(EDITOR_DIRECTORY)
            .join(GENERATED_DIRECTORY),
    );
    for generated_directory in generated_directories {
        let Ok(wrapper_entries) = std::fs::read_dir(&generated_directory) else {
            continue;
        };
        for wrapper_entry in wrapper_entries.flatten() {
            let wrapper_path = wrapper_entry.path();
            if is_wrapper(&wrapper_path)
                && !kept_wrappers.contains(&wrapper_path)
                && !wrapped_crate_exists(workspace_root, &wrapper_path)
            {
                let _ = std::fs::remove_dir_all(&wrapper_path);
            }
        }
    }
}
