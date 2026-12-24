#!/usr/bin/env bash
# Usage: scripts/drive/upstreams-demo-setup.sh TOKEN_FILE [BASE=http://127.0.0.1:8899] [MOCK_PORT=9291]
# The two upstreams scripts/drive/upstreams-split.json selects, on a dev copy or a dev instance:
# openai-quota-demo (protocol openai on a host that is not OpenAI's, which upstreams-fake.js makes out
# of quota) and llama-router-demo (protocol llama_cpp, which upstreams-fake.js gives a router's
# /props facts). Both point at scripts/mock-openai.py on MOCK_PORT (start it first:
#   scripts/mock-openai.py 9291 &
# ), never at a real provider. Idempotent: an upstream of that name is left as it is.
# It writes only to the dev instance TOKEN_FILE belongs to (scripts/drive/lib-dev-only.sh: one that
# scripts/dev-copy.sh copy or fresh made).
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/lib-dev-only.sh"

TOKEN_FILE="${1:?the token file of the dev instance (<dir>.token)}"
BASE="${2:-http://127.0.0.1:8899}"
PORT="${3:-9291}"
dev_only "$TOKEN_FILE" "$BASE"
TOKEN="$(cat "$TOKEN_FILE")"

op() { # op NAME JSON -> prints the answer; "already there" is fine
    local out
    out="$(curl -sS -X POST "$BASE/api/op/$1" \
        -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' -d "$2")"
    case "$out" in
    *'"code":"name_taken"'*) echo "$1: already registered" ;;
    *'"ok":true'*) echo "$1: ok" ;;
    *) echo "$1 failed: $out" >&2; exit 1 ;;
    esac
}

op upstream_set "{\"action\":\"create\",\"name\":\"openai-quota-demo\",\"protocol\":\"openai\",\"base_url\":\"http://127.0.0.1:$PORT/v1\"}"
op upstream_set "{\"action\":\"create\",\"name\":\"llama-router-demo\",\"protocol\":\"llama_cpp\",\"base_url\":\"http://127.0.0.1:$PORT\"}"
