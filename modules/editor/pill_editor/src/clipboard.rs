//! Writes the editor's payload to the OS clipboard and reads text back from it.
//!
//! # Responsibilities
//!
//! - [`write`]: put the text on the clipboard so another editor instance or a
//!   text editor can read it. Windows gets the editor's own format and plain
//!   text; everywhere else the session's clipboard tool gets the plain text.
//! - [`read`]: return the text the clipboard carries. Windows prefers the
//!   editor's own format and falls back to plain text; everywhere else the
//!   tool's plain text is all there is.
//!
//! # Design
//!
//! The shell never touches the OS clipboard. It puts a `ClipboardRequest` on
//! its `EditorClipboard` resource, and the runner does the work here, at the
//! frame boundary. This way no OS clipboard handle crosses the reload boundary.
//!
//! Each platform has its own backend below.
//!
//! On Windows the code below drives the Win32 clipboard directly. It lives here
//! because only this executable names the `windows` crate, and a shared dylib
//! must never carry that crate's large `raw-dylib` import set. Both the write
//! and the read path close the clipboard on every path, because a clipboard
//! left open blocks every other process. A read stops at the size the clipboard
//! reports for the block (`GlobalSize`), not at the terminator the producer is
//! supposed to write. Any process can set the registered format, so a block
//! with no NUL inside its own size is refused and logged instead of being read
//! past its end into this process's heap.
//!
//! Everywhere else the session's own clipboard tool does the work: `wl-copy`
//! and `wl-paste` on Wayland, `xclip` on X11. That keeps a second clipboard
//! implementation, and the display-server libraries it would need, out of this
//! crate. The editor's payload is a text document, so writing it as plain text
//! lets another editor paste and decode it; the Windows path produces the same
//! result by writing both formats.

// External crates
#[cfg(windows)]
use pill_core::telemetry::telemetry_target;
#[cfg(windows)]
use pill_core::warn;
#[cfg(windows)]
use windows::core::PCWSTR;
#[cfg(windows)]
use windows::Win32::Foundation::{GlobalFree, HGLOBAL, HWND};
#[cfg(windows)]
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
#[cfg(windows)]
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
#[cfg(windows)]
use windows::Win32::System::Threading::GetCurrentProcessId;

// Current crate
#[cfg(windows)]
use pill_editor_core::clipboard::CLIPBOARD_FORMAT_NAME;

// =============================================================================
// Constants
// =============================================================================

/// `CF_UNICODETEXT`: the plain-text clipboard format that any application can
/// read.
#[cfg(windows)]
const CF_UNICODETEXT: u32 = 13;

/// How many attempts a read makes to open a busy clipboard before it reports
/// failure.
#[cfg(windows)]
const READ_ATTEMPT_COUNT: usize = 10;

/// The pause between clipboard read attempts.
#[cfg(windows)]
const READ_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(25);

// =============================================================================
// Free Functions
// =============================================================================

/// Returns the clipboard format id the editor registers its copied text under.
///
/// Registering the name is idempotent, so every call returns the same id for
/// the life of the process and nothing needs caching. `None` means Windows
/// refused the name.
#[cfg(windows)]
fn payload_format_id() -> Option<u32> {
    let format_name_utf16: Vec<u16> = CLIPBOARD_FORMAT_NAME
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: `format_name_utf16` is a NUL-terminated UTF-16 buffer that
    // outlives the call, which is what `RegisterClipboardFormatW` requires. A
    // zero return means Windows refused the name, reported here as `None`.
    let format_id = unsafe { RegisterClipboardFormatW(PCWSTR(format_name_utf16.as_ptr())) };
    (format_id != 0).then_some(format_id)
}

