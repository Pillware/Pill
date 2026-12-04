//! The settings index: what every entry declares, read from the source.
//!
//! # Responsibilities
//!
//! - Reads the settings model's own vocabulary: the three timings, their
//!   explanations, and the `enabled` switch every entry starts with.
//! - Reads each entry a project's settings file can name: the entries the host
//!   declares with [`ModuleSettingsSchema`], the modules that declare a
//!   `#[derive(PillSettings)]` struct, and the build options a module's manifest
//!   lists.
//! - Reads the project metadata keys and the two settings file names, which the
//!   settings dump's header quotes.
//!
//! # Design
//!
//! An index is read the same way the `--list-settings` dump was always read:
//! from the declarations, without compiling anything. A schema that a module
//! compiles into its own artifact and a schema read here therefore describe one
//! thing, and a test compares them for every module that does build.
//!
//! Every setting is stored as an owned [`OwnedSettingSpec`] - the text the
//! declaration wrote, parsed once - so the model's resolution can read the
//! index exactly as it reads a compiled schema.

// Standard library
use std::collections::BTreeMap;
use std::io;
use std::path::Path;

// External crates
// (none)

// Current crate
use pill_engine_core::{ApplyTiming, OwnedSettingSpec, OwnedSettingsSchema, SettingsValue};

use crate::manifest;
use crate::source::{
    self, attribute_arguments, attribute_has, attribute_text, body_span, const_initializer,
    documentation_lines, documentation_summary, find_keyword_name, find_text, find_word,
    item_preamble, parse_struct_literal, read_members, split_top_level, string_value, Attributes,
    RustSource, ScanError,
};

// =============================================================================
// Constants
// =============================================================================

/// The derive that declares a module's settings.
pub const SETTINGS_DERIVE: &str = "PillSettings";

/// The attribute the derive and its fields take their arguments from.
pub const SETTINGS_ATTRIBUTE: &str = "pill";

/// The constructor of an entry's schema.
pub const SCHEMA_CONSTRUCTOR: &str = "ModuleSettingsSchema::new(";

/// The type of one declared setting.
pub const SETTING_SPEC_TYPE: &str = "SettingSpec";

/// The enum of timings.
pub const TIMING_ENUM: &str = "ApplyTiming";

/// The timing a build option has, because each one is a cargo feature.
pub const BUILD_TIMING_VARIANT: &str = "Build";

/// The constant listing the project metadata keys.
pub const METADATA_CONSTANT: &str = "PROJECT_METADATA_KEYS";

/// The constant naming the settings file.
pub const SETTINGS_FILE_CONSTANT: &str = "PROJECT_SETTINGS_FILE";

/// The constant naming the local override.
pub const LOCAL_SETTINGS_FILE_CONSTANT: &str = "PROJECT_SETTINGS_LOCAL_FILE";

/// The method whose documentation states how an environment variable names a
/// setting.
pub const ENVIRONMENT_VARIABLE_METHOD: &str = "environment_variable";

/// The suffix every editor crate's package name carries; an editor crate is
/// never listed under `modules:`.
pub const EDITOR_CRATE_SUFFIX: &str = "_editor";

/// The extensions folder, below the workspace root.
const EXTENSIONS_DIRECTORY: &str = "extensions";

/// The folder holding one extension's crates.
const EXTENSION_MODULES_DIRECTORY: &str = "modules";

/// The crate that is an extension itself.
const EXTENSION_RUNTIME_DIRECTORY: &str = "runtime";

/// The crate that holds an extension's editor part.
const EXTENSION_EDITOR_DIRECTORY: &str = "editor";

/// The names a Rust integer field can have.
const INTEGER_TYPES: [&str; 12] = [
    "i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize",
];

/// The names a Rust float field can have.
const FLOAT_TYPES: [&str; 2] = ["f32", "f64"];

/// The names a Rust text field can have.
const TEXT_TYPES: [&str; 4] = ["String", "str", "PathBuf", "Path"];

// =============================================================================
// Facts
// =============================================================================

/// What every setting declaration shares, read from the settings model.
#[derive(Clone, Debug, PartialEq)]
pub struct Facts {
    /// Each timing's name by its variant, such as `Live` -> `live`.
    pub timing_names: BTreeMap<String, String>,
    /// Each timing's explanation, in the order the enum declares the timings.
    pub timing_descriptions: Vec<(String, String)>,
    /// The timing a setting has when its declaration names none.
    pub default_timing: ApplyTiming,
    /// The `enabled` switch every entry declares first.
    pub enabled: OwnedSettingSpec,
}

impl Facts {
    /// The timing a variant spells, falling back to the default.
    pub fn timing(&self, variant: &str) -> ApplyTiming {
        self.timing_names
            .get(variant.trim())
            .and_then(|name| ApplyTiming::parse(name))
            .unwrap_or(self.default_timing)
    }
}

// =============================================================================
// IndexEntry
// =============================================================================

/// One entry a project's settings file can name, with what it declares.
#[derive(Clone, Debug, PartialEq)]
pub struct IndexEntry {
    /// The entry's name: a crate name, `engine`, `host` or `editor`.
    pub name: String,
    /// The summary of the doc comment above the declaration.
    pub description: String,
    /// The declared settings, `enabled` first.
    pub settings: Vec<OwnedSettingSpec>,
    /// The data crate this module draws with, when it is a renderer.
    pub renderer_data: Option<String>,
    /// The build this module serves, as a cfg expression, when it declares one.
    pub renderer_target: Option<String>,
}

