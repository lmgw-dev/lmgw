#!/usr/bin/env bash
# Usage: scripts/drive/traffic-hold-setup.sh TOKEN_FILE KEY_FILE [BASE=http://127.0.0.1:8899] [MOCK_PORT=9291]
# What scripts/drive/traffic-hold.json sends its requests through, on a dev copy or a dev instance: an
# upstream hold-mock-up (protocol openai) on scripts/mock-openai.py at MOCK_PORT (start it first:
#   scripts/mock-openai.py 9291 &
# ), never a real provider; an alias hold-mock on it; and a client key, written to KEY_FILE (mode 600)
# for the drive's --var KEY=…. Idempotent: an upstream or alias of that name is left as it is, and a
# KEY_FILE that is there already is kept (delete it with the copy: it is a key of that copy).
# It writes only to the dev instance TOKEN_FILE belongs to (scripts/drive/lib-dev-only.sh: one that
# scripts/dev-copy.sh copy or fresh made).
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/lib-dev-only.sh"

TOKEN_FILE="${1:?the token file of the dev instance (<dir>.token)}"
KEY_FILE="${2:?where the client key goes}"
BASE="${3:-http://127.0.0.1:8899}"
PORT="${4:-9291}"
dev_only "$TOKEN_FILE" "$BASE"
TOKEN="$(cat "$TOKEN_FILE")"

post() { # post OP JSON -> the answer
    curl -sS -X POST "$BASE/api/op/$1" \
        -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' -d "$2"
}
op() { # op OP JSON; "already there" is fine
    local out
    out="$(post "$1" "$2")"
    case "$out" in
    *'"code":"name_taken"'*) echo "$1: already there" ;;
    *'"ok":true'*) echo "$1: ok" ;;
    *) echo "$1 failed: $out" >&2; exit 1 ;;
    esac
}

op upstream_set "{\"action\":\"create\",\"name\":\"hold-mock-up\",\"protocol\":\"openai\",\"base_url\":\"http://127.0.0.1:$PORT/v1\"}"
UP_ID="$(curl -sS "$BASE/api/upstreams" -H "Authorization: Bearer $TOKEN" | python3 -c '
import json, sys
d = json.load(sys.stdin); d = d.get("upstreams", d) if isinstance(d, dict) else d
print(next(u["id"] for u in d if u["name"] == "hold-mock-up"))')"
op alias_set "{\"action\":\"create\",\"alias\":\"hold-mock\",\"upstream_id\":$UP_ID,\"upstream_model\":\"hold-mock\"}"

if [ -s "$KEY_FILE" ]; then
    echo "key_create: kept $KEY_FILE"
else
    out="$(post key_create "{\"name\":\"hold-drive-$(date +%s)\",\"kind\":\"client\"}")"
    (umask 077 && printf '%s' "$out" | python3 -c 'import json, sys; print(json.load(sys.stdin)["key"])' >"$KEY_FILE") \
        || { echo "key_create failed: $out" >&2; exit 1; }
    echo "key_create: ok ($KEY_FILE)"
fi
