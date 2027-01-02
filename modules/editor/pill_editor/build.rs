//! Stage the toolchain's standard-library dylib and embed the editor's icon.
//!
//! # Responsibilities
//!
//! - Copy the toolchain's `std` dylib beside the executable.
//! - Include the shared staging code from `modules/frontends/build_support`;
//!   this script only wires it up.
//! - Write the Windows icon resource from `res/pill_editor_black.ico` and link it
//!   into the executable.
//!
//! # Design
//!
//! The engine workspace links with `-C prefer-dynamic`, so this executable
//! imports `std-<hash>.dll` when the process starts, and Windows does not
//! search the toolchain directory that holds it. Without this script the
//! editor starts only when another executable's build has already copied the
//! dylib into the shared target directory.
//!
//! The icon resource is written here rather than by an icon crate: none is in
//! the workspace's lockfile or the registry cache, and a build dependency that
//! cannot be fetched offline is worse than the lines below that write the same
//! bytes `rc.exe` writes. Windows reads an executable's own icon from this
//! resource for Explorer and for any taskbar button whose window sets no icon;
//! the window's icons are set separately, when the window is created.

// Standard library
use std::fs;
use std::path::PathBuf;

// The staging code shared with `pill_standalone`'s build script.
#[path = "../../frontends/build_support/stage_std_dylib.rs"]
mod stage_std_dylib;

// The icon resource format `rc.exe` writes. Each resource has a 32-byte header
// followed by its data, and each is padded to a four-byte boundary.
const RESOURCE_HEADER_SIZE: u32 = 0x20;
const RESOURCE_MEMORY_FLAGS: u16 = 0x1010;
const RESOURCE_LANGUAGE_EN_US: u16 = 0x0409;
const RESOURCE_TYPE_ICON: u16 = 3;
const RESOURCE_TYPE_GROUP_ICON: u16 = 14;
// The name the icon group is filed under. The shell and `ExtractIconEx` take an
// executable's first icon group whatever it is called.
const ICON_GROUP_NAME: u16 = 1;
// The white mark on the black disc; `res` also holds the inverted `_white` set.
const ICON_ASSET: &str = "res/pill_editor_black.ico";

fn main() {
    // Copy the toolchain's std dylib next to the built executable (nothing is
    // staged for a cross build).
    stage_std_dylib::stage();
    embed_icon();
}

/// One image inside the `.ico` asset, as its directory describes it.
struct IconEntry {
    /// The directory's width byte, zero for 256 pixels.
    width: u8,
    /// The directory's height byte, zero for 256 pixels.
    height: u8,
    /// The image itself: a bitmap with its mask, or a whole PNG.
    image_bytes: Vec<u8>,
}

/// Links the editor's icon into the executable, on Windows only.
fn embed_icon() {
    println!("cargo:rerun-if-changed={ICON_ASSET}");
    if !cfg!(target_os = "windows") {
        return;
    }
    let manifest_directory = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let icon_bytes = fs::read(manifest_directory.join(ICON_ASSET))
        .unwrap_or_else(|_| panic!("the editor's icon asset is missing: {ICON_ASSET}"));
    let resource_file_bytes = build_resource_file(&parse_ico(&icon_bytes));
    let mut resource_path = PathBuf::from(
        std::env::var("OUT_DIR").expect("a build script always runs with OUT_DIR set"),
    );
    resource_path.push("pill_editor_icon.res");
    fs::write(&resource_path, resource_file_bytes).expect("the icon resource could not be written");
    println!(
        "cargo:rustc-link-arg-bin=pill_editor={}",
        resource_path.display()
    );
}

/// The images an `.ico` file holds, in directory order.
fn parse_ico(icon_bytes: &[u8]) -> Vec<IconEntry> {
    assert!(
        icon_bytes.len() >= 6,
        "the icon asset is too short to be an ICO"
    );
    let image_count = usize::from(u16::from_le_bytes([icon_bytes[4], icon_bytes[5]]));
    assert!(image_count > 0, "the icon asset holds no images");
    let mut icon_entries = Vec::with_capacity(image_count);
    for index in 0..image_count {
        let directory_entry = &icon_bytes[6 + index * 16..6 + index * 16 + 16];
        let image_size_bytes = u32::from_le_bytes([
            directory_entry[8],
            directory_entry[9],
            directory_entry[10],
            directory_entry[11],
        ]) as usize;
        let image_offset_bytes = u32::from_le_bytes([
            directory_entry[12],
            directory_entry[13],
            directory_entry[14],
            directory_entry[15],
        ]) as usize;
        icon_entries.push(IconEntry {
            width: directory_entry[0],
            height: directory_entry[1],
            image_bytes: icon_bytes[image_offset_bytes..image_offset_bytes + image_size_bytes]
                .to_vec(),
        });
    }
    icon_entries
}