impl IndexEntry {
    /// The entry as the model's resolution reads it.
    pub fn schema(&self) -> OwnedSettingsSchema {
        OwnedSettingsSchema {
            module: self.name.clone(),
            settings: self.settings.clone(),
        }
    }
}

// =============================================================================
// SettingsIndex
// =============================================================================

/// Every entry a project's settings file can name, read from one checkout.
#[derive(Clone, Debug, PartialEq)]
pub struct SettingsIndex {
    /// The vocabulary every declaration shares.
    pub facts: Facts,
    /// The project metadata keys, with their descriptions.
    pub metadata: Vec<(String, String)>,
    /// What the metadata block is, from the constant's own documentation.
    pub metadata_description: String,
    /// The entries the host declares a schema for, such as `host:`.
    pub schemas: Vec<IndexEntry>,
    /// Every module that declares settings or build options.
    pub modules: Vec<IndexEntry>,
    /// The modules whose only setting is `enabled`.
    pub enabled_only_modules: Vec<String>,
    /// The settings file's name.
    pub settings_file: String,
    /// The local override's name.
    pub local_settings_file: String,
    /// What the local override is, from its declaration's documentation.
    pub local_settings_description: String,
    /// How an environment variable names a setting, from the model's
    /// documentation.
    pub environment_variable_description: String,
}

impl SettingsIndex {
    /// Reads the index of one checkout.
    ///
    /// # Errors
    ///
    /// Returns an error when the workspace cannot be read, or when a
    /// declaration the index starts from is missing or ambiguous.
    pub fn read(repository_root: &Path) -> io::Result<Self> {
        let sources = source::load_sources(repository_root)?;
        Self::from_sources(repository_root, &sources).map_err(declaration_error)
    }

    /// Reads the index from sources a caller has already loaded.
    ///
    /// # Errors
    ///
    /// Returns an error when a declaration the index starts from is missing or
    /// ambiguous.
    pub fn from_sources(repository_root: &Path, sources: &[RustSource]) -> Result<Self, ScanError> {
        let facts = read_facts(sources)?;
        let mut schemas = read_schema_entries(sources, &facts)?;
        let (metadata_description, metadata) = read_metadata_keys(sources)?;
        let settings_file = text_constant(sources, SETTINGS_FILE_CONSTANT)?.0;
        let local = text_constant(sources, LOCAL_SETTINGS_FILE_CONSTANT)?;
        let local_settings_description =
            documentation_summary(&documentation_lines(item_preamble(local.1, local.2)));
        let environment = find_method(sources, SETTING_SPEC_TYPE, ENVIRONMENT_VARIABLE_METHOD)?;
        let environment_variable_description = documentation_summary(&documentation_lines(
            item_preamble(environment.0, environment.1),
        ));
        let (mut modules, enabled_only_modules) =
            read_module_entries(repository_root, sources, &facts)?;
        // A module may declare its schema as a constant instead of deriving it -
        // the software renderer's profile settings are lists and tables the
        // derive cannot spell. Such a schema is that module's entry, not a
        // fourth host entry: merge it with the crate's own contribution (its
        // manifest build options) and list the entry once.
        for entry in std::mem::take(&mut schemas) {
            match modules.iter_mut().find(|module| module.name == entry.name) {
                Some(module) => {
                    let contributed: Vec<OwnedSettingSpec> =
                        module.settings.drain(..).skip(1).collect();
                    module.settings = entry.settings;
                    module.settings.extend(contributed);
                    if !entry.description.is_empty() {
                        module.description = entry.description;
                    }
                }
                None => schemas.push(entry),
            }
        }
        Ok(Self {
            facts,
            metadata,
            metadata_description,
            schemas,
            modules,
            enabled_only_modules,
            settings_file,
            local_settings_file: local.0,
            local_settings_description,
            environment_variable_description,
        })
    }

    /// Every entry's schema, for a resolution that reads the whole index.
    pub fn schemas(&self) -> Vec<OwnedSettingsSchema> {
        self.schemas
            .iter()
            .chain(self.modules.iter())
            .map(IndexEntry::schema)
            .collect()
    }

    /// Every entry, the host's first and the modules after it.
    pub fn entries(&self) -> impl Iterator<Item = &IndexEntry> {
        self.schemas.iter().chain(self.modules.iter())
    }
}

/// An index failure as the error a caller reads.
fn declaration_error(error: ScanError) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.message)
}

// =============================================================================
// Facts
// =============================================================================

/// Reads the timings and the `enabled` switch from the settings model.
///
/// # Errors
///
/// Returns an error when the timing enum, its names, the constructor's default
/// timing or the `enabled` switch cannot be read.
pub fn read_facts(sources: &[RustSource]) -> Result<Facts, ScanError> {
    let timing_enum = unique_definition(sources, "enum", TIMING_ENUM)?;
    let timing_names = read_timing_names(sources)?;
    let timing_descriptions = read_members(
        timing_enum.0,
        body_span(timing_enum.0.code(), timing_enum.2)?,
    )
    .into_iter()
    .filter_map(|member| {
        timing_names
            .get(&member.name)
            .map(|name| (name.clone(), documentation_summary(&member.documentation)))
    })
    .collect();
    let default_variant = default_timing_variant(sources)?;
    let default_timing = ApplyTiming::parse(&timing_names[&default_variant])
        .ok_or_else(|| ScanError::new("the default timing's name is not one of the three"))?;
    let (enabled_source, _, enabled_end) = find_method(sources, SETTING_SPEC_TYPE, "enabled")?;
    let body = body_span(enabled_source.code(), enabled_end)?;
    let mut facts = Facts {
        timing_names,
        timing_descriptions,
        default_timing,
        enabled: OwnedSettingSpec::new("", "enabled", SettingsValue::Bool(false), ""),
    };
    let enabled = read_specs(
        &enabled_source.code()[body.0..body.1],
        SpecConstructor::SelfNew,
        &facts,
        sources,
    )?;
    let [enabled] = <[OwnedSettingSpec; 1]>::try_from(enabled).map_err(|specs| {
        ScanError::new(format!(
            "`SettingSpec::enabled` builds {} settings",
            specs.len()
        ))
    })?;
    facts.enabled = enabled;
    Ok(facts)
}

