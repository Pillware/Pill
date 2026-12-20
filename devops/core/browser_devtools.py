"""A small Chrome DevTools Protocol client shared by browser checks.

REQUIREMENTS: Python 3.11+ (standard library only).

DESCRIPTION
    `DevToolsSocket` is the client-side WebSocket enough to talk to a headless
    browser's debugging endpoint. `BrowserSession` launches a temporary
    headless Chrome or Edge with WebGL enabled and opens its page target.
"""

# Standard library
import base64
import json
import os
import socket
import struct
import subprocess
import tempfile
import time
import urllib.request
from pathlib import Path
from typing import Iterable, Optional

# Browsers tried in order when `PILL_WEB_BROWSER` is not set.
BROWSER_CANDIDATES = (
    r"C:\Program Files\Google\Chrome\Application\chrome.exe",
    r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
    "/usr/bin/google-chrome",
    "/usr/bin/chromium",
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
)
BROWSER_START_TIMEOUT = 30


def find_browser() -> Optional[str]:
    """The browser to drive: `PILL_WEB_BROWSER`, else the first one installed."""
    configured = os.environ.get("PILL_WEB_BROWSER")
    if configured:
        return configured if Path(configured).is_file() else None
    return next((path for path in BROWSER_CANDIDATES if Path(path).is_file()), None)


class DevToolsSocket:
    """A minimal client-side WebSocket, enough for the DevTools protocol."""

    def __init__(self, url: str):
        address = url[len("ws://"):]
        host_port, path = address.split("/", 1)
        host, port = host_port.split(":")
        self.connection = socket.create_connection((host, int(port)))
        key = base64.b64encode(os.urandom(16)).decode()
        request = (
            f"GET /{path} HTTP/1.1\r\nHost: {host_port}\r\nUpgrade: websocket\r\n"
            f"Connection: Upgrade\r\nSec-WebSocket-Key: {key}\r\n"
            "Sec-WebSocket-Version: 13\r\n\r\n"
        )
        self.connection.sendall(request.encode())
        response = b""
        while b"\r\n\r\n" not in response:
            response += self.connection.recv(1)
        self.next_identifier = 0
        self.errors: list[str] = []

    def close(self) -> None:
        """Closes the debugging connection."""
        try:
            self.connection.close()
        except OSError:
            pass

    def send(self, method: str, params=None) -> int:
        """Send one command as a masked text frame; returns its id."""
        self.next_identifier += 1
        payload = json.dumps(
            {"id": self.next_identifier, "method": method, "params": params or {}}
        ).encode()
        header = bytearray([0x81])
        length = len(payload)
        if length < 126:
            header.append(0x80 | length)
        elif length < 65536:
            header.append(0x80 | 126)
            header += struct.pack(">H", length)
        else:
            header.append(0x80 | 127)
            header += struct.pack(">Q", length)
        mask = os.urandom(4)
        header += mask
        masked = bytes(byte ^ mask[index % 4] for index, byte in enumerate(payload))
        self.connection.sendall(bytes(header) + masked)
        return self.next_identifier

    def read_exactly(self, count: int) -> bytes:
        """Read `count` bytes or raise when the connection closes."""
        data = b""
        while len(data) < count:
            chunk = self.connection.recv(count - len(data))
            if not chunk:
                raise ConnectionError("the browser closed the DevTools connection")
            data += chunk
        return data

    def receive(self) -> dict:
        """Read one message, reassembling continuation frames."""
        message = b""
        while True:
            first, second = self.read_exactly(2)
            length = second & 0x7F
            if length == 126:
                length = struct.unpack(">H", self.read_exactly(2))[0]
            elif length == 127:
                length = struct.unpack(">Q", self.read_exactly(8))[0]
            message += self.read_exactly(length)
            if first & 0x80:
                return json.loads(message.decode("utf-8", errors="replace"))

    def record_event(self, message: dict) -> None:
        """Collects page console errors and exceptions from one event."""
        method = message.get("method")
        if method == "Runtime.exceptionThrown":
            self.errors.append(str(message.get("params", {}))[:500])
        elif method == "Runtime.consoleAPICalled":
            params = message.get("params", {})
            if params.get("type") == "error":
                text = " ".join(
                    str(argument.get("value", argument.get("description", "")))
                    for argument in params.get("args", [])
                )
                self.errors.append(f"console error: {text[:400]}")
        elif method == "Log.entryAdded":
            entry = message.get("params", {}).get("entry", {})
            if entry.get("level") == "error":
                self.errors.append(f"log error: {entry.get('text', '')[:400]}")

    def command(self, method: str, params=None):
        """Sends one command and waits for its result, collecting page errors."""
        identifier = self.send(method, params)
        self.connection.settimeout(30)
        while True:
            message = self.receive()
            self.record_event(message)
            if message.get("id") == identifier:
                return message.get("result")

    def evaluate(self, expression: str):
        """Evaluates an expression in the page and returns its value."""
        result = self.command(
            "Runtime.evaluate",
            {"expression": expression, "returnByValue": True, "awaitPromise": True},
        )
        if result and result.get("exceptionDetails"):
            self.errors.append(str(result["exceptionDetails"])[:400])
        value = result.get("result", {}) if result else {}
        return value.get("value")


class BrowserSession:
    """A headless browser with one page target connected over DevTools."""

    def __init__(
        self,
        browser: str,
        extra_args: Iterable[str] = (),
        window_size: str = "1400,900",
    ):
        self.browser = browser
        self.extra_args = tuple(extra_args)
        self.window_size = window_size
        self.profile = None
        self.process = None
        self.devtools: Optional[DevToolsSocket] = None

    def __enter__(self) -> "BrowserSession":
        self.profile = tempfile.TemporaryDirectory(ignore_cleanup_errors=True)
        arguments = [
            self.browser,
            "--headless=new",
            "--no-sandbox",
            "--disable-dev-shm-usage",
            "--enable-webgl",
            "--ignore-gpu-blocklist",
            "--use-angle=swiftshader",
            "--enable-unsafe-swiftshader",
            *self.extra_args,
            f"--user-data-dir={self.profile.name}",
            "--no-first-run",
            f"--window-size={self.window_size}",
            "--remote-debugging-port=0",
            "about:blank",
        ]
        self.process = subprocess.Popen(
            arguments,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        port_file = Path(self.profile.name) / "DevToolsActivePort"
        deadline = time.monotonic() + BROWSER_START_TIMEOUT
        while not port_file.is_file() and time.monotonic() < deadline:
            if self.process.poll() is not None:
                break
            time.sleep(0.1)
        if not port_file.is_file():
            raise RuntimeError("the browser did not open its DevTools port")
        time.sleep(0.4)
        port = port_file.read_text().split()[0]
        targets = json.loads(
            urllib.request.urlopen(f"http://127.0.0.1:{port}/json", timeout=5).read()
        )
        page = next(target for target in targets if target["type"] == "page")
        self.devtools = DevToolsSocket(page["webSocketDebuggerUrl"])
        for method in ("Page.enable", "Runtime.enable", "Log.enable"):
            self.devtools.command(method)
        return self

    def __exit__(self, exception_type, exception, traceback) -> None:
        if self.devtools is not None:
            self.devtools.close()
            self.devtools = None
        if self.process is not None:
            self.process.terminate()
            try:
                self.process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait(timeout=10)
            self.process = None
        if self.profile is not None:
            self.profile.cleanup()
            self.profile = None
