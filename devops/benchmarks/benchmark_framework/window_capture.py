"""
Capturing a window and measuring the noise in it.

REQUIREMENTS: Python 3.11+ (standard library only); Windows for the capture
itself (the metrics and the PNG codec are portable).

DESCRIPTION
    A benchmark that wants to look at what the renderer drew reads the window
    the dev host or a shipping binary presented into. On Windows that is
    `PrintWindow` with `PW_RENDERFULLCONTENT`, which asks the window to draw
    itself into a device context, so the capture works though the window is in
    the background and a GPU swapchain behind it.

    The module keeps the three things a traced-lighting benchmark needs apart,
    so each can be exercised without a window:

      * capture   `find_window` and `capture_window` read a window's client
                  area into a `Frame` of RGB bytes, rows top-down;
      * PNG       `write_png` and `read_png` are a small standards-only codec,
                  so the benchmark stores its capture beside the measurement
                  without adding a third-party imaging dependency;
      * metrics   `noise` is the standard deviation of the high-pass residual
                  `luma - 5x5 box mean of luma` over a region, so gradients
                  and edges are not counted as noise; `region_trimmed_std`
                  excludes residual outliers (fixed geometry edges and
                  sparkles) beyond a median-absolute-deviation band, giving
                  the trimmed noise metric; `transition_width_10_90` samples
                  a transect and measures the dark-to-bright 10-90 % width;
                  `flicker` is the per-pixel standard deviation across
                  several captures, averaged over the region; `mean_luma` is
                  the region's mean brightness.

    Every measurement takes a region as `(left, top, right, bottom)` fractions
    of the frame, so the same region survives a change of window size.

    A capture that is all black - a minimised window, or one the desktop never
    drew - is refused rather than measured, and `frames_differ` tells a frozen
    picture from a live one.

USAGE
    from benchmark_framework import window_capture
    frame = window_capture.capture_window("Traced Lighting")
    noise = window_capture.noise(frame, (0.1, 0.5, 0.3, 0.8))
    window_capture.write_png(path, frame)

EXAMPLE USAGE
    python -c "from benchmark_framework import window_capture as w; print(w.noise_metrics)"
--- SCRIPT ---
"""

# Standard library
import ctypes
import math
import os
import statistics
import struct
import zlib
from typing import List, Optional, Sequence, Tuple

# A region of a frame: (left, top, right, bottom) as fractions of its size.
Region = Tuple[float, float, float, float]

# The window capture goes through the Win32 API; the rest of the module works
# anywhere, so the Win32 types are imported only where they exist.
if os.name == "nt":
    from ctypes import wintypes


class WindowCaptureError(RuntimeError):
    """A window could not be found or captured, and the message says why."""


class Frame:
    """One captured picture: RGB bytes, rows top-down, three bytes per pixel."""

    def __init__(self, width: int, height: int, rgb: bytes) -> None:
        if width <= 0 or height <= 0:
            raise WindowCaptureError(f"a frame needs a positive size, got {width}x{height}")
        if len(rgb) != width * height * 3:
            raise WindowCaptureError(
                f"a {width}x{height} frame needs {width * height * 3} bytes, got {len(rgb)}"
            )
        self.width = width
        self.height = height
        self.rgb = rgb

    def __repr__(self) -> str:
        return f"Frame({self.width}x{self.height})"


# =============================================================================
# PNG: a standards-only codec for the capture the benchmark keeps
# =============================================================================

PNG_SIGNATURE = b"\x89PNG\r\n\x1a\n"


def _png_chunk(tag: bytes, data: bytes) -> bytes:
    """One PNG chunk: length, tag, data, CRC over tag and data."""
    return (
        struct.pack(">I", len(data))
        + tag
        + data
        + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)
    )