/// Each timing's name by its variant, read from `ApplyTiming::as_str`.
fn read_timing_names(sources: &[RustSource]) -> Result<BTreeMap<String, String>, ScanError> {
    let (method_source, _, method_end) = find_method(sources, TIMING_ENUM, "as_str")?;
    let body = body_span(method_source.code(), method_end)?;
    let text = &method_source.code()[body.0..body.1];
    let mut names = BTreeMap::new();
    let mut position = 0;
    while let Some(found) = find_text(text, position, "ApplyTiming::") {
        let after = &text[found + "ApplyTiming::".len()..];
        let variant_length: usize = after
            .chars()
            .take_while(|character| source::is_name_character(*character))
            .map(char::len_utf8)
            .sum();
        let variant = after[..variant_length].to_string();
        let rest = &after[variant_length..];
        let Some(arrow) = rest.find("=>") else {
            break;
        };
        let value_start = found + "ApplyTiming::".len() + variant_length + arrow + 2;
        let trimmed = text[value_start..].trim_start();
        let value_length = trimmed.find(',').unwrap_or(trimmed.len());
        match string_value(&trimmed[..value_length]) {
            Ok(name) => {
                names.insert(variant, name);
            }
            Err(_) => break,
        }
        position = value_start + 1;
    }
    if names.is_empty() {
        return Err(ScanError::new("`ApplyTiming::as_str` names no timing"));
    }
    Ok(names)
}

/// The timing variant `SettingSpec::new` gives a plain declaration.
fn default_timing_variant(sources: &[RustSource]) -> Result<String, ScanError> {
    let (constructor, _, end) = find_method(sources, SETTING_SPEC_TYPE, "new")?;
    let body = body_span(constructor.code(), end)?;
    let text = &constructor.code()[body.0..body.1];
    let Some(timing) = find_word(text, 0, "timing") else {
        return Err(ScanError::new("`SettingSpec::new` sets no timing"));
    };
    let Some(value) = find_text(text, timing, "ApplyTiming::") else {
        return Err(ScanError::new("`SettingSpec::new` sets no timing"));
    };
    let after = &text[value + "ApplyTiming::".len()..];
    let length: usize = after
        .chars()
        .take_while(|character| source::is_name_character(*character))
        .map(char::len_utf8)
        .sum();
    Ok(after[..length].to_string())
}

// =============================================================================
// Declarations
// =============================================================================

/// A Rust declaration: the file it is in and where its name ends.
type Declaration<'a> = (&'a RustSource, usize, usize);

/// The one definition of `keyword name`.
fn unique_definition<'a>(
    sources: &'a [RustSource],
    keyword: &str,
    name: &str,
) -> Result<Declaration<'a>, ScanError> {
    let definitions = definitions(sources, keyword, name);
    let [definition] = <[Declaration; 1]>::try_from(definitions).map_err(|found| {
        ScanError::new(format!(
            "expected one `{keyword} {name}` in the Rust sources, found {}",
            found.len()
        ))
    })?;
    Ok(definition)
}

/// Every definition of `keyword name`, in source order.
fn definitions<'a>(sources: &'a [RustSource], keyword: &str, name: &str) -> Vec<Declaration<'a>> {
    let mut found = Vec::new();
    for source in sources {
        let code = source.code();
        let mut position = 0;
        while let Some((start, end)) = find_keyword_name(code, position, keyword, name) {
            found.push((source, start, end));
            position = end;
        }
    }
    found
}

/// The one `impl Type { fn name }` block's method.
fn find_method<'a>(
    sources: &'a [RustSource],
    type_name: &str,
    method_name: &str,
) -> Result<Declaration<'a>, ScanError> {
    let mut found = Vec::new();
    for source in sources {
        let code = source.code();
        let mut position = 0;
        while let Some((_, name_end)) = find_keyword_name(code, position, "impl", type_name) {
            let Ok(body) = body_span(code, name_end) else {
                position = name_end;
                continue;
            };
            if let Some((start, end)) =
                find_keyword_name(&code[..body.1], body.0, "fn", method_name)
            {
                found.push((source, start, end));
            }
            position = body.1;
        }
    }
    let [method] = <[Declaration; 1]>::try_from(found).map_err(|found| {
        ScanError::new(format!(
            "expected one `{type_name}::{method_name}`, found {}",
            found.len()
        ))
    })?;
    Ok(method)
}

/// How a setting constructor is spelled where it is read from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SpecConstructor {
    /// `SettingSpec::new(` and `SettingSpec::enabled(`.
    SettingSpec,
    /// `Self::new(`, inside the model's own `enabled`.
    SelfNew,
}

