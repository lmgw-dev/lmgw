#!/usr/bin/env bash
# Usage: scripts/drive/chat-voice-settings-setup.sh TOKEN_FILE [BASE=http://127.0.0.1:8899] [MOCK_PORT=9291]
# What scripts/drive/chat-voice-settings.json needs on a dev copy: the alias fake-echo its threads are
# made with, on the upstream fake (protocol llama_cpp) at scripts/mock-openai.py on MOCK_PORT (a dev
# copy's mock is its port + 100; start it first:
#   scripts/mock-openai.py 9291 &
# ), as scripts/chat-actions-setup.sh makes them, never a real provider; and the Chat's voice settings the
# drive starts from: no text-to-speech model and no reply language of the Chat's own (both then follow
# Realtime and the spoken language, which is what the drive checks). Checks that Realtime's
# text-to-speech model, which the Chat then inherits, is a local audio row: the voice box reads its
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
    sys.exit(f"Realtime speaks with {tts!r}, not a local text-to-speech row: the drive needs a dev "
             "copy whose Realtime voice cascade has one (the Chat inherits it)")
print(f"the Chat inherits Realtime text to speech: {tts} (a local row)")
' "$(get /api/settings-full)" "$(get /api/models/full)"

op upstream_set "{\"action\":\"create\",\"name\":\"fake\",\"protocol\":\"llama_cpp\",\"base_url\":\"http://127.0.0.1:$PORT/v1\"}"
op model_set '{"action":"create","alias":"fake-echo","upstream":"fake","upstream_model":"triage"}'
op settings_set '{"chat_tts_alias":"","chat_voice_reply_language":""}'