/// Puts `text` on the clipboard, in the editor's own format and as plain text.
///
/// Once the clipboard is open it is emptied before the first allocation, so a
/// later failure leaves it empty rather than holding what it held before.
///
/// # Errors
///
/// Returns a message naming the step that failed: registering the editor's
/// format, opening the clipboard, emptying it, allocating the clipboard block,
/// locking it, or handing it to the clipboard.
#[cfg(windows)]
pub fn write(text: &str) -> Result<(), String> {
    // Step 1: find the editor's own clipboard format and open the clipboard
    // for this process.
    let format_id =
        payload_format_id().ok_or_else(|| "the payload format was refused".to_string())?;
    let owner_window = HWND::default();
    // SAFETY: `owner_window` is a null handle, which the API documents as
    // associating the clipboard with the calling process rather than a window.
    unsafe { OpenClipboard(Some(owner_window)) }
        .map_err(|error| format!("open clipboard: {error}"))?;
    // Step 2: write both copies while it is open, then close it whatever the
    // write did.
    let clipboard_write_result = write_with_clipboard_open(text, format_id);
    // SAFETY: the clipboard is open exactly once here, after the write path
    // above opened it; closing it is unconditional so a failure above cannot
    // leave it locked.
    let _ = unsafe { CloseClipboard() };
    clipboard_write_result
}

/// Writes both copies of `text` with the clipboard already open.
///
/// # Errors
///
/// Returns a message naming the failed step: emptying the clipboard, or one of
/// the two copies [`write_format_copy`] makes.
#[cfg(windows)]
fn write_with_clipboard_open(text: &str, format_id: u32) -> Result<(), String> {
    // Step 1: empty the clipboard, so a failure now leaves it empty rather than
    // holding what it held before.
    // SAFETY: the clipboard is open (the caller holds it), which is the
    // documented precondition for emptying it.
    unsafe { EmptyClipboard() }.map_err(|error| format!("empty clipboard: {error}"))?;
    // Step 2: the registered format goes first, so a reader that understands it
    // gets the editor's payload. A reader that does not falls back to the plain
    // text written next.
    write_format_copy(text, format_id)?;
    write_format_copy(text, CF_UNICODETEXT)?;
    Ok(())
}

/// Puts one UTF-16 copy of `text` on the clipboard under `format_id`.
///
/// The memory is allocated with `GMEM_MOVEABLE` and handed to the clipboard,
/// which takes ownership on success. A failed `SetClipboardData` leaves the
/// block with this function, which frees it with `GlobalFree`.
///
/// # Errors
///
/// Returns a message when the block cannot be allocated, when it cannot be
/// locked, or when the clipboard refuses it.
#[cfg(windows)]
fn write_format_copy(text: &str, format_id: u32) -> Result<(), String> {
    let mut utf16_units: Vec<u16> = text.encode_utf16().collect();
    utf16_units.push(0);
    let byte_count = utf16_units.len() * std::mem::size_of::<u16>();
    // SAFETY: `GMEM_MOVEABLE` with a byte count is the documented allocation
    // for clipboard data; a null return means the allocation failed.
    let block_handle = unsafe { GlobalAlloc(GMEM_MOVEABLE, byte_count) }
        .map_err(|error| format!("clipboard allocation: {error}"))?;
    // SAFETY: `block_handle` is the allocation just made, and the lock is taken
    // once so the buffer can be filled before the data is handed over.
    let block_pointer = unsafe { GlobalLock(HGLOBAL(block_handle.0)) };
    if block_pointer.is_null() {
        // SAFETY: `block_handle` is an allocation this call owns and no other
        // reference to it exists.
        let _ = unsafe { GlobalFree(Some(block_handle)) };
        return Err("clipboard allocation could not be locked".to_string());
    }
    // SAFETY: the destination is the locked allocation, `byte_count` long, and
    // the source is `utf16_units`, a live buffer of exactly that size.
    unsafe {
        std::ptr::copy_nonoverlapping(
            utf16_units.as_ptr(),
            block_pointer.cast::<u16>(),
            utf16_units.len(),
        )
    };
    // SAFETY: the lock was taken above on this handle and is released once.
    let _ = unsafe { GlobalUnlock(HGLOBAL(block_handle.0)) };
    // SAFETY: the clipboard is open (the caller holds it); on success it takes
    // ownership of `block_handle`, so this call must not free it afterwards.
    match unsafe {
        SetClipboardData(
            format_id,
            Some(windows::Win32::Foundation::HANDLE(block_handle.0)),
        )
    } {
        Ok(_) => Ok(()),
        Err(error) => {
            // SAFETY: `block_handle` is still this call's allocation because the
            // clipboard refused it.
            let _ = unsafe { GlobalFree(Some(block_handle)) };
            Err(format!("clipboard data: {error}"))
        }
    }
}

