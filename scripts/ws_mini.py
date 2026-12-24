"""A minimal WebSocket client on the standard library: the part of websocket-client that
shell_check_lib.Inspector uses (create_connection, send, recv, settimeout, close and
WebSocketTimeoutException), for machines that do not have that package.

Text frames out (masked, as a client must), text and binary frames in, continuation frames joined,
ping answered with pong, a close frame answered and raised as WebSocketConnectionClosedException. No
TLS (ws:// only), no extensions, no subprotocols: the inspector's HTTP server needs none.
"""
import base64
import os
import socket
import struct
from urllib.parse import urlsplit


class WebSocketException(Exception):
    pass


class WebSocketTimeoutException(WebSocketException):
    pass


class WebSocketConnectionClosedException(WebSocketException):
    pass


class _WS:
    def __init__(self, sock, timeout):
        self.sock = sock
        self.sock.settimeout(timeout)
        self.buf = b""

    def settimeout(self, t):
        self.sock.settimeout(t)

    def _read(self, n):
        while len(self.buf) < n:
            try:
                chunk = self.sock.recv(65536)
            except (socket.timeout, TimeoutError):
                raise WebSocketTimeoutException("timed out")
            if not chunk:
                raise WebSocketConnectionClosedException("connection is already closed")
            self.buf += chunk
        out, self.buf = self.buf[:n], self.buf[n:]
        return out

    def _send_frame(self, opcode, payload):
        head = bytes([0x80 | opcode])
        n = len(payload)
        if n < 126:
            head += bytes([0x80 | n])
        elif n < 1 << 16:
            head += bytes([0x80 | 126]) + struct.pack(">H", n)
        else:
            head += bytes([0x80 | 127]) + struct.pack(">Q", n)
        mask = os.urandom(4)
        masked = bytes(b ^ mask[i % 4] for i, b in enumerate(payload))
        self.sock.sendall(head + mask + masked)

    def send(self, text):
        self._send_frame(0x1, text.encode() if isinstance(text, str) else text)

    def _frame(self):
        b0, b1 = self._read(2)
        n = b1 & 0x7F
        if n == 126:
            (n,) = struct.unpack(">H", self._read(2))
        elif n == 127:
            (n,) = struct.unpack(">Q", self._read(8))
        mask = self._read(4) if b1 & 0x80 else None
        data = self._read(n)
        if mask:
            data = bytes(b ^ mask[i % 4] for i, b in enumerate(data))
        return b0 & 0x80, b0 & 0x0F, data

    def recv(self):
        """The next message: text as str, binary as bytes."""
        opcode, parts = None, []
        while True:
            fin, op, data = self._frame()
            if op == 0x9:  # ping
                self._send_frame(0xA, data)
                continue
            if op == 0xA:  # pong
                continue
            if op == 0x8:  # close
                try:
                    self._send_frame(0x8, data[:2])
                except OSError:
                    pass
                raise WebSocketConnectionClosedException("connection closed by the peer")
            if op in (0x1, 0x2):
                opcode = op
            parts.append(data)
            if fin:
                joined = b"".join(parts)
                return joined.decode() if opcode == 0x1 else joined

    def close(self):
        try:
            self._send_frame(0x8, b"")
        except OSError:
            pass
        self.sock.close()


def create_connection(url, timeout=10):
    u = urlsplit(url)
    if u.scheme != "ws":
        raise WebSocketException(f"only ws:// is supported, got {u.scheme}://")
    sock = socket.create_connection((u.hostname, u.port or 80), timeout=timeout)
    key = base64.b64encode(os.urandom(16)).decode()
    path = (u.path or "/") + (f"?{u.query}" if u.query else "")
    sock.sendall((f"GET {path} HTTP/1.1\r\nHost: {u.netloc}\r\nUpgrade: websocket\r\n"
                  f"Connection: Upgrade\r\nSec-WebSocket-Key: {key}\r\n"
                  f"Sec-WebSocket-Version: 13\r\n\r\n").encode())
    head = b""
    while b"\r\n\r\n" not in head:
        chunk = sock.recv(4096)
        if not chunk:
            raise WebSocketException("the server closed during the handshake")
        head += chunk
    head, rest = head.split(b"\r\n\r\n", 1)
    if not head.startswith(b"HTTP/1.1 101"):
        raise WebSocketException("handshake refused: " + head.split(b"\r\n", 1)[0].decode(errors="replace"))
    ws = _WS(sock, timeout)
    ws.buf = rest
    return ws
