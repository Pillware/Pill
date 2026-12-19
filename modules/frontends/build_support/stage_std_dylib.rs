//! Stage the toolchain's standard-library dylib beside an executable.
//!
//! # Responsibilities
//!
//! - Copy the toolchain's `std` dylib from the active toolchain into the
//!   directory the calling package's executable is written to.
//! - Report every failure as a `cargo:warning`, never as a failed build.
//!
//! # Design
//!
//! This is shared source for build scripts, not a crate of its own. Each
//! executable's `build.rs` includes it with
//! `#[path = "..."] mod stage_std_dylib;`, so the code exists once without a
//! package. It therefore has to stay self-contained: the standard library
//! only, nothing from the crate that includes it. Cargo reruns each build
//! script that includes this file when the file changes, because rustc lists
//! the file as one of the build script's inputs.
//!
//! Development builds of the workspace link with `-C prefer-dynamic`, so the
//! executables they produce import the toolchain's std dylib at startup:
//! `std-<hash>.dll` on Windows, `libstd-<hash>.so` on Linux. That file lives in
//! the toolchain's `lib/rustlib/<host>/lib` directory, which no loader searches
//! by itself. Windows has no path to it, and a Unix run path only reaches the
//! directories it names, which `modules/.cargo/config.toml` sets to `$ORIGIN`.
//! A copy staged beside the executable is what makes the dylib findable on both
//! platforms. It also keeps `target/<profile>` self-contained, instead of
//! recording a toolchain path in the binary. Each executable stages its own
//! copy, so none depends on another one having been built first.

// Standard library
use std::path::{Path, PathBuf};
use std::process::Command;

// =============================================================================
// Constants
// =============================================================================

/// What the toolchain's std dylib is called, by platform.
///
/// Windows spells it `std-<hash>.dll`. A Unix toolchain prefixes the same file
/// with `lib` and uses the platform's shared-library suffix.
const STD_DYLIB_PREFIX: &str = if cfg!(windows) { "std-" } else { "libstd-" };

/// The suffix a shared library carries on this platform.
const STD_DYLIB_SUFFIX: &str = std::env::consts::DLL_SUFFIX;

// =============================================================================
// Free Functions
// =============================================================================

/// Stages the toolchain's std dylib next to the binary being built.
///
/// Call this from a `build.rs` `main`. It works out the executable's directory
/// from `OUT_DIR`, so it only works inside a build script. A failure is
/// reported as a `cargo:warning`, never as a failed build, and running it twice
/// is safe.
pub fn stage() {
    // A cross build's executable imports the target toolchain's dylib, not the
    // host's, so staging the host copy beside it would only leave a
    // host-platform DLL in the target directory.
    if host_and_target_differ() {
        return;
    }
    if let Err(error) = copy_std_dylib_beside_executable() {
        println!("cargo:warning=std dylib not staged: {error}");
    }
}

/// Checks whether the build's host and target triples differ.
///
/// A cross build always does, and a native build does not. Returns `false` when
/// either `HOST` or `TARGET` is unset, so a build without them is treated as
/// native.
fn host_and_target_differ() -> bool {
    match (std::env::var("HOST"), std::env::var("TARGET")) {
        (Ok(host), Ok(target)) => host != target,
        _ => false,
    }
}

/// Copies the toolchain's std dylib into the executable's directory, or returns
/// the reason it could not.
///
/// A missing or moved toolchain produces the reason instead of a failed build.
/// The binary then needs the std dylib to be somewhere the loader searches; the
/// next build can still copy it into place.
///
/// # Errors
///
/// Returns a message when `HOST` is unset, when the executable's directory
/// cannot be found, when the toolchain directory cannot be read, or when no
/// matching dylib could be copied into place.
fn copy_std_dylib_beside_executable() -> Result<(), String> {
    // Step 1: Ask the compiler cargo used for its sysroot. This follows
    // toolchain switches instead of using a hardcoded path.
    let sysroot_path = read_rust_sysroot()?;

    // Step 2: Build the path to the directory that holds the host's std dylib.
    // Cargo always sets `HOST`; without it the path would point at the wrong
    // toolchain layout, so a missing one is reported instead.
    let host_triple = std::env::var("HOST").map_err(|_| "HOST is not set".to_owned())?;
    let std_library_directory = PathBuf::from(&sysroot_path)
        .join("lib")
        .join("rustlib")
        .join(host_triple)
        .join("lib");

    // Step 3: Find the directory that will hold the executable.
    let executable_directory = executable_directory_from_out_dir()?;

    // Step 4: Copy each matching dylib beside the executable.
    stage_every_matching_dylib(&std_library_directory, &executable_directory)
}

/// Returns the directory the calling package's executable is written to.
///
/// `OUT_DIR` is `<target>/<profile>/build/<package>-<hash>/out`, or
/// `.../build/<package>/<hash>/out` under cargo's newer build-directory
/// layout. Either way the executable is written to the directory that holds the
/// nearest `build` folder above `out`.
///
/// # Errors
///
/// Returns a message when `OUT_DIR` is unset or has no `build` folder above it.
fn executable_directory_from_out_dir() -> Result<PathBuf, String> {
    std::env::var_os("OUT_DIR")
        .map(PathBuf::from)
        .and_then(|out_directory| {
            out_directory
                .ancestors()
                .skip(1)
                .find(|ancestor| ancestor.file_name().is_some_and(|name| name == "build"))
                .and_then(Path::parent)
                .map(PathBuf::from)
        })
        .ok_or_else(|| "cannot locate the output directory".to_owned())
}

