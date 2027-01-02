//! The comment-preserving editor for a project's settings file.
//!
//! # Responsibilities
//!
//! - [`set_setting`]: put one value at a dotted path in a settings file's text,
//!   adding the groups the path names when they are not there yet.
//! - [`remove_setting`]: take one value out, and take the groups an emptied
//!   section leaves behind with it.
//!
//! # Design
//!
//! `project_settings.yaml` belongs to the person who wrote it: its comments
//! explain choices, its key order is deliberate, and a settings save must not
//! rewrite any of that. So this module never round-trips the file through a
//! YAML value: it works on the lines, finds the one line that holds the value,
//! and replaces only the bytes after its `key:`. Every other byte of the file -
//! comments, blank lines, indentation, the order of unrelated keys - is copied
//! through untouched. Line endings are the one exception: the edited text always
//! uses LF and ends with one newline.
//!
//! The shape this handles is the one a settings file has: mappings of scalars
//! nested two spaces per level, with lists and inline tables as leaf values.
//! A line is a mapping entry when it reads `key:` or `key: value` after its
//! indentation; a line whose value is empty opens a block, and the block runs
//! until a line indented no deeper than its own key. Comment-only and blank
//! lines inside a block belong to it.
//!
//! A value typed into a row arrives as text. It is read as YAML first, so
//! `2.5`, `true` and `[a, b]` keep their kinds. Anything else, an inline table
//! included, is stored as a string, quoted when YAML needs the quotes.

// Standard library
use std::ops::Range;

// External crates
use pill_engine::settings::BUILD_TARGET_OVERRIDES_KEY;
use serde_norway::Value;

// =============================================================================
// Constants
// =============================================================================

/// The indentation one nesting level adds, in spaces.
const INDENT_STEP_SPACES: usize = 2;

// =============================================================================
// Line kinds
// =============================================================================

/// What a line holds, once its indentation is taken off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LineKind {
    /// A `key:` line that opens a block.
    GroupHeader,
    /// A `key: value` line.
    KeyValue,
    /// A comment or an empty line.
    CommentOrBlank,
    /// Anything else: a list item, a continuation, a quoted key.
    Other,
}

// =============================================================================
// Public API
// =============================================================================

/// Writes `value_text` at `dotted_path` in `settings_text`, keeping every other
/// line.
///
/// `dotted_path` is the full path inside the file, entry first:
/// `modules.pill_audio.audio.ambient_sinks` or `host.logging.level`.
///
/// A path whose groups are missing is created at the end of the block that
/// already exists closest to it, so a new module's settings go beside the
/// modules that are already listed.
///
/// # Errors
///
/// Returns a message naming the path when it is malformed, when it runs into a
/// group where it expects a value, or into a value where it expects a group.
pub fn set_setting(
    settings_text: &str,
    dotted_path: &str,
    value_text: &str,
) -> Result<String, String> {
    let segments = split_setting_path(dotted_path)?;
    let rendered_value = render_value(value_text);
    let mut lines = split_lines(settings_text);

    // Step 1: Find each group the path names, outermost first. `parent_indent`
    // is `None` above the file's top level, and `block_line_range` holds the
    // lines the next segment is looked for in.
    let mut parent_indent: Option<usize> = None;
    let mut block_line_range = 0..lines.len();
    for (depth, segment) in segments[..segments.len() - 1].iter().enumerate() {
        let Some(group_header_index) =
            find_entry(&lines, block_line_range.clone(), parent_indent, segment)
        else {
            insert_group(
                &mut lines,
                block_line_range.end,
                parent_indent,
                &segments[depth..],
                rendered_value.as_str(),
            );
            return Ok(join_lines(&lines));
        };
        if classify_line(&lines[group_header_index]) == LineKind::KeyValue {
            return Err(format!(
                "`{dotted_path}` runs into a value where `{segment}` has to be a group"
            ));
        }
        parent_indent = Some(measure_indent(&lines[group_header_index]));
        block_line_range = (group_header_index + 1)..find_block_end(&lines, group_header_index);
    }

    // Step 2: The value's own line, replaced in place or added under its
    // group.
    let key = segments[segments.len() - 1];
    match find_entry(&lines, block_line_range.clone(), parent_indent, key) {
        Some(index) => {
            if classify_line(&lines[index]) == LineKind::GroupHeader
                && !is_block_empty(&lines, index)
            {
                return Err(format!(
                    "`{dotted_path}` runs into a group where it has to be a value"
                ));
            }
            let comment = extract_trailing_comment(&lines[index]);
            let indent = measure_indent(&lines[index]);
            lines[index] = format!("{}{key}: {rendered_value}{comment}", " ".repeat(indent));
        }
        None => {
            let indent = choose_child_indent(&lines, &block_line_range, parent_indent);
            let insert_index = find_child_insert_index(&lines, &block_line_range);
            lines.insert(
                insert_index,
                format!("{}{key}: {rendered_value}", " ".repeat(indent)),
            );
        }
    }
    Ok(join_lines(&lines))
}