def write_png(path, frame: Frame) -> None:
    """Writes `frame` as an 8-bit RGB PNG, rows top-down, filter 0 on every row."""
    header = struct.pack(">IIBBBBB", frame.width, frame.height, 8, 2, 0, 0, 0)
    rows = bytearray()
    stride = frame.width * 3
    for y in range(frame.height):
        rows.append(0)
        rows.extend(frame.rgb[y * stride : (y + 1) * stride])
    document = (
        PNG_SIGNATURE
        + _png_chunk(b"IHDR", header)
        + _png_chunk(b"IDAT", zlib.compress(bytes(rows), 6))
        + _png_chunk(b"IEND", b"")
    )
    with open(path, "wb") as output:
        output.write(document)


def _paeth(left: int, up: int, up_left: int) -> int:
    """The PNG Paeth predictor."""
    estimate = left + up - up_left
    left_distance = abs(estimate - left)
    up_distance = abs(estimate - up)
    up_left_distance = abs(estimate - up_left)
    if left_distance <= up_distance and left_distance <= up_left_distance:
        return left
    if up_distance <= up_left_distance:
        return up
    return up_left


def read_png(path) -> Frame:
    """Reads an 8-bit PNG (greyscale, RGB or RGBA) back into a `Frame`."""
    with open(path, "rb") as source:
        document = source.read()
    if not document.startswith(PNG_SIGNATURE):
        raise WindowCaptureError(f"{path} is not a PNG file")
    offset = len(PNG_SIGNATURE)
    width = height = None
    colour_type = bit_depth = None
    compressed = bytearray()
    while offset < len(document):
        (length,) = struct.unpack(">I", document[offset : offset + 4])
        tag = document[offset + 4 : offset + 8]
        data = document[offset + 8 : offset + 8 + length]
        offset += 12 + length
        if tag == b"IHDR":
            width, height, bit_depth, colour_type, _compression, _filter, _interlace = (
                struct.unpack(">IIBBBBB", data)
            )
        elif tag == b"IDAT":
            compressed.extend(data)
        elif tag == b"IEND":
            break
    if width is None or height is None or bit_depth != 8 or colour_type not in (0, 2, 6):
        raise WindowCaptureError(
            f"{path} is not an 8-bit greyscale, RGB or RGBA PNG (depth {bit_depth}, type {colour_type})"
        )
    channels = {0: 1, 2: 3, 6: 4}[colour_type]
    stride = width * channels
    raw = zlib.decompress(bytes(compressed))
    previous = bytearray(stride)
    rgb = bytearray()
    cursor = 0
    for _row in range(height):
        filter_type = raw[cursor]
        cursor += 1
        line = bytearray(raw[cursor : cursor + stride])
        cursor += stride
        for index in range(stride):
            left = line[index - channels] if index >= channels else 0
            up = previous[index]
            up_left = previous[index - channels] if index >= channels else 0
            if filter_type == 0:
                value = line[index]
            elif filter_type == 1:
                value = (line[index] + left) & 0xFF
            elif filter_type == 2:
                value = (line[index] + up) & 0xFF
            elif filter_type == 3:
                value = (line[index] + ((left + up) >> 1)) & 0xFF
            elif filter_type == 4:
                value = (line[index] + _paeth(left, up, up_left)) & 0xFF
            else:
                raise WindowCaptureError(f"{path} uses unknown PNG filter {filter_type}")
            line[index] = value
        previous = line
        if colour_type == 2:
            rgb.extend(line)
        elif colour_type == 6:
            for index in range(0, stride, 4):
                rgb.extend(line[index : index + 3])
        else:
            for value in line:
                rgb.extend((value, value, value))
    return Frame(width, height, bytes(rgb))


# =============================================================================
# Window capture (Windows)
# =============================================================================

# `PW_RENDERFULLCONTENT`: ask the window to draw itself, which is what reads a
# GPU-presented swapchain back on Windows.
PRINT_WINDOW_RENDER_FULL_CONTENT = 2


