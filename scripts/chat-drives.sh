#!/usr/bin/env bash
# Usage: scripts/chat-drives.sh [--matrix] [--webkit] [--voice] [--only NAME[,NAME…]] [--addr HOST:PORT]
#                               [--mock-port N] [--shots DIR] [--dsf SCALE]
# Runs the 23 chat-branch UI drives in sequence on ONE fresh dev instance (scratch data dir,
# mock upstream, leak listener), prints a PASS/FAIL table, exits non-zero on any FAIL. Everything
# it starts is stopped by pid/process group on exit and its scratch dir (data, Chrome profiles) removed.
# --matrix runs `ui-matrix.py --routes all`, --webkit runs webkit-check.py on the chat routes, the narrow
# window's drive (scripts/drive/chat-narrow.json: WebKit at 125 %, the Chat's drawers, D37) and the streaming
# reply's scroll drive (scripts/drive/chat-stream-scroll.json: the pane stays at the end) and its wheel drive
# (scripts/drive/chat-stream-wheel.json: the wheel turned up while it streams lets go of the end), after the drives.
# --voice adds the voice panel's drives that need no model (an in-page bound session, scripts/realtime-mock.js,
# and a fake microphone; muted): chat-voice-panel, chat-voice-reasoning, chat-voice-viz. The panel and reasoning
# drives need target/chat-voice/fixtures/voice-de.js (scripts/drive/make-voice-fixtures.py, once, on a gateway
# with a TTS); without it they are SKIP, said.
# --shots DIR keeps each drive's {"shot"} PNGs and its log (drive.log) under DIR/<drive>/ (keep it under target/); --dsf SCALE
# runs the drives at that interface scale in a 1440x900 window (the CSS viewport is 1440/SCALE x
# 900/SCALE), e.g. --dsf 1.25 for the 125 % the app runs at.
# LMGW_CONTAINER_PREFIX (default lmgw-dev, shared by every dev instance started without it) is the
# instance's container prefix and the one the drives' --podman-guard watches; give a run its own.
# The instance listens on a free port of 127.0.0.1 (--addr names one); chat-voice-render's seed
# (chat-voice-seed.py) takes it there, as it checks that the gateway's data dir is the scratch one.
set -euo pipefail
cd "$(dirname "$0")/.."

MATRIX=0 WEBKIT=0 VOICE=0 ONLY="" ADDR="" MOCK_PORT="" SHOTS="" DSF=""
while [ $# -gt 0 ]; do
    case "$1" in
    --matrix) MATRIX=1 ;;
    --webkit) WEBKIT=1 ;;
    --voice) VOICE=1 ;;
    --only) ONLY="$2"; shift ;;
    --addr) ADDR="$2"; shift ;;
    --mock-port) MOCK_PORT="$2"; shift ;;
    --shots) SHOTS="$(realpath -m "$2")"; shift ;;
    --dsf) DSF="$2"; shift ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
    esac
    shift
done

free_port() { python3 -c 'import socket;s=socket.socket();s.bind(("127.0.0.1",0));print(s.getsockname()[1])'; }
# Two runs at once, from one worktree or two: the ports are picked and the gateway and its mock
# started under one lock of the user's, not of the tree (held until both answer as this run's own),
# so two runs never pick the same free port and the second's gateway never fails to bind while the
# first's answers its waits. Children get the lock's fd closed.
mkdir -p target
exec 8> "${XDG_RUNTIME_DIR:-/tmp}/lmgw-chat-drives-port.lock"
flock 8
[ -n "$ADDR" ] || ADDR="127.0.0.1:$(free_port)"
[ -n "$MOCK_PORT" ] || MOCK_PORT="$(free_port)"
BASE="http://$ADDR"