/// Returns the text the clipboard carries, preferring the editor's own format.
///
/// `Ok(None)` means the clipboard held nothing usable; the runner then shows an
/// empty-clipboard notice instead of pasting.
///
/// The clipboard is a lock shared by every process, so `OpenClipboard` can
/// fail simply because another application holds it at that moment. The
/// attempt is made up to `READ_ATTEMPT_COUNT` times, `READ_RETRY_DELAY` apart,
/// and a clipboard that never frees is an error rather than an empty paste.
///
/// # Errors
///
/// Returns the message from the last failed attempt when the clipboard cannot
/// be opened within the retries.
#[cfg(windows)]
pub fn read() -> Result<Option<String>, String> {
    // Step 1: try to open the clipboard, pausing a little between attempts.
    let owner_window = HWND::default();
    let mut last_error = String::new();
    for attempt in 0..READ_ATTEMPT_COUNT {
        // SAFETY: `owner_window` is a null handle, the documented form for
        // reading the clipboard from a process without a window that owns the
        // data.
        match unsafe { OpenClipboard(Some(owner_window)) } {
            Ok(()) => {
                // Step 2: read while it is open, then close it on every path.
                let clipboard_read_result = read_with_clipboard_open();
                // SAFETY: the clipboard is open exactly once here and is closed
                // unconditionally, so a read failure cannot leave it locked.
                let _ = unsafe { CloseClipboard() };
                return clipboard_read_result;
            }
            Err(error) => {
                last_error = format!("open clipboard: {error}");
                if attempt + 1 < READ_ATTEMPT_COUNT {
                    std::thread::sleep(READ_RETRY_DELAY);
                }
            }
        }
    }
    Err(last_error)
}

/// Reads the text with the clipboard already open.
///
/// The formats are tried in order: the editor's own format first, then plain
/// text. A format that is unavailable, a block that cannot be locked, a block
/// with no terminator and a block that holds an empty string all move on to the
/// next format. A block with no terminator is also logged as refused. The
/// result is the first text that could be read, or `None`.
///
/// # Errors
///
/// No branch returns an error. The `Result` is there only because [`read`]
/// passes this function's value straight through; every failure here ends in
/// `Ok`.
#[cfg(windows)]
fn read_with_clipboard_open() -> Result<Option<String>, String> {
    let mut format_ids = Vec::new();
    if let Some(format_id) = payload_format_id() {
        format_ids.push(format_id);
    }
    format_ids.push(CF_UNICODETEXT);
    for format_id in format_ids {
        // SAFETY: the clipboard is open (the caller holds it); the query only
        // reads the format list.
        if unsafe { IsClipboardFormatAvailable(format_id) }.is_err() {
            continue;
        }
        // SAFETY: the format was just reported available while the clipboard
        // is open, which is the documented precondition for fetching it.
        let block_handle = match unsafe { GetClipboardData(format_id) } {
            Ok(block_handle) => block_handle,
            Err(_) => continue,
        };
        if block_handle.is_invalid() {
            continue;
        }
        // SAFETY: `block_handle` is the clipboard's data block for an available
        // format; it stays valid until the clipboard changes, and it is not
        // freed here - the clipboard owns it.
        let block_pointer = unsafe { GlobalLock(HGLOBAL(block_handle.0)) }.cast::<u16>();
        if block_pointer.is_null() {
            continue;
        }
        // Read only as far as the block's own size allows. The terminator is
        // something the producer is supposed to write, not a property the block
        // guarantees. Any process can set the registered format, so a block with
        // no NUL inside its size must not be followed out of the allocation.
        // SAFETY: `block_handle` is the clipboard's data block; the query only
        // reads the allocation's size, and neither frees nor unlocks it.
        let byte_count = unsafe { GlobalSize(HGLOBAL(block_handle.0)) };
        let unit_capacity = byte_count / std::mem::size_of::<u16>();
        let mut unit_count = 0usize;
        // SAFETY: `block_pointer` addresses the locked block of `unit_capacity`
        // UTF-16 units, so every index below `unit_capacity` is inside the
        // allocation.
        while unit_count < unit_capacity && unsafe { *block_pointer.add(unit_count) } != 0 {
            unit_count += 1;
        }
        let unterminated = unit_count == unit_capacity;
        // SAFETY: `block_pointer` is the locked block and `unit_count` counts
        // the UTF-16 units before its terminator, so the slice stays inside the
        // block.
        let utf16_slice = unsafe { std::slice::from_raw_parts(block_pointer, unit_count) };
        let text = String::from_utf16_lossy(utf16_slice);
        // SAFETY: the lock was taken above on this handle and is released once.
        let _ = unsafe { GlobalUnlock(HGLOBAL(block_handle.0)) };
        if unterminated {
            warn!(
                target: telemetry_target::EDITOR,
                bytes = byte_count,
                "clipboard refused: the block carries no terminator"
            );
            continue;
        }
        if !text.is_empty() {
            return Ok(Some(text));
        }
    }
    Ok(None)
}