/// The whole `.res` file: every image as its own resource, then the group that
/// names them in order.
fn build_resource_file(icon_entries: &[IconEntry]) -> Vec<u8> {
    let mut resource_file_bytes = Vec::new();
    // `rc.exe` opens the file with an empty entry, and the linker expects one:
    // a header with no data and no flags, its type and name ordinals zero.
    resource_file_bytes.extend_from_slice(&0_u32.to_le_bytes());
    resource_file_bytes.extend_from_slice(&RESOURCE_HEADER_SIZE.to_le_bytes());
    resource_file_bytes.extend_from_slice(&0xFFFF_u16.to_le_bytes());
    resource_file_bytes.extend_from_slice(&0_u16.to_le_bytes());
    resource_file_bytes.extend_from_slice(&0xFFFF_u16.to_le_bytes());
    resource_file_bytes.extend_from_slice(&0_u16.to_le_bytes());
    resource_file_bytes.extend_from_slice(&[0; 16]);
    for (index, entry) in icon_entries.iter().enumerate() {
        let resource_name = (index + 1) as u16;
        write_resource_header(
            &mut resource_file_bytes,
            entry.image_bytes.len() as u32,
            RESOURCE_TYPE_ICON,
            resource_name,
        );
        resource_file_bytes.extend_from_slice(&entry.image_bytes);
        pad_to_four_bytes(&mut resource_file_bytes);
    }
    let group_icon_bytes = build_group_icon(icon_entries);
    write_resource_header(
        &mut resource_file_bytes,
        group_icon_bytes.len() as u32,
        RESOURCE_TYPE_GROUP_ICON,
        ICON_GROUP_NAME,
    );
    resource_file_bytes.extend_from_slice(&group_icon_bytes);
    pad_to_four_bytes(&mut resource_file_bytes);
    resource_file_bytes
}

/// The group icon's payload: which images make up the one icon and in what
/// order. Each entry has the same layout as an `.ico` file's directory entry,
/// with the image's resource id where that entry has its offset.
fn build_group_icon(icon_entries: &[IconEntry]) -> Vec<u8> {
    let mut group_icon_bytes = Vec::new();
    group_icon_bytes.extend_from_slice(&0_u16.to_le_bytes());
    // A group of icons; a cursor group would say 2.
    group_icon_bytes.extend_from_slice(&1_u16.to_le_bytes());
    group_icon_bytes.extend_from_slice(&(icon_entries.len() as u16).to_le_bytes());
    for (index, entry) in icon_entries.iter().enumerate() {
        group_icon_bytes.push(entry.width);
        group_icon_bytes.push(entry.height);
        // A true-colour icon has no palette, and nothing else is reserved.
        group_icon_bytes.push(0);
        group_icon_bytes.push(0);
        group_icon_bytes.extend_from_slice(&1_u16.to_le_bytes());
        group_icon_bytes.extend_from_slice(&32_u16.to_le_bytes());
        group_icon_bytes.extend_from_slice(&(entry.image_bytes.len() as u32).to_le_bytes());
        group_icon_bytes.extend_from_slice(&((index + 1) as u16).to_le_bytes());
    }
    group_icon_bytes
}

/// One resource header: the data's size, then what it is filed under.
fn write_resource_header(
    resource_file_bytes: &mut Vec<u8>,
    resource_data_size_bytes: u32,
    resource_type: u16,
    resource_name: u16,
) {
    resource_file_bytes.extend_from_slice(&resource_data_size_bytes.to_le_bytes());
    resource_file_bytes.extend_from_slice(&RESOURCE_HEADER_SIZE.to_le_bytes());
    // An ordinal type and an ordinal name: the 0xFFFF marker, then the number.
    resource_file_bytes.extend_from_slice(&0xFFFF_u16.to_le_bytes());
    resource_file_bytes.extend_from_slice(&resource_type.to_le_bytes());
    resource_file_bytes.extend_from_slice(&0xFFFF_u16.to_le_bytes());
    resource_file_bytes.extend_from_slice(&resource_name.to_le_bytes());
    resource_file_bytes.extend_from_slice(&0_u32.to_le_bytes());
    resource_file_bytes.extend_from_slice(&RESOURCE_MEMORY_FLAGS.to_le_bytes());
    resource_file_bytes.extend_from_slice(&RESOURCE_LANGUAGE_EN_US.to_le_bytes());
    resource_file_bytes.extend_from_slice(&0_u32.to_le_bytes());
    resource_file_bytes.extend_from_slice(&0_u32.to_le_bytes());
}

/// Pads to the four-byte boundary every resource and every header starts on.
fn pad_to_four_bytes(resource_file_bytes: &mut Vec<u8>) {
    while !resource_file_bytes.len().is_multiple_of(4) {
        resource_file_bytes.push(0);
    }
}
