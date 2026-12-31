//! # Responsibilities
//! - Read the dependency names of an ELF image, on every Unix host but macOS.

// Standard library
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::Path;

// Current crate
use super::{
    dynamic_entry, elf_identity, resolved_entry_size, section_header_at, section_table_location,
    text_before_nul, ByteReader, SectionHeader, DYNAMIC_ENTRY_SIZE_32, DYNAMIC_ENTRY_SIZE_64,
    DYNAMIC_TAG_NEEDED, DYNAMIC_TAG_NULL, ELF_MAGIC, SECTION_TYPE_DYNAMIC,
};

/// Bytes of the fixed ELF header, in its longer 64-bit form.
const ELF_HEADER_LENGTH: usize = 64;

/// The largest table read in one piece, so a damaged header cannot ask for an
/// allocation the size of the file.
const MAX_TABLE_BYTES: usize = 8 * 1024 * 1024;

/// Longest dependency name read. A debug build's string table can pass eight
/// megabytes, so a name is never read to the end of its table.
const MAX_DEPENDENCY_NAME: usize = 1024;

/// The libraries `path` names as dependencies. Reads kilobytes, not the whole
/// file: a load path runs this on binaries of hundreds of megabytes.
pub(crate) fn needed_libraries(path: &Path) -> Option<Vec<String>> {
    /// Reads `length` bytes at `offset`.
    fn read_at(file: &mut std::fs::File, offset: u64, length: usize) -> Option<Vec<u8>> {
        let mut buffer = vec![0u8; length];
        file.seek(SeekFrom::Start(offset)).ok()?;
        file.read_exact(&mut buffer).ok()?;
        Some(buffer)
    }

    // Step 1: Identify the file from its first bytes.
    let mut file = std::fs::File::open(path).ok()?;
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic).ok()?;
    if magic != ELF_MAGIC {
        return None;
    }

    // Step 2: The fixed header, then the section table it points at.
    let header = read_at(&mut file, 0, ELF_HEADER_LENGTH)?;
    let (is_64_bit, little_endian) = elf_identity(&header)?;
    let header_reader = ByteReader {
        bytes: &header,
        little_endian,
    };
    let (section_table_offset, declared_entry_size, section_count) =
        section_table_location(&header_reader, is_64_bit)?;
    let table_length = declared_entry_size.checked_mul(section_count)?;
    if table_length > MAX_TABLE_BYTES {
        return None;
    }
    let section_table = read_at(&mut file, section_table_offset as u64, table_length)?;
    let table_reader = ByteReader {
        bytes: &section_table,
        little_endian,
    };
    let section_at =
        |index: usize| section_header_at(&table_reader, 0, declared_entry_size, index, is_64_bit);

    // Step 3: Read the dynamic table, whose `DT_NEEDED` entries name the
    // dependencies.
    let mut dynamic_section: Option<SectionHeader> = None;
    for index in 1..section_count {
        let Some(section) = section_at(index) else {
            break;
        };
        if section.section_type == SECTION_TYPE_DYNAMIC {
            dynamic_section = Some(section);
            break;
        }
    }
    let dynamic_section = dynamic_section?;
    let string_section = section_at(dynamic_section.link)?;
    if dynamic_section.size > MAX_TABLE_BYTES {
        return None;
    }
    let dynamic_table = read_at(
        &mut file,
        dynamic_section.offset as u64,
        dynamic_section.size,
    )?;
    let dynamic_reader = ByteReader {
        bytes: &dynamic_table,
        little_endian,
    };
    let entry_size = resolved_entry_size(
        dynamic_section.entry_size,
        if is_64_bit {
            DYNAMIC_ENTRY_SIZE_64
        } else {
            DYNAMIC_ENTRY_SIZE_32
        },
    );
    if entry_size == 0 {
        return None;
    }
    let mut libraries = Vec::new();
    for index in 0..dynamic_section.size / entry_size {
        let Some(entry_offset) = index.checked_mul(entry_size) else {
            break;
        };
        let Some((tag, entry_value)) = dynamic_entry(&dynamic_reader, is_64_bit, entry_offset)
        else {
            break;
        };
        if tag == DYNAMIC_TAG_NULL {
            break;
        }
        if tag != DYNAMIC_TAG_NEEDED {
            continue;
        }
        let Ok(name_offset) = usize::try_from(entry_value) else {
            continue;
        };
        // One string, bounded by the table it lives in and by the name limit.
        let Some(name_start) = string_section.offset.checked_add(name_offset) else {
            continue;
        };
        let Some(remaining) = string_section.size.checked_sub(name_offset) else {
            continue;
        };
        let Some(bytes) = read_at(
            &mut file,
            name_start as u64,
            remaining.min(MAX_DEPENDENCY_NAME),
        ) else {
            continue;
        };
        libraries.push(text_before_nul(&bytes));
    }
    Some(libraries)
}

#[cfg(test)]
mod tests {
    use super::needed_libraries;
    use crate::native_binary::tests::synthetic_elf_image;
    use crate::scratch::ScratchDirectory;

    #[test]
    fn dependencies_are_read_without_the_symbol_table() {
        let directory = ScratchDirectory::new("native_binary_needed");
        let path = directory.write("libsample.so", synthetic_elf_image());

        assert_eq!(needed_libraries(&path), Some(vec!["libc.so.6".to_string()]));
    }
}
