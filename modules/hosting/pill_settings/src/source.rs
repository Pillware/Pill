//! Reading Rust source without compiling it, for the settings index.
//!
//! # Responsibilities
//!
//! - Loads every source file a settings index reads, skipping build output,
//!   generated wrappers, and test, example and benchmark projects.
//! - Finds a declaration (`struct Name`, `enum Name`, `fn name`) and an
//!   `impl Type` method without compiling anything.
//! - Reads a declaration's members, its doc comment and its `#[...]`
//!   attributes.
//! - Steps over a comment, a string and a character literal, so a bracket or a
//!   keyword inside one is never read as code.
//!
//! # Design
//!
//! The scan never parses Rust. It reads the text once to build a *code view*,
//! which is the file with its comments and its `#[cfg(test)]` modules blanked
//! out, and searches that instead. A position in the code view is the same
//! position in the file, so a declaration found in the code view can still have
//! the doc comment above it read from the text. The bracket matcher, the
//! top-level splitter and the string reader work on both.
//!
//! The scan works in byte offsets into the text it is given. An offset handed
//! in from outside has to sit on a character boundary and inside the text, or
//! the function that takes it panics.
//!
//! The schema index and the resolution are one program, so reading a project's
//! settings needs no interpreter, and the editor and the build read the same
//! index the tool prints.

// Standard library
use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

// =============================================================================
// Constants
// =============================================================================

/// Folders a source scan skips. Build output, host-generated wrappers, and
/// test, example and benchmark projects declare nothing a project's settings
/// file reads.
pub const SKIPPED_DIRECTORIES: [&str; 5] = ["target", "generated", "tests", "examples", "benches"];

/// The folder the workspace's crates live in, below the repository root.
pub const WORKSPACE_DIRECTORY: &str = "modules";

// =============================================================================
// ScanError
// =============================================================================

/// Why scanning a piece of source failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanError {
    /// What is wrong; some messages quote the text that caused the failure.
    pub message: String,
}

impl ScanError {
    /// A scan failure with its reason.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for ScanError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl Error for ScanError {}

// =============================================================================
// RustSource
// =============================================================================

/// One Rust source file, as written and as its code view.
pub struct RustSource {
    /// Where the file is.
    pub path: PathBuf,
    text: String,
    code: String,
}

impl RustSource {
    /// Reads a file and its code view.
    ///
    /// # Errors
    ///
    /// Returns an error when the file cannot be read.
    pub fn read(path: &Path) -> io::Result<Self> {
        let text = fs::read_to_string(path)?;
        let code = code_view(&text);
        Ok(Self {
            path: path.to_path_buf(),
            text,
            code,
        })
    }

