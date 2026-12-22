//! Development shader reload, host half. Watches a shader source tree, cooks
//! it again when a file changes, and queues the results for the main thread.
//!
//! # Responsibilities
//!
//! - Watch one tree for HLSL edits, wait until a burst of events stops
//!   (debounce), then cook the whole tree with
//!   [`pill_assets::cook_shader_tree_with_include_directories`]. The renderer's
//!   shader crate runs [`pill_assets::cook_shader_tree`] in its build script,
//!   the same cook without the caller's extra header directories, so both
//!   produce the same outputs for that tree.
//! - Queue every output whose text changed as a [`CookedShader`] for the main
//!   thread, with the path of the output and the path of its source.
//!
//! # Design
//!
//! This worker watches two trees. The first is the `res/` of the crate that
//! holds the renderer's shader sources: the renderer module's export writes
//! its outputs into the shader assets built from that tree. The second is the
//! project's `res`, whose outputs are read by the shader asset's import, so
//! only the asset has to be reimported.
//!
//! The worker thread runs only host code and `slangc`. It never runs inside a
//! module image, so a data crate reload can swap the image at any time. The
//! main thread takes the queue at the frame boundary, after the reloads, and
//! looks the export up in the renderer generation that is current at that
//! moment.
//!
//! Cooking writes only stale outputs, so editing a header makes every source
//! stale again. A failed cook is logged and queues nothing, so the shaders
//! that are already loaded keep drawing. The worker queues every output whose
//! text differs from the last text it saw for that output, not only the
//! outputs this cook rebuilt. The renderer's build script runs the same cook
//! and can therefore reach an edited source first. The worker then finds
//! nothing stale, but the edit still has to reach the running world. Only
//! `.hlsl` events count, because the cooked `.wgsl` files sit beside the
//! sources and would otherwise feed back in as edits.

// Standard library
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};

// External crates
use pill_core::platform::Instant;
use pill_core::telemetry::telemetry_target;
use pill_core::{debug, info, warn};

// Current crate
use super::shared::{is_relevant_event, spawn_settled_watcher, WatcherLabels};

// =============================================================================
// Constants
// =============================================================================

/// Extension of the shader source files whose edits start a cook.
const SHADER_SOURCE_EXTENSION: &str = "hlsl";

// =============================================================================
// Types
// =============================================================================

/// One re-cooked WGSL file, waiting for the main thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CookedShader {
    /// The source relative to the watched tree, using `/` as the separator.
    ///
    /// The shader asset's import reads the file beside this one, so a project
    /// shader is reimported by this path.
    pub(crate) source_relative_path: String,
    /// The cooked file's path relative to the watched tree, using `/` as the
    /// separator.
    pub(crate) relative_path: String,
    /// The cooked file's new text.
    pub(crate) wgsl: String,
}

/// A running shader watcher. Dropping it stops the worker the next time it
/// has a shader to queue.
pub(crate) struct ShaderWatcher {
    /// The re-cooked files the worker has queued, oldest first.
    cooked_shaders: Receiver<CookedShader>,
}