/// Copies every std dylib in `std_library_directory` into
/// `executable_directory`.
///
/// A failed copy is remembered rather than reported on the spot. When no copy
/// succeeds at all, the reason names that last error. A running binary usually
/// holds the destination file open, and the next build tries again.
///
/// # Errors
///
/// Returns a message when the directory cannot be read, when it holds no
/// matching dylib, or when every copy failed.
fn stage_every_matching_dylib(
    std_library_directory: &Path,
    executable_directory: &Path,
) -> Result<(), String> {
    let directory_entries = std::fs::read_dir(std_library_directory)
        .map_err(|error| format!("cannot read {} ({error})", std_library_directory.display()))?;

    // Step 1: Count the matching dylibs and copy each one that is out of date.
    // The two counts stay separate so the reason can name the right problem.
    // No matching dylib means the toolchain layout is not what this expects. A
    // failed copy is almost always a file held open by a running binary, and
    // the next build fixes it. Reporting that as a missing file would send the
    // reader looking for something that was there all along.
    let mut matching_dylib_count = 0usize;
    let mut staged_dylib_count = 0usize;
    let mut last_copy_error = String::new();
    for entry in directory_entries.flatten() {
        let file_name = entry.file_name();
        let Some(file_name) = file_name.to_str() else {
            continue;
        };
        if file_name.starts_with(STD_DYLIB_PREFIX) && file_name.ends_with(STD_DYLIB_SUFFIX) {
            matching_dylib_count += 1;
            let destination_path = executable_directory.join(file_name);
            // An up-to-date copy is left alone. The running host has this file
            // mapped, so on Windows copying over it fails with a sharing
            // violation even though there is nothing to update. On Unix the
            // copy would succeed, but it is megabytes of needless work on every
            // build.
            if staged_copy_is_current(&entry.path(), &destination_path) {
                staged_dylib_count += 1;
                continue;
            }

            let staged = std::fs::copy(entry.path(), &destination_path).and_then(|_| {
                let source_time = std::fs::metadata(entry.path())?.modified()?;
                std::fs::File::options()
                    .write(true)
                    .open(&destination_path)?
                    .set_modified(source_time)
            });
            match staged {
                Ok(_) => staged_dylib_count += 1,
                Err(error) => last_copy_error = error.to_string(),
            }
        }
    }

    // Step 2: Report the problem the counts describe, if there is one.
    if matching_dylib_count == 0 {
        return Err(format!(
            "no {STD_DYLIB_PREFIX}*{STD_DYLIB_SUFFIX} found in {}",
            std_library_directory.display()
        ));
    }
    if staged_dylib_count == 0 {
        return Err(format!(
            "found {matching_dylib_count} in {}, but no copy into {} succeeded ({last_copy_error}); a running binary usually holds the lock",
            std_library_directory.display(),
            executable_directory.display()
        ));
    }
    Ok(())
}

/// Checks whether `destination_path` already holds the same file as
/// `source_path`.
///
/// `std::fs::copy` keeps the source's modification time on Windows, so a staged
/// copy of the same toolchain file has the same size and is no older. On Unix
/// the copy carries the time it was written, which is also no older. A
/// toolchain update changes the source's time, which makes the copy stale. The
/// name carries the toolchain's hash, so a different toolchain stages a
/// different file rather than replacing this one.
///
/// Returns `false` when either file's metadata cannot be read.
fn staged_copy_is_current(source_path: &Path, destination_path: &Path) -> bool {
    let (Ok(source_metadata), Ok(destination_metadata)) = (
        std::fs::metadata(source_path),
        std::fs::metadata(destination_path),
    ) else {
        return false;
    };
    match (source_metadata.modified(), destination_metadata.modified()) {
        (Ok(source_time), Ok(destination_time)) => {
            source_metadata.len() == destination_metadata.len() && destination_time >= source_time
        }
        _ => false,
    }
}

/// Runs `rustc --print sysroot` and returns the toolchain's root directory.
///
/// Uses the compiler named by `RUSTC` when the build script sets it, and
/// otherwise the first `rustc` on `PATH`.
///
/// # Errors
///
/// Returns the reason when the compiler cannot be started, exits with a
/// non-zero status, or writes output that is not UTF-8.
fn read_rust_sysroot() -> Result<String, String> {
    let rustc_path = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    let sysroot_command_output = Command::new(&rustc_path)
        .arg("--print")
        .arg("sysroot")
        .output()
        .map_err(|error| error.to_string())?;
    if !sysroot_command_output.status.success() {
        return Err(format!(
            "`{rustc_path} --print sysroot` exited with {:?}",
            sysroot_command_output.status
        ));
    }
    String::from_utf8(sysroot_command_output.stdout)
        .map(|sysroot_stdout| sysroot_stdout.trim().to_string())
        .map_err(|error| error.to_string())
}