def _win32():
    """The user32 and gdi32 entry points the capture uses, set up once."""
    if os.name != "nt":
        raise WindowCaptureError("capturing a window needs Windows")
    user32 = ctypes.WinDLL("user32", use_last_error=True)
    gdi32 = ctypes.WinDLL("gdi32", use_last_error=True)
    user32.EnumWindows.argtypes = [ctypes.c_void_p, wintypes.LPARAM]
    user32.EnumWindows.restype = wintypes.BOOL
    user32.IsWindowVisible.argtypes = [wintypes.HWND]
    user32.IsWindowVisible.restype = wintypes.BOOL
    user32.IsIconic.argtypes = [wintypes.HWND]
    user32.IsIconic.restype = wintypes.BOOL
    user32.GetWindowTextLengthW.argtypes = [wintypes.HWND]
    user32.GetWindowTextLengthW.restype = ctypes.c_int
    user32.GetWindowTextW.argtypes = [wintypes.HWND, wintypes.LPWSTR, ctypes.c_int]
    user32.GetWindowTextW.restype = ctypes.c_int
    user32.GetClientRect.argtypes = [wintypes.HWND, ctypes.c_void_p]
    user32.GetClientRect.restype = wintypes.BOOL
    user32.GetWindowRect.argtypes = [wintypes.HWND, ctypes.c_void_p]
    user32.GetWindowRect.restype = wintypes.BOOL
    user32.ClientToScreen.argtypes = [wintypes.HWND, ctypes.c_void_p]
    user32.ClientToScreen.restype = wintypes.BOOL
    user32.PrintWindow.argtypes = [wintypes.HWND, wintypes.HDC, wintypes.UINT]
    user32.PrintWindow.restype = wintypes.BOOL
    gdi32.CreateCompatibleDC.argtypes = [wintypes.HDC]
    gdi32.CreateCompatibleDC.restype = wintypes.HDC
    gdi32.DeleteDC.argtypes = [wintypes.HDC]
    gdi32.DeleteDC.restype = wintypes.BOOL
    gdi32.CreateDIBSection.argtypes = [
        wintypes.HDC,
        ctypes.c_void_p,
        wintypes.UINT,
        ctypes.c_void_p,
        wintypes.HANDLE,
        wintypes.DWORD,
    ]
    gdi32.CreateDIBSection.restype = wintypes.HBITMAP
    gdi32.SelectObject.argtypes = [wintypes.HDC, wintypes.HGDIOBJ]
    gdi32.SelectObject.restype = wintypes.HGDIOBJ
    gdi32.DeleteObject.argtypes = [wintypes.HGDIOBJ]
    gdi32.DeleteObject.restype = wintypes.BOOL
    return user32, gdi32


class _RECT(ctypes.Structure):
    """A Win32 rectangle."""

    _fields_ = [
        ("left", ctypes.c_int32),
        ("top", ctypes.c_int32),
        ("right", ctypes.c_int32),
        ("bottom", ctypes.c_int32),
    ]


class _POINT(ctypes.Structure):
    """A Win32 point."""

    _fields_ = [
        ("x", ctypes.c_int32),
        ("y", ctypes.c_int32),
    ]


class _BITMAPINFOHEADER(ctypes.Structure):
    """The BITMAPINFOHEADER a 32-bit top-down device-independent bitmap uses."""

    _fields_ = [
        ("size", ctypes.c_uint32),
        ("width", ctypes.c_int32),
        ("height", ctypes.c_int32),
        ("planes", ctypes.c_uint16),
        ("bit_count", ctypes.c_uint16),
        ("compression", ctypes.c_uint32),
        ("size_image", ctypes.c_uint32),
        ("x_pixels_per_meter", ctypes.c_int32),
        ("y_pixels_per_meter", ctypes.c_int32),
        ("colours_used", ctypes.c_uint32),
        ("colours_important", ctypes.c_uint32),
    ]


def window_title(handle: int) -> str:
    """The text of one window's title bar."""
    user32, _gdi32 = _win32()
    length = user32.GetWindowTextLengthW(handle)
    if length <= 0:
        return ""
    buffer = ctypes.create_unicode_buffer(length + 1)
    user32.GetWindowTextW(handle, buffer, length + 1)
    return buffer.value