    /// The file as written, doc comments and all.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The file with its comments and its test modules blanked out.
    pub fn code(&self) -> &str {
        &self.code
    }
}

impl fmt::Debug for RustSource {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RustSource")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

/// Every Rust file under the workspace, in path order.
///
/// # Errors
///
/// Returns an error when a folder in the workspace cannot be listed, or when a
/// file in it cannot be read. A workspace folder that is not there at all is
/// not an error; it gives an empty list.
pub fn load_sources(repository_root: &Path) -> io::Result<Vec<RustSource>> {
    let mut paths = Vec::new();
    let workspace_directory = repository_root.join(WORKSPACE_DIRECTORY);
    collect_rust_files(&workspace_directory, &mut paths)?;
    paths.sort();
    paths.iter().map(|path| RustSource::read(path)).collect()
}

/// Adds every Rust file under `directory` to `paths`, skipping the folders no
/// declaration lives in.
fn collect_rust_files(directory: &Path, paths: &mut Vec<PathBuf>) -> io::Result<()> {
    if !directory.is_dir() {
        return Ok(());
    }
    let mut entry_paths: Vec<PathBuf> = fs::read_dir(directory)?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .collect();
    entry_paths.sort();
    for entry_path in entry_paths {
        let entry_name = entry_path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        if entry_path.is_dir() {
            if SKIPPED_DIRECTORIES.contains(&entry_name) || entry_name.starts_with('.') {
                continue;
            }
            collect_rust_files(&entry_path, paths)?;
        } else if entry_name.ends_with(".rs") {
            paths.push(entry_path);
        }
    }
    Ok(())
}

// =============================================================================
// The code view
// =============================================================================

/// Returns `text` with its comments replaced by spaces and its `#[cfg(test)]`
/// modules blanked out. The result has the same length as `text` and the same
/// line breaks.
///
/// Because the length is unchanged, a position in the result is the same
/// position in `text`: a declaration can be found here and the doc comment
/// above it read from there.
pub fn code_view(text: &str) -> String {
    // Step 1: Copy the text, blanking every comment and keeping literals.
    let mut code = String::with_capacity(text.len());
    let mut index = 0;
    while index < text.len() {
        if let Some(end) = comment_end(text, index) {
            push_blanks(&mut code, &text[index..end]);
            index = end;
            continue;
        }
        if let Some(end) = literal_end(text, index) {
            code.push_str(&text[index..end]);
            index = end;
            continue;
        }
        let character = text[index..].chars().next().expect("a char boundary");
        code.push(character);
        index += character.len_utf8();
    }
    // Step 2: Blank the test modules of the copy.
    blank_test_modules(&code)
}

/// Pushes `piece` onto `blanked_text` with every character except a line break
/// turned into a space.
fn push_blanks(blanked_text: &mut String, piece: &str) {
    for character in piece.chars() {
        blanked_text.push(if character == '\n' { '\n' } else { ' ' });
    }
}

/// Blanks every `#[cfg(test)] mod ... { }` block, so the test code inside it is
/// not read as declarations.
fn blank_test_modules(code: &str) -> String {
    let mut blanked_code = code.to_string();
    let mut search_from = 0;
    while let Some(attribute) = find_text(&blanked_code, search_from, "#[cfg(test)]") {
        let Some(open) = test_module_body(&blanked_code, attribute + "#[cfg(test)]".len()) else {
            search_from = attribute + 1;
            continue;
        };
        let Ok(close) = matching_close(&blanked_code, open) else {
            break;
        };
        let blanked_span: String = blanked_code[attribute..=close]
            .chars()
            .map(|character| if character == '\n' { '\n' } else { ' ' })
            .collect();
        blanked_code.replace_range(attribute..=close, &blanked_span);
        search_from = close + 1;
    }
    blanked_code
}

/// The opening brace of the module a `#[cfg(test)]` attribute introduces, when
/// what follows is `mod ... {`.
fn test_module_body(code: &str, search_from: usize) -> Option<usize> {
    let mut position = search_from;
    loop {
        let trimmed = code[position..].trim_start();
        position = code.len() - trimmed.len();
        if trimmed.starts_with("#[") {
            position = matching_close(code, position + 1).ok()? + 1;
            continue;
        }
        if let Some(after_pub) = trimmed.strip_prefix("pub") {
            position = code.len() - after_pub.len();
            if after_pub.starts_with('(') {
                position = matching_close(code, position).ok()? + 1;
            }
            continue;
        }
        break;
    }
    let rest = &code[position..];
    let after_mod = rest.strip_prefix("mod")?;
    let text_from_name = after_mod.trim_start();
    let name_start = code.len() - text_from_name.len();
    let name_length: usize = text_from_name
        .chars()
        .take_while(|character| is_name_character(*character))
        .map(char::len_utf8)
        .sum();
    if name_length == 0 {
        return None;
    }
    let after_name = &text_from_name[name_length..];
    let brace = after_name.find('{')?;
    Some(name_start + name_length + brace)
}

// =============================================================================
// Literals and comments
// =============================================================================

/// The end of the comment that starts at `index`, or `None` when no comment
/// starts there.
pub fn comment_end(text: &str, index: usize) -> Option<usize> {
    let rest = &text[index..];
    if rest.starts_with("//") {
        return Some(match rest.find('\n') {
            Some(offset) => index + offset,
            None => text.len(),
        });
    }
    if rest.starts_with("/*") {
        let mut depth = 0;
        let mut position = index;
        while position < text.len() {
            let rest = &text[position..];
            if rest.starts_with("/*") {
                depth += 1;
                position += 2;
                continue;
            }
            if rest.starts_with("*/") {
                depth -= 1;
                position += 2;
                if depth == 0 {
                    return Some(position);
                }
                continue;
            }
            let character = rest.chars().next().expect("a char boundary");
            position += character.len_utf8();
        }
        return Some(text.len());
    }
    None
}

/// The end of the string or character literal that starts at `index`, or
/// `None` when no literal starts there.
pub fn literal_end(text: &str, index: usize) -> Option<usize> {
    let rest = &text[index..];
    if rest.starts_with("r\"") || rest.starts_with("r#") {
        if let Ok((_, end)) = read_string_literal(text, index) {
            return Some(end);
        }
        return None;
    }
    if rest.starts_with('"') {
        return read_string_literal(text, index).ok().map(|(_, end)| end);
    }
    if rest.starts_with('\'') {
        return char_literal_end(text, index);
    }
    None
}

/// The end of the character literal at `index`, or `None` when it is a
/// lifetime such as `'a`.
fn char_literal_end(text: &str, index: usize) -> Option<usize> {
    let mut characters = text[index + 1..].char_indices();
    let (_, first) = characters.next()?;
    if first == '\\' {
        for (offset, character) in characters {
            if character == '\'' {
                return Some(index + 1 + offset + 1);
            }
            if offset > 12 {
                return None;
            }
        }
        return None;
    }
    let (offset, second) = characters.next()?;
    (second == '\'').then_some(index + 1 + offset + 1)
}

/// Reads the string literal that starts at `index` and returns its value with
/// the index just past its end.
///
/// # Errors
///
/// Returns an error when no literal starts at `index`, or when the literal is
/// not closed.
pub fn read_string_literal(text: &str, index: usize) -> Result<(String, usize), ScanError> {
    let rest = &text[index..];
    if let Some(stripped) = rest.strip_prefix('r') {
        let hashes = stripped
            .chars()
            .take_while(|character| *character == '#')
            .count();
        let quote_offset = 1 + hashes;
        if rest.as_bytes().get(quote_offset) == Some(&b'"') {
            let value_start = index + quote_offset + 1;
            let closing = format!("\"{}", "#".repeat(hashes));
            let Some(offset) = text[value_start..].find(&closing) else {
                return Err(ScanError::new("a raw string literal is not closed"));
            };
            return Ok((
                text[value_start..value_start + offset].to_string(),
                value_start + offset + closing.len(),
            ));
        }
    }
    if !rest.starts_with('"') {
        return Err(ScanError::new(format!(
            "expected a string literal at: {:?}",
            text[index..].chars().take(40).collect::<String>()
        )));
    }
    let mut literal_text = String::new();
    let mut position = index + 1;
    while position < text.len() {
        let character = text[position..].chars().next().expect("a char boundary");
        if character == '"' {
            return Ok((literal_text, position + 1));
        }
        if character != '\\' {
            literal_text.push(character);
            position += character.len_utf8();
            continue;
        }
        let escaped = text[position + 1..].chars().next().unwrap_or(' ');
        if escaped == '\n' || escaped == '\r' {
            position += 1 + escaped.len_utf8();
            while position < text.len()
                && text[position..]
                    .chars()
                    .next()
                    .is_some_and(|character| " \t\r\n".contains(character))
            {
                position += 1;
            }
            continue;
        }
        literal_text.push(match escaped {
            'n' => '\n',
            't' => '\t',
            'r' => '\r',
            '0' => '\0',
            other => other,
        });
        position += 1 + escaped.len_utf8();
    }
    Err(ScanError::new("a string literal is not closed"))
}

/// The value of an expression that is one string literal.
///
/// # Errors
///
/// Returns an error when the expression is not exactly one literal.
pub fn string_value(expression: &str) -> Result<String, ScanError> {
    let trimmed = expression.trim();
    let (literal_value, end) = read_string_literal(trimmed, 0)?;
    if !trimmed[end..].trim().is_empty() {
        return Err(ScanError::new(format!(
            "expected one string literal, found {trimmed:?}"
        )));
    }
    Ok(literal_value)
}

// =============================================================================
// Brackets and splitting
// =============================================================================

/// The index of the bracket closing the one at `open`.
///
/// # Errors
///
/// Returns an error when the bracket is not closed.
pub fn matching_close(text: &str, open: usize) -> Result<usize, ScanError> {
    let mut depth = 0usize;
    let mut position = open;
    while position < text.len() {
        if let Some(end) = comment_end(text, position) {
            position = end;
            continue;
        }
        if let Some(end) = literal_end(text, position) {
            position = end;
            continue;
        }
        let character = text[position..].chars().next().expect("a char boundary");
        match character {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Ok(position);
                }
            }
            _ => {}
        }
        position += character.len_utf8();
    }
    Err(ScanError::new("a bracket is not closed"))
}