/// Reads every setting a constructor builds in `text`, with the builder calls
/// chained after it.
fn read_specs(
    text: &str,
    constructor: SpecConstructor,
    facts: &Facts,
    sources: &[RustSource],
) -> Result<Vec<OwnedSettingSpec>, ScanError> {
    let mut specs = Vec::new();
    let mut position = 0;
    while let Some((open, enabled)) = next_constructor(text, position, constructor) {
        let close = source::matching_close(text, open)?;
        let mut spec = if enabled {
            facts.enabled.clone()
        } else {
            read_spec_arguments(&text[open + 1..close], facts, sources)?
        };
        position = apply_builders(text, close + 1, &mut spec, facts)?;
        specs.push(spec);
    }
    Ok(specs)
}

/// The next setting constructor in `text`: its opening parenthesis and whether
/// it is the `enabled` switch.
fn next_constructor(
    text: &str,
    from: usize,
    constructor: SpecConstructor,
) -> Option<(usize, bool)> {
    match constructor {
        SpecConstructor::SettingSpec => {
            let new = source::find_code_text(text, from, "SettingSpec::new(").map(|at| (at, false));
            let enabled =
                source::find_code_text(text, from, "SettingSpec::enabled(").map(|at| (at, true));
            [new, enabled]
                .into_iter()
                .flatten()
                .min_by_key(|(at, _)| *at)
                .map(|(at, enabled)| {
                    let open = at
                        + if enabled {
                            "SettingSpec::enabled".len()
                        } else {
                            "SettingSpec::new".len()
                        };
                    (open, enabled)
                })
        }
        SpecConstructor::SelfNew => source::find_code_text(text, from, "Self::new(")
            .map(|at| (at + "Self::new".len(), false)),
    }
}

/// Reads one `SettingSpec::new(group, key, default, description)` call's
/// arguments.
fn read_spec_arguments(
    arguments_text: &str,
    facts: &Facts,
    sources: &[RustSource],
) -> Result<OwnedSettingSpec, ScanError> {
    let arguments = split_top_level(arguments_text, false);
    let [group, key, default, description] =
        <[String; 4]>::try_from(arguments).map_err(|found| {
            ScanError::new(format!(
                "a setting constructor takes four arguments, found {}",
                found.len()
            ))
        })?;
    Ok(OwnedSettingSpec {
        group: text_value(&group, sources)?,
        key: text_value(&key, sources)?,
        default: setting_default(&default, sources)?,
        description: text_value(&description, sources)?,
        minimum: None,
        maximum: None,
        timing: facts.default_timing,
        board_only: false,
    })
}

/// Applies the builder calls chained after a constructor, and returns the
/// position after them.
fn apply_builders(
    text: &str,
    from: usize,
    spec: &mut OwnedSettingSpec,
    facts: &Facts,
) -> Result<usize, ScanError> {
    let mut cursor = from;
    loop {
        let rest = &text[cursor..];
        let trimmed = rest.trim_start();
        if !trimmed.starts_with('.') {
            return Ok(cursor);
        }
        let after_dot = trimmed[1..].trim_start();
        let name_length: usize = after_dot
            .chars()
            .take_while(|character| source::is_name_character(*character))
            .map(char::len_utf8)
            .sum();
        let name = &after_dot[..name_length];
        let after_name = after_dot[name_length..].trim_start();
        if !after_name.starts_with('(') {
            return Ok(cursor);
        }
        let open = text.len() - after_name.len();
        let close = source::matching_close(text, open)?;
        let arguments = &text[open + 1..close];
        match name {
            "with_timing" => {
                let variant = arguments.rsplit("::").next().unwrap_or(arguments);
                spec.timing = facts.timing(variant);
            }
            "with_range" => {
                let bounds = split_top_level(arguments, false);
                spec.minimum = bounds.first().and_then(|bound| number(bound));
                spec.maximum = bounds.get(1).and_then(|bound| number(bound));
            }
            "with_minimum" => spec.minimum = number(arguments),
            "with_maximum" => spec.maximum = number(arguments),
            "with_board_only" => spec.board_only = true,
            _ => {}
        }
        cursor = close + 1;
    }
}

/// A bound as a number: `(1) as f64` reads as `1`.
fn number(expression: &str) -> Option<f64> {
    let mut expression = expression
        .trim()
        .trim_end_matches("as f64")
        .trim()
        .to_string();
    while expression.starts_with('(') && expression.ends_with(')') {
        expression = expression[1..expression.len() - 1].trim().to_string();
    }
    expression.parse().ok()
}

/// The value a `SettingDefault::...` expression writes.
fn setting_default(expression: &str, sources: &[RustSource]) -> Result<SettingsValue, ScanError> {
    let expression = expression.trim();
    let Some(rest) = expression.strip_prefix("SettingDefault::") else {
        return Err(ScanError::new(format!(
            "not a SettingDefault: {expression:?}"
        )));
    };
    let variant: String = rest
        .chars()
        .take_while(|character| source::is_name_character(*character))
        .collect();
    let arguments = rest[variant.len()..].trim();
    let arguments = arguments
        .strip_prefix('(')
        .and_then(|arguments| arguments.strip_suffix(')'))
        .unwrap_or("")
        .trim();
    match variant.as_str() {
        "Bool" => Ok(SettingsValue::Bool(arguments == "true")),
        "Integer" => integer_value(arguments, sources),
        "Float" => float_value(arguments, sources),
        "Text" => Ok(SettingsValue::Text(text_value(arguments, sources)?)),
        "List" => {
            let items = arguments.strip_prefix('&').unwrap_or(arguments).trim();
            let items = items
                .strip_prefix('[')
                .and_then(|items| items.strip_suffix(']'))
                .unwrap_or(items);
            let mut values = Vec::new();
            for item in split_top_level(items, false) {
                values.push(SettingsValue::Text(text_value(&item, sources)?));
            }
            Ok(SettingsValue::List(values))
        }
        "EmptyTable" => Ok(SettingsValue::Table(BTreeMap::new())),
        other => Err(ScanError::new(format!(
            "unknown SettingDefault variant {other}"
        ))),
    }
}

