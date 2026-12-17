"""
RFC 6455 WebSocket ingest for capture streams from web builds.

REQUIREMENTS: Python 3.11+ (standard library only).

DESCRIPTION
    A browser game cannot open a local socket or write a capture file. Its
    page opens a WebSocket to `pill-mark serve` at `/api/ingest` and sends the
    same newline-delimited pill-capture version 2 lines the native stream
    carries. This module implements the server side of the handshake and frame
    reader and writes each received line to a fresh capture file under
    `local/pill-mark/ingest/`.

    The handshake, client masking, text frames, fragmentation, ping/pong and
    close are enough for the browser client; binary messages are refused.
    One ingest connection owns one capture file. The server registers the
    file with `viewer_api.remember_opened_capture` so the live page's file
    list sees it while the connection is open and afterwards.

USAGE
    from . import viewer_ingest
    issue = viewer_ingest.handshake_issue(headers)
    accept = viewer_ingest.accept_value(key)
    path, handle = viewer_ingest.create_capture_file()
    viewer_ingest.serve(handler.rfile, handler.wfile, handle)

--- SCRIPT ---
"""

# Standard library
import base64
import binascii
import hashlib
import struct
from datetime import datetime
from pathlib import Path
from typing import BinaryIO, Iterator, Optional, TextIO, Tuple

# Current package
from .locations import SCRATCH_ROOT

WEBSOCKET_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
MAX_MESSAGE_BYTES = 1024 * 1024
MAX_CONTROL_PAYLOAD_BYTES = 125

OPCODE_CONTINUATION = 0x0
OPCODE_TEXT = 0x1
OPCODE_BINARY = 0x2
OPCODE_CLOSE = 0x8
OPCODE_PING = 0x9
OPCODE_PONG = 0xA


class WebSocketProtocolError(Exception):
    """A frame or message broke the RFC 6455 rules this endpoint accepts."""

    def __init__(self, close_code: int, message: str):
        super().__init__(message)
        self.close_code = close_code


def accept_value(key: str) -> str:
    """Returns the `Sec-WebSocket-Accept` value for a client handshake key."""
    digest = hashlib.sha1((key + WEBSOCKET_GUID).encode("ascii")).digest()
    return base64.b64encode(digest).decode("ascii")


def handshake_issue(headers) -> Optional[str]:
    """Returns why a WebSocket upgrade request is invalid, or None when valid."""
    upgrade = headers.get("Upgrade", "")
    connection = headers.get("Connection", "")
    version = headers.get("Sec-WebSocket-Version", "").strip()
    key = headers.get("Sec-WebSocket-Key", "").strip()
    if upgrade.strip().lower() != "websocket":
        return "the request is not a WebSocket upgrade"
    if "upgrade" not in {token.strip().lower() for token in connection.split(",")}:
        return "Connection does not name Upgrade"
    if version != "13":
        return "only WebSocket version 13 is supported"
    try:
        decoded = base64.b64decode(key, validate=True)
    except (ValueError, binascii.Error):
        return "Sec-WebSocket-Key is not valid base64"
    if len(decoded) != 16:
        return "Sec-WebSocket-Key must decode to 16 bytes"
    return None


def ingest_directory() -> Path:
    """The folder that receives capture files from web builds."""
    return SCRATCH_ROOT / "ingest"


def create_capture_file() -> Tuple[Path, TextIO]:
    """Creates a fresh capture file under the ingest folder and opens it for writing."""
    directory = ingest_directory()
    directory.mkdir(parents=True, exist_ok=True)
    stamp = datetime.now().strftime("%Y%m%d-%H%M%S")
    suffix = 1
    while True:
        name = f"web_capture_{stamp}.jsonl" if suffix == 1 else f"web_capture_{stamp}_{suffix}.jsonl"
        path = directory / name
        try:
            handle = path.open("x", encoding="utf-8", newline="\n")
        except FileExistsError:
            suffix += 1
            continue
        return path, handle


def _read_exactly(reader: BinaryIO, count: int) -> bytes:
    data = reader.read(count)
    if len(data) != count:
        raise ConnectionError("the ingest connection closed mid-frame")
    return data