/// The spans of `text[start..end]` between the commas that are not inside a
/// bracket, a string or a comment, without the empty ones.
///
/// When `angle_brackets` is true, `<` and `>` count as brackets too, so the
/// comma inside a type such as `HashMap<K, V>` does not split the member.
pub fn split_top_level_spans(
    text: &str,
    start: usize,
    end: usize,
    angle_brackets: bool,
) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut depth = 0i32;
    let mut piece_start = start;
    let mut position = start;
    while position < end {
        if let Some(skip) = comment_end(text, position) {
            position = skip;
            continue;
        }
        if let Some(skip) = literal_end(text, position) {
            position = skip;
            continue;
        }
        let character = text[position..].chars().next().expect("a char boundary");
        match character {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            '<' if angle_brackets => depth += 1,
            '>' if angle_brackets => depth -= 1,
            ',' if depth == 0 => {
                spans.push((piece_start, position));
                piece_start = position + 1;
            }
            _ => {}
        }
        position += character.len_utf8();
    }
    spans.push((piece_start, end));
    spans
        .into_iter()
        .filter(|(start, end)| !text[*start..*end].trim().is_empty())
        .collect()
}

/// `text` split at its top-level commas, each piece trimmed.
pub fn split_top_level(text: &str, angle_brackets: bool) -> Vec<String> {
    split_top_level_spans(text, 0, text.len(), angle_brackets)
        .into_iter()
        .map(|(start, end)| text[start..end].trim().to_string())
        .collect()
}