WORK="$(mktemp -d -p /tmp lmgw-drives-XXXX)"
export TMPDIR="$WORK" # Chrome profiles of ui-drive/ui-matrix land here and go with it
PIDS=()
start() { # start LOGNAME CMD… : own session so the whole group can be stopped by its pid
    local log="$1"; shift
    setsid "$@" >"$WORK/$log.log" 2>&1 8>&- &
    PIDS+=("$!")
    LAST_PID=$!
}
stop_pid() {
    local p="$1"
    kill -TERM -- "-$p" 2>/dev/null || kill -TERM "$p" 2>/dev/null || true
    for _ in $(seq 1 50); do kill -0 "$p" 2>/dev/null || return 0; sleep 0.1; done
    kill -KILL -- "-$p" 2>/dev/null || true
}
cleanup() {
    local p
    for p in "${PIDS[@]:-}"; do [ -n "$p" ] && stop_pid "$p"; done
    rm -rf "$WORK"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

wait_http() { # URL
    for _ in $(seq 1 600); do curl -s -o /dev/null "$1" && return 0; sleep 0.5; done
    echo "timed out waiting for $1" >&2; return 1
}

MOCK_CONF=""
start_mock() { # STREAM_DELAY [VAR=VALUE…]: the mock's environment beside ECHO=1 (a VAR here wins)
    MOCK_CONF="$*"
    local delay="$1"; shift
    start mock env ECHO=1 EMBED_DIMS=64 STREAM_DELAY="$delay" "$@" python3 scripts/mock-openai.py "$MOCK_PORT"
    MOCK_PID=$LAST_PID
    wait_http "http://127.0.0.1:$MOCK_PORT/v1/models"
}
mock_as() { # STREAM_DELAY [VAR=VALUE…]: restart the mock on the same port unless it runs so already
    [ "$*" = "$MOCK_CONF" ] && return 0
    stop_pid "$MOCK_PID"
    start_mock "$@"
}

LMGW_DATA_DIR="$WORK/data" start gateway scripts/dev-instance.sh "$ADDR"
wait_http "$BASE/api/session"
TOKEN="$(sed 's/\x1b\[[0-9;]*m//g' "$WORK/gateway.log" | grep -o 'lmgw-owner-[0-9a-f]*' | head -1)"
[ -n "$TOKEN" ] || { echo "no owner token in the gateway log:"; tail -20 "$WORK/gateway.log"; exit 1; }
# Its own answer: the owner bearer from this run's log opens the admin plane of this run's gateway only.
curl -fsS -o /dev/null -m 10 "$BASE/api/upstreams" -H "Authorization: Bearer $TOKEN" \
    || { echo "the gateway on $ADDR is not this run's (it refuses this run's owner bearer):"; tail -20 "$WORK/gateway.log"; exit 1; }

start_mock 0.02
flock -u 8
exec 8>&-
# chat-security.json's leak listener (--var LEAK): it binds a free port itself and prints it, so two runs
# at once each have their own and nothing can take the port between a pick and the bind. Stopped with
# the rest by cleanup.
start leak python3 scripts/leak-listener.py 0
LEAK_PID=$LAST_PID
LEAK_PORT=""
for _ in $(seq 1 100); do
    LEAK_PORT="$(sed -n 's/^listening on 127\.0\.0\.1:\([0-9][0-9]*\)$/\1/p' "$WORK/leak.log")"
    [ -n "$LEAK_PORT" ] || ! kill -0 "$LEAK_PID" 2>/dev/null && break
    sleep 0.1
done
[ -n "$LEAK_PORT" ] || { echo "the leak listener did not start:"; cat "$WORK/leak.log"; exit 1; }
# Its own answer: /hits lists the paths it recorded as a JSON array (the mock answers /hits with 404).
curl -fsS -m 5 "http://127.0.0.1:$LEAK_PORT/hits" \
    | python3 -c 'import json, sys; sys.exit(not isinstance(json.load(sys.stdin), list))' 2>/dev/null \
    || { echo "127.0.0.1:$LEAK_PORT/hits is not the leak listener's list:"; cat "$WORK/leak.log"; exit 1; }

scripts/chat-actions-setup.sh "$TOKEN" "$BASE" "$MOCK_PORT" "$WORK/data" >/dev/null
scripts/knowledge-setup.sh "$TOKEN" "$BASE" "$MOCK_PORT" "$WORK/data" >/dev/null
op() { curl -fsS -X POST "$BASE/api/op/$1" -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' -d "$2" >/dev/null; }
UP_ID="$(curl -sS "$BASE/api/upstreams" -H "Authorization: Bearer $TOKEN" | python3 -c '
import json,sys
d=json.load(sys.stdin); d=d.get("upstreams",d) if isinstance(d,dict) else d
print(next(u["id"] for u in d if u["name"]=="fake"))')"
# chat-attachments.json: a text-only and a vision alias (vision is its own key, not derived from the modalities)
op alias_set "{\"action\":\"create\",\"alias\":\"fake-novision\",\"upstream_id\":$UP_ID,\"upstream_model\":\"triage\",\"capabilities_override\":{\"capabilities\":{\"task\":\"chat\",\"vision\":false,\"input_modalities\":[\"text\"]}}}"
op alias_set "{\"action\":\"create\",\"alias\":\"fake-vision\",\"upstream_id\":$UP_ID,\"upstream_model\":\"triage\",\"capabilities_override\":{\"capabilities\":{\"task\":\"chat\",\"vision\":true,\"input_modalities\":[\"text\",\"image\"]}}}"
op settings_set '{"chat_pdf_mode":"ask"}'

DRIVES=(chat-render chat-toast chat-actions chat-sampling chat-folders chat-ongoing chat-live chat-search chat-knowledge knowledge
    chat-attachments chat-export chat-security chat-leave-midstream key-scope-editor key-scope-create-deny
    chat-voice-render chat-profiles-discard chat-stream-return chat-notices chat-morph chat-pending chat-variants)
VOICE_FIXTURES=target/chat-voice/fixtures/voice-de.js
[ "$VOICE" = 1 ] && DRIVES+=(chat-voice-panel chat-voice-reasoning chat-voice-viz)
declare -A RESULT
FAILS=0
for d in "${DRIVES[@]}"; do
    if [ -n "$ONLY" ] && [[ ",$ONLY," != *",$d,"* ]]; then continue; fi
    case "$d" in
    chat-leave-midstream) mock_as 4 ;; # a slow stream
    # A model that reads its prompt for 5 s, then 2 tokens a second.
    chat-stream-return | chat-notices) mock_as 0.5 PREFILL_DELAY=5 ;;
    *) mock_as 0.02 ;;
    esac
    if [ "$d" = chat-voice-render ]; then # spoken turns, written into the scratch database
        if ! seeded="$(python3 scripts/chat-voice-seed.py "$BASE" "$TOKEN" "$WORK/data/lmgw.sqlite" fake-echo 2>&1)"; then
            RESULT[$d]=SKIP
            echo "$d: SKIP (its seed refused: ${seeded##*$'\n'})"
            continue
        fi
    fi
    if [ "$d" = chat-notices ]; then # a server that answers and one that cannot be reached
        op mcp_server_set "{\"action\":\"create\",\"name\":\"notes\",\"transport\":\"stdio\",\"command\":\"python3\",\"args\":\"$PWD/scripts/mock-mcp.py\",\"tool_prefix\":\"notes\"}"
        op mcp_server_set '{"action":"create","name":"down","transport":"http","url":"http://127.0.0.1:9/mcp","tool_prefix":"down"}'
    fi
    EXTRA=()
    case "$d" in
    chat-voice-panel | chat-voice-reasoning)
        if [ ! -f "$VOICE_FIXTURES" ]; then
            RESULT[$d]=SKIP
            echo "$d: SKIP ($VOICE_FIXTURES is missing: scripts/drive/make-voice-fixtures.py makes it)"
            continue
        fi
        EXTRA+=(--mute-audio) ;;
    chat-voice-viz) EXTRA+=(--mute-audio) ;;
    # Its Discard steps need the save of the edited built-in refused.
    chat-profiles-discard) EXTRA+=(--block-writes) ;;
    chat-security) EXTRA+=(--var "LEAK=$LEAK_PORT") ;;
    esac
    if [ -n "$SHOTS" ]; then mkdir -p "$SHOTS/$d"; EXTRA+=(--shots "$SHOTS/$d"); fi
    if [ -n "$DSF" ]; then
        EXTRA+=(--dsf "$DSF" --size "$(python3 -c 'import sys;s=float(sys.argv[1]);print(f"{round(1440/s)}x{round(900/s)}")' "$DSF")")
    fi
    if python3 scripts/ui-drive.py "scripts/drive/$d.json" --token "$TOKEN" --base "$BASE" \
        --podman-guard "${LMGW_CONTAINER_PREFIX:-lmgw-dev}" "${EXTRA[@]}" \
        >"$WORK/drive-$d.log" 2>&1; then RESULT[$d]=PASS; else RESULT[$d]=FAIL; FAILS=$((FAILS + 1)); fi
    echo "$d: ${RESULT[$d]}"
    if [ -n "$SHOTS" ]; then cp "$WORK/drive-$d.log" "$SHOTS/$d/drive.log"; fi
    if [ "${RESULT[$d]}" = FAIL ]; then
        mkdir -p target/drive-logs; cp "$WORK/drive-$d.log" "target/drive-logs/$d.log"
        grep -m 8 -E 'FAIL|panicked' "$WORK/drive-$d.log" | sed 's/^/    /'
    fi