def find_window(title_substring: str) -> int:
    """The handle of the first visible top-level window whose title contains the text.

    Raises `WindowCaptureError` when no window matches.
    """
    user32, _gdi32 = _win32()
    found: List[int] = []

    def visit(handle, _parameter) -> int:
        if user32.IsWindowVisible(handle) and title_substring in window_title(handle):
            found.append(handle)
            return 0
        return 1

    callback_type = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    callback = callback_type(visit)
    user32.EnumWindows(callback, 0)
    if not found:
        raise WindowCaptureError(f"no visible window matches {title_substring!r}")
    return int(found[0])


def capture_window(title_substring: str) -> Frame:
    """Captures the client area of the window whose title contains the text.

    `PrintWindow` draws the whole window - title bar, borders and all - into
    the device context, so the capture lays out a bitmap of the whole window
    and keeps the client area inside it: the part the renderer presented into.

    Raises `WindowCaptureError` when the window is missing, minimised, has no
    client area, or `PrintWindow` refuses to draw it.
    """
    user32, gdi32 = _win32()
    handle = find_window(title_substring)
    if user32.IsIconic(handle):
        raise WindowCaptureError(f"the window matching {title_substring!r} is minimised")
    client_rect = _RECT()
    if not user32.GetClientRect(handle, ctypes.byref(client_rect)):
        raise WindowCaptureError(f"cannot read the client area of {title_substring!r}")
    client_width = client_rect.right - client_rect.left
    client_height = client_rect.bottom - client_rect.top
    if client_width <= 0 or client_height <= 0:
        raise WindowCaptureError(
            f"the window matching {title_substring!r} has no client area ({client_width}x{client_height})"
        )
    window_rect = _RECT()
    if not user32.GetWindowRect(handle, ctypes.byref(window_rect)):
        raise WindowCaptureError(f"cannot read the window rectangle of {title_substring!r}")
    window_width = window_rect.right - window_rect.left
    window_height = window_rect.bottom - window_rect.top
    if window_width <= 0 or window_height <= 0:
        raise WindowCaptureError(f"the window matching {title_substring!r} has no area")
    # Where the client area sits inside the whole window: the screen coordinate
    # of the client origin less the window's own screen origin.
    client_origin = _POINT()
    if not user32.ClientToScreen(handle, ctypes.byref(client_origin)):
        raise WindowCaptureError(f"cannot locate the client area of {title_substring!r}")
    offset_x = max(0, min(window_width - client_width, client_origin.x - window_rect.left))
    offset_y = max(0, min(window_height - client_height, client_origin.y - window_rect.top))

    device_context = gdi32.CreateCompatibleDC(None)
    if not device_context:
        raise WindowCaptureError("CreateCompatibleDC failed")
    try:
        header = _BITMAPINFOHEADER()
        header.size = ctypes.sizeof(_BITMAPINFOHEADER)
        header.width = window_width
        # Negative height asks for a top-down bitmap, the row order a Frame keeps.
        header.height = -window_height
        header.planes = 1
        header.bit_count = 32
        header.compression = 0
        bits = ctypes.c_void_p()
        bitmap = gdi32.CreateDIBSection(
            device_context, ctypes.byref(header), 0, ctypes.byref(bits), None, 0
        )
        if not bitmap or not bits.value:
            raise WindowCaptureError("CreateDIBSection failed")
        try:
            previous = gdi32.SelectObject(device_context, bitmap)
            drawn = user32.PrintWindow(handle, device_context, PRINT_WINDOW_RENDER_FULL_CONTENT)
            gdi32.SelectObject(device_context, previous)
            if not drawn:
                raise WindowCaptureError(f"PrintWindow refused to draw {title_substring!r}")
            raw = ctypes.string_at(bits.value, window_width * window_height * 4)
        finally:
            gdi32.DeleteObject(bitmap)
    finally:
        gdi32.DeleteDC(device_context)

    # The bitmap is BGRA; a Frame is RGB. Only the client area's rows and
    # columns are kept.
    rgb = bytearray(client_width * client_height * 3)
    for row in range(client_height):
        source_start = ((offset_y + row) * window_width + offset_x) * 4
        source_row = raw[source_start : source_start + client_width * 4]
        destination = row * client_width * 3
        rgb[destination : destination + client_width * 3 : 3] = source_row[2::4]
        rgb[destination + 1 : destination + client_width * 3 : 3] = source_row[1::4]
        rgb[destination + 2 : destination + client_width * 3 : 3] = source_row[0::4]
    return Frame(client_width, client_height, bytes(rgb))


