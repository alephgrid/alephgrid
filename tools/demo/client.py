"""Small HTTP, WebSocket and MCP clients for the demo seed (Python standard library only).

Every request has a timeout and is retried when the connection fails. Requests and replies
stay small on purpose: some machines stall on loopback transfers of more than ~16 KB.
"""

import base64
import http.client
import json
import os
import socket
import struct
import time


class ApiError(Exception):
    def __init__(self, method, path, status, body):
        super().__init__("%s %s: HTTP %s %s" % (method, path, status, json.dumps(body)[:400]))
        self.status = status
        self.body = body


class _Conn(http.client.HTTPConnection):
    """Sends a request's headers and body in one write. Some loopback stacks stall on a
    request split into two back-to-back writes, which is what http.client does."""

    def _send_output(self, message_body=None, encode_chunked=False):
        self._buffer.extend((b"", b""))
        msg = b"\r\n".join(self._buffer)
        del self._buffer[:]
        if message_body is not None:
            msg += message_body
        self.send(msg)


class Http:
    """One principal: a session cookie, a bearer token, or nothing."""

    def __init__(self, host, port, cookie=None, bearer=None, timeout=60, tries=3):
        self.host, self.port = host, port
        self.cookie, self.bearer = cookie, bearer
        self.timeout, self.tries = timeout, tries
        self.origin = "http://%s:%d" % (host, port)

    def request(self, method, path, body=None, expect=None, raw=False):
        """Send a request; return (status, parsed body, headers). Raise ApiError when the
        status is not in `expect` (default: any 2xx)."""
        data = None if body is None else json.dumps(body).encode()
        headers = {"Origin": self.origin, "Accept": "application/json"}
        if data is not None:
            headers["Content-Type"] = "application/json"
        if self.cookie:
            headers["Cookie"] = "alephgrid_session=" + self.cookie
            headers["X-Alephgrid-CSRF"] = "1"
        if self.bearer:
            headers["Authorization"] = "Bearer " + self.bearer
        last = None
        for attempt in range(self.tries):
            conn = _Conn(self.host, self.port, timeout=self.timeout)
            try:
                conn.request(method, path, body=data, headers=headers)
                res = conn.getresponse()
                text = res.read()
                status, hdrs = res.status, res.getheaders()
                break
            except (OSError, http.client.HTTPException) as e:
                last = e
                time.sleep(0.5 * (attempt + 1))
            finally:
                conn.close()
        else:
            raise ApiError(method, path, "no reply", str(last))
        if raw:
            parsed = text.decode("utf-8", "replace")
        else:
            try:
                parsed = json.loads(text) if text else None
            except ValueError:
                parsed = text.decode("utf-8", "replace")
        ok = (200 <= status < 300) if expect is None else status in expect
        if not ok:
            raise ApiError(method, path, status, parsed)
        return status, parsed, hdrs

    def get(self, path, **kw):
        return self.request("GET", path, **kw)[1]

    def post(self, path, body=None, **kw):
        return self.request("POST", path, {} if body is None else body, **kw)[1]

    def put(self, path, body, **kw):
        return self.request("PUT", path, body, **kw)[1]

    def patch(self, path, body, **kw):
        return self.request("PATCH", path, body, **kw)[1]


def session_cookie(headers):
    for k, v in headers:
        if k.lower() == "set-cookie":
            first = v.split(";", 1)[0]
            name, _, value = first.partition("=")
            if name.strip() == "alephgrid_session" and value:
                return value
    return None


def login(host, port, email, password):
    anon = Http(host, port)
    _, me, hdrs = anon.request("POST", "/api/auth/login", {"email": email, "password": password})
    cookie = session_cookie(hdrs)
    if not cookie:
        raise RuntimeError("signing in as %s gave no session cookie" % email)
    return Http(host, port, cookie=cookie), me


def accept_invite(host, port, code, name, password):
    anon = Http(host, port)
    _, me, hdrs = anon.request("POST", "/api/invites/accept", {"code": code, "name": name, "password": password})
    return Http(host, port, cookie=session_cookie(hdrs)), me