done

for x in matrix webkit narrow stream wheel; do
    [ "$x" = matrix ] && [ "$MATRIX" = 0 ] && continue
    [ "$x" != matrix ] && [ "$WEBKIT" = 0 ] && continue
    # A long answer with a code block, streamed: the pane must not jump while it grows.
    # The same answer for the wheel turned up while it streams.
    case "$x" in stream | wheel) mock_as 0.03 ECHO=0 STREAM_TOKENS=300 ;; esac
    case "$x" in
    matrix) cmd=(python3 scripts/ui-matrix.py --routes all --token "$TOKEN" --base "$BASE") ;;
    webkit) cmd=(python3 scripts/webkit-check.py --backend broadway --shots "${SHOTS:-$WORK}/webkit" --token "$TOKEN"
        --base "$BASE" --routes /chat,/knowledge,/usage/keys,/settings/chat) ;;
    # exit 2 when an expect failed
    narrow) cmd=(python3 scripts/webkit-check.py --backend broadway --zoom 1.25 --drive scripts/drive/chat-narrow.json
        --shots "${SHOTS:-$WORK}/narrow" --token "$TOKEN" --base "$BASE") ;;
    stream) cmd=(python3 scripts/webkit-check.py --backend broadway --drive scripts/drive/chat-stream-scroll.json
        --shots "${SHOTS:-$WORK}/stream" --token "$TOKEN" --base "$BASE") ;;
    wheel) cmd=(python3 scripts/webkit-check.py --backend broadway --drive scripts/drive/chat-stream-wheel.json
        --shots "${SHOTS:-$WORK}/wheel" --token "$TOKEN" --base "$BASE") ;;
    esac
    if "${cmd[@]}" >"target/drive-logs-$x.log" 2>&1; then RESULT[$x]=PASS; else RESULT[$x]=FAIL; FAILS=$((FAILS + 1)); fi
    tail -5 "target/drive-logs-$x.log"
done

echo
printf '%-26s %s\n' DRIVE RESULT
for d in "${DRIVES[@]}" matrix webkit narrow stream wheel; do
    [ -n "${RESULT[$d]:-}" ] && printf '%-26s %s\n' "$d" "${RESULT[$d]}"
done
echo "$FAILS FAIL"
# A SKIP is not a FAIL, but it is said above.
[ "$FAILS" -eq 0 ]
