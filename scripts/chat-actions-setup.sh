#!/usr/bin/env bash
# Usage: scripts/chat-actions-setup.sh OWNER_TOKEN BASE MOCK_PORT DATA_DIR
# Registers the fake upstream (scripts/mock-openai.py, started separately with
#   ECHO=1 STREAM_DELAY=0.02 scripts/mock-openai.py 9291 &
# ) and the alias `fake-echo` on a dev instance, so the Chat streams replies
# without a GPU. Idempotent: an existing upstream/alias is left as it is.
# The upstream is a `llama_cpp` one, because only that (or Anthropic) route
# takes the assistant prefill the Chat's Continue sends. Used by
# scripts/drive/chat-actions.json.
set -euo pipefail

TOKEN="${1:?owner token (the log line of the dev instance)}"
BASE="${2:?the address of the dev instance, e.g. http://127.0.0.1:8899}"
PORT="${3:?the port of the mock, e.g. 9291}"
DATA="${4:?the data dir of the dev instance, its LMGW_DATA_DIR}"
# Before the first request: BASE is the dev instance whose data dir is DATA, never production
# (scripts/seed_guard.py says how; it prints the loopback address it checked, used from here on).
BASE="$(python3 "$(dirname "$0")/seed_guard.py" "$BASE" "$TOKEN" "$DATA/lmgw.sqlite")"

op() { # op NAME JSON -> prints the answer; "already there" is fine
    local out
    out="$(curl -sS --noproxy '*' -X POST "$BASE/api/op/$1" \
        -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' -d "$2")"
    case "$out" in
    # The gateway refuses a duplicate name with the code name_taken (its sentence names the
    # row: "An upstream named 'fake' exists already: pick another name").
    *'"code":"name_taken"'*) echo "$1: already registered" ;;
    *'"ok":true'*) echo "$1: $out" ;;
    *) echo "$1 failed: $out" >&2; exit 1 ;;
    esac
}

op upstream_set "{\"action\":\"create\",\"name\":\"fake\",\"protocol\":\"llama_cpp\",\"base_url\":\"http://127.0.0.1:$PORT/v1\"}"
op model_set '{"action":"create","alias":"fake-echo","upstream":"fake","upstream_model":"triage"}'