/// Returns the id of this process, which the clipboard log lines carry.
///
/// The write and paste lines name it as `writer=` and `reader=`, so a test that
/// runs more than one editor can tell which process did each step.
#[cfg(windows)]
pub fn process_id() -> u32 {
    // SAFETY: `GetCurrentProcessId` takes no arguments and cannot fail.
    unsafe { GetCurrentProcessId() }
}

// =============================================================================
// Unix Backend
// =============================================================================

/// Which direction a clipboard command runs in.
#[cfg(not(windows))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Direction {
    /// Copy the text from this process to the clipboard.
    Write,
    /// Copy the clipboard's text into this process.
    Read,
}

/// Which command-line clipboard this session offers.
///
/// A Wayland session uses `wl-copy` and `wl-paste` when both are installed. An
/// X11 session, or a Wayland session without the Wayland tools, uses `xclip`
/// when it is installed. `None` means no usable tool is installed: a write then
/// fails with [`no_clipboard_tool_message`], while a read returns `Ok(None)`
/// and the runner shows its empty-clipboard notice.
#[cfg(not(windows))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClipboardBackend {
    /// `wl-copy` and `wl-paste` from `wl-clipboard`.
    Wayland,
    /// `xclip`, which speaks to any X server, XWayland included.
    X11,
}

#[cfg(not(windows))]
impl ClipboardBackend {
    /// Returns the program and the arguments it needs for one direction.
    fn build_command(self, direction: Direction) -> (&'static str, &'static [&'static str]) {
        match (self, direction) {
            (Self::Wayland, Direction::Write) => ("wl-copy", &[]),
            // Without `--no-newline`, `wl-paste` adds a newline this process
            // never wrote, so the text read back would differ from the text
            // written.
            (Self::Wayland, Direction::Read) => ("wl-paste", &["--no-newline"]),
            (Self::X11, Direction::Write) => ("xclip", &["-selection", "clipboard", "-i"]),
            (Self::X11, Direction::Read) => ("xclip", &["-selection", "clipboard", "-o"]),
        }
    }
}

/// Chooses a backend from what the session declares and what is installed.
///
/// Kept apart from the environment lookup so the choice can be tested without
/// a display server. Wayland is chosen only when the session says it is one
/// *and* both of its commands are installed; otherwise it uses `xclip` when
/// that is installed, because `xclip` also works under XWayland.
#[cfg(not(windows))]
fn choose_backend(
    is_wayland_session: bool,
    have_wayland_tools: bool,
    have_xclip: bool,
) -> Option<ClipboardBackend> {
    if is_wayland_session && have_wayland_tools {
        Some(ClipboardBackend::Wayland)
    } else if have_xclip {
        Some(ClipboardBackend::X11)
    } else {
        None
    }
}

/// Returns the clipboard backend for this process, chosen on first use and then
/// kept.
#[cfg(not(windows))]
fn clipboard_backend() -> Option<ClipboardBackend> {
    static CLIPBOARD_BACKEND: std::sync::OnceLock<Option<ClipboardBackend>> =
        std::sync::OnceLock::new();
    *CLIPBOARD_BACKEND.get_or_init(|| {
        choose_backend(
            std::env::var_os("WAYLAND_DISPLAY").is_some(),
            is_executable_on_path("wl-copy") && is_executable_on_path("wl-paste"),
            is_executable_on_path("xclip"),
        )
    })
}

/// Returns whether `file_name` names an executable file in one of the `PATH`
/// directories.
#[cfg(not(windows))]
fn is_executable_on_path(file_name: &str) -> bool {
    use std::os::unix::fs::PermissionsExt as _;

    std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path).any(|directory| {
            std::fs::metadata(directory.join(file_name)).is_ok_and(|metadata| {
                metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
            })
        })
    })
}

