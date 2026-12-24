#!/usr/bin/env python3
# Usage: scripts/feel/proxy.py DIST UPSTREAM_HOSTPORT LISTEN_PORT   serve a Trunk dist like lmgw-core's web/ui.rs, pass the rest through
"""Timing helper for scripts/feel/feel.py and wkn.sh: a release dist (crates/lmgw-ui/dist after
`trunk build --release --cargo-profile wasm-release`, as ci/build.sh builds it; its .br copies
come from ci/compress-dist.sh crates/lmgw-ui/dist) served with the headers the gateway sends, in
front of a dev copy, so the first-open numbers are those of the shipped app and not of a debug
gateway serving the debug bundle.
Mirrors crates/lmgw-core/src/web/ui.rs (check it again when that file changes):
- a file under DIST is served as-is, or its build-time brotli copy `<file>.br` with
  `content-encoding: br` (and that copy's own length and ETag) when one is beside it and the
  request's Accept-Encoding takes br (web/ui/encoding.rs); a file with such a copy always says
  `vary: accept-encoding`, and a `.br` name asked for itself outside the API prefixes is a 404
  (one under them goes on, as the gateway's API planes answer it). Gateway's content types,
  Cache-Control `public, max-age=31536000, immutable` for a Trunk-hashed name and `no-cache`
  otherwise, ETag = first 16 bytes of the SHA-256 in hex, 304 on a matching If-None-Match, and on
  text/html the dashboard CSP + Permissions-Policy; plus the CORS layer's vary/allow headers.
- a path without '.' outside the API prefixes gets index.html (SPA fallback).
- everything else goes to UPSTREAM unbuffered (SSE included, re-chunked).
"""
import hashlib
import http.client
import os
import re
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

DIST, UP, PORT = sys.argv[1], sys.argv[2], int(sys.argv[3])
API = ("api/", "v1/", "chat/api/", "audio-lab/api/", "image-lab/api/", "documents-lab/api/",
       "decision-lab/api/", "voice-lab/api/", "labs/api/", "transfers/api/")
CSP = ("img-src 'self' data: blob:; media-src 'self' data: blob:; font-src 'self' data:; "
       "style-src 'self' 'unsafe-inline'")
PERM = "microphone=(self), camera=(), display-capture=()"
TYPES = {".wasm": "application/wasm", ".js": "text/javascript", ".css": "text/css",
         ".html": "text/html", ".svg": "image/svg+xml", ".woff2": "font/woff2",
         ".json": "application/json", ".txt": "text/plain", ".md": "text/markdown",
         ".png": "image/png", ".ttf": "font/ttf", ".woff": "font/woff"}
CACHE = {}


def hashed(name):
    stem = name.rsplit("/", 1)[-1].rsplit(".", 1)
    if len(stem) < 2:
        return False
    s = stem[0]
    if s.endswith("_bg"):
        s = s[:-3]
    if "-" not in s:
        return False
    h = s.rsplit("-", 1)[1]
    return 12 <= len(h) <= 16 and re.fullmatch(r"[0-9a-f]+", h) is not None


def load(rel):
    if rel not in CACHE:
        p = os.path.join(DIST, rel)
        if not os.path.isfile(p):
            CACHE[rel] = None
        else:
            data = open(p, "rb").read()
            CACHE[rel] = (data, '"' + hashlib.sha256(data).digest()[:16].hex() + '"')
    return CACHE[rel]


def takes_brotli(accept):
    """web/ui/encoding.rs's rule: br with a weight above zero, named itself or through `*`."""
    star = None
    for item in accept.split(","):
        parts = item.split(";")
        coding = parts[0].strip()
        q = 1.0
        for p in parts[1:]:
            p = p.strip()
            if p[:2] in ("q=", "Q="):
                try:
                    q = float(p[2:].strip())
                except ValueError:
                    q = None
                break
        takes = q is not None and q > 0.0
        if coding.lower() == "br":
            return takes
        if coding == "*":
            star = takes
    return bool(star)


class H(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *a):
        pass

    def common(self):
        self.send_header("vary", "origin, access-control-request-method, access-control-request-headers")
        self.send_header("access-control-allow-origin", "*")
        self.send_header("access-control-expose-headers", "*")

    def static(self, rel, f):
        data, etag = f
        ext = os.path.splitext(rel)[1]
        mime = TYPES.get(ext, "application/octet-stream")
        br = load(rel + ".br")
        brotli = br is not None and takes_brotli(self.headers.get("Accept-Encoding") or "")
        if brotli:
            data, etag = br
        inm = self.headers.get("If-None-Match")
        fresh = inm is not None and any(t.strip() in (etag, "*") for t in inm.split(","))
        self.send_response(304 if fresh else 200)
        if not fresh:
            self.send_header("content-type", mime)
        self.send_header("cache-control", "public, max-age=31536000, immutable" if hashed(rel) else "no-cache")
        self.send_header("etag", etag)
        if brotli:
            self.send_header("content-encoding", "br")
        if br is not None:
            self.send_header("vary", "accept-encoding")
        if mime == "text/html":
            self.send_header("content-security-policy", CSP)
            self.send_header("permissions-policy", PERM)
        self.common()
        self.send_header("content-length", "0" if fresh else str(len(data)))
        self.end_headers()
        if not fresh and self.command != "HEAD":
            self.wfile.write(data)

    def not_found(self):
        self.send_response(404)
        self.common()
        self.send_header("content-length", "0")
        self.end_headers()

    def handle_any(self):
        path = self.path.split("?", 1)[0].lstrip("/")
        api = any(path.startswith(p) for p in API)
        if self.command in ("GET", "HEAD"):
            rel = path or "index.html"
            if rel.endswith(".br") and not api:  # an API plane's own path goes on, as in the gateway
                return self.not_found()
            f = load(rel) if ".." not in rel else None
            if f:
                return self.static(rel, f)
            if "." not in path and not api and path != "":
                return self.static("index.html", load("index.html"))
        self.forward()

    def forward(self):
        n = int(self.headers.get("Content-Length") or 0)
        body = self.rfile.read(n) if n else None
        c = http.client.HTTPConnection(UP, timeout=600)
        hdrs = {k: v for k, v in self.headers.items() if k.lower() not in ("host", "connection")}
        hdrs["Host"] = UP
        c.request(self.command, self.path, body=body, headers=hdrs)
        r = c.getresponse()
        self.send_response(r.status, r.reason)
        length = r.getheader("content-length")
        chunked = length is None and self.command != "HEAD" and r.status not in (204, 304)
        for k, v in r.getheaders():
            if k.lower() in ("transfer-encoding", "connection", "keep-alive"):
                continue
            self.send_header(k, v)
        if chunked:
            self.send_header("transfer-encoding", "chunked")
        self.end_headers()
        try:
            while True:
                b = r.read1(65536)
                if not b:
                    break
                if chunked:
                    self.wfile.write(b"%x\r\n%s\r\n" % (len(b), b))
                else:
                    self.wfile.write(b)
                self.wfile.flush()
            if chunked:
                self.wfile.write(b"0\r\n\r\n")
        except (BrokenPipeError, ConnectionResetError):
            self.close_connection = True
        finally:
            c.close()

    do_GET = do_POST = do_PUT = do_DELETE = do_PATCH = do_HEAD = do_OPTIONS = handle_any


ThreadingHTTPServer.daemon_threads = True
ThreadingHTTPServer(("127.0.0.1", PORT), H).serve_forever()
