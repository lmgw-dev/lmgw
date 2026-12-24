#!/usr/bin/env bash
# Every route of the dashboard as a screenshot, plus the layout matrix's verdict, in one command.
#
# Usage: scripts/ui-shots.sh <out-dir> [--routes all|extra|full|/a,/b] [--runs dark-1152,dark-2048,dark-800,light-1152] [--keep]
#                            [--with-model ROW]
#
# Makes a dev copy of production's database (scripts/dev-copy.sh: read-only backup, GPU hold on, no model
# can load, nothing opens on the desktop: headless Chrome only), starts it through the build slot, runs
# scripts/ui-matrix.py once per run at 125 % scale with the app window's classic
# scrollbars (--tauri), stops the instance and deletes the copy on every exit path. The copy is offline
# (dev-copy.sh copy's default: every upstream row points at the copy's port + 100 with the key dev-copy,
# the MCP servers are off), so no page reaches a cloud provider, an MCP server or production; this script
# runs scripts/mock-openai.py on that port for the whole run, so the upstream rows list a small catalog
# (MODELS below, in each protocol's shape) as production's list theirs, rather than reading unreachable.
# The mock's request log is counted into one line at the end ("mock: N model listings"), and the mock is
# stopped by its PID on every exit path. The copy still holds production's other data (the gateway's own
# keys among it), so it never stays unless --keep.
#
# --routes   full (the default here) = ui-matrix's `all` plus `extra` (settings categories, one editor per
#            model class, upstream/MCP/key/traffic/benchmark/build details, chat profiles, a text chat
#            thread, the other labs ...). {name} routes get one real id from the copy through the admin API
#            (ui-matrix.py FILLERS); a kind the data has no row of is skipped with a printed note, so ids
#            are never hard-coded. Also: all | extra | a comma list of paths.
# --runs     dark-1152 (1152x768), dark-2048 (2048x1152), dark-800 (800x600), light-1152 (1152x768); each
#            run stores its theme by an init script (the app follows the system's otherwise) and FAILs when
#            the page is not in it.
#            The sizes are CSS pixels: ui-matrix's --dsf 1.25 keeps them and scales the device pixels, so a
#            1152x768 run's shots are 1440x960 px. The same page in webkit-check.py, whose --sizes are the
#            window's and whose --zoom divides them, is --sizes 1440x960 --zoom 1.25. A 2048x1152 run takes about 12 min
#            and the whole default set about 25 min: start it through scripts/long-run.sh.
# --keep     leave the instance and the copy running; prints the dir, the address and how to stop it.
# --with-model ROW  the pages with a local model RUNNING (the matrix otherwise never has one: the Overview's
#            Running table, the Models list's state): in the copy only, the chat row ROW gets context 16384,
#            reasoning off and no idle unload (idle_seconds 0, so a run of any length keeps it up) before its
#            first start, the copy's GPU hold is released, and before every run the row's container is
#            started (a no-op while it is up); the run then checks it is still the one up. At the end, on every
#            exit path a signal can be caught on (a second Ctrl-C or TERM during the cleanup is ignored, so
#            it cannot cut it short), the row's idle unload is put back as it was, the container is stopped
#            and the copy's hold put back before the copy stops; with --keep the idle unload is put back
#            too (so the model unloads once it idles), the hold stays released, and the last line says in
#            capitals that a model stays loaded. Use the
#            smallest chat row the copy has (a model of about 1B parameters), its id passed as ROW, with
#            routes that show it:
#              scripts/long-run.sh target/shots.log scripts/ui-shots.sh <out-dir> --with-model ROW \
#                --routes /,/models,/models/local/ROW
#            It loads nothing when production's own GPU hold is on (the card is in use elsewhere): it asks
#            scripts/dev-copy.sh may-load right after the copy is made and refuses with its sentence. That
#            answer is production's hold as it was at copy time: a hold switched on during the run is not
#            seen yet. Production's own hold and models are never touched: only the copy's database changes.
# A SIGKILL (or a crash of this script) skips the cleanup: the copy then keeps running, with its hold
# released and, under --with-model, the model up with no idle unload (idle_seconds 0) until it is stopped. Stop it and its containers with
# `scripts/dev-copy.sh stop target/ui-shots-<hash>`, kill its mock (scripts/mock-openai.py on the copy's
# port + 100) by its pid, then delete the copy (the refusal below names every file).
#
# Output: <out-dir>/<run>/<slug>.png (slug = route with / ? = as _, "overview" for /), <out-dir>/<run>/matrix.json
# (every measurement) and matrix.log (ui-matrix's output). One summary line per run, then its FAIL lines.
# Exit status: 0 only when every run had 0 FAIL and no container of the instance changed (the guard's
# notes, for the gateway's image-reading throwaways, are printed and pass).
# Stop a run started in the background with TERM (or through long-run.sh): a script a non-interactive
# shell starts with & has INT ignored, so kill -INT does nothing; Ctrl-C on a foreground run works.
#
# The copy lives in target/ui-shots-<hash of the out dir>, with container prefix lmgw-shots-<hash>, so two
# runs with different out dirs can go at once; it refuses to start when that dir exists (the same out dir
# is already running, or a --keep copy is still there: stop it first). The port is the first one of
# 127.0.0.1:8920-8959 that is free together with its mock's (+100), picked and started under a lock, so
# two starts do not pick the same one.
# Never touches production's gateway or containers. Chrome profiles under /tmp (RAM) are removed by
# ui-matrix itself, also when it is interrupted here.
set -euo pipefail
cd "$(dirname "$0")/.."
root="$PWD"