/// Removes the value at `dotted_path` from `settings_text`, with the comment
/// directly above it, keeping every other line.
///
/// A group whose last entry this was goes too, and so does its own parent when
/// it is emptied in turn, so a reset leaves no empty `fixture:` behind.
///
/// A path the file does not hold removes no line, so a reset can safely run
/// twice.
///
/// # Errors
///
/// Returns a message naming the path when it is malformed.
pub fn remove_setting(settings_text: &str, dotted_path: &str) -> Result<String, String> {
    let segments = split_setting_path(dotted_path)?;
    let mut lines = split_lines(settings_text);
    let mut parent_indent: Option<usize> = None;
    let mut block_line_range = 0..lines.len();
    // The header line of each group the path goes through, deepest last: an
    // emptied group takes its own header out, and its parent may follow.
    let mut group_header_indices: Vec<usize> = Vec::new();
    for segment in &segments[..segments.len() - 1] {
        let Some(group_header_index) =
            find_entry(&lines, block_line_range.clone(), parent_indent, segment)
        else {
            return Ok(join_lines(&lines));
        };
        parent_indent = Some(measure_indent(&lines[group_header_index]));
        block_line_range = (group_header_index + 1)..find_block_end(&lines, group_header_index);
        group_header_indices.push(group_header_index);
    }
    let key = segments[segments.len() - 1];
    let Some(removed_line_index) = find_entry(&lines, block_line_range, parent_indent, key) else {
        return Ok(join_lines(&lines));
    };
    let removed_indent = measure_indent(&lines[removed_line_index]);
    lines.remove(removed_line_index);
    // The comment block that introduces the removed key explains that key, so
    // it goes with it. A blank line or a less indented comment ends the block.
    let mut removal_start_index = removed_line_index;
    while removal_start_index > 0 {
        let previous_line = &lines[removal_start_index - 1];
        let is_comment = previous_line.trim_start().starts_with('#');
        if !is_comment || measure_indent(previous_line) < removed_indent {
            break;
        }
        lines.remove(removal_start_index - 1);
        removal_start_index -= 1;
    }

    // The header list is deepest last, so walk it backwards: each removal can
    // empty the group above it in turn.
    for group_header_index in group_header_indices.into_iter().rev() {
        if is_block_empty(&lines, group_header_index) {
            lines.remove(group_header_index);
        } else {
            break;
        }
    }
    Ok(join_lines(&lines))
}

// =============================================================================
// Build targets
// =============================================================================

/// Where a settings file writes a target's embedded device config.
pub fn build_target_embedded_device_setting_path(frontend: &str, target_name: &str) -> String {
    format!("{BUILD_TARGET_OVERRIDES_KEY}.{frontend}.targets.{target_name}.device.embedded_device")
}

/// Where a settings file writes one setting of a named target.
///
/// `setting_path` is the resolved path a row names: `entry.path`, or
/// `entry.enabled` for its `enabled` switch. A module's value sits under
/// `modules:` and a host entry's at the top level, as
/// [`crate::project_settings::base_write_path`] spells it.
pub fn build_target_setting_path(frontend: &str, target_name: &str, setting_path: &str) -> String {
    format!(
        "{BUILD_TARGET_OVERRIDES_KEY}.{frontend}.targets.{target_name}.{}",
        crate::project_settings::base_write_path(setting_path)
    )
}

/// The header line of the target `target_name` under `frontend`, when the file
/// has it.
fn find_target_header(lines: &[String], frontend: &str, target_name: &str) -> Option<usize> {
    let (targets_line_range, targets_indent) = find_targets_block(lines, frontend)?;
    find_entry(lines, targets_line_range, Some(targets_indent), target_name)
}

/// The lines inside `frontend`'s `targets:` block, and that header's indent.
fn find_targets_block(lines: &[String], frontend: &str) -> Option<(Range<usize>, usize)> {
    let (frontend_header_index, _) = find_frontend_header(lines, frontend)?;
    let frontend_indent = measure_indent(&lines[frontend_header_index]);
    let frontend_line_range =
        (frontend_header_index + 1)..find_block_end(lines, frontend_header_index);
    let targets_header_index =
        find_entry(lines, frontend_line_range, Some(frontend_indent), "targets")?;
    Some((
        (targets_header_index + 1)..find_block_end(lines, targets_header_index),
        measure_indent(&lines[targets_header_index]),
    ))
}

