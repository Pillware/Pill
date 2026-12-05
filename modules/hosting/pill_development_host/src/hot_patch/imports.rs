//! The imports a generated patch carries, each rewritten to a path the patch
//! can resolve.
//!
//! # Responsibilities
//!
//! - Import the changed file's own public items that the copied body uses, so
//!   an item declared beside the patched function is in scope.
//! - Keep the file's top-level imports that the copied body can name, and
//!   leave out the rest.
//! - Rewrite every kept import to a path the patch crate can resolve: `crate`,
//!   `self`, `super` and a bare module name become paths inside the patched
//!   crate.
//!
//! # Design
//!
//! A patch is compiled as its own crate that links the patched crate's rlib.
//! A path in it can only reach `std`, an `--extern` crate, the prelude, or a
//! public item of the patched crate. An item declared in the changed file is
//! therefore imported by its full path, but only when the crate root does not
//! already provide the name. The generated source contains `use <package>::*`,
//! which reaches every name the crate root makes public, while a path through
//! a private module would not resolve. For the same reason, an import the
//! patch cannot resolve is left out when the body never names anything it
//! binds: the unresolved path would fail the compile, and the body does not
//! need it.

// Standard library
use std::path::Path;

// Current crate
use super::source;

// =============================================================================
// Types
// =============================================================================

/// The package, source tree and module path that one generated patch is
/// rooted in.
pub(super) struct PatchScope<'a> {
    /// The patched package, which stands in for `crate` in every rewritten
    /// path.
    pub(super) package: &'a str,
    /// The patched crate's source directory, where its modules' files live.
    pub(super) source_root: &'a Path,
    /// The patched crate's root file, whose public names the generated
    /// `use <package>::*` already reaches.
    pub(super) crate_root: &'a Path,
    /// The changed file's module path, the package first.
    pub(super) module_path: &'a [String],
}