usage() { sed -n '4,5p' "$0" >&2; exit 2; }

out="" routes="full" runs="dark-1152,dark-2048,dark-800,light-1152" keep=0 with_model=""
while [ $# -gt 0 ]; do
    case "$1" in
        --routes) routes="${2:?--routes needs a value}"; shift 2 ;;
        --runs) runs="${2:?--runs needs a value}"; shift 2 ;;
        --keep) keep=1; shift ;;
        --with-model) with_model="${2:?--with-model needs a chat row id}"; shift 2 ;;
        -h|--help) usage ;;
        -*) echo "unknown option $1" >&2; usage ;;
        *) [ -z "$out" ] || usage; out="$1"; shift ;;
    esac
done
[ -n "$out" ] || usage
case "$with_model" in ""|*[!0-9]*) [ -z "$with_model" ] || { echo "--with-model wants a row id (a number), not '$with_model'" >&2; exit 2; } ;; esac
out="$(realpath -m "$out")"

# run name -> "size [light]"
run_spec() {
    case "$1" in
        dark-1152) echo "1152x768" ;;
        dark-2048) echo "2048x1152" ;;
        dark-800) echo "800x600" ;;
        light-1152) echo "1152x768 light" ;;
        *) echo "unknown run '$1' (dark-1152, dark-2048, dark-800, light-1152)" >&2; return 1 ;;
    esac
}
IFS=, read -r -a run_list <<< "$runs"
[ "${#run_list[@]}" -gt 0 ] || usage
for r in "${run_list[@]}"; do run_spec "$r" > /dev/null || exit 2; done

hash="$(printf '%s' "$out" | cksum | cut -d' ' -f1)"
dir="$root/target/ui-shots-$hash"
prefix="lmgw-shots-$hash"
theme_js="$dir.theme.js"
if [ -e "$dir" ] || [ -e "$dir.pid" ] || [ -e "$dir.token" ]; then
    echo "refusing: $dir (or its .pid/.token) exists: this out dir is already running, or a --keep copy is still up" >&2
    echo "  stop it: scripts/dev-copy.sh stop $dir; then delete the copy ($dir and $dir.{log,token,pid,build.log,theme.js,mock.log}) and stop its mock" >&2
    exit 1
fi

