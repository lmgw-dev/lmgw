#!/usr/bin/env python3
# Usage: scripts/leak-listener.py [PORT=9299]
"""Records every request that reaches it; GET /hits lists the paths as JSON.

PORT 0 binds a free port of the kernel's choosing; the first line on stdout is
always "listening on 127.0.0.1:<port>", printed once the socket listens, so a
caller reads the port it got instead of picking one and releasing it.

The target of the "leak" URLs in scripts/drive/chat-security.json: a dashboard
that fetches a remote resource on its own (a Mermaid label image, CSS url())
shows up in /hits. CORS is open so the driven page can read /hits itself.
"""
import json
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HITS = []


class H(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/hits":
            body = json.dumps(HITS).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
        else:
            HITS.append(self.path)
            body = b""
            self.send_response(404)
        self.send_header("Access-Control-Allow-Origin", "*")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


server = ThreadingHTTPServer(("127.0.0.1", int(sys.argv[1]) if len(sys.argv) > 1 else 9299), H)
print(f"listening on 127.0.0.1:{server.server_address[1]}", flush=True)
server.serve_forever()
