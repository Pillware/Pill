"""The editor suite's side of the top-level windows of a process.

REQUIREMENTS
    Windows, no third-party packages.

DESCRIPTION
    A suite drives the running editor through its scripted channel, but the
    channel is only read once the editor's event loop runs, and it does not
    move the window. What a person does to the window itself goes through these
    helpers, which call Win32 through `ctypes`. Rectangles are
    `(left, top, width, height)` in physical pixels.

USAGE
    close_process_windows(process_id)   ask every visible window of a process
                                        to close, and return how many there were
    read_window_rectangle(process_id)   where the process's main window is
    move_window(process_id, rectangle)  move and resize that window
    maximize_window(process_id)         maximize that window
    restore_window(process_id)          undo the maximize
    is_window_maximized(process_id)     whether it is maximized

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

# `SetWindowPos` flags: keep the stacking order and do not take the focus.
SWP_NOZORDER = 0x0004
SWP_NOACTIVATE = 0x0010

# `ShowWindow` commands.
SW_MAXIMIZE = 3
SW_RESTORE = 9

# The awareness value that makes Win32 answer in physical pixels.
DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2 = ctypes.c_void_p(-4)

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
_user32.GetWindowRect.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.RECT)]
_user32.GetWindowRect.restype = wintypes.BOOL
_user32.SetWindowPos.argtypes = [
    wintypes.HWND,
    wintypes.HWND,
    ctypes.c_int,
    ctypes.c_int,
    ctypes.c_int,
    ctypes.c_int,
    wintypes.UINT,
]
_user32.SetWindowPos.restype = wintypes.BOOL
_user32.ShowWindow.argtypes = [wintypes.HWND, ctypes.c_int]
_user32.ShowWindow.restype = wintypes.BOOL
_user32.IsZoomed.argtypes = [wintypes.HWND]
_user32.IsZoomed.restype = wintypes.BOOL
_user32.SetThreadDpiAwarenessContext.argtypes = [ctypes.c_void_p]
_user32.SetThreadDpiAwarenessContext.restype = ctypes.c_void_p


# Finds what a person sees of a process on the desktop.
def find_process_windows(process_id: int) -> list:
    """Return the handles of a process's visible top-level windows."""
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
    return process_windows


# Asks a process's visible windows to close, the way the close button does.
def close_process_windows(process_id: int) -> int:
    """Post the close command to every visible top-level window of a process.

    Returns the number of windows asked. The process decides what it does with
    the request, so the caller waits for the exit itself.
    """
    process_windows = find_process_windows(process_id)
    for window_handle in process_windows:
        _user32.PostMessageW(window_handle, WM_SYSCOMMAND, SC_CLOSE, 0)
    return len(process_windows)


# Reads one window's rectangle, in physical pixels at any display scale.
def _read_rectangle(window_handle) -> tuple:
    _user32.SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
    rectangle = wintypes.RECT()
    if not _user32.GetWindowRect(window_handle, ctypes.byref(rectangle)):
        raise ctypes.WinError(ctypes.get_last_error())
    return (
        rectangle.left,
        rectangle.top,
        rectangle.right - rectangle.left,
        rectangle.bottom - rectangle.top,
    )


# Picks the main window: the process's largest visible one.
def _find_main_window(process_id: int):
    process_windows = find_process_windows(process_id)
    assert process_windows, "process {} shows no window".format(process_id)

    # Measures a window for the comparison below.
    def measure_area(window_handle) -> int:
        _, _, width, height = _read_rectangle(window_handle)
        return width * height

    return max(process_windows, key=measure_area)


# Reads where the main window of a process is.
def read_window_rectangle(process_id: int) -> tuple:
    """Return the main window's outer `(left, top, width, height)`."""
    return _read_rectangle(_find_main_window(process_id))


# Moves and resizes the main window of a process.
def move_window(process_id: int, rectangle: tuple) -> None:
    """Give the main window the outer `(left, top, width, height)`."""
    window_handle = _find_main_window(process_id)
    _user32.SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
    if not _user32.SetWindowPos(
        window_handle, None, *rectangle, SWP_NOZORDER | SWP_NOACTIVATE
    ):
        raise ctypes.WinError(ctypes.get_last_error())


# Maximizes the main window of a process.
def maximize_window(process_id: int) -> None:
    """Maximize the main window."""
    _user32.ShowWindow(_find_main_window(process_id), SW_MAXIMIZE)


# Returns the main window of a process to its normal rectangle.
def restore_window(process_id: int) -> None:
    """Undo the main window's maximize."""
    _user32.ShowWindow(_find_main_window(process_id), SW_RESTORE)


# Tells whether the main window of a process is maximized.
def is_window_maximized(process_id: int) -> bool:
    """Return whether the main window is maximized."""
    return bool(_user32.IsZoomed(_find_main_window(process_id)))