class Ws:
    """A minimal WebSocket client (RFC 6455, text frames) for /ws/{workbook}."""

    def __init__(self, http, workbook, timeout=60):
        self.sock = socket.create_connection((http.host, http.port), timeout=timeout)
        key = base64.b64encode(os.urandom(16)).decode()
        lines = [
            "GET /ws/%s HTTP/1.1" % workbook,
            "Host: %s:%d" % (http.host, http.port),
            "Upgrade: websocket",
            "Connection: Upgrade",
            "Sec-WebSocket-Key: " + key,
            "Sec-WebSocket-Version: 13",
            "Origin: " + http.origin,
        ]
        if http.cookie:
            lines.append("Cookie: alephgrid_session=" + http.cookie)
        self.sock.sendall(("\r\n".join(lines) + "\r\n\r\n").encode())
        head = b""
        while b"\r\n\r\n" not in head:
            chunk = self.sock.recv(1024)
            if not chunk:
                raise RuntimeError("WebSocket handshake: connection closed")
            head += chunk
        head, _, self.buf = head.partition(b"\r\n\r\n")
        if b" 101 " not in head.split(b"\r\n", 1)[0]:
            raise RuntimeError("WebSocket handshake refused: %s" % head.split(b"\r\n", 1)[0].decode())
        self.next_id = 1
        hello = self._recv_json()
        if hello.get("event") != "hello":
            raise RuntimeError("expected hello, got %s" % str(hello)[:200])

    def _read(self, n):
        while len(self.buf) < n:
            chunk = self.sock.recv(65536)
            if not chunk:
                raise RuntimeError("WebSocket closed")
            self.buf += chunk
        out, self.buf = self.buf[:n], self.buf[n:]
        return out

    def _send_frame(self, opcode, payload):
        head = bytes([0x80 | opcode])
        n = len(payload)
        if n < 126:
            head += bytes([0x80 | n])
        elif n < 65536:
            head += bytes([0x80 | 126]) + struct.pack(">H", n)
        else:
            head += bytes([0x80 | 127]) + struct.pack(">Q", n)
        mask = os.urandom(4)
        body = bytes(b ^ mask[i % 4] for i, b in enumerate(payload))
        self.sock.sendall(head + mask + body)

    def _recv_json(self):
        message = b""
        while True:
            b0, b1 = self._read(2)
            opcode, n = b0 & 0x0F, b1 & 0x7F
            if n == 126:
                n = struct.unpack(">H", self._read(2))[0]
            elif n == 127:
                n = struct.unpack(">Q", self._read(8))[0]
            mask = self._read(4) if b1 & 0x80 else None
            payload = self._read(n)
            if mask:
                payload = bytes(b ^ mask[i % 4] for i, b in enumerate(payload))
            if opcode == 0x9:  # ping
                self._send_frame(0xA, payload)
                continue
            if opcode == 0x8:
                raise RuntimeError("WebSocket closed by the server")
            if opcode in (0x1, 0x0, 0x2):
                message += payload
                if b0 & 0x80:
                    return json.loads(message)

    def call(self, op, **params):
        rid = self.next_id
        self.next_id += 1
        frame = dict(params, id=rid, op=op)
        self._send_frame(0x1, json.dumps(frame).encode())
        while True:
            msg = self._recv_json()
            if "event" in msg or msg.get("id") != rid:
                continue
            if msg.get("ok"):
                return msg.get("result")
            raise RuntimeError("%s failed: %s (%s)" % (op, msg.get("error"), msg.get("code")))

    def close(self):
        try:
            self._send_frame(0x8, b"")
            self.sock.close()
        except OSError:
            pass


class Mcp:
    """An MCP client over the stateless HTTP transport (POST /mcp, one message per request)."""

    def __init__(self, http):
        self.http = http
        self.next_id = 1

    def rpc(self, method, params=None, notify=False):
        msg = {"jsonrpc": "2.0", "method": method}
        if params is not None:
            msg["params"] = params
        if not notify:
            msg["id"] = self.next_id
            self.next_id += 1
        return self.http.request("POST", "/mcp", msg, expect=(200, 202))[1]

    def initialize(self):
        self.rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                                "clientInfo": {"name": "ap-assistant-demo", "version": "1"}})
        self.rpc("notifications/initialized", notify=True)

    def tool(self, name, args):
        """Call a tool; return (ok, structured content)."""
        reply = self.rpc("tools/call", {"name": name, "arguments": args})
        if "error" in reply:
            return False, reply["error"]
        result = reply.get("result", {})
        content = result.get("structuredContent")
        if content is None:
            text = "".join(c.get("text", "") for c in result.get("content", []))
            try:
                content = json.loads(text)
            except ValueError:
                content = {"text": text}
        return not result.get("isError"), content