def read_frame(reader: BinaryIO) -> Tuple[bool, int, bytes]:
    """Reads one masked client frame and returns `(fin, opcode, payload)`."""
    first, second = _read_exactly(reader, 2)
    fin = bool(first & 0x80)
    if first & 0x70:
        raise WebSocketProtocolError(1002, "client frame reserved bits are set")
    opcode = first & 0x0F
    masked = bool(second & 0x80)
    if not masked:
        raise WebSocketProtocolError(1002, "client frame is not masked")
    length = second & 0x7F
    if length == 126:
        length = struct.unpack(">H", _read_exactly(reader, 2))[0]
    elif length == 127:
        length = struct.unpack(">Q", _read_exactly(reader, 8))[0]
    if opcode >= OPCODE_CLOSE and (not fin or length > MAX_CONTROL_PAYLOAD_BYTES):
        raise WebSocketProtocolError(1002, "control frame is fragmented or too large")
    if length > MAX_MESSAGE_BYTES:
        raise WebSocketProtocolError(1009, "frame is larger than the ingest limit")
    mask = _read_exactly(reader, 4)
    payload = _read_exactly(reader, length)
    unmasked = bytes(byte ^ mask[index % 4] for index, byte in enumerate(payload))
    return fin, opcode, unmasked


def encode_frame(opcode: int, payload: bytes) -> bytes:
    """Encodes one unmasked server frame."""
    first = 0x80 | opcode
    length = len(payload)
    if length < 126:
        header = bytes((first, length))
    elif length < 65536:
        header = bytes((first, 126)) + struct.pack(">H", length)
    else:
        header = bytes((first, 127)) + struct.pack(">Q", length)
    return header + payload


def _send_frame(writer: BinaryIO, opcode: int, payload: bytes) -> None:
    writer.write(encode_frame(opcode, payload))
    writer.flush()


def _close_payload(code: int, reason: str = "") -> bytes:
    return struct.pack(">H", code) + reason.encode("utf-8")[:123]


def read_text_messages(reader: BinaryIO, writer: BinaryIO) -> Iterator[str]:
    """Yields decoded text messages until close, answering ping/pong and close."""
    fragments = bytearray()
    message_opcode: Optional[int] = None
    while True:
        try:
            fin, opcode, payload = read_frame(reader)
        except ConnectionError:
            return
        except WebSocketProtocolError as error:
            _send_frame(writer, OPCODE_CLOSE, _close_payload(error.close_code, str(error)))
            return
        if opcode == OPCODE_PING:
            _send_frame(writer, OPCODE_PONG, payload)
            continue
        if opcode == OPCODE_PONG:
            continue
        if opcode == OPCODE_CLOSE:
            _send_frame(writer, OPCODE_CLOSE, payload[:MAX_CONTROL_PAYLOAD_BYTES])
            return
        if opcode == OPCODE_BINARY:
            _send_frame(writer, OPCODE_CLOSE, _close_payload(1003, "binary messages are not supported"))
            return
        if opcode == OPCODE_TEXT:
            if message_opcode is not None:
                _send_frame(writer, OPCODE_CLOSE, _close_payload(1002, "new message during fragmentation"))
                return
            message_opcode = OPCODE_TEXT
            fragments = bytearray(payload)
        elif opcode == OPCODE_CONTINUATION:
            if message_opcode != OPCODE_TEXT:
                _send_frame(writer, OPCODE_CLOSE, _close_payload(1002, "unexpected continuation frame"))
                return
            fragments.extend(payload)
        else:
            _send_frame(writer, OPCODE_CLOSE, _close_payload(1002, "unknown opcode"))
            return
        if len(fragments) > MAX_MESSAGE_BYTES:
            _send_frame(writer, OPCODE_CLOSE, _close_payload(1009, "message is larger than the ingest limit"))
            return
        if not fin:
            continue
        try:
            text = fragments.decode("utf-8")
        except UnicodeDecodeError:
            _send_frame(writer, OPCODE_CLOSE, _close_payload(1007, "text message is not UTF-8"))
            return
        fragments.clear()
        message_opcode = None
        yield text


def write_capture_lines(handle: TextIO, message: str) -> int:
    """Writes each non-empty line in `message` and flushes; returns the line count."""
    written = 0
    for line in message.splitlines():
        if not line:
            continue
        handle.write(line + "\n")
        written += 1
    if written:
        handle.flush()
    return written


def serve(reader: BinaryIO, writer: BinaryIO, handle: TextIO) -> int:
    """Writes every capture line a WebSocket client sends; returns the line count."""
    count = 0
    for message in read_text_messages(reader, writer):
        count += write_capture_lines(handle, message)
    return count