/// The header of the `frontend` entry under `build_target_overrides:`, and the
/// `build_target_overrides:` header's own indent.
fn find_frontend_header(lines: &[String], frontend: &str) -> Option<(usize, usize)> {
    let overrides_header_index =
        find_entry(lines, 0..lines.len(), None, BUILD_TARGET_OVERRIDES_KEY)?;
    let overrides_indent = measure_indent(&lines[overrides_header_index]);
    let overrides_line_range =
        (overrides_header_index + 1)..find_block_end(lines, overrides_header_index);
    let frontend_header_index = find_entry(
        lines,
        overrides_line_range,
        Some(overrides_indent),
        frontend,
    )?;
    Some((frontend_header_index, overrides_indent))
}

/// The line a new entry under the group `segments` names is inserted at, and
/// that group's own indent (`None` at the file's top level).
///
/// The search stops at the deepest group the file already has, so a new target
/// goes inside the `targets:` group with its siblings, not at the end of the
/// file.
fn find_insert_position(lines: &[String], segments: &[&str]) -> (usize, Option<usize>) {
    let mut parent_indent: Option<usize> = None;
    let mut block_line_range = 0..lines.len();
    let mut insert_index = lines.len();
    for segment in segments {
        let Some(group_header_index) =
            find_entry(lines, block_line_range.clone(), parent_indent, segment)
        else {
            return (insert_index, parent_indent);
        };
        parent_indent = Some(measure_indent(&lines[group_header_index]));
        block_line_range = (group_header_index + 1)..find_block_end(lines, group_header_index);
        insert_index = find_child_insert_index(lines, &block_line_range);
    }
    (insert_index, parent_indent)
}

/// Inserts one header per segment at `insert_index`, one level deeper each time.
fn insert_headers(
    lines: &mut Vec<String>,
    insert_index: usize,
    parent_indent: Option<usize>,
    segments: &[&str],
) {
    let mut indent = parent_indent.map_or(0, |parent| parent + INDENT_STEP_SPACES);
    let mut header_lines: Vec<String> = Vec::new();
    for segment in segments {
        header_lines.push(format!("{}{segment}:", " ".repeat(indent)));
        indent += INDENT_STEP_SPACES;
    }
    for (offset, line) in header_lines.into_iter().enumerate() {
        lines.insert(insert_index + offset, line);
    }
}

/// Adds the target `target_name` under `frontend`, unless the file already names
/// it.
///
/// An empty target carries nothing of its own yet: it uses the frontend's shared
/// settings until a row writes into it. It goes below the targets already
/// listed, at their indentation, so the file keeps its order.
///
/// # Errors
///
/// Returns a message when the name cannot be a key.
pub fn add_target(
    settings_text: &str,
    frontend: &str,
    target_name: &str,
) -> Result<String, String> {
    let target_name = validate_target_name(target_name)?;
    let mut lines = split_lines(settings_text);
    if find_target_header(&lines, frontend, target_name).is_some() {
        return Ok(join_lines(&lines));
    }
    let segments = [BUILD_TARGET_OVERRIDES_KEY, frontend, "targets", target_name];
    // Find the first header on the path that the file does not have. Everything
    // from there on is written.
    let mut first_missing_index = segments.len() - 1;
    for depth in 1..segments.len() {
        if find_entry_at_path(&lines, &segments[..depth]).is_none() {
            first_missing_index = depth - 1;
            break;
        }
    }
    let (insert_index, parent_indent) =
        find_insert_position(&lines, &segments[..first_missing_index]);
    insert_headers(
        &mut lines,
        insert_index,
        parent_indent,
        &segments[first_missing_index..],
    );
    Ok(join_lines(&lines))
}

/// The header line of the entry a whole path names, when the file has it.
fn find_entry_at_path(lines: &[String], segments: &[&str]) -> Option<usize> {
    let mut parent_indent: Option<usize> = None;
    let mut block_line_range = 0..lines.len();
    let mut deepest_header_index = None;
    for segment in segments {
        let segment_header_index =
            find_entry(lines, block_line_range.clone(), parent_indent, segment)?;
        parent_indent = Some(measure_indent(&lines[segment_header_index]));
        block_line_range = (segment_header_index + 1)..find_block_end(lines, segment_header_index);
        deepest_header_index = Some(segment_header_index);
    }
    deepest_header_index
}