// =============================================================================
// Finding declarations
// =============================================================================

/// The first `needle` at or after `from`.
pub fn find_text(text: &str, from: usize, needle: &str) -> Option<usize> {
    if from >= text.len() {
        return None;
    }
    text[from..].find(needle).map(|offset| from + offset)
}

/// The first `needle` at or after `from` that is code, not the inside of a
/// string or a comment.
///
/// The needle `SettingSpec::new(` also appears inside string literals in this
/// crate's own source, so a plain search would report a declaration that is not
/// there.
pub fn find_code_text(text: &str, from: usize, needle: &str) -> Option<usize> {
    let mut position = from;
    while position < text.len() {
        if text[position..].starts_with(needle) {
            return Some(position);
        }
        if let Some(end) = comment_end(text, position) {
            position = end;
            continue;
        }
        if let Some(end) = literal_end(text, position) {
            position = end;
            continue;
        }
        let character = text[position..].chars().next().expect("a char boundary");
        position += character.len_utf8();
    }
    None
}

/// Whether `character` can be part of a Rust name.
pub fn is_name_character(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

/// The first whole-word occurrence of `word` at or after `from`.
pub fn find_word(text: &str, from: usize, word: &str) -> Option<usize> {
    let mut position = from;
    while let Some(found) = find_text(text, position, word) {
        let before_is_name = text[..found]
            .chars()
            .next_back()
            .is_some_and(is_name_character);
        let following_character = text[found + word.len()..].chars().next();
        if !before_is_name && !following_character.is_some_and(is_name_character) {
            return Some(found);
        }
        position = found + word.len();
    }
    None
}

/// The first `keyword name` at or after `from`, such as `struct SoftwareRendererConfigOverride`.
pub fn find_keyword_name(
    text: &str,
    from: usize,
    keyword: &str,
    name: &str,
) -> Option<(usize, usize)> {
    let mut position = from;
    while let Some(found) = find_word(text, position, keyword) {
        let after_keyword = found + keyword.len();
        let rest = &text[after_keyword..];
        let trimmed = rest.trim_start();
        let name_start = after_keyword + (rest.len() - trimmed.len());
        if let Some(after_name) = trimmed.strip_prefix(name) {
            let following_character = after_name.chars().next();
            if !following_character.is_some_and(is_name_character) {
                return Some((found, name_start + name.len()));
            }
        }
        position = found + keyword.len();
    }
    None
}

/// The text inside the first brace block after `header_end`. For a struct that
/// is its field list, for an enum its variants, and for a function its body.
///
/// # Errors
///
/// Returns an error when there is no brace block or it is not closed.
pub fn body_span(code: &str, header_end: usize) -> Result<(usize, usize), ScanError> {
    let Some(open) = find_text(code, header_end, "{") else {
        return Err(ScanError::new("a declaration has no body"));
    };
    Ok((open + 1, matching_close(code, open)?))
}

/// The text between the previous item and `start`, which holds the doc comment
/// and the attributes written above a declaration.
pub fn item_preamble(source: &RustSource, start: usize) -> &str {
    let code = source.code();
    let preamble_start = [";", "{", "}"]
        .iter()
        .filter_map(|character| code[..start].rfind(character))
        .max()
        .map(|last| last + 1)
        .unwrap_or(0);
    &source.text()[preamble_start..start]
}

/// The `///` lines of `text`, without the marker and one space after it.
pub fn documentation_lines(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| {
            let stripped = line.trim();
            let content = stripped.strip_prefix("///")?;
            Some(match content.strip_prefix(' ') {
                Some(content) => content.to_string(),
                None => content.to_string(),
            })
        })
        .collect()
}