impl ShaderWatcher {
    /// Starts a worker thread that watches `shaders_directory` and cooks the
    /// tree once a burst of edits stops.
    ///
    /// `tree_label` names the tree in the log line that announces the watch:
    /// the renderer module's name, or the project's.
    /// `extra_include_directories` are added to every source's include path
    /// after the tree's own directories. The project's watcher passes the
    /// header directories of the loaded modules, so a project shader can
    /// include a header that a module ships.
    ///
    /// Returns `Ok(None)` when the directory does not exist, because a tree
    /// with no shaders has nothing to reload.
    ///
    /// # Errors
    ///
    /// Returns a [`WatcherError`] when the watcher or its worker thread cannot
    /// be created, or when the directory cannot be registered with the
    /// watcher.
    pub(crate) fn spawn(
        tree_label: &str,
        shaders_directory: PathBuf,
        extra_include_directories: Vec<PathBuf>,
        failure_message: &'static str,
    ) -> Option<Self> {
        if !shaders_directory.is_dir() {
            return None;
        }

        let (cooked_sender, cooked_shaders) = channel::<CookedShader>();
        info!(
            target: telemetry_target::HOT_RELOAD,
            tree = tree_label,
            directory = %shaders_directory.display(),
            "watching shader sources for edits"
        );
        let tree_label = tree_label.to_owned();
        let started = std::thread::Builder::new()
            .name("pill-shader-watch-start".to_owned())
            .spawn(move || {
                // Step 1: Record the text each output has on disk now. A file
                // is queued only once its text differs from that record.
                let mut known_output_texts_by_path = read_output_texts(&shaders_directory);

                // Step 2: Start the shared watcher on `.hlsl` files; per batch of edits it cooks
                // the tree and queues the outputs whose text changed.
                let watching = spawn_settled_watcher(
                    shaders_directory,
                    WatcherLabels {
                        thread_name: "pill shader watcher",
                        callback_error_message: "shader watcher error",
                    },
                    is_relevant_event,
                    is_shader_source,
                    move |root, edited_paths| {
                        for shader in cook_shader_tree_for_changed_outputs(
                            root,
                            &edited_paths,
                            &mut known_output_texts_by_path,
                            &extra_include_directories,
                        ) {
                            if cooked_sender.send(shader).is_err() {
                                // The host dropped the watcher, so stop the worker.
                                return false;
                            }
                        }
                        true
                    },
                );
                if let Err(error) = watching {
                    warn!(
                        target: telemetry_target::HOT_RELOAD,
                        module = tree_label.as_str(),
                        "{failure_message}: {error}"
                    );
                }
            });
        match started {
            Ok(_) => Some(Self { cooked_shaders }),
            Err(error) => {
                warn!(
                    target: telemetry_target::HOT_RELOAD,
                    "{failure_message}: {error}"
                );
                None
            }
        }
    }

