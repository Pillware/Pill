//! # Responsibilities
//! - Read the dependency names of a Mach-O image without loading the whole file.

// Standard library
use std::io::Read as _;
use std::path::Path;

// Current crate
use super::{text_before_nul, ByteReader};

/// First four bytes of a 64-bit little-endian image, the only class a supported
/// macOS host builds.
const MACH_O_MAGIC: [u8; 4] = [0xcf, 0xfa, 0xed, 0xfe];

/// Size of the 64-bit header, which the load commands follow.
const HEADER_LENGTH: usize = 32;

/// The largest load command table read, so a damaged header cannot ask for an
/// allocation the size of the file.
const MAX_COMMANDS_BYTES: usize = 8 * 1024 * 1024;

/// `LC_LOAD_DYLIB`: the load command holding one dependency's install name.
const LOAD_COMMAND_DYLIB: u32 = 0xc;

/// The libraries `path` names as dependencies, by file name: an image records
/// each one as a path. Reads the load commands, not the whole file.
pub(crate) fn needed_libraries(path: &Path) -> Option<Vec<String>> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut header = [0u8; HEADER_LENGTH];
    file.read_exact(&mut header).ok()?;
    if header[..4] != MACH_O_MAGIC {
        return None;
    }
    let header_reader = ByteReader {
        bytes: &header,
        little_endian: true,
    };
    let command_count = header_reader.u32(16)?;
    let commands_length = usize::try_from(header_reader.u32(20)?).ok()?;
    if commands_length > MAX_COMMANDS_BYTES {
        return None;
    }
    let mut commands = vec![0u8; commands_length];
    file.read_exact(&mut commands).ok()?;
    dependency_file_names(&commands, command_count)
}

/// The file name in every `LC_LOAD_DYLIB` command, or `None` when a command
/// runs past the end of the table.
fn dependency_file_names(commands: &[u8], command_count: u32) -> Option<Vec<String>> {
    let mut libraries = Vec::new();
    let mut remaining_commands = commands;
    for _ in 0..command_count {
        let reader = ByteReader {
            bytes: remaining_commands,
            little_endian: true,
        };
        let command_type = reader.u32(0)?;
        let command_length = usize::try_from(reader.u32(4)?).ok()?;
        // The smallest command is its own type and length.
        if command_length < 8 {
            return None;
        }
        let command = remaining_commands.get(..command_length)?;
        if command_type == LOAD_COMMAND_DYLIB {
            let name_offset = usize::try_from(reader.u32(8)?).ok()?;
            let install_name = text_before_nul(command.get(name_offset..)?);
            let file_name = install_name.rsplit('/').next().unwrap_or(&install_name);
            libraries.push(file_name.to_string());
        }
        remaining_commands = &remaining_commands[command_length..];
    }
    Some(libraries)
}

#[cfg(test)]
mod tests {
    use super::{needed_libraries, HEADER_LENGTH, LOAD_COMMAND_DYLIB, MACH_O_MAGIC};
    use crate::scratch::ScratchDirectory;

    /// Size of a dylib command before its name.
    const COMMAND_PREFIX_LENGTH: usize = 24;

    /// An image whose load commands are one `LC_LOAD_DYLIB` per install name.
    fn synthetic_image(install_names: &[&str]) -> Vec<u8> {
        let mut commands = Vec::new();
        for install_name in install_names {
            let command_length =
                (COMMAND_PREFIX_LENGTH + install_name.len() + 1).next_multiple_of(8);
            let mut command = Vec::new();
            command.extend(LOAD_COMMAND_DYLIB.to_le_bytes());
            command.extend((command_length as u32).to_le_bytes());
            command.extend((COMMAND_PREFIX_LENGTH as u32).to_le_bytes());
            command.resize(COMMAND_PREFIX_LENGTH, 0);
            command.extend(install_name.as_bytes());
            command.resize(command_length, 0);
            commands.extend(command);
        }
        let mut image = vec![0u8; HEADER_LENGTH];
        image[..4].copy_from_slice(&MACH_O_MAGIC);
        image[16..20].copy_from_slice(&(install_names.len() as u32).to_le_bytes());
        image[20..24].copy_from_slice(&(commands.len() as u32).to_le_bytes());
        image.extend(commands);
        image
    }

    #[test]
    fn dependencies_are_reported_by_file_name() {
        let directory = ScratchDirectory::new("native_binary_mach_o");
        let image = synthetic_image(&["@rpath/libpill_core.dylib", "/usr/lib/libobjc.A.dylib"]);
        let path = directory.write("libsample.dylib", &image);

        assert_eq!(
            needed_libraries(&path),
            Some(vec![
                "libpill_core.dylib".to_string(),
                "libobjc.A.dylib".to_string()
            ])
        );
    }

    #[test]
    fn a_truncated_image_is_refused() {
        let directory = ScratchDirectory::new("native_binary_mach_o_truncated");
        let image = synthetic_image(&["@rpath/libpill_core.dylib"]);
        let path = directory.write("libsample.dylib", &image[..image.len() - 8]);

        assert_eq!(needed_libraries(&path), None);
    }
}