/// The first paragraph of a doc comment on one line, with every link replaced
/// by plain code: ``[`a::b`]`` becomes `` `b` ``.
pub fn documentation_summary(lines: &[String]) -> String {
    let mut paragraph = Vec::new();
    for line in lines {
        if line.trim().is_empty() {
            if !paragraph.is_empty() {
                break;
            }
            continue;
        }
        paragraph.push(line.trim());
    }
    let summary = paragraph.join(" ");
    let mut plain_summary = String::with_capacity(summary.len());
    let mut rest = summary.as_str();
    while let Some(open) = rest.find("[`") {
        plain_summary.push_str(&rest[..open]);
        let after = &rest[open + 2..];
        let Some(close) = after.find("`]") else {
            plain_summary.push_str(&rest[open..]);
            return plain_summary;
        };
        let link = &after[..close];
        let last_segment = link.rsplit("::").next().unwrap_or(link);
        plain_summary.push('`');
        plain_summary.push_str(last_segment);
        plain_summary.push('`');
        rest = &after[close + 2..];
        if let Some(after_parenthesis) = rest.strip_prefix('(') {
            if let Some(end) = after_parenthesis.find(')') {
                rest = &after_parenthesis[end + 1..];
            }
        }
    }
    plain_summary.push_str(rest);
    plain_summary
}

/// The item names a doc comment links to, each with only the last segment of
/// its path.
pub fn documentation_links(lines: &[String]) -> Vec<String> {
    let joined = lines.join("\n");
    let mut links = Vec::new();
    let mut rest = joined.as_str();
    while let Some(open) = rest.find("[`") {
        let after = &rest[open + 2..];
        let Some(close) = after.find('`') else {
            break;
        };
        let link = &after[..close];
        links.push(link.rsplit("::").next().unwrap_or(link).to_string());
        rest = &after[close + 1..];
    }
    links
}

// =============================================================================
// Members and attributes
// =============================================================================

/// One field of a struct or one variant of an enum.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Member {
    /// The field's or variant's name.
    pub name: String,
    /// The field's type as written, or empty for a variant.
    pub type_text: String,
    /// The doc comment lines, without their `///`.
    pub documentation: Vec<String>,
    /// The contents of each `#[...]` attribute.
    pub attributes: Vec<String>,
    /// Whether a variant carries data.
    pub carries_data: bool,
}