child=""
started=0
mock_pid=""
model_id=""
released=0 idle_was=""
mock_models="mock-chat-small,mock-chat-large,mock-embed"
cleanup() {
    local rc=$?
    # Ignored, not reset: a second Ctrl-C or TERM must not end the cleanup before the hold is back on
    # and the copy stopped (its commands inherit the ignore).
    trap - EXIT
    trap '' INT TERM
    flock -u 9 2>/dev/null || true
    if [ -f "$dir.mock.log" ]; then
        echo "mock: $(grep -cE ' GET [^ ]*/models(\?[^ ]*)? 200' "$dir.mock.log" || true) model listings answered, $(wc -l < "$dir.mock.log") requests in all"
    fi
    if [ -n "$child" ] && kill -0 "$child" 2>/dev/null; then
        # The whole group, when the child leads one of its own (bg's setsid): build-slot.sh's flock runs
        # dev-copy.sh and its cargo as children of its own, which a TERM to the direct child alone leaves
        # running. ui-matrix unwinds on the TERM and removes its Chrome profile.
        if [ "$(ps -o pgid= -p "$child" 2>/dev/null | tr -d ' ')" = "$child" ]; then
            kill -TERM -- "-$child" 2>/dev/null || true
        else
            kill -TERM "$child" 2>/dev/null || true
        fi
        wait "$child" 2>/dev/null || true
        for _ in $(seq 1 100); do kill -0 -- "-$child" 2>/dev/null || break; sleep 0.1; done
        # wait has reaped the leader, so only the group itself can still be there: members that outlived the TERM.
        if kill -0 -- "-$child" 2>/dev/null; then kill -KILL -- "-$child" 2>/dev/null || true; fi
    fi
    # The row's idle unload as it was before the run, on every path, the kept copy's too: a model a
    # kept copy still runs is then unloaded once it idles, as before the run.
    if [ -n "$idle_was" ]; then
        if op local_model_set "{\"action\":\"update\",\"id\":$with_model,\"idle_seconds\":$idle_was}" 2>/dev/null | grep -q '"ok":true'; then
            echo "with-model: row $with_model's idle unload is back at $idle_was s"
        else
            echo "WARNING: putting row $with_model's idle unload back at $idle_was s failed" >&2
        fi
    fi
    if [ "$keep" = 1 ] && [ "$started" = 1 ] && [ "$rc" -eq 0 ]; then
        echo "kept: dir $dir, address http://$addr, token file $dir.token, its mock pid $mock_pid on ${addr%:*}:$mock_port"
        echo "stop and delete: scripts/dev-copy.sh stop $dir && kill $mock_pid && rm -rf $dir $dir.log $dir.token $dir.pid $dir.build.log $dir.theme.js $dir.mock.log"
        if [ "$released" = 1 ]; then
            echo "A MODEL STAYS LOADED: $model_id ($(container_state)) runs in the kept copy, whose GPU hold is released, $([ "$idle_was" -gt 0 ] && echo "until it idles $idle_was s or" || echo "with no idle unload, until") the stop above stops it"
        fi
        exit "$rc"
    fi
    if [ "$released" = 1 ]; then
        op container "{\"model\":\"$model_id\",\"action\":\"stop\",\"override\":true}" > /dev/null 2>&1 || true
        if op hold_set '{"active":true}' 2>/dev/null | grep -q '"active":true'; then
            echo "with-model: $model_id stopped, the copy's GPU hold is on again"
        else
            echo "WARNING: putting the copy's GPU hold back failed (the copy is stopped next either way)" >&2
        fi
    fi
    if [ -n "$mock_pid" ]; then
        kill "$mock_pid" 2>/dev/null || true
        wait "$mock_pid" 2>/dev/null || true
    fi
    if [ -e "$dir.pid" ]; then
        "$root/scripts/dev-copy.sh" stop "$dir" > /dev/null 2>&1 || echo "WARNING: stopping the instance failed: kill pid $(cat "$dir.pid") yourself" >&2
    fi
    case "$dir" in
        "$root"/target/ui-shots-*) rm -rf -- "$dir" "$dir.log" "$dir.token" "$dir.pid" "$dir.build.log" "$theme_js" "$dir.mock.log" ;;
    esac
    if command -v podman > /dev/null; then
        left="$(podman ps -a --format '{{.Names}}' | grep -- "$prefix" || true)"
        [ -z "$left" ] || echo "WARNING: containers with prefix $prefix left: $left" >&2
    fi
    exit "$rc"
}
addr="?"
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# A command in the background, waited for: a signal then reaches the trap at once instead of after the command.
# It runs in a process group of its own (setsid), so cleanup can signal the command and everything it started.
# fd 9 (the port lock) is closed for it, so a gateway that outlives a failed stop does not keep the lock.
bg() { setsid "$@" 9>&- & child=$!; local rc=0; wait "$child" || rc=$?; child=""; return "$rc"; }