# =============================================================================
# Metrics
# =============================================================================


def region_bounds(width: int, height: int, region: Region) -> Tuple[int, int, int, int]:
    """The pixel bounds `(left, top, right, bottom)` a fractional region covers."""
    left, top, right, bottom = region
    x0 = max(0, min(width - 1, int(round(left * width))))
    y0 = max(0, min(height - 1, int(round(top * height))))
    x1 = max(x0 + 1, min(width, int(round(right * width))))
    y1 = max(y0 + 1, min(height, int(round(bottom * height))))
    return x0, y0, x1, y1


def luma_plane(frame: Frame) -> List[float]:
    """Per-pixel brightness on the 0..255 scale: `0.2126 R + 0.7152 G + 0.0722 B`."""
    rgb = frame.rgb
    return [
        0.2126 * rgb[index] + 0.7152 * rgb[index + 1] + 0.0722 * rgb[index + 2]
        for index in range(0, len(rgb), 3)
    ]


def region_mean(plane: Sequence[float], width: int, height: int, region: Region) -> float:
    """The mean of a per-pixel plane over the region."""
    x0, y0, x1, y1 = region_bounds(width, height, region)
    total = 0.0
    count = 0
    for y in range(y0, y1):
        row = y * width
        for x in range(x0, x1):
            total += plane[row + x]
            count += 1
    return total / count


def region_std(plane: Sequence[float], width: int, height: int, region: Region) -> float:
    """The population standard deviation of a per-pixel plane over the region."""
    x0, y0, x1, y1 = region_bounds(width, height, region)
    values = [plane[y * width + x] for y in range(y0, y1) for x in range(x0, x1)]
    mean = sum(values) / len(values)
    variance = sum((value - mean) ** 2 for value in values) / len(values)
    return variance ** 0.5


def region_trimmed_std(
    plane: Sequence[float],
    width: int,
    height: int,
    region: Region,
    sigma: float = 3.0,
) -> float:
    """Population standard deviation over the region after trimming outliers.

    The outliers are samples further than `sigma` scaled median absolute
    deviations from the region's median, measured by the usual 1.4826 factor.
    Fixed geometry-edge high-pass residuals and isolated sparkles sit far
    outside that band; ordinary traced noise stays inside it.
    """
    x0, y0, x1, y1 = region_bounds(width, height, region)
    values = [plane[y * width + x] for y in range(y0, y1) for x in range(x0, x1)]
    median = statistics.median(values)
    mad = statistics.median([abs(value - median) for value in values])
    if mad <= 0.0:
        kept = [value for value in values if value == median]
        if len(kept) < 2:
            return region_std(plane, width, height, region)
    else:
        scale = 1.4826 * mad
        kept = [value for value in values if abs(value - median) <= sigma * scale]
        if len(kept) < 2:
            return region_std(plane, width, height, region)
    mean = sum(kept) / len(kept)
    variance = sum((value - mean) ** 2 for value in kept) / len(kept)
    return variance ** 0.5


