//! The text a label shows: an identifier turned into words that each start
//! with a capital letter.
//!
//! # Responsibilities
//!
//! - [`format_display_label`]: turns a field, setting, system or component
//!   name (`present_mode`, `moveSpeed`, `DirectionalLight`, `undo memory MB`)
//!   into the words a row or a section header paints (`Present Mode`,
//!   `Move Speed`, `Directional Light`, `Undo Memory MB`).
//!
//! # Design
//!
//! Only the painted text changes. A caller keeps the name it was given for
//! everything that identifies the row - the UI debugger's records, log lines,
//! draft ids and the scripted channel - so a suite that looks a row up by its
//! name still finds it.

// =============================================================================
// Display Label
// =============================================================================

/// The text a label paints for `label`.
///
/// Words are split at underscores, spaces and camel-case boundaries (a capital
/// after a lowercase letter or a digit, and the last capital of a run of
/// capitals that a lowercase letter follows: `UIOverlay` is `UI Overlay`).
/// Each word that starts with a letter gets a capital first letter and keeps
/// the rest as written, so an acronym stays upper case. A dotted path
/// (`logging.level`) keeps its parts apart with ` / `. A label naming a type
/// path (one that holds `::`) is returned as it is, because it is an
/// identifier a person may want to read exactly.
pub fn format_display_label(label: &str) -> String {
    if label.contains("::") {
        return label.to_owned();
    }
    label
        .split('.')
        .map(format_label_segment)
        .collect::<Vec<_>>()
        .join(" / ")
}

/// Formats one dotted segment of a label: its words split and capitalized,
/// joined by single spaces.
fn format_label_segment(label_segment: &str) -> String {
    let mut words: Vec<String> = Vec::new();
    for chunk in label_segment
        .split(['_', ' '])
        .filter(|chunk| !chunk.is_empty())
    {
        words.extend(
            split_camel_case(chunk)
                .into_iter()
                .map(format_capitalized_word),
        );
    }
    words.join(" ")
}

/// Splits one chunk with no separators at its camel-case boundaries.
fn split_camel_case(label_chunk: &str) -> Vec<&str> {
    let characters: Vec<(usize, char)> = label_chunk.char_indices().collect();
    let mut words = Vec::new();
    let mut word_start_index = 0;
    for character_index in 1..characters.len() {
        let (byte_index, current_character) = characters[character_index];
        let previous_character = characters[character_index - 1].1;
        let next_character = characters.get(character_index + 1).map(|(_, next)| *next);
        // A capital starts a word after a lowercase letter or a digit, and the
        // last capital of a run starts one when a lowercase letter follows it.
        let follows_lowercase_or_digit = current_character.is_uppercase()
            && (previous_character.is_lowercase() || previous_character.is_ascii_digit());
        let ends_capital_run = current_character.is_uppercase()
            && previous_character.is_uppercase()
            && next_character.is_some_and(|next| next.is_lowercase());
        if follows_lowercase_or_digit || ends_capital_run {
            words.push(&label_chunk[word_start_index..byte_index]);
            word_start_index = byte_index;
        }
    }
    words.push(&label_chunk[word_start_index..]);
    words
}

/// Returns `word` with its first character upper case when that character is
/// a letter; every other character is kept as written.
fn format_capitalized_word(word: &str) -> String {
    let mut characters = word.chars();
    match characters.next() {
        Some(first) if first.is_alphabetic() => first.to_uppercase().chain(characters).collect(),
        _ => word.to_owned(),
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    // Current crate
    use super::format_display_label;

    #[test]
    fn snake_case_becomes_capitalized_words() {
        assert_eq!(format_display_label("present_mode"), "Present Mode");
        assert_eq!(format_display_label("vertical_fov"), "Vertical Fov");
        assert_eq!(format_display_label("x"), "X");
        assert_eq!(format_display_label("__padded__name_"), "Padded Name");
    }

    #[test]
    fn camel_and_pascal_case_split_into_words() {
        assert_eq!(format_display_label("moveSpeed"), "Move Speed");
        assert_eq!(
            format_display_label("DirectionalLight"),
            "Directional Light"
        );
        assert_eq!(format_display_label("UIOverlay"), "UI Overlay");
        assert_eq!(format_display_label("vec3Value"), "Vec3 Value");
    }

    #[test]
    fn spaced_words_keep_their_acronyms_and_brackets() {
        assert_eq!(format_display_label("undo memory MB"), "Undo Memory MB");
        assert_eq!(
            format_display_label("fly speed (metres)"),
            "Fly Speed (metres)"
        );
        assert_eq!(format_display_label("FOV"), "FOV");
        assert_eq!(format_display_label("[0]"), "[0]");
        assert_eq!(format_display_label(""), "");
    }

    #[test]
    fn a_dotted_path_keeps_its_parts_apart() {
        assert_eq!(format_display_label("logging.level"), "Logging / Level");
    }

    #[test]
    fn a_type_path_is_shown_as_written() {
        assert_eq!(
            format_display_label("pill_rendering::DirectionalLightComponent"),
            "pill_rendering::DirectionalLightComponent"
        );
    }
}