/// Renames the target `current_name` to `requested_name` under `frontend`,
/// keeping every line below its header.
///
/// # Errors
///
/// Returns a message when either name cannot be a key, when the file has no such
/// target, and when it already has the one the edit would create.
pub fn rename_target(
    settings_text: &str,
    frontend: &str,
    current_name: &str,
    requested_name: &str,
) -> Result<String, String> {
    let current_name = validate_target_name(current_name)?;
    let requested_name = validate_target_name(requested_name)?;
    let mut lines = split_lines(settings_text);
    let Some(header_index) = find_target_header(&lines, frontend, current_name) else {
        return Err(format!(
            "{frontend}: no target `{current_name}` in this file"
        ));
    };
    if requested_name != current_name
        && find_target_header(&lines, frontend, requested_name).is_some()
    {
        return Err(format!(
            "{frontend}: the file already has a target `{requested_name}`"
        ));
    }
    let indent = measure_indent(&lines[header_index]);
    lines[header_index] = format!("{}{requested_name}:", " ".repeat(indent));
    Ok(join_lines(&lines))
}

/// Removes the target `target_name` under `frontend`, with the comment above it.
///
/// A target the file does not hold removes no line, so a delete can safely run
/// twice. The last target of a frontend takes the now-empty `targets:` group
/// with it, then the frontend entry and `build_target_overrides:` when each is
/// empty in turn.
///
/// # Errors
///
/// Returns a message when the name cannot be a key.
pub fn delete_target(
    settings_text: &str,
    frontend: &str,
    target_name: &str,
) -> Result<String, String> {
    let target_name = validate_target_name(target_name)?;
    let mut lines = split_lines(settings_text);
    let Some(header_index) = find_target_header(&lines, frontend, target_name) else {
        return Ok(join_lines(&lines));
    };
    let block_end_index = find_block_end(&lines, header_index);
    let indent = measure_indent(&lines[header_index]);
    lines.drain(header_index..block_end_index);
    // The comment block that introduces the target explains that target, so it
    // goes with it. A blank line or a less indented comment ends the block.
    let mut removal_start_index = header_index;
    while removal_start_index > 0 {
        let previous_line = &lines[removal_start_index - 1];
        if !previous_line.trim_start().starts_with('#') || measure_indent(previous_line) < indent {
            break;
        }
        lines.remove(removal_start_index - 1);
        removal_start_index -= 1;
    }
    // Remove each group that is now empty, innermost first: `targets:`, the
    // frontend entry, then `build_target_overrides:`.
    if let Some((targets, _)) = find_targets_block(&lines, frontend) {
        let targets_header_index = targets.start - 1;
        if is_block_empty(&lines, targets_header_index) {
            lines.remove(targets_header_index);
        }
    }
    if let Some((frontend_header, _)) = find_frontend_header(&lines, frontend) {
        if is_block_empty(&lines, frontend_header) {
            lines.remove(frontend_header);
        }
    }
    if let Some(overrides) = find_entry(
        lines.as_slice(),
        0..lines.len(),
        None,
        BUILD_TARGET_OVERRIDES_KEY,
    ) {
        if is_block_empty(&lines, overrides) {
            lines.remove(overrides);
        }
    }
    Ok(join_lines(&lines))
}

/// The trimmed target name, refusing an empty one and one that holds a `.` or a
/// `:`.
fn validate_target_name(target_name: &str) -> Result<&str, String> {
    let trimmed_name = target_name.trim();
    if trimmed_name.is_empty() || trimmed_name.contains('.') || trimmed_name.contains(':') {
        return Err(format!(
            "`{target_name}` cannot name a build target: use letters, digits, `-` and `_`"
        ));
    }
    Ok(trimmed_name)
}

// =============================================================================
// Line handling
// =============================================================================

/// Splits the text into lines without their terminators.
fn split_lines(settings_text: &str) -> Vec<String> {
    settings_text.lines().map(str::to_string).collect()
}