/// A whole-number default, which may be written as a constant's name.
fn integer_value(expression: &str, sources: &[RustSource]) -> Result<SettingsValue, ScanError> {
    let text = expression.trim();
    if let Ok(value) = text.parse::<i64>() {
        return Ok(SettingsValue::Integer(value));
    }
    let constant = text_constant(sources, last_segment(text))?;
    constant
        .0
        .parse::<i64>()
        .map(SettingsValue::Integer)
        .map_err(|_| ScanError::new(format!("`{constant:?}` is not a whole number")))
}

/// A float default, which may be written as a constant's name.
fn float_value(expression: &str, sources: &[RustSource]) -> Result<SettingsValue, ScanError> {
    let text = expression.trim();
    if let Ok(value) = text.parse::<f64>() {
        return Ok(SettingsValue::Float(value));
    }
    let constant = text_constant(sources, last_segment(text))?;
    constant
        .0
        .parse::<f64>()
        .map(SettingsValue::Float)
        .map_err(|_| ScanError::new(format!("`{constant:?}` is not a number")))
}

/// The last segment of a path such as `crate::constants::ENABLED_KEY`.
fn last_segment(expression: &str) -> &str {
    expression.rsplit("::").next().unwrap_or(expression).trim()
}

/// The text an expression stands for: a string literal, or the name of a text
/// constant the sources declare.
fn text_value(expression: &str, sources: &[RustSource]) -> Result<String, ScanError> {
    let expression = expression.trim();
    let is_path = !expression.is_empty()
        && expression
            .chars()
            .all(|character| source::is_name_character(character) || character == ':');
    if is_path {
        return Ok(text_constant(sources, last_segment(expression))?.0);
    }
    string_value(expression)
}

/// The text a constant holds, and where its definition is.
fn text_constant<'a>(
    sources: &'a [RustSource],
    name: &str,
) -> Result<(String, &'a RustSource, usize), ScanError> {
    let definitions = definitions(sources, "const", name);
    let mut values = Vec::new();
    for (source, _, end) in &definitions {
        let initializer = const_initializer(source.code(), *end)?;
        values.push(string_value(&initializer)?);
    }
    let Some(first) = values.first().cloned() else {
        return Err(ScanError::new(format!(
            "`const {name}` is declared nowhere"
        )));
    };
    if values.iter().any(|value| *value != first) {
        return Err(ScanError::new(format!(
            "`const {name}` holds more than one text: {values:?}"
        )));
    }
    let (source, start, _) = definitions[0];
    Ok((first, source, start))
}

// =============================================================================
// Entries
// =============================================================================

/// Every entry a `ModuleSettingsSchema::new("...", &[...])` declares.
///
/// # Errors
///
/// Returns an error when a schema's arguments or its settings cannot be read.
pub fn read_schema_entries(
    sources: &[RustSource],
    facts: &Facts,
) -> Result<Vec<IndexEntry>, ScanError> {
    let mut entries = Vec::new();
    for source in sources {
        let code = source.code();
        let mut position = 0;
        while let Some(found) = source::find_code_text(code, position, SCHEMA_CONSTRUCTOR) {
            position = found + SCHEMA_CONSTRUCTOR.len();
            // Only a literal first argument declares an entry; the derive's
            // macro body names a placeholder there.
            if !code[position..].trim_start().starts_with('"') {
                continue;
            }
            let open = position - 1;
            let close = source::matching_close(code, open)?;
            let arguments = split_top_level(&code[open + 1..close], false);
            let [name, settings] = <[String; 2]>::try_from(arguments).map_err(|found| {
                ScanError::new(format!(
                    "{}: a schema takes a name and its settings, found {} arguments",
                    source.path.display(),
                    found.len()
                ))
            })?;
            let declared = read_specs(&settings, SpecConstructor::SettingSpec, facts, sources)?;
            entries.push(IndexEntry {
                name: string_value(&name)?,
                description: documentation_summary(&documentation_lines(item_preamble(
                    source, found,
                ))),
                settings: declared,
                renderer_data: None,
                renderer_target: None,
            });
        }
    }
    Ok(entries)
}