mkdir -p "$out" "$root/target"
exec 9> "$root/target/.ui-shots-port.lock"
flock 9
addr=""
listening="$(ss -ltn | awk '{print $4}')"
for port in $(seq 8920 8959); do
    if ! grep -q ":$port\$" <<< "$listening" && ! grep -q ":$((port + 100))\$" <<< "$listening"; then
        addr="127.0.0.1:$port"; break
    fi
done
[ -n "$addr" ] || { echo "no port in 127.0.0.1:8920-8959 free together with its mock's (+100)" >&2; exit 1; }
mock_port=$((port + 100))

bg env LMGW_DEV_COPY_PREFIX="$prefix" LMGW_DEV_COPY_HOLD=1 "$root/scripts/dev-copy.sh" copy "$dir" "$addr"
started=1
# Production's GPU hold as the copy recorded it: on means its card is in use elsewhere, so no model loads.
if [ -n "$with_model" ]; then
    may_rc=0
    may="$("$root/scripts/dev-copy.sh" may-load "$dir" 2>&1)" || may_rc=$?
    [ "$may_rc" -eq 0 ] || { echo "--with-model: refusing: $may" >&2; exit 1; }
    echo "with-model: $may"
fi
# The copy's upstream rows point here (dev-copy.sh copy); fd 9 closed, as for bg.
MODELS="$mock_models" REQUEST_LOG="$dir.mock.log" python3 "$root/scripts/mock-openai.py" "$mock_port" \
    > /dev/null 2>&1 9>&- &
mock_pid=$!
bg "$root/scripts/build-slot.sh" "$root/scripts/dev-copy.sh" start "$dir" "$addr"
flock -u 9
exec 9>&-
kill -0 "$mock_pid" 2>/dev/null || { echo "the mock on 127.0.0.1:$mock_port exited at once" >&2; exit 1; }
echo "ui-shots: instance up on http://$addr (copy $dir, containers $prefix*, GPU hold on, offline; its upstreams' mock on 127.0.0.1:$mock_port, pid $mock_pid)"

# The copy's admin plane (owner bearer), for --with-model.
op() { curl -sS -m 300 -X POST "http://$addr/api/op/$1" -H "Authorization: Bearer $(cat "$dir.token")" \
    -H 'Content-Type: application/json' -d "$2"; }
# The model's container state as the copy reports it ("ready" when it answers), "down", or "?" when
# the status could not be read.
model_state() {
    op container "{\"model\":\"$model_id\",\"action\":\"status\"}" | python3 -c '
import json, sys
rt = json.load(sys.stdin).get("runtime")
rt = [r for r in (rt if isinstance(rt, list) else [rt] if rt else []) if r.get("model_id") == sys.argv[1]]
print(rt[0].get("state") or "?" if rt else "down")' "$model_id" 2>/dev/null || echo "?"
}
if [ -n "$with_model" ]; then
    read -r model_id idle_was < <(curl -sS -m 30 "http://$addr/api/models/full" -H "Authorization: Bearer $(cat "$dir.token")" | python3 -c '
import json, sys
r = next((r["model"] for r in json.load(sys.stdin).get("local", []) if r["model"]["id"] == int(sys.argv[1])), None)
print(*((r["model_id"], r["idle_seconds"]) if r else ()))' "$with_model") || true
    [ -n "$model_id" ] && [ -n "$idle_was" ] || { echo "--with-model: the copy has no chat row $with_model" >&2; exit 1; }
    set_out="$(op local_model_set "{\"action\":\"update\",\"id\":$with_model,\"ctx_size\":16384,\"reasoning\":\"off\",\"idle_seconds\":0}")"
    case "$set_out" in *'"ok":true'*) ;; *) echo "--with-model: setting row $with_model failed: $set_out" >&2; exit 1 ;; esac
    hold_out="$(op hold_set '{"active":false}')"
    case "$hold_out" in *'"active":false'*) released=1 ;; *) echo "--with-model: releasing the copy's hold failed: $hold_out" >&2; exit 1 ;; esac
    echo "with-model: row $with_model ($model_id) at context 16384, reasoning off, never unloaded when idle, the copy's GPU hold released"