/// The fields of a struct, or the variants of an enum, in order.
pub fn read_members(source: &RustSource, body: (usize, usize)) -> Vec<Member> {
    let code = source.code();
    let mut members = Vec::new();
    for (start, end) in split_top_level_spans(code, body.0, body.1, true) {
        let piece = &code[start..end];
        // Step 1: Take the attributes off the front and keep the declaration.
        let mut attributes = Vec::new();
        let mut declaration_text = String::new();
        let mut position = 0;
        while position < piece.len() {
            let rest = &piece[position..];
            if rest.starts_with("#[") {
                match matching_close(piece, position + 1) {
                    Ok(close) => {
                        attributes.push(piece[position + 2..close].trim().to_string());
                        position = close + 1;
                        continue;
                    }
                    Err(_) => break,
                }
            }
            let character = rest.chars().next().expect("a char boundary");
            declaration_text.push(character);
            position += character.len_utf8();
        }
        let declaration = declaration_text.trim();
        let documentation = documentation_lines(&source.text()[start..end]);
        // Step 2: Record it as a struct field or as an enum variant.
        if let Some((name, type_text)) = field_declaration(declaration) {
            members.push(Member {
                name,
                type_text,
                documentation,
                attributes,
                carries_data: false,
            });
            continue;
        }
        if let Some((name, rest)) = variant_declaration(declaration) {
            members.push(Member {
                name,
                type_text: String::new(),
                documentation,
                attributes,
                carries_data: !rest.trim().is_empty(),
            });
        }
    }
    members
}

/// The name and type of a struct field declaration.
fn field_declaration(declaration: &str) -> Option<(String, String)> {
    let without_visibility = declaration.strip_prefix("pub ").unwrap_or(declaration);
    let (declared_name, type_text) = without_visibility.split_once(':')?;
    let name = declared_name.trim();
    if name.is_empty() || !name.chars().all(is_name_character) {
        return None;
    }
    Some((name.to_string(), type_text.trim().to_string()))
}

/// The name of an enum variant and whatever follows it.
fn variant_declaration(declaration: &str) -> Option<(String, String)> {
    let name: String = declaration
        .chars()
        .take_while(|character| is_name_character(*character))
        .collect();
    if name.is_empty() {
        return None;
    }
    Some((name.clone(), declaration[name.len()..].to_string()))
}

/// The contents of every `#[...]` attribute in `text`.
pub fn attribute_contents(text: &str) -> Vec<String> {
    let mut attributes = Vec::new();
    let mut position = 0;
    while let Some(found) = find_text(text, position, "#[") {
        match matching_close(text, found + 1) {
            Ok(close) => {
                attributes.push(text[found + 2..close].trim().to_string());
                position = close + 1;
            }
            Err(_) => break,
        }
    }
    attributes
}

/// The contents of the `#[...]` attributes written before a declaration.
pub fn preamble_attributes(source: &RustSource, start: usize) -> Vec<String> {
    attribute_contents(item_preamble(source, start))
}

/// One argument of a `#[...]` attribute.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AttributeValue {
    /// A bare flag, such as `capability`.
    Flag,
    /// `key = value`, with the value as written.
    Text(String),
}

/// The arguments of one attribute, by name.
pub type Attributes = BTreeMap<String, AttributeValue>;

/// The arguments of every `#[name(...)]` among `attributes`.
pub fn attribute_arguments(attributes: &[String], name: &str) -> Attributes {
    let mut arguments_by_name = Attributes::new();
    for attribute in attributes {
        let Some(rest) = attribute.trim().strip_prefix(name) else {
            continue;
        };
        let rest = rest.trim_start();
        let Some(arguments) = rest.strip_prefix('(') else {
            continue;
        };
        let arguments = arguments.strip_suffix(')').unwrap_or(arguments);
        for argument in split_top_level(arguments, false) {
            let (key, written_value) = match argument.split_once('=') {
                Some((key, written)) => (key.trim(), Some(written.trim())),
                None => (argument.trim(), None),
            };
            let attribute_value = match written_value {
                Some(written) if written.starts_with('"') => match string_value(written) {
                    Ok(text) => AttributeValue::Text(text),
                    Err(_) => AttributeValue::Text(written.to_string()),
                },
                Some(written) => AttributeValue::Text(written.to_string()),
                None => AttributeValue::Flag,
            };
            arguments_by_name.insert(key.to_string(), attribute_value);
        }
    }
    arguments_by_name
}