/// Every `#[derive(PillSettings)]` struct: its module, its summary and its
/// settings, `enabled` first and one per field after it.
///
/// # Errors
///
/// Returns an error when a derive names no module, or a field's declaration
/// cannot be read.
pub fn read_derived_entries(
    sources: &[RustSource],
    facts: &Facts,
) -> Result<Vec<IndexEntry>, ScanError> {
    let mut entries = Vec::new();
    for source in sources {
        let code = source.code();
        let mut position = 0;
        while let Some(derive) = source::find_code_text(code, position, "#[derive(") {
            let Ok(derive_close) = source::matching_close(code, derive + 1) else {
                position = derive + 1;
                continue;
            };
            position = derive_close + 1;
            let derive_body = code[derive + "#[derive(".len()..derive_close].trim_end();
            let derive_body = derive_body.strip_suffix(')').unwrap_or(derive_body);
            let derives = split_top_level(derive_body, false);
            if !derives.iter().any(|name| name == SETTINGS_DERIVE) {
                continue;
            }
            let Some(struct_at) = find_word(code, derive_close, "struct") else {
                continue;
            };
            let after_struct = &code[struct_at + "struct".len()..];
            let name = after_struct.trim_start();
            let name_start = struct_at + "struct".len() + (after_struct.len() - name.len());
            let name_length: usize = name
                .chars()
                .take_while(|character| source::is_name_character(*character))
                .map(char::len_utf8)
                .sum();
            if name_length == 0 {
                continue;
            }
            let name_end = name_start + name_length;
            // The struct's own `#[pill(...)]` sits between the derive and the
            // keyword.
            let struct_attributes = attribute_arguments(
                &source::attribute_contents(&code[derive_close + 1..struct_at]),
                SETTINGS_ATTRIBUTE,
            );
            let Some(module) = attribute_text(&struct_attributes, "module") else {
                return Err(ScanError::new(format!(
                    "{}: a {SETTINGS_DERIVE} struct names no module",
                    source.path.display()
                )));
            };
            let struct_group = attribute_text(&struct_attributes, "group").unwrap_or("");
            let body = body_span(code, name_end)?;
            let mut settings = vec![facts.enabled.clone()];
            for member in read_members(source, body) {
                let values = attribute_arguments(&member.attributes, SETTINGS_ATTRIBUTE);
                settings.push(field_setting(
                    &member,
                    &values,
                    struct_group,
                    facts,
                    sources,
                )?);
            }
            entries.push(IndexEntry {
                name: module.to_string(),
                description: documentation_summary(&documentation_lines(item_preamble(
                    source, derive,
                ))),
                settings,
                renderer_data: None,
                renderer_target: None,
            });
        }
    }
    Ok(entries)
}

/// One field of a settings struct as the setting it declares.
fn field_setting(
    member: &source::Member,
    values: &Attributes,
    struct_group: &str,
    facts: &Facts,
    sources: &[RustSource],
) -> Result<OwnedSettingSpec, ScanError> {
    let timing = attribute_text(values, "timing")
        .and_then(ApplyTiming::parse)
        .unwrap_or(facts.default_timing);
    Ok(OwnedSettingSpec {
        group: attribute_text(values, "group")
            .unwrap_or(struct_group)
            .to_string(),
        key: member.name.clone(),
        default: field_default(
            &member.type_text,
            attribute_text(values, "default"),
            sources,
        )?,
        description: attribute_text(values, "description")
            .unwrap_or("")
            .to_string(),
        minimum: attribute_text(values, "min").and_then(number),
        maximum: attribute_text(values, "max").and_then(number),
        timing,
        board_only: attribute_has(values, "capability"),
    })
}

/// The default a settings field holds when the file leaves it out: the one it
/// writes, or the zero value of its type.
fn field_default(
    field_type: &str,
    written: Option<&str>,
    sources: &[RustSource],
) -> Result<SettingsValue, ScanError> {
    let type_name = last_segment(field_type);
    if TEXT_TYPES.contains(&type_name) {
        return Ok(SettingsValue::Text(written.unwrap_or("").to_string()));
    }
    match type_name {
        "bool" => Ok(SettingsValue::Bool(match written {
            Some(written) => written.trim() == "true",
            None => false,
        })),
        _ if INTEGER_TYPES.contains(&type_name) => match written {
            Some(written) => integer_value(written, sources),
            None => Ok(SettingsValue::Integer(0)),
        },
        _ if FLOAT_TYPES.contains(&type_name) => match written {
            Some(written) => float_value(written, sources),
            None => Ok(SettingsValue::Float(0.0)),
        },
        other => Err(ScanError::new(format!(
            "a settings field cannot have the type {other}"
        ))),
    }
}

/// The project metadata keys with the descriptions their constant holds, and
/// the constant's own summary.
///
/// # Errors
///
/// Returns an error when the constant is missing or a key cannot be read.
pub fn read_metadata_keys(
    sources: &[RustSource],
) -> Result<(String, Vec<(String, String)>), ScanError> {
    let (source, start, end) = unique_definition(sources, "const", METADATA_CONSTANT)?;
    let description = documentation_summary(&documentation_lines(item_preamble(source, start)));
    let initializer = const_initializer(source.code(), end)?;
    let items = initializer
        .strip_prefix('[')
        .and_then(|items| items.strip_suffix(']'))
        .unwrap_or(&initializer);
    let mut keys = Vec::new();
    for item in split_top_level(items, false) {
        if !item.starts_with("ProjectMetadataKey") {
            continue;
        }
        let fields = parse_struct_literal(&item);
        let key = fields
            .get("key")
            .ok_or_else(|| ScanError::new("a project metadata key has no `key`"))?;
        let description = fields
            .get("description")
            .ok_or_else(|| ScanError::new("a project metadata key has no `description`"))?;
        keys.push((string_value(key)?, string_value(description)?));
    }
    Ok((description, keys))
}

// =============================================================================
// Modules
// =============================================================================

