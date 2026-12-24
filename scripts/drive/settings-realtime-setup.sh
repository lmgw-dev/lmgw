#!/usr/bin/env bash
# Usage: scripts/drive/settings-realtime-setup.sh TOKEN_FILE [BASE=http://127.0.0.1:8899] [MOCK_PORT=9291]
# What scripts/drive/settings-realtime.json needs on a dev copy: an upstream realtime-drive-up (protocol
# openai) on scripts/mock-openai.py at MOCK_PORT (a dev copy's mock is its port + 100; start it first:
#   scripts/mock-openai.py 9291 &
# ), never a real provider, and the chat alias `brain` on it, which the drive writes into the model map
# (the gateway refuses a map entry that names no alias it serves; its whisper-1 entry names Realtime's own
# speech-to-text model, which must be set). Checks that Realtime's text-to-speech
# model is a local audio row (a dev copy of an install that has one): the voice box reads that row's
# voices from lmgw's own catalog, without starting it. A fresh instance has none and cannot get one
# offline, so it is refused here. Idempotent: an upstream or alias of that name is left as it is.
# It writes only to the dev instance TOKEN_FILE belongs to (scripts/drive/lib-dev-only.sh: one that
# scripts/dev-copy.sh copy or fresh made), and only once the check above has passed.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/lib-dev-only.sh"

TOKEN_FILE="${1:?the token file of the dev copy (<dir>.token)}"
BASE="${2:-http://127.0.0.1:8899}"
PORT="${3:-9291}"
dev_only "$TOKEN_FILE" "$BASE"
TOKEN="$(cat "$TOKEN_FILE")"

op() { # op OP JSON; "already there" is fine
    local out
    out="$(curl -sS -X POST "$BASE/api/op/$1" \
        -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' -d "$2")"
    case "$out" in
    *'"code":"name_taken"'*) echo "$1: already there" ;;
    *'"ok":true'*) echo "$1: ok" ;;
    *) echo "$1 failed: $out" >&2; exit 1 ;;
    esac
}
get() { curl -sS "$BASE$1" -H "Authorization: Bearer $TOKEN"; }

python3 -c '
import json, sys
settings, models = json.loads(sys.argv[1]), json.loads(sys.argv[2])
tts = settings["realtime"].get("tts_alias") or ""
rows = [r["model"] for r in models.get("audio", []) if r["model"].get("task") == "tts"]
if not any(tts.endswith("/" + r["model_id"]) for r in rows):
    sys.exit(f"Realtime speaks with {tts!r}, not a local text-to-speech row: the drive "
             "needs a dev copy whose Realtime voice cascade has one")
asr = settings["realtime"].get("asr_alias") or ""
if not asr:
    sys.exit("Realtime has no speech-to-text model: the drive maps whisper-1 to it")
print(f"Realtime text to speech: {tts} (a local row), speech to text: {asr}")
' "$(get /api/settings-full)" "$(get /api/models/full)"

op upstream_set "{\"action\":\"create\",\"name\":\"realtime-drive-up\",\"protocol\":\"openai\",\"base_url\":\"http://127.0.0.1:$PORT/v1\"}"
op model_set '{"action":"create","alias":"brain","upstream":"realtime-drive-up","upstream_model":"brain"}'