/// The text of an attribute's `key = "..."`, when it has one.
pub fn attribute_text<'a>(attributes: &'a Attributes, key: &str) -> Option<&'a str> {
    match attributes.get(key) {
        Some(AttributeValue::Text(text)) => Some(text),
        _ => None,
    }
}

/// Whether an attribute lists `key`, as a flag or with a value.
pub fn attribute_has(attributes: &Attributes, key: &str) -> bool {
    attributes.contains_key(key)
}

// =============================================================================
// Names and constants
// =============================================================================

/// `name` as serde's `rename_all` rule spells it in a settings file.
pub fn renamed(name: &str, rule: Option<&str>) -> String {
    let words = split_name_words(name);
    match rule {
        Some("snake_case") => words.join("_").to_lowercase(),
        Some("kebab-case") => words.join("-").to_lowercase(),
        Some("SCREAMING_SNAKE_CASE") => words.join("_").to_uppercase(),
        Some("lowercase") => name.to_lowercase(),
        Some("UPPERCASE") => name.to_uppercase(),
        Some("camelCase") => {
            let mut spelled_name = String::new();
            for (index, word) in words.iter().enumerate() {
                if index == 0 {
                    spelled_name.push_str(&word.to_lowercase());
                } else {
                    let mut characters = word.chars();
                    if let Some(first) = characters.next() {
                        spelled_name.extend(first.to_uppercase());
                        spelled_name.push_str(&characters.as_str().to_lowercase());
                    }
                }
            }
            spelled_name
        }
        _ => name.to_string(),
    }
}

/// The words a name is built from. A capital letter starts a new word after a
/// lowercase letter, and before the last capital of an acronym, so
/// `HandedBuffer` gives `Handed` and `Buffer`, and `HTTPServer` gives `HTTP`
/// and `Server`.
fn split_name_words(name: &str) -> Vec<String> {
    let characters: Vec<char> = name.chars().collect();
    let mut words = Vec::new();
    let mut current_word = String::new();
    for (index, character) in characters.iter().enumerate() {
        let previous = index.checked_sub(1).map(|previous| characters[previous]);
        let next = characters.get(index + 1).copied();
        let starts_word = !current_word.is_empty()
            && character.is_uppercase()
            && (previous.is_some_and(|previous| previous.is_lowercase())
                || (previous.is_some_and(|previous| previous.is_uppercase())
                    && next.is_some_and(|next| next.is_lowercase())));
        if starts_word {
            words.push(std::mem::take(&mut current_word));
        }
        current_word.push(*character);
    }
    if !current_word.is_empty() {
        words.push(current_word);
    }
    words
}

/// The code between a constant's `=` and its closing `;`.
///
/// # Errors
///
/// Returns an error when the constant has no `=`, or when no `;` closes it
/// before the end of `code`.
pub fn const_initializer(code: &str, after_name: usize) -> Result<String, ScanError> {
    let Some(equals) = find_text(code, after_name, "=") else {
        return Err(ScanError::new("a constant has no initializer"));
    };
    let mut position = equals + 1;
    while position < code.len() {
        let character = code[position..].chars().next().expect("a char boundary");
        if character == ';' {
            return Ok(code[equals + 1..position].trim().to_string());
        }
        if matches!(character, '(' | '[' | '{') {
            position = matching_close(code, position)?;
        }
        position += character.len_utf8();
    }
    Err(ScanError::new("a constant is not closed"))
}

/// The fields of a struct literal such as `Key { key: "a", value: 1 }`.
pub fn parse_struct_literal(expression: &str) -> BTreeMap<String, String> {
    let mut fields = BTreeMap::new();
    let Some(open) = expression.find('{') else {
        return fields;
    };
    let Ok(close) = matching_close(expression, open) else {
        return fields;
    };
    for piece in split_top_level(&expression[open + 1..close], false) {
        if let Some((name, written_value)) = piece.split_once(':') {
            fields.insert(name.trim().to_string(), written_value.trim().to_string());
        }
    }
    fields
}