impl PatchScope<'_> {
    /// The `use` statements a patch for one body needs: first the changed
    /// file's own public items that the body names, then the file's imports
    /// that name something the body uses.
    ///
    /// A glob is always kept, because the names it brings in cannot be listed
    /// here.
    pub(super) fn imports_for(
        &self,
        file_source: &str,
        statements: &[String],
        body: &str,
    ) -> Vec<String> {
        // Step 1: import the changed file's own public items that the body
        // names. A file below the crate root needs them by their full path;
        // the crate root needs none, because the generated source imports the
        // package already.
        let own_item_names = if self.module_path.len() >= 2 {
            public_item_names(file_source)
        } else {
            Vec::new()
        };
        let mut imports = self.own_items_used_by(&own_item_names, body);
        // Step 2: keep the file's top-level imports that the body uses, rooted
        // where the patch crate can resolve them.
        for statement in statements {
            let Some(path) = use_path(statement) else {
                continue;
            };
            let names_bound_by_path = bound_names(path);
            let body_may_use_it = imports_a_glob(path)
                || names_bound_by_path
                    .iter()
                    .any(|name| body_names_identifier(body, name));
            if !body_may_use_it {
                continue;
            }
            // A `pub use` re-export is both one of the file's public items and
            // one of its top-level `use` statements, so it binds a name the
            // item import above already bound. The item import wins and this
            // statement is dropped: `use path::name;` brings every namespace of
            // the item into scope, so the two bindings collide even when one is
            // a module and the other a function of the same name. A glob binds
            // no listable name, so it can never collide and is always kept.
            if !imports_a_glob(path)
                && names_bound_by_path
                    .iter()
                    .all(|name| own_item_names.contains(name))
            {
                continue;
            }
            imports.push(self.root_import_statement(statement, path));
        }
        imports
    }

    /// Imports for the changed file's own public items that the body names and
    /// the crate root does not provide.
    ///
    /// An item the crate root already provides needs no import: the generated
    /// source imports the package, so its public names are already in scope.
    fn own_items_used_by(&self, own_item_names: &[String], body: &str) -> Vec<String> {
        if own_item_names.is_empty() {
            return Vec::new();
        }
        // The patch defines this function itself, so importing the item of the
        // same name would define the name twice.
        let defined_name = declared_item_name(body.trim_start()).unwrap_or_default();
        // A name the crate root already provides arrives through
        // `use <package>::*`, which always resolves. The module's own path
        // would fail whenever that module is private, and most project modules
        // are private.
        let crate_root_source = std::fs::read_to_string(self.crate_root).unwrap_or_default();
        let crate_root_names = public_item_names(&crate_root_source);
        let joined_module_path = self.module_path.join("::");
        let mut imports: Vec<String> = Vec::new();
        for name in own_item_names {
            if *name == defined_name
                || crate_root_names.contains(name)
                || !body_names_identifier(body, name)
            {
                continue;
            }
            let statement = format!("use {joined_module_path}::{name};");
            if !imports.contains(&statement) {
                imports.push(statement);
            }
        }
        imports
    }

    /// The import statement with its leading `crate`, `self` or `super`
    /// segments, or its leading module name, rewritten so the patch crate can
    /// resolve it. The statement comes back unchanged when it already names a
    /// crate the patch links.
    fn root_import_statement(&self, statement: &str, path: &str) -> String {
        // Every rewritten path starts from the package, followed by the file's
        // own module segments.
        let mut root_segments: Vec<&str> = vec![self.package];
        root_segments.extend(self.module_path.iter().skip(1).map(String::as_str));
        let mut remaining_path = path;
        let mut is_first_segment = true;
        loop {
            let (first_segment, path_after_segment) = split_first_segment(remaining_path);
            let rewritten = match first_segment {
                "crate" if is_first_segment => {
                    root_segments.truncate(1);
                    true
                }
                "self" if is_first_segment => true,
                // Each `super` steps one module up from the file's own module.
                "super" => {
                    if root_segments.len() > 1 {
                        root_segments.pop();
                    }
                    true
                }
                // A bare first name is a module of the file's own module, which
                // is how Rust reads the path. An extern crate is not a module
                // of this crate, so it stays as written.
                module if is_first_segment && self.declares_module(module) => {
                    root_segments.push(module);
                    true
                }
                _ => false,
            };
            if !rewritten {
                break;
            }
            remaining_path = path_after_segment;
            is_first_segment = false;
        }
        if is_first_segment {
            // Nothing was rewritten, so the path names a crate the patch
            // already links.
            return statement.to_string();
        }
        format!("use {}{remaining_path};", root_segments.join("::"))
    }

    /// Whether the changed file's module declares a child module called
    /// `name`.
    ///
    /// The check looks on disk, because this function is given only the module
    /// path and not the file text: `src/<name>.rs` and `src/<name>/mod.rs`
    /// beside a module of the crate root, and the same two names one folder
    /// deeper for each module segment below it.
    fn declares_module(&self, name: &str) -> bool {
        if name.is_empty()
            || !name
                .chars()
                .all(|character| character.is_alphanumeric() || character == '_')
        {
            return false;
        }
        let mut module_directory = self.source_root.to_path_buf();
        for segment in &self.module_path[1..] {
            module_directory.push(segment);
        }
        module_directory.join(format!("{name}.rs")).is_file()
            || module_directory.join(name).join("mod.rs").is_file()
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// The path a `use` statement names, without the keyword and the semicolon.
fn use_path(statement: &str) -> Option<&str> {
    Some(
        statement
            .trim()
            .strip_prefix("use ")?
            .strip_suffix(';')?
            .trim(),
    )
}

/// Whether the path imports a glob, whose names cannot be listed.
fn imports_a_glob(path: &str) -> bool {
    path.contains('*')
}

/// Every name a file makes public at its top level: declared items and
/// `pub use` re-exports.
///
/// Only the file's own top level counts, so a method inside an `impl` block
/// and a name reached through a nested module are both left out.
fn public_item_names(source: &str) -> Vec<String> {
    let is_code_by_byte = source::code_mask(source);
    let bytes = source.as_bytes();
    let mut item_name_list = Vec::new();
    let mut brace_depth = 0i32;
    for (byte_index, byte) in bytes.iter().enumerate() {
        if !is_code_by_byte[byte_index] {
            continue;
        }
        match *byte {
            b'{' => brace_depth += 1,
            b'}' => brace_depth -= 1,
            b'p' if brace_depth == 0 && source[byte_index..].starts_with("pub ") => {
                let declaration = &source[byte_index + "pub ".len()..];
                if let Some(re_export) = declaration.strip_prefix("use ") {
                    if let Some(re_export_end) = re_export.find(';') {
                        item_name_list.extend(bound_names(&re_export[..re_export_end]));
                    }
                } else if let Some(name) = declared_item_name(declaration) {
                    item_name_list.push(name);
                }
            }
            _ => {}
        }
    }
    item_name_list
}

/// The name a declaration introduces: the identifier after the `struct`,
/// `enum`, `type`, `fn`, `mod` or other keyword in the list.
fn declared_item_name(declaration: &str) -> Option<String> {
    const DECLARATION_KEYWORDS: [&str; 9] = [
        "struct ", "enum ", "union ", "type ", "trait ", "const ", "static ", "fn ", "mod ",
    ];
    let after_keyword = DECLARATION_KEYWORDS
        .iter()
        .find_map(|keyword| declaration.strip_prefix(keyword))?;
    let name: String = after_keyword
        .chars()
        .take_while(|character| character.is_alphanumeric() || *character == '_')
        .collect();
    if name.is_empty() {
        None
    } else {
        Some(name)
    }
}

/// The first path segment, and the rest of the path starting at the `::` that
/// follows it.
fn split_first_segment(path: &str) -> (&str, &str) {
    match path.find("::") {
        Some(separator) => (path[..separator].trim(), &path[separator..]),
        None => (path.trim(), ""),
    }
}

/// Every name the path binds, so a caller can ask whether the body uses one.
///
/// An `as _` alias binds nothing and is not listed.
fn bound_names(path: &str) -> Vec<String> {
    let mut bound_name_list = Vec::new();
    collect_bound_names(path.trim(), &mut bound_name_list);
    bound_name_list
}

/// Adds the names one path binds, descending into its brace groups.
fn collect_bound_names(path: &str, bound_name_list: &mut Vec<String>) {
    let trimmed_path = path.trim();
    if trimmed_path.is_empty() || trimmed_path.ends_with('*') {
        return;
    }
    if let Some(open_offset) = trimmed_path.find('{') {
        let path_before_group = trimmed_path[..open_offset]
            .trim_end_matches("::")
            .trim_end_matches(':')
            .trim();
        let close_offset =
            closing_brace(trimmed_path, open_offset).unwrap_or(trimmed_path.len() - 1);
        for group_item in split_top_level_items(&trimmed_path[open_offset + 1..close_offset]) {
            let trimmed_item = group_item.trim();
            if trimmed_item == "self" {
                // `use a::{self, b};` binds `a` itself.
                if let Some(last_segment) = path_before_group.rsplit("::").next() {
                    bound_name_list.push(last_segment.to_string());
                }
            } else {
                collect_bound_names(trimmed_item, bound_name_list);
            }
        }
        return;
    }
    if let Some((_, alias)) = trimmed_path.rsplit_once(" as ") {
        let alias = alias.trim();
        if !alias.is_empty() && alias != "_" {
            bound_name_list.push(alias.to_string());
        }
        return;
    }
    if let Some(last_segment) = trimmed_path.rsplit("::").next() {
        if !matches!(last_segment, "self" | "super" | "crate") {
            bound_name_list.push(last_segment.to_string());
        }
    }
}

/// The offset of the `}` that closes the `{` at `open_offset`.
fn closing_brace(path: &str, open_offset: usize) -> Option<usize> {
    let mut brace_depth = 0i32;
    for (offset, character) in path[open_offset..].char_indices() {
        match character {
            '{' => brace_depth += 1,
            '}' => {
                brace_depth -= 1;
                if brace_depth == 0 {
                    return Some(open_offset + offset);
                }
            }
            _ => {}
        }
    }
    None
}

/// The comma-separated items of a brace group, ignoring commas inside nested
/// groups.
fn split_top_level_items(group: &str) -> Vec<&str> {
    let mut group_items = Vec::new();
    let mut brace_depth = 0i32;
    let mut item_start = 0usize;
    for (offset, character) in group.char_indices() {
        match character {
            '{' => brace_depth += 1,
            '}' => brace_depth -= 1,
            ',' if brace_depth == 0 => {
                group_items.push(&group[item_start..offset]);
                item_start = offset + character.len_utf8();
            }
            _ => {}
        }
    }
    group_items.push(&group[item_start..]);
    group_items
}

/// Whether `body` names `name` as a whole identifier of its code.
///
/// Comments and string literals are not code, so a name written only in one is
/// not a use. The editor shell mentions its own `tests` module in a comment;
/// without this mask the patch would import a `tests` module that only test
/// builds declare, and the patch would not compile.
fn body_names_identifier(body: &str, name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    let is_code_by_byte = source::code_mask(body);
    let mut search_from = 0;
    while let Some(offset) = body[search_from..].find(name) {
        let match_start = search_from + offset;
        let match_end = match_start + name.len();
        let before_is_identifier = body[..match_start]
            .chars()
            .next_back()
            .is_some_and(is_identifier_character);
        let after_is_identifier = body[match_end..]
            .chars()
            .next()
            .is_some_and(is_identifier_character);
        if !before_is_identifier
            && !after_is_identifier
            && is_code_by_byte[match_start..match_end]
                .iter()
                .all(|is_code| *is_code)
        {
            return true;
        }
        search_from = match_end;
    }
    false
}

/// Whether `character` can be part of an identifier, so a match next to it is
/// part of a longer name.
fn is_identifier_character(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    // Current crate
    use super::*;
    use crate::scratch::ScratchDirectory;

    /// A scope for a module file of a crate whose source directory holds the
    /// given files. The crate root is not on disk, so it contributes no names.
    fn module_scope<'a>(package: &'a str, module_path: &'a [String]) -> PatchScope<'a> {
        PatchScope {
            package,
            source_root: Path::new("unused"),
            crate_root: Path::new("unused"),
            module_path,
        }
    }

    /// A public type declared beside the function is imported by its full
    /// path, because the crate root does not re-export it.
    #[test]
    fn a_module_file_imports_its_own_public_item() {
        let module_path = vec![String::from("pill_audio"), String::from("audio_manager")];
        let scope = module_scope("pill_audio", &module_path);
        let file_source = "pub struct AudioSettings { pub ear_separation: f32 }\n";

        let imports = scope.imports_for(
            file_source,
            &[],
            "fn applier(&mut self, settings: &AudioSettings) {\
             let next = AudioSettings::default(); let _ = (settings, next); }",
        );

        assert_eq!(
            imports,
            vec!["use pill_audio::audio_manager::AudioSettings;"]
        );
    }

    /// The function the patch defines is never imported: its own text names
    /// it, and an import would define the name twice.
    #[test]
    fn the_function_the_patch_defines_is_not_imported() {
        let module_path = vec![String::from("pill_audio"), String::from("audio_manager")];
        let scope = module_scope("pill_audio", &module_path);
        let file_source = "pub fn ambient_system() {}\n";

        let imports = scope.imports_for(
            file_source,
            &[],
            "fn ambient_system() { ambient_system(); }",
        );

        assert!(imports.is_empty(), "{imports:?}");
    }

    /// A `pub use` re-export is a public item of the file and one of its
    /// top-level `use` statements at once, so a body naming it reaches the name
    /// twice. Only one import may be emitted: two explicit imports of one name
    /// do not compile, and a patch that does not compile falls back to a full
    /// reload.
    #[test]
    fn a_re_export_the_body_names_is_imported_once() {
        let module_path = vec![String::from("pill_editor_shell"), String::from("shell")];
        let scope = module_scope("pill_editor_shell", &module_path);
        let file_source = "pub mod claim;\n\npub use claim::claim_shell_context;\n";

        let imports = scope.imports_for(
            file_source,
            &[String::from("use claim::claim_shell_context;")],
            "fn run_frame(context: u8) { claim_shell_context(context); }",
        );

        assert_eq!(
            imports,
            vec!["use pill_editor_shell::shell::claim_shell_context;"]
        );
    }

    /// A file that declares a module and re-exports a function under the same
    /// name, as the editor shell does with `panel_windows`. Importing the item,
    /// `use path::panel_windows;`, brings every namespace of the name into
    /// scope, so the re-export statement binding the function collides with it
    /// and has to go.
    #[test]
    fn a_re_export_of_a_module_of_its_own_name_is_imported_once() {
        let module_path = vec![String::from("pill_editor_shell"), String::from("shell")];
        let scope = module_scope("pill_editor_shell", &module_path);
        let file_source =
            "pub mod panel_windows;\n\npub use panel_windows::{panel_windows, PanelFeed};\n";

        let imports = scope.imports_for(
            file_source,
            &[String::from(
                "use panel_windows::{panel_windows, PanelFeed};",
            )],
            "fn run_frame(feed: &mut PanelFeed) { panel_windows(feed); }",
        );

        assert_eq!(
            imports,
            vec![
                "use pill_editor_shell::shell::panel_windows;",
                "use pill_editor_shell::shell::PanelFeed;",
            ]
        );
    }

    /// The crate root needs no import of its own: the generated source imports
    /// the package already.
    #[test]
    fn the_crate_root_adds_no_import_for_its_own_items() {
        let module_path = vec![String::from("project")];
        let scope = module_scope("project", &module_path);
        let file_source = "pub struct FrameCounter { pub count: u64 }\n";

        assert!(scope
            .imports_for(
                file_source,
                &[],
                "fn counter() { let _ = FrameCounter { count: 0 }; }"
            )
            .is_empty());
    }

    /// An item the crate root already provides is left to `use <package>::*`:
    /// naming the module's own path would fail when that module is private.
    #[test]
    fn an_item_the_crate_root_provides_is_left_to_the_package_glob() {
        let directory = ScratchDirectory::new("imports_provided_by_root");
        let crate_root = directory.write("lib.rs", "pub use physics::simulate_ball;\n");
        let module_path = vec![String::from("project"), String::from("physics")];
        let scope = PatchScope {
            package: "project",
            source_root: directory.path(),
            crate_root: &crate_root,
            module_path: &module_path,
        };
        let file_source = "pub fn simulate_ball(state: &mut PhysicsState) {}\n";

        let imports = scope.imports_for(
            file_source,
            &[],
            "fn physics_system() { simulate_ball(&mut state); }",
        );

        assert!(imports.is_empty(), "{imports:?}");
    }

    /// An import the body never names is left out, even though the patch
    /// cannot resolve it.
    #[test]
    fn an_import_the_body_never_names_is_left_out() {
        let module_path = vec![String::from("project")];
        let scope = module_scope("project", &module_path);

        let imports = scope.imports_for(
            "",
            &[String::from(
                "use physics::{ball_spawn_state, physics_system};",
            )],
            "fn counter_system() { let _threshold = 200.0; }",
        );

        assert!(imports.is_empty(), "{imports:?}");
    }

    /// An import the body names is kept, and is rewritten to a path the patch
    /// can resolve.
    #[test]
    fn an_import_the_body_names_is_rooted() {
        let module_path = vec![String::from("pill_audio"), String::from("audio_manager")];
        let scope = module_scope("pill_audio", &module_path);

        let imports = scope.imports_for(
            "",
            &[String::from("use crate::sound::Sound;")],
            "fn play(&self, sound: Sound) {}",
        );

        assert_eq!(imports, vec!["use pill_audio::sound::Sound;"]);
    }

    /// `super` steps up from the file's own module, `crate` becomes the
    /// package, and a bare module name is looked up as a child module of the
    /// file's module.
    #[test]
    fn every_relative_root_is_rewritten() {
        let directory = ScratchDirectory::new("imports_relative_roots");
        directory.write("audio_manager/effects.rs", "");
        let module_path = vec![String::from("pill_audio"), String::from("audio_manager")];
        let scope = PatchScope {
            package: "pill_audio",
            source_root: directory.path(),
            crate_root: directory.path(),
            module_path: &module_path,
        };

        let imports = scope.imports_for(
            "",
            &[
                String::from("use super::AudioManager;"),
                String::from("use crate::sound::Sound;"),
                String::from("use effects::Reverb;"),
                String::from("use serde::Deserialize;"),
            ],
            "fn apply(&self, manager: AudioManager, sound: Sound, reverb: Reverb, d: Deserialize) {}",
        );

        assert_eq!(imports[0], "use pill_audio::AudioManager;");
        assert_eq!(imports[1], "use pill_audio::sound::Sound;");
        assert_eq!(
            imports[2],
            "use pill_audio::audio_manager::effects::Reverb;"
        );
        // An extern crate is not a module of this crate, so it stays as
        // written.
        assert_eq!(imports[3], "use serde::Deserialize;");
    }

    /// A glob is kept, because the names it brings in cannot be listed.
    #[test]
    fn a_glob_is_kept() {
        let directory = ScratchDirectory::new("imports_glob");
        directory.write("settings.rs", "");
        let module_path = vec![String::from("project")];
        let scope = PatchScope {
            package: "project",
            source_root: directory.path(),
            crate_root: directory.path(),
            module_path: &module_path,
        };

        let imports =
            scope.imports_for("", &[String::from("use settings::*;")], "fn movement() {}");

        assert_eq!(imports, vec!["use project::settings::*;"]);
    }

    /// A brace group binds each name it lists, aliases included, so a body
    /// naming one keeps the whole statement.
    #[test]
    fn a_brace_group_binds_the_names_it_lists() {
        assert_eq!(
            bound_names("{AtomicBool, Ordering as Order, nested::{Alpha, Beta}}"),
            vec![
                String::from("AtomicBool"),
                String::from("Order"),
                String::from("Alpha"),
                String::from("Beta"),
            ]
        );
        assert!(bound_names("*").is_empty());
    }

    /// A name written only in a comment is not a use. The editor shell mentions
    /// its own `tests` module in a comment; read as a use, that name would
    /// import a module that only test builds declare.
    #[test]
    fn a_name_in_a_comment_is_not_a_use() {
        let module_path = vec![String::from("pill_editor_shell"), String::from("shell")];
        let scope = module_scope("pill_editor_shell", &module_path);
        let file_source = "#[cfg(test)]\npub mod tests;\n\npub fn run_frame() {}\n";

        let imports = scope.imports_for(
            file_source,
            &[],
            "fn run_frame() {\n    // The shell's own tests read this line.\n}",
        );

        assert!(imports.is_empty(), "{imports:?}");
    }

    /// A name is matched as a whole identifier, so a longer name containing it
    /// does not keep its import.
    #[test]
    fn a_name_matches_as_a_whole_identifier() {
        assert!(body_names_identifier(
            "AudioSettings::default()",
            "AudioSettings"
        ));
        assert!(!body_names_identifier(
            "MyAudioSettings::default()",
            "AudioSettings"
        ));
        assert!(!body_names_identifier("audio_settings", "AudioSettings"));
    }
}
