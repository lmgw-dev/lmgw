#!/usr/bin/env bash
# Usage: scripts/drive/mcp-split-setup.sh TOKEN_FILE [BASE=http://127.0.0.1:8899]
# The MCP server scripts/drive/mcp-split.json selects, on a dev copy or a dev instance: notes-demo, a
# stdio server running this checkout's scripts/mock-mcp.py (three tools, nothing stored, no network),
# enabled. An empty instance has no such row. A dev copy has one only when production has it, and
# then switched off (scripts/dev-copy.sh copy disables every MCP row). Run this once before the
# drive: it creates the row, or enables a row of that name that runs a scripts/mock-mcp.py (pointing
# it at this checkout's), and refuses, with a non-zero exit, a row of that name that runs anything
# else: that one is left as it is and never enabled. Idempotent.
# It writes only to the dev instance TOKEN_FILE belongs to (scripts/drive/lib-dev-only.sh: one that
# scripts/dev-copy.sh copy or fresh made).
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/lib-dev-only.sh"

TOKEN_FILE="${1:?the token file of the dev instance (<dir>.token)}"
BASE="${2:-http://127.0.0.1:8899}"
dev_only "$TOKEN_FILE" "$BASE"
MOCK="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/mock-mcp.py"

exec python3 -I - "$TOKEN_FILE" "$BASE" "$MOCK" <<'PY'
import json
import os
import shlex
import sys
import urllib.error
import urllib.request

token_file, base, mock = sys.argv[1:4]
token = open(token_file).read().strip()
NAME = "notes-demo"
# No proxy from the environment: the instance is on this machine.
http = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def call(method, path, body=None):
    req = urllib.request.Request(base + path, method=method,
                                 data=None if body is None else json.dumps(body).encode(),
                                 headers={"Authorization": f"Bearer {token}",
                                          "Content-Type": "application/json"})
    try:
        with http.open(req, timeout=30) as r:
            return json.load(r)
    except urllib.error.HTTPError as e:
        return {"http_status": e.code, "body": e.read().decode(errors="replace")}


def op(body):
    out = call("POST", "/api/op/mcp_server_set", body)
    if out.get("ok") is not True:
        sys.exit(f"mcp_server_set {body['action']} failed: {json.dumps(out)}")
    return out


listing = call("GET", "/api/mcp-servers")
if "mcp_servers" not in listing:
    sys.exit(f"reading the MCP servers failed: {json.dumps(listing)}")
row = next((s for s in listing["mcp_servers"] if s["name"] == NAME), None)

if row is None:
    op({"action": "create", "name": NAME, "transport": "stdio", "command": "python3",
        "args": shlex.quote(mock), "enabled": True})
    print(f"mcp_server_set: {NAME} created, enabled, running {mock}")
    sys.exit(0)

args = [a for a in (row.get("args") or "").split("\n") if a]
is_mock = (row.get("transport") == "stdio" and not row.get("container_image") and not row.get("url")
           and os.path.basename(row.get("command") or "") in ("python3", "python")
           and len(args) == 1 and os.path.basename(args[0]) == "mock-mcp.py"
           and os.path.basename(os.path.dirname(args[0])) == "scripts")
if not is_mock:
    what = row.get("container_image") or row.get("url") or " ".join([row.get("command") or ""] + args)
    sys.exit(f"refusing: the {row.get('transport')} MCP server {NAME} (id {row['id']}) runs {what!r}, "
             "not a scripts/mock-mcp.py, so it is not enabled; rename or delete that row, or use a "
             "copy without it")
if row.get("enabled") and row.get("command") == "python3" and args == [mock]:
    print(f"mcp_server_set: {NAME} (id {row['id']}) already enabled, running {mock}")
    sys.exit(0)
op({"action": "update", "id": row["id"], "command": "python3", "args": shlex.quote(mock),
    "enabled": True})
print(f"mcp_server_set: {NAME} (id {row['id']}) enabled, running {mock}")
PY
