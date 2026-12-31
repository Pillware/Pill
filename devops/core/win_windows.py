"""The editor suite's side of the top-level windows of a process.

REQUIREMENTS
    Windows, no third-party packages.

DESCRIPTION
    A suite drives the running editor through its scripted channel, but the
    channel is only read once the editor's event loop runs. What a person does
    to the window before that has to arrive as a window message, which these
    helpers post through `ctypes`.

USAGE
    close_process_windows(process_id)   ask every visible window of a process
                                        to close, and return how many there were

EXAMPLE USAGE
    from core.win_windows import close_process_windows
    assert close_process_windows(session.process.pid) > 0

--- SCRIPT ---
"""

import sys

# `ctypes.WinDLL` is missing outside Windows; refuse first so the failure
# names the platform.
if sys.platform != "win32":
    raise RuntimeError("the window helpers need Windows")

import ctypes
from ctypes import wintypes

# The command the title bar's close button, Alt+F4 and the taskbar send.
WM_SYSCOMMAND = 0x0112
SC_CLOSE = 0xF060

_user32 = ctypes.WinDLL("user32", use_last_error=True)

_WINDOW_CALLBACK = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
_user32.EnumWindows.argtypes = [_WINDOW_CALLBACK, wintypes.LPARAM]
_user32.EnumWindows.restype = wintypes.BOOL
_user32.GetWindowThreadProcessId.argtypes = [
    wintypes.HWND,
    ctypes.POINTER(wintypes.DWORD),
]
_user32.GetWindowThreadProcessId.restype = wintypes.DWORD
_user32.IsWindowVisible.argtypes = [wintypes.HWND]
_user32.IsWindowVisible.restype = wintypes.BOOL
_user32.PostMessageW.argtypes = [
    wintypes.HWND,
    wintypes.UINT,
    wintypes.WPARAM,
    wintypes.LPARAM,
]
_user32.PostMessageW.restype = wintypes.BOOL


# Asks a process's visible windows to close, the way the close button does.
def close_process_windows(process_id: int) -> int:
    """Post the close command to every visible top-level window of a process.

    Returns the number of windows asked. The process decides what it does with
    the request, so the caller waits for the exit itself.
    """
    process_windows = []

    # Collects the windows of the process; True keeps the enumeration going.
    @_WINDOW_CALLBACK
    def collect_window(window_handle, _parameter):
        owner_process_id = wintypes.DWORD()
        _user32.GetWindowThreadProcessId(window_handle, ctypes.byref(owner_process_id))
        if owner_process_id.value == process_id and _user32.IsWindowVisible(
            window_handle
        ):
            process_windows.append(window_handle)
        return True

    _user32.EnumWindows(collect_window, 0)
    for window_handle in process_windows:
        _user32.PostMessageW(window_handle, WM_SYSCOMMAND, SC_CLOSE, 0)
    return len(process_windows)