/// Puts `text` on the session's clipboard as plain text.
///
/// The text is the editor's payload itself, so another editor can paste and
/// decode it, and a text editor shows the payload text. The Windows path
/// produces the same thing: it puts the same text in both the editor's own
/// format and the plain-text one.
///
/// # Errors
///
/// Returns a message naming the tool when no clipboard tool is installed, when
/// it cannot be started, or when it reports a failure.
#[cfg(not(windows))]
pub fn write(text: &str) -> Result<(), String> {
    use std::io::Write as _;
    use std::process::{Command, Stdio};

    // Step 1: pick the clipboard tool for this session.
    let clipboard_backend = clipboard_backend().ok_or_else(no_clipboard_tool_message)?;
    let (program, arguments) = clipboard_backend.build_command(Direction::Write);
    // Step 2: start it with both streams sent to null. `wl-copy` forks a
    // process that keeps serving the selection after this call returns, and
    // that process would hold an inherited stream open.
    let mut child = Command::new(program)
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("{program}: {error}"))?;
    // Step 3: send the text, then wait for the tool to accept it. The tool
    // finishes reading when the pipe closes, so the handle is dropped as soon
    // as the text is in it.
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(text.as_bytes())
            .map_err(|error| format!("{program}: {error}"))?;
    }
    let exit_status = child
        .wait()
        .map_err(|error| format!("{program}: {error}"))?;
    if exit_status.success() {
        Ok(())
    } else {
        Err(format!("{program} exited with {exit_status}"))
    }
}

/// Returns the text the session's clipboard carries.
///
/// `Ok(None)` means there is nothing to paste: no clipboard tool is installed,
/// the selection is empty, or its owner offers no text. Both tools report the
/// last two as a failed exit, so a failed exit is read as "nothing" rather than
/// as an error. The runner shows its empty-clipboard notice for it.
///
/// # Errors
///
/// Returns a message naming the tool only when it cannot be started at all.
#[cfg(not(windows))]
pub fn read() -> Result<Option<String>, String> {
    use std::process::{Command, Stdio};

    let Some(clipboard_backend) = clipboard_backend() else {
        return Ok(None);
    };
    let (program, arguments) = clipboard_backend.build_command(Direction::Read);
    let command_output = Command::new(program)
        .args(arguments)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|error| format!("{program}: {error}"))?;
    if !command_output.status.success() {
        return Ok(None);
    }
    let text = String::from_utf8_lossy(&command_output.stdout).into_owned();
    Ok((!text.is_empty()).then_some(text))
}

/// Returns the id of this process, which the clipboard log lines carry.
///
/// The write and paste lines name it as `writer=` and `reader=`, so a test that
/// runs more than one editor can tell which process did each step.
#[cfg(not(windows))]
pub fn process_id() -> u32 {
    std::process::id()
}

/// The refusal the write path reports when neither clipboard tool is installed.
/// The read path returns `Ok(None)` instead, and the runner turns that into its
/// empty-clipboard notice.
#[cfg(not(windows))]
fn no_clipboard_tool_message() -> String {
    "no clipboard tool installed: wl-clipboard (`wl-copy`/`wl-paste`) for Wayland, `xclip` for X11"
        .to_string()
}

// =============================================================================
// Unix Tests
// =============================================================================

#[cfg(all(test, not(windows)))]
mod unix_tests {
    use super::{choose_backend, ClipboardBackend};