/// The modules a project can list, and the ones that declare only `enabled`.
///
/// A module is any runtime or editor crate of any extension; the settings it
/// declares come from its `PillSettings` struct and from its manifest's build
/// options.
///
/// # Errors
///
/// Returns an error when an extension folder cannot be read or a declaration
/// cannot be parsed.
pub fn read_module_entries(
    repository_root: &Path,
    sources: &[RustSource],
    facts: &Facts,
) -> Result<(Vec<IndexEntry>, Vec<String>), ScanError> {
    let crates = extension_crates(&repository_root.join(source::WORKSPACE_DIRECTORY))
        .map_err(|error| ScanError::new(format!("reading the extensions: {error}")))?;
    let mut modules: Vec<(String, IndexEntry)> = Vec::new();
    for (name, directory) in &crates {
        let manifest = manifest::read_manifest(directory)
            .map_err(|error| ScanError::new(format!("reading {directory:?}: {error}")))?;
        modules.push((
            name.clone(),
            IndexEntry {
                name: name.clone(),
                description: String::new(),
                settings: vec![facts.enabled.clone()],
                renderer_data: manifest.renderer_data,
                renderer_target: manifest.renderer_target,
            },
        ));
    }
    for derived in read_derived_entries(sources, facts)? {
        match modules.iter_mut().find(|(name, _)| *name == derived.name) {
            Some((_, entry)) => {
                if entry.description.is_empty() {
                    entry.description = derived.description;
                }
                entry.settings.extend(derived.settings.into_iter().skip(1));
            }
            None => modules.push((derived.name.clone(), derived)),
        }
    }
    for (name, directory) in &crates {
        let manifest = manifest::read_manifest(directory)
            .map_err(|error| ScanError::new(format!("reading {directory:?}: {error}")))?;
        if manifest.build_options.is_empty() {
            continue;
        }
        if let Some((_, entry)) = modules.iter_mut().find(|(module, _)| module == name) {
            for option in manifest.build_options {
                entry.settings.push(build_option_setting(option, facts));
            }
        }
    }
    let mut with_settings = Vec::new();
    let mut enabled_only = Vec::new();
    for (name, entry) in modules {
        if entry.settings.len() > 1 {
            with_settings.push(entry);
        } else {
            enabled_only.push(name);
        }
    }
    enabled_only.sort();
    Ok((with_settings, enabled_only))
}

/// One manifest build option as the setting it declares.
fn build_option_setting(option: manifest::BuildOption, facts: &Facts) -> OwnedSettingSpec {
    OwnedSettingSpec {
        group: "build".to_string(),
        key: option.name,
        default: SettingsValue::Bool(option.default),
        description: option.description,
        minimum: None,
        maximum: None,
        timing: facts.timing(BUILD_TIMING_VARIANT),
        board_only: false,
    }
}

/// Every runtime and editor crate of every extension, with its folder, in path
/// order.
fn extension_crates(workspace_root: &Path) -> io::Result<Vec<(String, std::path::PathBuf)>> {
    let extensions = workspace_root.join(EXTENSIONS_DIRECTORY);
    let mut crates = Vec::new();
    for folder in sorted_directories(&extensions)? {
        let modules = folder.join(EXTENSION_MODULES_DIRECTORY);
        if !modules.is_dir() {
            // A group folder: its children are extension folders.
            for child in sorted_directories(&folder)? {
                add_extension_crates(&child, &mut crates)?;
            }
            continue;
        }
        add_extension_crates(&folder, &mut crates)?;
    }
    Ok(crates)
}

/// Adds one extension's runtime and editor crates, skipping the ones an editor
/// frontend names and the ones that are not crates at all.
fn add_extension_crates(
    extension: &Path,
    crates: &mut Vec<(String, std::path::PathBuf)>,
) -> io::Result<()> {
    let modules = extension.join(EXTENSION_MODULES_DIRECTORY);
    let runtime = modules.join(EXTENSION_RUNTIME_DIRECTORY);
    let mut runtime_crates = Vec::new();
    if package_name(&runtime)?.is_some() {
        runtime_crates.push(runtime.clone());
    } else {
        for child in sorted_directories(&runtime)? {
            if package_name(&child)?.is_some() {
                runtime_crates.push(child);
            }
        }
    }
    let editor = modules.join(EXTENSION_EDITOR_DIRECTORY);
    if package_name(&editor)?.is_some() {
        runtime_crates.push(editor);
    }
    for directory in runtime_crates {
        let Some(name) = package_name(&directory)? else {
            continue;
        };
        if name.ends_with(EDITOR_CRATE_SUFFIX) {
            continue;
        }
        crates.push((name, directory));
    }
    Ok(())
}

/// A crate folder's package name, when its manifest declares one.
fn package_name(directory: &Path) -> io::Result<Option<String>> {
    Ok(manifest::read_manifest(directory)?.package_name)
}