def _bilinear_sample(
    plane: Sequence[float], width: int, height: int, x: float, y: float
) -> float:
    """Bilinear luma at a pixel-space point, clamped at the frame's edges."""
    x = max(0.0, min(width - 1.0, x))
    y = max(0.0, min(height - 1.0, y))
    x0 = int(math.floor(x))
    y0 = int(math.floor(y))
    x1 = min(x0 + 1, width - 1)
    y1 = min(y0 + 1, height - 1)
    fx = x - x0
    fy = y - y0
    upper = plane[y0 * width + x0] * (1.0 - fx) + plane[y0 * width + x1] * fx
    lower = plane[y1 * width + x0] * (1.0 - fx) + plane[y1 * width + x1] * fx
    return upper * (1.0 - fy) + lower * fy


def transition_width_10_90(
    plane: Sequence[float],
    width: int,
    height: int,
    center: Tuple[float, float],
    direction: Tuple[float, float],
    length_pixels: float,
    sample_step: float = 0.5,
    smooth_window: int = 3,
) -> float:
    """The dark-to-bright 10-90 % transition width along a transect, in pixels.

    `center` is a fractional frame position where the transect starts (inside
    the shadow) and `direction` is a pixel-space vector pointing toward the lit
    region; the pixels along it are sampled bilinearly up to `length_pixels`
    away. The profile is lightly smoothed, the dark and bright levels are the
    medians of the first and last tenth of the samples, and the width is the
    distance between the first 10 % and 90 % upward crossings. Returns `None`
    when the profile never rises across the shadow edge.
    """
    direction_length = math.hypot(direction[0], direction[1])
    if direction_length <= 0.0:
        raise WindowCaptureError("a penumbra transect needs a nonzero direction")
    unit_x = direction[0] / direction_length
    unit_y = direction[1] / direction_length
    start_x = center[0] * width
    start_y = center[1] * height
    sample_count = max(2, int(length_pixels / sample_step) + 1)
    positions = [index * sample_step for index in range(sample_count)]
    samples = [
        _bilinear_sample(
            plane,
            width,
            height,
            start_x + unit_x * distance,
            start_y + unit_y * distance,
        )
        for distance in positions
    ]
    half_window = max(0, smooth_window // 2)
    smoothed = []
    for index in range(len(samples)):
        start = max(0, index - half_window)
        end = min(len(samples), index + half_window + 1)
        block = samples[start:end]
        smoothed.append(sum(block) / len(block))
    band = max(3, len(smoothed) // 10)
    dark = statistics.median(smoothed[:band])
    bright = statistics.median(smoothed[-band:])
    if bright <= dark:
        return None
    crossing_low = dark + 0.1 * (bright - dark)
    crossing_high = dark + 0.9 * (bright - dark)

    def first_crossing(level: float, start_index: int) -> Optional[Tuple[float, int]]:
        for index in range(start_index, len(smoothed) - 1):
            left = smoothed[index]
            right = smoothed[index + 1]
            if left <= level <= right:
                fraction = (level - left) / max(right - left, 1e-9)
                return positions[index] + fraction * (positions[index + 1] - positions[index]), index
        return None

    low_crossing = first_crossing(crossing_low, 0)
    if low_crossing is None:
        return None
    low_position, low_index = low_crossing
    high_crossing = first_crossing(crossing_high, low_index)
    if high_crossing is None:
        return None
    high_position, _ = high_crossing
    return abs(high_position - low_position)


def mean_luma(frame: Frame, region: Region) -> float:
    """The region's mean brightness, on the 0..255 scale."""
    plane = luma_plane(frame)
    return region_mean(plane, frame.width, frame.height, region)


def high_pass_plane(frame: Frame, plane: Sequence[float] = None) -> List[float]:
    """Per-pixel `luma - 5x5 box mean of luma`, on the 0..255 scale.

    The box mean is clamped at the frame's edges and summed through an
    integral image, so one frame costs two passes over its pixels. Gradients
    and edges pass through this high-pass unchanged; the fine speckle the
    traced passes leave is what a region's standard deviation of it measures.
    """
    luma = plane if plane is not None else luma_plane(frame)
    width, height = frame.width, frame.height
    stride = width + 1
    integral = [0.0] * (stride * (height + 1))
    for y in range(height):
        row_total = 0.0
        base = (y + 1) * stride
        above = y * stride
        line = y * width
        for x in range(width):
            row_total += luma[line + x]
            integral[base + x + 1] = integral[above + x + 1] + row_total
    radius = 2
    lefts = [max(0, x - radius) for x in range(width)]
    rights = [min(width, x + radius + 1) for x in range(width)]
    residual = [0.0] * (width * height)
    for y in range(height):
        top = max(0, y - radius)
        bottom = min(height, y + radius + 1)
        top_base = top * stride
        bottom_base = bottom * stride
        line = y * width
        rows = bottom - top
        for x in range(width):
            left = lefts[x]
            right = rights[x]
            total = (
                integral[bottom_base + right]
                - integral[top_base + right]
                - integral[bottom_base + left]
                + integral[top_base + left]
            )
            residual[line + x] = luma[line + x] - total / (rows * (right - left))
    return residual


def noise(frame: Frame, region: Region) -> float:
    """Standard deviation of `luma - 5x5 box mean of luma` over the region, in luma levels.

    Uses `high_pass_plane`; a benchmark measuring several regions of one frame
    computes the plane once and calls `region_std` per region.
    """
    return region_std(high_pass_plane(frame), frame.width, frame.height, region)


def flicker_from_planes(
    planes: Sequence[Sequence[float]], width: int, height: int, region: Region
) -> float:
    """Per-pixel standard deviation across luma planes, averaged over the region."""
    if len(planes) < 2:
        raise WindowCaptureError("flicker needs at least two captures")
    x0, y0, x1, y1 = region_bounds(width, height, region)
    count = len(planes)
    total = 0.0
    pixels = 0
    for y in range(y0, y1):
        row = y * width
        for x in range(x0, x1):
            index = row + x
            values = [plane[index] for plane in planes]
            mean = sum(values) / count
            variance = sum((value - mean) ** 2 for value in values) / count
            total += variance ** 0.5
            pixels += 1
    return total / pixels


def flicker(frames: Sequence[Frame], region: Region) -> float:
    """Per-pixel standard deviation across the frames, averaged over the region.

    A frame that differs in size from the first is refused, because a capture
    of another size says nothing about these pixels.
    """
    if len(frames) < 2:
        raise WindowCaptureError("flicker needs at least two captures")
    first = frames[0]
    for frame in frames[1:]:
        if (frame.width, frame.height) != (first.width, first.height):
            raise WindowCaptureError("flicker needs captures of one size")
    planes = [luma_plane(frame) for frame in frames]
    return flicker_from_planes(planes, first.width, first.height, region)


def bright_pixel_count(frame: Frame, region: Region, multiple: float) -> int:
    """How many pixels of the region are brighter than `multiple` times its mean.

    A firefly counter: a few hundredfold-bright speckles are what a secondary
    ray that landed on a bright emitter leaves behind.
    """
    plane = luma_plane(frame)
    x0, y0, x1, y1 = region_bounds(frame.width, frame.height, region)
    mean = region_mean(plane, frame.width, frame.height, region)
    threshold = mean * multiple
    count = 0
    for y in range(y0, y1):
        row = y * frame.width
        for x in range(x0, x1):
            if plane[row + x] > threshold:
                count += 1
    return count


def is_blank(frame: Frame, threshold: int = 2) -> bool:
    """True when the frame is one flat colour: all black, all white or one fill.

    A minimised window reads back as black, an unpainted or not-yet-revealed
    one as white; either way there is no picture in it and measuring noise in
    it would be measuring nothing.
    """
    return max(frame.rgb) - min(frame.rgb) <= threshold


def frames_differ(first: Frame, second: Frame, threshold: int = 2) -> bool:
    """True when at least one channel of one pixel moved by more than `threshold`."""
    if (first.width, first.height) != (second.width, second.height):
        return True
    return any(
        abs(left_channel - right_channel) > threshold
        for left_channel, right_channel in zip(first.rgb, second.rgb)
    )