    /// The choice follows the session first and the installed tools second.
    ///
    /// A Wayland session without `wl-clipboard` still gets a clipboard through
    /// `xclip` under XWayland. A session with no tool at all reports `None`:
    /// the write then reports the refusal, and the read returns `Ok(None)`.
    #[test]
    fn the_backend_follows_the_session_and_the_installed_tools() {
        assert_eq!(
            choose_backend(true, true, false),
            Some(ClipboardBackend::Wayland),
            "a Wayland session with wl-clipboard uses it"
        );
        assert_eq!(
            choose_backend(true, false, true),
            Some(ClipboardBackend::X11),
            "XWayland's xclip is the fallback in a Wayland session"
        );
        assert_eq!(
            choose_backend(false, true, true),
            Some(ClipboardBackend::X11),
            "an X11 session never uses the Wayland tools"
        );
        assert_eq!(
            choose_backend(true, false, false),
            None,
            "no installed tool leaves no backend"
        );
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// The clipboard is one resource for the whole process, so the tests below
    /// take turns. A `CloseClipboard` on one thread ends an `OpenClipboard` that
    /// another thread made. This covers `cargo test`, which runs them on threads;
    /// nextest runs each in its own process, and the `windows-clipboard` group
    /// in `modules/.config/nextest.toml` keeps those apart.
    static CLIPBOARD_TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Waits until no other test is using the clipboard, and keeps it until the
    /// returned guard drops.
    fn clipboard_turn() -> std::sync::MutexGuard<'static, ()> {
        CLIPBOARD_TURN
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Puts `unit_count` UTF-16 `A`s on the clipboard under the editor's
    /// format, with no terminator - the block shape a foreign application can
    /// hand over.
    fn set_unterminated_block(unit_count: usize) {
        let format_id = payload_format_id().expect("the payload format registers");
        // SAFETY: `HWND::default()` is the null owner, the documented form for
        // a process without a clipboard-owning window.
        unsafe { OpenClipboard(Some(HWND::default())) }.expect("the clipboard opens");
        // SAFETY: the clipboard is open and this call owns it.
        unsafe { EmptyClipboard() }.expect("the clipboard empties");
        let byte_count = unit_count * std::mem::size_of::<u16>();
        // SAFETY: `GMEM_MOVEABLE` with a byte count is the documented
        // allocation for clipboard data; a null return fails the test.
        let block_handle =
            unsafe { GlobalAlloc(GMEM_MOVEABLE, byte_count) }.expect("the block allocates");
        // SAFETY: `block_handle` is the allocation just made, locked once so it
        // can be filled.
        let block_pointer = unsafe { GlobalLock(HGLOBAL(block_handle.0)) }.cast::<u16>();
        assert!(!block_pointer.is_null(), "the block locks");
        for unit in 0..unit_count {
            // SAFETY: `unit` is inside the block just allocated and locked.
            unsafe { *block_pointer.add(unit) = u16::from(b'A') };
        }
        // SAFETY: the lock was taken above on this handle and is released once.
        let _ = unsafe { GlobalUnlock(HGLOBAL(block_handle.0)) };
        // SAFETY: the clipboard is open and takes ownership of the block.
        unsafe {
            SetClipboardData(
                format_id,
                Some(windows::Win32::Foundation::HANDLE(block_handle.0)),
            )
        }
        .expect("the block is accepted");
        // SAFETY: the clipboard is open exactly once here.
        let _ = unsafe { CloseClipboard() };
    }

    #[test]
    fn an_unterminated_block_is_refused_rather_than_walked_past() {
        let _turn = clipboard_turn();
        const UNIT_COUNT: usize = 4096;
        set_unterminated_block(UNIT_COUNT);
        match read() {
            Ok(None) => {}
            Ok(Some(text)) => panic!(
                "a block of {UNIT_COUNT} units with no terminator was read as {} units",
                text.chars().count()
            ),
            Err(message) => panic!("the read reported '{message}' instead of refusing the block"),
        }
    }

    #[test]
    fn a_terminated_block_is_read_back_whole() {
        let _turn = clipboard_turn();
        write("a payload the editor wrote itself").expect("the clipboard write succeeds");
        match read() {
            Ok(Some(text)) => assert_eq!(text, "a payload the editor wrote itself"),
            Ok(None) => panic!("the block just written was not found"),
            Err(message) => panic!("the read reported '{message}'"),
        }
    }
}