/// Joins the lines back into a document, ending it with one newline.
fn join_lines(lines: &[String]) -> String {
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

/// The number of leading spaces of one line.
fn measure_indent(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

/// What kind of line this is.
fn classify_line(line: &str) -> LineKind {
    let trimmed_line = line.trim_start();
    if trimmed_line.is_empty() || trimmed_line.starts_with('#') {
        return LineKind::CommentOrBlank;
    }
    if trimmed_line.starts_with('-') {
        return LineKind::Other;
    }
    let Some(colon_index) = trimmed_line.find(':') else {
        return LineKind::Other;
    };
    let key = &trimmed_line[..colon_index];
    if key.is_empty() || key.contains(' ') || key.contains('\t') {
        return LineKind::Other;
    }
    if trimmed_line[colon_index + 1..].trim().is_empty() {
        LineKind::GroupHeader
    } else {
        LineKind::KeyValue
    }
}

/// The comment at the end of a line, with the whitespace in front of it; empty
/// when the line carries none.
///
/// A `#` inside a quoted value is part of that value, so quotes are counted up
/// to the hash before it is taken as a comment.
fn extract_trailing_comment(line: &str) -> String {
    let mut is_in_single_quotes = false;
    let mut is_in_double_quotes = false;
    for (index, character) in line.char_indices() {
        match character {
            '\'' if !is_in_double_quotes => is_in_single_quotes = !is_in_single_quotes,
            '"' if !is_in_single_quotes => is_in_double_quotes = !is_in_double_quotes,
            '#' if !is_in_single_quotes && !is_in_double_quotes => {
                let comment_start_index = line[..index].trim_end().len();
                return line[comment_start_index..].to_string();
            }
            _ => {}
        }
    }
    String::new()
}

/// The key of a mapping line, without its colon.
fn extract_key(line: &str) -> Option<&str> {
    match classify_line(line) {
        LineKind::GroupHeader | LineKind::KeyValue => {
            let trimmed_line = line.trim_start();
            Some(&trimmed_line[..trimmed_line.find(':')?])
        }
        LineKind::CommentOrBlank | LineKind::Other => None,
    }
}

/// The index of the entry named `key` inside `block_line_range`, at the
/// indentation a child of `parent_indent` takes.
fn find_entry(
    lines: &[String],
    block_line_range: Range<usize>,
    parent_indent: Option<usize>,
    key: &str,
) -> Option<usize> {
    let expected_indent = parent_indent.map_or(0, |parent| parent + INDENT_STEP_SPACES);
    for line_index in block_line_range {
        let Some(line) = lines.get(line_index) else {
            break;
        };
        if measure_indent(line) != expected_indent {
            continue;
        }
        if extract_key(line) == Some(key) {
            return Some(line_index);
        }
    }
    None
}

/// The first line after the entry at `header_index` that is not part of its
/// block.
fn find_block_end(lines: &[String], header_index: usize) -> usize {
    let header_indent = measure_indent(&lines[header_index]);
    for (index, line) in lines.iter().enumerate().skip(header_index + 1) {
        if classify_line(line) == LineKind::CommentOrBlank {
            continue;
        }
        if measure_indent(line) <= header_indent {
            return index;
        }
    }
    lines.len()
}

/// Whether the entry at `header_index` has no entries of its own left.
fn is_block_empty(lines: &[String], header_index: usize) -> bool {
    let block_end_index = find_block_end(lines, header_index);
    ((header_index + 1)..block_end_index)
        .all(|index| classify_line(&lines[index]) == LineKind::CommentOrBlank)
}

/// The indentation a new entry in `block_line_range` takes: the one its siblings
/// use, or two spaces deeper than its parent.
fn choose_child_indent(
    lines: &[String],
    block_line_range: &Range<usize>,
    parent_indent: Option<usize>,
) -> usize {
    for index in block_line_range.clone() {
        let Some(line) = lines.get(index) else {
            break;
        };
        if classify_line(line) == LineKind::CommentOrBlank {
            continue;
        }
        return measure_indent(line);
    }
    parent_indent.map_or(0, |parent| parent + INDENT_STEP_SPACES)
}

/// Where a new entry goes: after the block's last line that is not blank or a
/// comment. A new key therefore goes below the existing ones and above any
/// comments that close the group.
fn find_child_insert_index(lines: &[String], block_line_range: &Range<usize>) -> usize {
    let mut insert_index = block_line_range.start;
    for index in block_line_range.clone() {
        let Some(line) = lines.get(index) else {
            break;
        };
        if classify_line(line) != LineKind::CommentOrBlank {
            insert_index = index + 1;
        }
    }
    insert_index
}

/// Writes the missing end of a path at `insert_index`: one header per group, and
/// the last segment as a value under the deepest one.
fn insert_group(
    lines: &mut Vec<String>,
    insert_index: usize,
    parent_indent: Option<usize>,
    segments: &[&str],
    rendered_value: &str,
) {
    let (group_segments, key_segments) = segments.split_at(segments.len() - 1);
    let mut indent = parent_indent.map_or(0, |parent| parent + INDENT_STEP_SPACES);
    let mut inserted_lines: Vec<String> = Vec::new();
    for header in group_segments {
        inserted_lines.push(format!("{}{header}:", " ".repeat(indent)));
        indent += INDENT_STEP_SPACES;
    }
    inserted_lines.push(format!(
        "{}{}: {rendered_value}",
        " ".repeat(indent),
        key_segments[0]
    ));
    for (offset, line) in inserted_lines.into_iter().enumerate() {
        lines.insert(insert_index + offset, line);
    }
}

/// The path's segments, refusing anything a settings path cannot be.
fn split_setting_path(dotted_path: &str) -> Result<Vec<&str>, String> {
    let segments: Vec<&str> = dotted_path.split('.').collect();
    if segments.len() < 2 || segments.iter().any(|segment| segment.is_empty()) {
        return Err(format!(
            "`{dotted_path}` is not a setting path: it has to be an entry and a key, dotted"
        ));
    }
    Ok(segments)
}

// =============================================================================
// Values
// =============================================================================

/// The YAML text for a value typed into a row.
///
/// The text is read as YAML when it can be, so `2.5`, `true` and `[a, b]` keep
/// their kinds; anything else is stored as the string it looks like. Text that
/// reads as nothing at all writes an empty string, which is how a row that was
/// cleared reads back.
fn render_value(value_text: &str) -> String {
    let trimmed_text = value_text.trim();
    if trimmed_text.is_empty() {
        return "\"\"".to_string();
    }
    let parsed_value = match serde_norway::from_str::<Value>(trimmed_text) {
        Ok(value @ (Value::Bool(_) | Value::Number(_) | Value::Sequence(_))) => value,
        // A plain string, an inline table, or a document the reader refused
        // (`a: b`, a stray bracket): store the typed text as text rather than
        // failing the save.
        _ => Value::String(trimmed_text.to_string()),
    };
    let yaml_text =
        serde_norway::to_string(&parsed_value).unwrap_or_else(|_| trimmed_text.to_string());
    yaml_text.trim_end().to_string()
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod target_tests {
    use super::*;

    const TARGETS_YAML: &str = "name: \"Probe\"

build_target_overrides:
  embedded_device:
    targets:
      # The C6 embedded device, headless.
      esp32_c6:
        device:
          embedded_device: esp32_c6_devkitc_1_n8
        modules:
          pill_software_renderer:
            max_resolution: [240, 280]
      esp32_s3:
        device:
          embedded_device: xiao_esp32s3
";

    /// The embedded device config a target names in `settings_text`.
    fn read_embedded_device_config(
        settings_text: &str,
        frontend: &str,
        target_name: &str,
    ) -> Option<String> {
        let lines = split_lines(settings_text);
        let header_index = find_target_header(&lines, frontend, target_name)?;
        let target_line_range = (header_index + 1)..find_block_end(&lines, header_index);
        let device_header_index = find_entry(
            &lines,
            target_line_range,
            Some(measure_indent(&lines[header_index])),
            "device",
        )?;
        let device_line_range =
            (device_header_index + 1)..find_block_end(&lines, device_header_index);
        let embedded_device_line_index = find_entry(
            &lines,
            device_line_range,
            Some(measure_indent(&lines[device_header_index])),
            "embedded_device",
        )?;
        Some(
            lines[embedded_device_line_index]
                .split_once(':')
                .map(|(_, value)| value.trim().to_string())
                .unwrap_or_default(),
        )
    }

    #[test]
    fn a_target_setting_lands_in_its_own_block() {
        assert_eq!(
            "build_target_overrides.embedded_device.targets.esp32_s3.engine.debug_draw",
            build_target_setting_path("embedded_device", "esp32_s3", "engine.debug_draw"),
            "a host entry keeps its top-level path"
        );
        let setting_path = build_target_setting_path(
            "embedded_device",
            "esp32_s3",
            "pill_software_renderer.default_shading_method",
        );
        let edited_text =
            set_setting(TARGETS_YAML, &setting_path, "gouraud").expect("the path writes");

        assert!(
            edited_text.contains("# The C6 embedded device, headless."),
            "{edited_text}"
        );
        assert_eq!(
            Some("xiao_esp32s3".to_string()),
            read_embedded_device_config(&edited_text, "embedded_device", "esp32_s3"),
            "the other target keeps its embedded device config"
        );
        assert!(
            edited_text.contains("default_shading_method: gouraud"),
            "the setting is written: {edited_text}"
        );
    }

    #[test]
    fn an_embedded_device_config_is_set_and_reset_on_a_target() {
        let setting_path = build_target_embedded_device_setting_path("embedded_device", "esp32_s3");
        let edited_text =
            set_setting(TARGETS_YAML, &setting_path, "xiao_esp32s3_psram").expect("it writes");
        assert_eq!(
            Some("xiao_esp32s3_psram".to_string()),
            read_embedded_device_config(&edited_text, "embedded_device", "esp32_s3")
        );

        let reset_text = remove_setting(&edited_text, &setting_path).expect("it removes");
        assert_eq!(
            None,
            read_embedded_device_config(&reset_text, "embedded_device", "esp32_s3")
        );
        assert!(
            reset_text.contains("embedded_device: esp32_c6_devkitc_1_n8"),
            "the other target stays"
        );
    }

    #[test]
    fn adding_a_target_appends_it_below_the_others() {
        let edited_text =
            add_target(TARGETS_YAML, "embedded_device", "esp32_s3_psram").expect("it adds");

        let lines: Vec<&str> = edited_text.lines().collect();
        let added_line_index = lines
            .iter()
            .position(|line| line.trim() == "esp32_s3_psram:")
            .expect("the new target is there");
        assert!(
            lines[..added_line_index]
                .iter()
                .any(|line| line.trim() == "esp32_s3:"),
            "the new target goes after the ones the file had: {edited_text}"
        );
        assert!(
            edited_text.contains("# The C6 embedded device, headless."),
            "comments stay"
        );
        assert_eq!(
            add_target(&edited_text, "embedded_device", "esp32_s3_psram")
                .expect("it is idempotent"),
            edited_text
        );
    }

    #[test]
    fn adding_the_first_target_writes_the_groups_it_needs() {
        let edited_text =
            add_target("name: \"Probe\"\n", "embedded_device", "esp32_c6").expect("it adds");

        assert_eq!(
            "name: \"Probe\"\nbuild_target_overrides:\n  embedded_device:\n    targets:\n      esp32_c6:\n",
            edited_text
        );
    }

    #[test]
    fn renaming_a_target_keeps_what_is_in_it() {
        let edited_text = rename_target(
            TARGETS_YAML,
            "embedded_device",
            "esp32_c6",
            "esp32_c6_devkit",
        )
        .expect("it renames");

        assert_eq!(
            Some("esp32_c6_devkitc_1_n8".to_string()),
            read_embedded_device_config(&edited_text, "embedded_device", "esp32_c6_devkit")
        );
        assert_eq!(
            None,
            read_embedded_device_config(&edited_text, "embedded_device", "esp32_c6")
        );
        assert!(
            edited_text.contains("# The C6 embedded device, headless."),
            "the comment stays"
        );
        assert!(
            rename_target(
                &edited_text,
                "embedded_device",
                "esp32_c6_devkit",
                "esp32_s3"
            )
            .is_err(),
            "a name the file already has is refused"
        );
    }

    #[test]
    fn deleting_a_target_takes_its_comment_and_an_empty_group_with_it() {
        let edited_text =
            delete_target(TARGETS_YAML, "embedded_device", "esp32_c6").expect("it deletes");

        assert_eq!(
            None,
            read_embedded_device_config(&edited_text, "embedded_device", "esp32_c6")
        );
        assert!(!edited_text.contains("c6_devkitc_1_n8"), "{edited_text}");
        assert!(
            !edited_text.contains("# The C6 embedded device, headless."),
            "{edited_text}"
        );
        assert!(
            edited_text.contains("xiao_esp32s3"),
            "the other target stays"
        );

        let text_without_targets =
            delete_target(&edited_text, "embedded_device", "esp32_s3").expect("it deletes");
        assert!(
            !text_without_targets.contains("targets:"),
            "an emptied group goes: {text_without_targets}"
        );
        assert!(
            !text_without_targets.contains("build_target_overrides:"),
            "{text_without_targets}"
        );
        assert_eq!(
            delete_target(&text_without_targets, "embedded_device", "esp32_s3")
                .expect("it is idempotent"),
            text_without_targets
        );
    }

    #[test]
    fn a_name_that_cannot_be_a_key_is_refused() {
        assert!(add_target(TARGETS_YAML, "embedded_device", "a.b").is_err());
        assert!(add_target(TARGETS_YAML, "embedded_device", " ").is_err());
        assert!(rename_target(TARGETS_YAML, "embedded_device", "esp32_c6", "x:y").is_err());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file with a comment above the entry an edit lands in, one inside the
    /// group it adds to, and two modules in a deliberate order.
    const SETTINGS_YAML: &str = "\
name: \"Native Test Project\"
# The modules this run loads, in load order.
modules:
  pill_spline:
    enabled: true
  # The fixture's own values.
  pill_test:
    enabled: true
    fixture:
      # How loud the fixture is.
      gain: 1.5
      label: fixture
host:
  logging:
    targets: {}
";

    #[test]
    fn a_set_keeps_every_comment_and_the_key_order() {
        let edited_text =
            set_setting(SETTINGS_YAML, "modules.pill_test.fixture.gain", "2.5").unwrap();
        assert!(edited_text.contains("# The modules this run loads, in load order."));
        assert!(edited_text.contains("# The fixture's own values."));
        assert!(edited_text.contains("# How loud the fixture is."));
        assert!(edited_text.contains("      gain: 2.5"));
        assert!(!edited_text.contains("gain: 1.5"));
        let gain_offset = edited_text.find("gain:").unwrap();
        let label_offset = edited_text.find("label:").unwrap();
        assert!(gain_offset < label_offset, "the edited key keeps its place");
    }

    #[test]
    fn a_set_keeps_the_comment_at_the_end_of_the_line() {
        let text =
            "modules:\n  pill_audio:\n    audio:\n      ambient_sinks: 16  # device default\n";
        let edited_text =
            set_setting(text, "modules.pill_audio.audio.ambient_sinks", "32").unwrap();
        assert_eq!(
            edited_text,
            "modules:\n  pill_audio:\n    audio:\n      ambient_sinks: 32  # device default\n"
        );
    }

    #[test]
    fn a_set_adds_a_key_below_its_siblings() {
        let edited_text =
            set_setting(SETTINGS_YAML, "modules.pill_test.fixture.decay", "0.25").unwrap();
        assert!(edited_text.contains("      gain: 1.5\n      label: fixture\n      decay: 0.25\n"));
    }

    #[test]
    fn a_set_creates_the_groups_a_new_entry_needs() {
        let edited_text =
            set_setting(SETTINGS_YAML, "modules.pill_audio.audio.ambient_sinks", "8").unwrap();
        assert!(
            edited_text.contains(
                "      label: fixture\n  pill_audio:\n    audio:\n      ambient_sinks: 8\nhost:"
            ),
            "the new module lands after the last listed one:\n{edited_text}"
        );
        assert_eq!(edited_text.matches("\nmodules:").count(), 1);
    }

    #[test]
    fn a_set_of_text_quotes_what_needs_quoting() {
        let edited_text =
            set_setting(SETTINGS_YAML, "modules.pill_test.fixture.label", "a: b").unwrap();
        assert!(edited_text.contains("label: 'a: b'"), "{edited_text}");
        let unquoted_text =
            set_setting(SETTINGS_YAML, "modules.pill_test.fixture.label", "plain").unwrap();
        assert!(unquoted_text.contains("label: plain\n"));
    }

    #[test]
    fn a_set_of_a_flag_or_a_number_keeps_its_kind() {
        let edited_text = set_setting(SETTINGS_YAML, "modules.pill_test.enabled", "false").unwrap();
        assert!(edited_text.contains("    enabled: false"));
        let number_text = set_setting(SETTINGS_YAML, "modules.pill_spline.enabled", "0").unwrap();
        assert!(number_text.contains("    enabled: 0"));
    }

    #[test]
    fn a_remove_takes_the_key_and_the_groups_it_empties() {
        let text =
            "modules:\n  pill_audio:\n    audio:\n      ambient_sinks: 16\nhost:\n  hot_reloading: true\n";
        let edited_text = remove_setting(text, "modules.pill_audio.audio.ambient_sinks").unwrap();
        assert_eq!(edited_text, "host:\n  hot_reloading: true\n");
    }

    #[test]
    fn a_remove_keeps_a_group_that_still_has_a_key() {
        let edited_text = remove_setting(SETTINGS_YAML, "modules.pill_test.fixture.gain").unwrap();
        assert!(edited_text.contains("    fixture:\n      label: fixture\n"));
        assert!(!edited_text.contains("gain"));
    }

    #[test]
    fn a_remove_of_a_missing_path_changes_nothing() {
        let edited_text =
            remove_setting(SETTINGS_YAML, "modules.pill_audio.audio.ambient_sinks").unwrap();
        assert_eq!(edited_text, SETTINGS_YAML);
    }

    #[test]
    fn a_set_then_a_remove_returns_the_file_to_its_shape() {
        let text_with_decay =
            set_setting(SETTINGS_YAML, "modules.pill_test.fixture.decay", "0.25").unwrap();
        let text_after_removal =
            remove_setting(&text_with_decay, "modules.pill_test.fixture.decay").unwrap();
        assert_eq!(text_after_removal, SETTINGS_YAML);
    }

    #[test]
    fn a_malformed_path_is_refused() {
        assert!(set_setting(SETTINGS_YAML, "modules", "1").is_err());
        assert!(set_setting(SETTINGS_YAML, "modules..gain", "1").is_err());
        assert!(remove_setting(SETTINGS_YAML, "").is_err());
    }
}