/// The subdirectories of `directory`, in path order, skipping the ones a
/// workspace keeps for itself.
fn sorted_directories(directory: &Path) -> io::Result<Vec<std::path::PathBuf>> {
    if !directory.is_dir() {
        return Ok(Vec::new());
    }
    let mut entries: Vec<std::path::PathBuf> = std::fs::read_dir(directory)?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.is_dir())
        .filter(|path| {
            !path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with('_') || name.starts_with('.'))
        })
        .collect();
    entries.sort();
    Ok(entries)
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// The repository root this crate is built in.
    fn repository_root() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
    }

    /// The index of this checkout.
    fn checkout() -> SettingsIndex {
        SettingsIndex::read(&repository_root()).expect("the checkout reads")
    }

    #[test]
    fn the_timings_and_the_enabled_switch_come_from_the_model() {
        let index = checkout();
        assert_eq!(
            index.facts.timing_names.get("Build").map(String::as_str),
            Some("build")
        );
        assert_eq!(
            index.facts.timing_names.get("Startup").map(String::as_str),
            Some("startup")
        );
        assert_eq!(index.facts.default_timing, ApplyTiming::Startup);
        assert_eq!(index.facts.enabled.key, "enabled");
        assert_eq!(index.facts.enabled.default, SettingsValue::Bool(false));
    }

    #[test]
    fn the_host_entries_are_read_in_source_order() {
        let index = checkout();
        let names: Vec<&str> = index
            .schemas
            .iter()
            .map(|entry| entry.name.as_str())
            .collect();
        assert_eq!(names, ["host", "engine", "editor"]);
        let engine = &index.schemas[1];
        let scene = engine
            .settings
            .iter()
            .find(|setting| setting.key == "startup_scene")
            .expect("the engine declares a startup scene");
        assert_eq!(scene.group, "");
        assert_eq!(scene.default, SettingsValue::Text(String::new()));
    }

    #[test]
    fn a_modules_derived_settings_are_read_with_their_defaults() {
        let index = checkout();
        let physics = index
            .modules
            .iter()
            .find(|entry| entry.name == "pill_physics")
            .expect("the physics module declares settings");
        let gravity_y = physics
            .settings
            .iter()
            .find(|setting| setting.key == "gravity_y")
            .expect("gravity_y is declared");
        assert_eq!(gravity_y.group, "physics");
        assert_eq!(gravity_y.default, SettingsValue::Float(-9.81));
        assert!(gravity_y.description.starts_with("World gravity along y"));
        let timestep = physics
            .settings
            .iter()
            .find(|setting| setting.key == "fixed_timestep")
            .expect("fixed_timestep is declared");
        assert_eq!(timestep.minimum, Some(0.0001));
        assert_eq!(timestep.maximum, None);
    }

    #[test]
    fn a_modules_build_options_are_read_from_its_manifest() {
        let index = checkout();
        let renderer = index
            .modules
            .iter()
            .find(|entry| entry.name == "pill_software_renderer")
            .expect("the software renderer is a module");
        let interpreter = renderer
            .settings
            .iter()
            .find(|setting| setting.key == "interpreter")
            .expect("the interpreter build option is declared");
        assert_eq!(interpreter.group, "build");
        assert_eq!(interpreter.default, SettingsValue::Bool(false));
        assert_eq!(interpreter.timing, ApplyTiming::Build);
    }

    #[test]
    fn the_metadata_keys_and_the_file_names_are_read() {
        let index = checkout();
        let keys: Vec<&str> = index.metadata.iter().map(|(key, _)| key.as_str()).collect();
        assert!(keys.contains(&"name"), "{keys:?}");
        assert!(keys.contains(&"build_binary_name"), "{keys:?}");
        assert_eq!(index.settings_file, "project_settings.yaml");
        assert_eq!(index.local_settings_file, "project_settings.local.yaml");
        assert!(!index.local_settings_description.is_empty());
        assert!(!index.environment_variable_description.is_empty());
    }

    #[test]
    fn the_renderer_declares_its_capabilities_as_board_only() {
        let index = checkout();
        let renderer = index
            .modules
            .iter()
            .find(|entry| entry.name == "pill_software_renderer")
            .expect("the software renderer is a module");
        let capability = renderer
            .settings
            .iter()
            .find(|setting| setting.key == "tiers")
            .expect("tiers is declared");
        assert!(
            capability.board_only,
            "a capability is the board's to state"
        );
        assert_eq!(capability.timing, ApplyTiming::Build);
        let choice = renderer
            .settings
            .iter()
            .find(|setting| setting.key == "default_tier")
            .expect("default_tier is declared");
        assert!(!choice.board_only, "a choice is the project's to make");
        assert_eq!(choice.default, SettingsValue::Text("flat".to_string()));
        let option = renderer
            .settings
            .iter()
            .find(|setting| setting.key == "interpreter")
            .expect("the manifest's build option is kept");
        assert_eq!(option.group, "build");
    }

    #[test]
    fn a_module_that_declares_only_the_switch_is_listed_as_such() {
        let index = checkout();
        assert!(
            !index.enabled_only_modules.is_empty(),
            "every crate that declares no settings is listed once"
        );
        assert!(
            !index
                .enabled_only_modules
                .iter()
                .any(|name| name == "pill_physics"),
            "a module with settings is not in the enabled-only list"
        );
        assert!(
            !index
                .modules
                .iter()
                .any(|entry| entry.name == "pill_rendering_core"),
            "a crate with only the switch has no entry of its own"
        );
    }
}

#[cfg(test)]
mod tag_tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn a_renderer_is_known_by_its_manifest_tags() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let index = SettingsIndex::read(&root).expect("the checkout reads");
        let renderer = index
            .modules
            .iter()
            .find(|entry| entry.name == "pill_software_renderer")
            .expect("the software renderer is a module");
        assert_eq!(renderer.renderer_data.as_deref(), Some("pill_rendering"));
        assert!(
            renderer
                .renderer_target
                .as_deref()
                .is_some_and(|target| target.contains("espidf")),
            "the software renderer serves a device build"
        );
        assert!(crate::resolve::renderer_serves_embedded(
            &index,
            "pill_software_renderer"
        ));
        assert!(!crate::resolve::renderer_serves_embedded(
            &index,
            "pill_physics"
        ));
    }
}