fi

status=0
for r in "${run_list[@]}"; do
    read -r size light <<< "$(run_spec "$r")"
    rdir="$out/$r"
    mkdir -p "$rdir"
    rm -f -- "$rdir"/*.png "$rdir/matrix.json" "$rdir/matrix.log"
    args=(--base "http://$addr" --token-file "$dir.token" --routes "$routes" --sizes "$size" --dsf 1.25
          --tauri --shots "$rdir" --json "$rdir/matrix.json" --podman-guard "$prefix" --wait 25)
    theme=dark
    if [ -n "$light" ]; then theme=light; fi
    printf "localStorage.setItem('lmgw-theme', '%s');\n" "$theme" > "$theme_js"
    args+=(--init-script "$theme_js" --expect-theme "$theme")
    if [ -n "$model_id" ]; then
        start_out="$(op container "{\"model\":\"$model_id\",\"action\":\"start\"}")"
        case "$start_out" in *'"ok":true'*) ;; *) echo "$r: FAIL: starting $model_id failed: $start_out"; status=1; continue ;; esac
        echo "ui-shots: run $r with $model_id $(model_state)"
    fi
    echo "ui-shots: run $r ($size at 125%) ..."
    rc=0
    bg python3 scripts/ui-matrix.py "${args[@]}" > "$rdir/matrix.log" 2>&1 || rc=$?
    if [ -n "$model_id" ]; then
        after="$(model_state)"
        [ "$after" = ready ] || { echo "$r: FAIL: $model_id was $after at the end of the run (its pages were not all shot with it up)"; status=1; }
    fi
    for f in "$rdir"/*-"$size".png; do
        [ -e "$f" ] || continue
        mv -f -- "$f" "${f%-"$size".png}.png"
    done
    summary="$(grep -E '^[0-9]+ measurements, [0-9]+ FAIL' "$rdir/matrix.log" | tail -1 | sed 's/ (shots in .*//' || true)"
    if [ -z "$summary" ]; then
        echo "$r: no result (ui-matrix exit $rc); last lines of $rdir/matrix.log:"
        tail -5 "$rdir/matrix.log" | sed 's/^/  /'
        status=1
        continue
    fi
    echo "$r: $summary"
    awk '/^[0-9]+ measurements/{next} / (FAIL|ERROR) /{print "  " $0; p=1; next} /^    /{if(p)print "  " $0; next} {p=0}' "$rdir/matrix.log"
    grep -E '^skip ' "$rdir/matrix.log" | sed 's/^/  /' || true
    # The container guard's lines: a note (the gateway's image-reading throwaways) passes, a changed
    # container (exit status 3) fails the run, so both are shown with the summary.
    grep -E '^(note: |CONTAINERS CHANGED)' "$rdir/matrix.log" | sed 's/^/  /' || true
    case "$summary" in *" 0 FAIL"*) ;; *) status=1 ;; esac
    case "$rc" in
        0|1) ;;
        3) echo "$r: FAIL: the instance's containers changed during the run (line above)"; status=1 ;;
        *) echo "$r: ui-matrix exit status $rc"; status=1 ;;
    esac
done
exit "$status"