    /// Takes every shader cooked since the last call, without waiting for more.
    pub(crate) fn drain(&self) -> Vec<CookedShader> {
        self.cooked_shaders.try_iter().collect()
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Whether an edited file is one a cook reads.
///
/// Headers count as sources here. A header in an `include/` directory changes
/// what every source that includes it cooks to, so an edit to a header has to
/// start a cook just as an edit to a stage source does. The cooked `.wgsl`
/// files are not accepted, or the cook's own output would start another cook.
fn is_shader_source(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension == SHADER_SOURCE_EXTENSION)
}

/// Returns the text of every cooked `.wgsl` file under `shaders_directory`,
/// keyed by its path.
///
/// An output that cannot be read is left out, so the next cook queues it as
/// changed.
fn read_output_texts(shaders_directory: &Path) -> HashMap<PathBuf, String> {
    let Ok(layout) = pill_assets::shader_tree_layout(shaders_directory) else {
        return HashMap::new();
    };
    let mut output_texts_by_path = HashMap::new();
    for source_directory in &layout.source_directories {
        let Ok(entries) = std::fs::read_dir(source_directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path
                .extension()
                .is_some_and(|extension| extension == "wgsl")
            {
                if let Ok(text) = std::fs::read_to_string(&path) {
                    output_texts_by_path.insert(path, text);
                }
            }
        }
    }
    output_texts_by_path
}

/// Cooks the tree after a burst of edits, and returns every output whose text
/// differs from `known_output_texts_by_path`.
///
/// The returned texts are also recorded in `known_output_texts_by_path`, so
/// the same text is not queued twice. `edited_paths` holds the files whose
/// events started the cook; it is used only for the count in the log line.
/// `extra_include_directories` are the caller's header directories, which the
/// cook searches after the tree's own.
///
/// Every discovered source is compared, not only the outputs this cook rebuilt.
/// The renderer's build script cooks the same tree and can therefore reach an
/// edited source first; the edit still has to reach the running world.
///
/// A failed cook is logged and returns nothing, so the running shaders keep the
/// text they have.
fn cook_shader_tree_for_changed_outputs(
    shaders_directory: &Path,
    edited_paths: &[PathBuf],
    known_output_texts_by_path: &mut HashMap<PathBuf, String>,
    extra_include_directories: &[PathBuf],
) -> Vec<CookedShader> {
    // Step 1: Cook the tree. A failed cook queues nothing, so the shaders
    // already loaded keep drawing.
    let cook_started_at = Instant::now();
    let cook_report = match pill_assets::cook_shader_tree_with_include_directories(
        shaders_directory,
        extra_include_directories,
    ) {
        Ok(cook_report) => cook_report,
        Err(error) => {
            warn!(
                target: telemetry_target::HOT_RELOAD,
                "shader cook failed; keeping the previous shaders: {error}"
            );
            return Vec::new();
        }
    };

    // Step 2: Queue every output whose text changed, in discovery order.
    let mut changed_shaders = Vec::new();
    for source in &cook_report.discovered_sources {
        let output_path = source.with_extension("wgsl");
        // A source that the SPIR-V rule compiled instead of the WGSL rule (a
        // ray tracing or compute stage) has no WGSL to hand over. The module
        // embeds its SPIR-V at build time, so the watcher logs this at debug
        // and moves on.
        if !output_path.is_file() && source.with_extension("spv").is_file() {
            debug!(
                target: telemetry_target::HOT_RELOAD,
                source = %source.display(),
                "cooked to SPIR-V; the renderer embeds it at build time"
            );
            continue;
        }
        let Some(relative_path) = relative_path_from_root(shaders_directory, &output_path) else {
            continue;
        };
        let Some(source_relative_path) = relative_path_from_root(shaders_directory, source) else {
            continue;
        };
        let wgsl_text = match std::fs::read_to_string(&output_path) {
            Ok(wgsl_text) => wgsl_text,
            Err(error) => {
                warn!(
                    target: telemetry_target::HOT_RELOAD,
                    path = %output_path.display(),
                    "cooked shader could not be read: {error}"
                );
                continue;
            }
        };
        if known_output_texts_by_path.get(&output_path) == Some(&wgsl_text) {
            continue;
        }
        known_output_texts_by_path.insert(output_path, wgsl_text.clone());
        changed_shaders.push(CookedShader {
            source_relative_path,
            relative_path,
            wgsl: wgsl_text,
        });
    }
    info!(
        target: telemetry_target::HOT_RELOAD,
        edited = edited_paths.len(),
        recooked = cook_report.rebuilt_outputs.len(),
        changed = changed_shaders.len(),
        cook_ms = cook_started_at.elapsed().as_millis() as u64,
        "shader sources re-cooked"
    );
    changed_shaders
}

/// Returns `path` relative to `root`, using `/` as the separator, in the form
/// the renderer's shader records use.
///
/// Returns `None` when `path` is outside `root`.
fn relative_path_from_root(root: &Path, path: &Path) -> Option<String> {
    let relative_path = path.strip_prefix(root).ok()?;
    let path_components: Vec<String> = relative_path
        .components()
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
        .collect();
    Some(path_components.join("/"))
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_relative_path_uses_forward_slashes() {
        let root = Path::new("crate").join("res");
        let output_path = root
            .join("shaders")
            .join("pbr_pipeline")
            .join("pbr_fragment.wgsl");

        assert_eq!(
            relative_path_from_root(&root, &output_path).as_deref(),
            Some("shaders/pbr_pipeline/pbr_fragment.wgsl")
        );
        assert_eq!(
            relative_path_from_root(&root, Path::new("elsewhere.wgsl")),
            None
        );
    }

    #[test]
    fn a_header_edit_counts_as_a_source_edit() {
        let root = Path::new("res").join("shaders");

        assert!(is_shader_source(&root.join("unlit_fragment.hlsl")));
        assert!(is_shader_source(&root.join("include").join("common.hlsl")));
        assert!(!is_shader_source(&root.join("unlit_fragment.wgsl")));
        assert!(!is_shader_source(&root.join("unlit_fragment.hlsl.meta")));
    }

    #[test]
    fn a_missing_directory_starts_no_watcher() {
        let missing_directory =
            std::env::temp_dir().join("pill_host_shader_watcher_missing_directory");

        let watcher = ShaderWatcher::spawn("test", missing_directory, Vec::new(), "not started");

        assert!(watcher.is_none());
    }
}
