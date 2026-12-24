#!/usr/bin/env bash
# Usage: scripts/drive/api-ref-setup.sh TOKEN_FILE [BASE=http://127.0.0.1:8899] [MOCK_PORT=9291]
# The alias scripts/drive/api-ref.json streams a chat completion to from the API reference's tester:
# `mock-chat`, on the upstream `fake` (protocol llama_cpp, the one scripts/chat-actions-setup.sh and
# scripts/knowledge-setup.sh register too), which points at scripts/mock-openai.py on MOCK_PORT
# (start it first, at its default pace, so the stream lasts long enough to be stopped:
#   scripts/mock-openai.py 9291 &
# ), never at a real provider. Idempotent: an upstream or alias of that name is left as it is.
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
    *UNIQUE* | *"exists already"*) echo "$1: already registered" ;;
    *'"ok":true'*) echo "$1: ok" ;;
    *) echo "$1 failed: $out" >&2; exit 1 ;;
    esac
}

op upstream_set "{\"action\":\"create\",\"name\":\"fake\",\"protocol\":\"llama_cpp\",\"base_url\":\"http://127.0.0.1:$PORT/v1\"}"
op model_set '{"action":"create","alias":"mock-chat","upstream":"fake","upstream_model":"triage"}'
