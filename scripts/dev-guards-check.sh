#!/usr/bin/env bash
# Negative checks for the dev guards that keep a dev run off production's data dir and downloads.
#
# Usage: scripts/dev-guards-check.sh [--no-build]
#
# Everything runs under a fake HOME and XDG_DATA_HOME in target/dev-guards-check, so the dirs
# standing in for production's are the guards' own comparisons, never the real path:
#
# - scripts/dev-copy.sh refuses production's dir as ~/.local/share/lmgw, as $XDG_DATA_HOME/lmgw,
#   as LMGW_PROD_DIR and as ~/.local/share/lmgw of the home the password database names (a getent
#   stub names a fake one), and a dir inside it, for copy, start and stop;
# - the guards of the setup scripts and seeds (scripts/drive/lib-dev-only.sh, scripts/seed_guard.py
#   and its test): port 8001 under every spelling of the host and of the number, production's dir
#   under every name and inside it, refused before any request; the scripts that run them refuse
#   before their first curl (a curl stub records any). Every case that could send a request runs in
#   a network namespace of its own (unshare -rn, its own loopback), where production's port is not
#   there to reach; without unshare they are reported SKIPPED and fail the check;
# - scripts/dev-copy.sh copy marks production's queued/in-flight Hugging Face downloads failed
#   in the copy, with its note, and leaves production's database byte for byte as it was;
# - copy takes the copy offline (upstreams off loopback or on production's port on its mock with the
#   key dev-copy, MCP servers but device rows off with their secrets dev-copy, the agent row on the
#   copy, tokens dev-copy, update checks off, the TLS listener off, build logs in production's dir
#   unlinked, dev-copy.env written); LMGW_DEV_COPY_REAL_UPSTREAMS=1 / LMGW_DEV_COPY_REAL_MCP=1 keep
#   the rows and say so (start too, before its build), any other value is refused; start refuses a
#   copy without dev-copy.env;
# - every dev instance downloads no container image by itself: dev-copy.sh start (a dev-copy.env
#   line saying otherwise included) and fresh run the gateway with LMGW_AUTO_PULL=off, and
#   dev-instance.sh exports it (stubs of cargo and setsid record the environment and run nothing);
#   the headless runner says at boot that the downloads are off (in a network namespace of its own,
#   podman stubbed, killed once it said it);
# - the headless runner refuses ~/.local/share/lmgw while XDG_DATA_HOME points elsewhere, and an
#   empty LMGW_DATA_DIR, before it opens or creates anything (a podman stub that runs nothing is
#   first on PATH, should a guard ever fail).
#
# Exit status 0 when every check passed. Leaves nothing behind.
set -euo pipefail
cd "$(dirname "$0")/.."

T="$PWD/target/dev-guards-check"
rm -rf "$T"
mkdir -p "$T/home/.local/share/lmgw" "$T/xdg/lmgw" "$T/prod" "$T/bin"
trap 'rm -rf "$T"' EXIT

fails=0
pass() { echo "PASS  $1"; }
fail() { echo "FAIL  $1"; fails=$((fails + 1)); }

# --- dev-copy.sh: production's dir under each of its names --------------------------------------
refused() {  # refused <label> <env...> -- <args...>
    local label="$1"; shift
    local envs=()
    while [ "$1" != "--" ]; do envs+=("$1"); shift; done
    shift
    local out
    if out="$(env -u XDG_DATA_HOME -u LMGW_PROD_DIR "${envs[@]}" bash scripts/dev-copy.sh "$@" \
            2>&1)"; then
        fail "$label (exit 0: $out)"
    elif grep -q "is production's data dir" <<< "$out"; then
        pass "$label"
    else
        fail "$label (not the guard: $out)"
    fi
}
for cmd in copy start stop; do
    refused "dev-copy $cmd refuses ~/.local/share/lmgw while XDG_DATA_HOME points elsewhere" \
        HOME="$T/home" XDG_DATA_HOME="$T/xdg" -- "$cmd" "$T/home/.local/share/lmgw"
    refused "dev-copy $cmd refuses \$XDG_DATA_HOME/lmgw" \
        HOME="$T/home" XDG_DATA_HOME="$T/xdg" -- "$cmd" "$T/xdg/lmgw"
    refused "dev-copy $cmd refuses ~/.local/share/lmgw while LMGW_PROD_DIR points elsewhere" \
        HOME="$T/home" LMGW_PROD_DIR="$T/prod" -- "$cmd" "$T/home/.local/share/lmgw/."
    refused "dev-copy $cmd refuses LMGW_PROD_DIR" \
        HOME="$T/home" LMGW_PROD_DIR="$T/prod" -- "$cmd" "$T/prod"
done
ln -s "$T/home/.local/share/lmgw" "$T/link"
refused "dev-copy copy refuses a symlink to it" HOME="$T/home" -- copy "$T/link"

# --- dev-copy.sh copy: production's downloads stay production's ----------------------------------
python3 - "$T/prod/lmgw.sqlite" "$T/prod" <<'EOF'
import json, sqlite3, sys
c = sqlite3.connect(sys.argv[1])
c.execute("CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL)")
c.execute("INSERT INTO settings VALUES ('settings', ?)",
          (json.dumps({"container_prefix": "lmgw", "bind_addr": "127.0.0.1:8001",
                       "legacy_container_names": ["old"]}),))
c.execute("CREATE TABLE agents (id TEXT PRIMARY KEY, enabled INTEGER NOT NULL)")
c.execute("INSERT INTO agents VALUES ('a', 1)")
c.execute("CREATE TABLE hf_models (id INTEGER PRIMARY KEY, repo TEXT, file TEXT, status TEXT, "
          "error TEXT)")
c.executemany("INSERT INTO hf_models (repo, file, status) VALUES (?, ?, ?)",
              [("r", "queued.gguf", "queued"), ("r", "running.gguf", "downloading"),
               ("r", "done.gguf", "done"), ("r", "update.gguf", "update_available")])
# What the offline step sets apart: a cloud row, one on another machine, a local llama-server and a
# row on production's own port; MCP rows of every transport; tokens; a build log in production's dir.
c.execute("CREATE TABLE upstreams (id INTEGER PRIMARY KEY, name TEXT, base_url TEXT, api_key TEXT, "
          "extra_headers TEXT, enabled INTEGER)")
c.executemany("INSERT INTO upstreams (name, base_url, api_key, extra_headers, enabled) VALUES (?, ?, ?, ?, 1)",
              [("cloud", "https://api.provider.example/v1", "sk-fake-cloud-key",
                json.dumps([["x-fake-org", "fake-org"]])),
               ("lan", "http://192.0.2.7:8080/v1", "fake-lan-key", "[]"),
               ("local", "http://127.0.0.1:8080/v1", "fake-local-key", "[]"),
               ("self", "http://localhost:8001/v1", "fake-self-key", "[]")])
c.execute("CREATE TABLE mcp_servers (id INTEGER PRIMARY KEY, name TEXT, enabled INTEGER, transport TEXT, "
          "url TEXT, env TEXT, headers TEXT, autostart INTEGER, agent_id TEXT)")
c.executemany("INSERT INTO mcp_servers (name, enabled, transport, url, env, headers, autostart, agent_id) "
              "VALUES (?, 1, ?, ?, ?, ?, ?, ?)",
              [("stdio", "stdio", None, json.dumps([["FAKE_TOKEN", "fake-secret"]]), "[]", 1, None),
               ("remote", "http", "https://mcp.example/mcp?key=fake", "[]",
                json.dumps([["authorization", "Bearer fake-token"]]), 0, None),
               ("agent:a", "http", "http://127.0.0.1:8001/agents/a/mcp", "[]", "[]", 0, "a"),
               ("device:fake", "device", None, "[]", "[]", 0, None)])
c.execute("CREATE TABLE build_runs (id INTEGER PRIMARY KEY, log_path TEXT)")
c.executemany("INSERT INTO build_runs (log_path) VALUES (?)",
              [(sys.argv[2] + "/builds/logs/1.log",), ("/elsewhere/2.log",), (None,)])
s = json.loads(c.execute("SELECT value FROM settings").fetchone()[0])
s.update(hf_token="hf_fake", update_token="fake-feed", forge_tokens={"git.example": "fake-forge"},
         update_check_enabled=True, build_update_check_hours=6,
         tls={"cert_path": "/fake.pem", "key_path": "/fake.key", "listen": "0.0.0.0:8443"})
c.execute("UPDATE settings SET value = ?", (json.dumps(s),))
c.commit()
EOF
before="$(sha256sum < "$T/prod/lmgw.sqlite")"
if out="$(env -u XDG_DATA_HOME HOME="$T/home" LMGW_PROD_DIR="$T/prod" \
        bash scripts/dev-copy.sh copy "$T/copy" 127.0.0.1:8898 2>&1)"; then
    echo "      $out"
    rows="$(python3 - "$T/copy/lmgw.sqlite" <<'EOF'
import sqlite3, sys
c = sqlite3.connect(sys.argv[1])
print(";".join(f"{f}={s}:{'note' if e and 'dev copy' in e else e}"
               for f, s, e in c.execute("SELECT file, status, error FROM hf_models ORDER BY id")))
EOF
)"
    want="queued.gguf=failed:note;running.gguf=failed:note;done.gguf=done:None;update.gguf=update_available:None"
    if [ "$rows" = "$want" ] && grep -q "hf downloads marked failed 2 (left to resume 0)" <<< "$out"; then
        pass "dev-copy copy marks production's queued and in-flight downloads failed in the copy"
    else
        fail "dev-copy copy's downloads: $rows"
    fi
    # The offline default: nothing of the copy leaves loopback or names production, no secret is left.
    rows="$(python3 - "$T/copy/lmgw.sqlite" <<'EOF'
import json, sqlite3, sys
c = sqlite3.connect(sys.argv[1])
s = json.loads(c.execute("SELECT value FROM settings").fetchone()[0])
print(";".join(f"{n}={u}:{k}:{h}" for n, u, k, h in
               c.execute("SELECT name, base_url, api_key, extra_headers FROM upstreams ORDER BY id")))
print(";".join(f"{n}={e}{a}:{u}:{env}:{h}" for n, e, a, u, env, h in
               c.execute("SELECT name, enabled, autostart, url, env, headers FROM mcp_servers ORDER BY id")))
print(";".join(str(p) for (p,) in c.execute("SELECT log_path FROM build_runs ORDER BY id")))
print(s["hf_token"], s["update_token"], s["forge_tokens"], s["update_check_enabled"],
      s["build_update_check_hours"], repr(s["tls"]["listen"]))
EOF
)"
    want='cloud=http://127.0.0.1:8998/v1:dev-copy:[["x-fake-org", "dev-copy"]];lan=http://127.0.0.1:8998/v1:dev-copy:[];local=http://127.0.0.1:8080/v1:fake-local-key:[];self=http://127.0.0.1:8998/v1:dev-copy:[]
stdio=00:None:[["FAKE_TOKEN", "dev-copy"]]:[];remote=00:http://127.0.0.1:8998/mcp:[]:[["authorization", "dev-copy"]];agent:a=00:http://127.0.0.1:8898/agents/a/mcp:[]:[];device:fake=10:None:[]:[]
None;/elsewhere/2.log;None
dev-copy dev-copy {'"'"'git.example'"'"': '"'"'dev-copy'"'"'} False 0 '"'"''"'"''
    if [ "$rows" = "$want" ] && grep -q "offline: upstreams re-pointed to http://127.0.0.1:8998 3 of 4" <<< "$out" \
            && grep -q "^LMGW_DEV_COPY_MODE=offline$" "$T/copy/dev-copy.env" \
            && grep -q "^HF_ENDPOINT=http://127.0.0.1:8998$" "$T/copy/dev-copy.env"; then
        pass "dev-copy copy is offline: upstreams on its mock with dev-copy keys, MCP servers off, the agent row on the copy, tokens dev-copy, checks off"
    else
        fail "dev-copy copy's offline step: $rows"
    fi
else
    fail "dev-copy copy of a fake production failed: $out"
fi
# The opt-outs keep their rows as production has them, say so, and refuse any value but 1.
if out="$(env -u XDG_DATA_HOME HOME="$T/home" LMGW_PROD_DIR="$T/prod" LMGW_DEV_COPY_REAL_UPSTREAMS=1 \
        LMGW_DEV_COPY_REAL_MCP=1 bash scripts/dev-copy.sh copy "$T/real" 127.0.0.1:8897 2>&1)"; then
    kept="$(python3 - "$T/real/lmgw.sqlite" <<'EOF'
import sqlite3, sys
c = sqlite3.connect(sys.argv[1])
print(c.execute("SELECT count(*) FROM upstreams WHERE api_key LIKE 'fake%' OR api_key LIKE 'sk-fake%'").fetchone()[0],
      c.execute("SELECT count(*) FROM mcp_servers WHERE enabled = 1").fetchone()[0],
      c.execute("SELECT url FROM mcp_servers WHERE agent_id = 'a'").fetchone()[0])
EOF
)"
    if [ "$kept" = "4 4 http://127.0.0.1:8897/agents/a/mcp" ] && grep -q "NOT OFFLINE, reaches cloud upstreams" <<< "$out" \
            && grep -q "^LMGW_DEV_COPY_MODE=reaches cloud upstreams.*and production's MCP servers" "$T/real/dev-copy.env"; then
        pass "LMGW_DEV_COPY_REAL_UPSTREAMS=1 and LMGW_DEV_COPY_REAL_MCP=1 keep the rows (the agent row on the copy) and say so"
    else
        fail "the opt-outs: $kept: $out"
    fi
    # start says it before its build, which a cargo stub fails here, so nothing starts.
    printf '#!/bin/sh\nexit 1\n' > "$T/bin/cargo" && chmod +x "$T/bin/cargo"
    out="$(env -u XDG_DATA_HOME HOME="$T/home" LMGW_PROD_DIR="$T/prod" PATH="$T/bin:$PATH" \
        bash scripts/dev-copy.sh start "$T/real" 127.0.0.1:8897 2>&1 || true)"
    rm -f "$T/bin/cargo"
    if grep -q "^this copy can reach cloud upstreams with production's keys .* and production's MCP servers" <<< "$out" \
            && [ ! -e "$T/real.pid" ]; then
        pass "dev-copy start of an opted-out copy says what it can reach"
    else
        fail "dev-copy start of an opted-out copy: $out"
    fi
else
    fail "dev-copy copy with the opt-outs failed: $out"
fi
for v in LMGW_DEV_COPY_REAL_UPSTREAMS LMGW_DEV_COPY_REAL_MCP; do
    if out="$(env -u XDG_DATA_HOME HOME="$T/home" LMGW_PROD_DIR="$T/prod" "$v=yes" \
            bash scripts/dev-copy.sh copy "$T/bad" 127.0.0.1:8896 2>&1)" || ! grep -q "$v must be 1" <<< "$out" \
            || [ -e "$T/bad/lmgw.sqlite" ]; then
        fail "$v=yes is refused before anything is copied ($out)"
    else
        pass "$v=yes is refused before anything is copied"
    fi
done
mkdir -p "$T/old" && cp "$T/copy/lmgw.sqlite" "$T/old/"
if out="$(env -u XDG_DATA_HOME HOME="$T/home" LMGW_PROD_DIR="$T/prod" \
        bash scripts/dev-copy.sh start "$T/old" 127.0.0.1:8895 2>&1)" || ! grep -q "has no dev-copy.env" <<< "$out"; then
    fail "dev-copy start refuses a copy without dev-copy.env ($out)"
else
    pass "dev-copy start refuses a copy without dev-copy.env, before it builds"
fi
if [ "$(sha256sum < "$T/prod/lmgw.sqlite")" = "$before" ]; then
    pass "production's database is untouched by the copy"
else
    fail "production's database changed"
fi

# --- production's home as the password database names it, and a dir inside production's ----------
mkdir -p "$T/pwbin" "$T/pwhome/.local/share/lmgw"
printf '#!/bin/sh\necho "fake:x:%s:%s::%s:/bin/sh"\n' "$(id -u)" "$(id -g)" "$T/pwhome" > "$T/pwbin/getent"
chmod +x "$T/pwbin/getent"
for cmd in copy start stop; do
    refused "dev-copy $cmd refuses the password database's ~/.local/share/lmgw while HOME points elsewhere" \
        HOME="$T/home" PATH="$T/pwbin:$PATH" -- "$cmd" "$T/pwhome/.local/share/lmgw"
    refused "dev-copy $cmd refuses a dir inside ~/.local/share/lmgw" \
        HOME="$T/home" -- "$cmd" "$T/home/.local/share/lmgw/sub"
done

# --- scripts/drive/lib-dev-only.sh: decides from its arguments, sends nothing ---------------------
dev_only_says() {  # dev_only_says <token file> <base> [env...]: prints its sentence, or "ok <http_proxy>"
    local tf="$1" base="$2"; shift 2
    env -u XDG_DATA_HOME -u LMGW_PROD_DIR HOME="$T/home" http_proxy=http://192.0.2.1:3128 "$@" \
        bash -c '. scripts/drive/lib-dev-only.sh; dev_only "$1" "$2"; echo "ok ${http_proxy-unset}"' _ "$tf" "$base" 2>&1 || true
}
for hp in 0.0.0.0:8001 '[::ffff:127.0.0.1]:8001' localhost.:8001 127.0.0.1:08001 192.0.2.1:8001 '[::]:8001'; do
    d="$T/only-$(echo "$hp" | tr -c 'a-z0-9' _)"
    mkdir -p "$d" && echo "LMGW_DEV_COPY_ADDR=$hp" > "$d/dev-copy.env"
    if grep -q "port 8001 is production's" <<< "$(dev_only_says "$d.token" "http://$hp")"; then
        pass "lib-dev-only refuses http://$hp though dev-copy.env records it"
    else
        fail "lib-dev-only and http://$hp: $(dev_only_says "$d.token" "http://$hp")"
    fi
done
for tf in "$T/pwhome/.local/share/lmgw.token" "$T/home/.local/share/lmgw/sub.token"; do
    out="$(dev_only_says "$tf" http://127.0.0.1:8892 PATH="$T/pwbin:$PATH")"
    if grep -q "belongs to production's data dir" <<< "$out"; then
        pass "lib-dev-only refuses the token file $tf"
    else
        fail "lib-dev-only and $tf: $out"
    fi
done
mkdir -p "$T/only-ok" && echo "LMGW_DEV_COPY_ADDR=127.0.0.1:8892" > "$T/only-ok/dev-copy.env"
if [ "$(dev_only_says "$T/only-ok.token" http://127.0.0.1:8892)" = "ok unset" ]; then
    pass "lib-dev-only passes the address dev-copy.env records, and unsets the proxy for the script's curl"
else
    fail "lib-dev-only on a good copy: $(dev_only_says "$T/only-ok.token" http://127.0.0.1:8892)"
fi

# --- scripts/seed_guard.py and the scripts that run it, in a network namespace of their own -------
if unshare -rn true 2>/dev/null; then
    isolated() { unshare -rn sh -c 'ip link set lo up && exec "$@"' sh "$@"; }
    if out="$(isolated python3 scripts/seed_guard_test.py 2>&1)"; then
        pass "scripts/seed_guard_test.py ($(grep -o 'Ran [0-9]* tests' <<< "$out"))"
    else
        fail "scripts/seed_guard_test.py: $(tail -20 <<< "$out")"
    fi
    mkdir -p "$T/seed" && : > "$T/seed/lmgw.sqlite"
    printf '#!/bin/sh\necho "curl $*" >> "%s"\nexit 7\n' "$T/curl.log" > "$T/bin/curl" && chmod +x "$T/bin/curl"
    seed_refuses() {  # seed_refuses <label> <expected text> <command...>
        local label="$1" want="$2" out code=0; shift 2
        rm -f "$T/curl.log"
        out="$(isolated env -u XDG_DATA_HOME -u LMGW_PROD_DIR HOME="$T/home" PATH="$T/bin:$PATH" "$@" 2>&1)" || code=$?
        if [ "$code" = 0 ]; then
            fail "$label (exit 0: $out)"
        elif ! grep -q "$want" <<< "$out"; then
            fail "$label (not the guard: $out)"
        elif [ -e "$T/curl.log" ]; then
            fail "$label (curl ran: $(cat "$T/curl.log"))"
        else
            pass "$label"
        fi
    }
    seed_refuses "chat-actions-setup.sh refuses http://0.0.0.0:8001 before its first curl" "port 8001 is production's" \
        bash scripts/chat-actions-setup.sh tok http://0.0.0.0:8001 9291 "$T/seed"
    seed_refuses "knowledge-setup.sh refuses http://[::ffff:127.0.0.1]:8001 before its first curl" "port 8001 is production's" \
        bash scripts/knowledge-setup.sh tok 'http://[::ffff:127.0.0.1]:8001' 9291 "$T/seed"
    seed_refuses "chat-actions-setup.sh refuses production's dir as ~/.local/share/lmgw" "installed app's data dir" \
        bash scripts/chat-actions-setup.sh tok http://127.0.0.1:8892 9291 "$T/home/.local/share/lmgw"
    seed_refuses "knowledge-setup.sh refuses an address off loopback" "a dev instance answers on loopback" \
        bash scripts/knowledge-setup.sh tok http://192.0.2.1:8892 9291 "$T/seed"
    seed_refuses "chat-voice-seed.py refuses http://localhost.:8001" "port 8001 is production's" \
        python3 scripts/chat-voice-seed.py http://localhost.:8001 tok "$T/seed/lmgw.sqlite" m
    seed_refuses "agent-decide-seed.py refuses http://2130706433:8001" "port 8001 is production's" \
        python3 scripts/agent-decide-seed.py http://2130706433:8001 tok "$T/seed/lmgw.sqlite"
    rm -f "$T/bin/curl"
else
    fail "SKIPPED the seed guard cases: unshare -rn is not available here (they need a network namespace of their own)"
fi

# --- every dev instance: no image download it begins by itself ----------------------------------
mkdir -p "$T/runbin"
printf '#!/bin/sh\nexit 0\n' > "$T/runbin/cargo"
printf '#!/bin/sh\nenv > "%s"\nexit 0\n' "$T/runner.env" > "$T/runbin/setsid"
chmod +x "$T/runbin/cargo" "$T/runbin/setsid"
auto_pull_off() {  # auto_pull_off <label> <command...>: the runner's environment says LMGW_AUTO_PULL=off
    local label="$1"; shift
    rm -f "$T/runner.env"
    env -u XDG_DATA_HOME HOME="$T/home" LMGW_PROD_DIR="$T/prod" PATH="$T/runbin:$PATH" LMGW_DEV_COPY_WAIT=1 \
        "$@" > "$T/runner.out" 2>&1 || true
    if [ -f "$T/runner.env" ] && grep -qx "LMGW_AUTO_PULL=off" "$T/runner.env" && grep -qx "LMGW_DEV=1" "$T/runner.env" \
            && [ "$(grep -c '^LMGW_AUTO_PULL=' "$T/runner.env")" = 1 ]; then
        pass "$label"
    else
        fail "$label ($(grep '^LMGW_AUTO_PULL=' "$T/runner.env" 2>/dev/null || echo "no runner ran: $(tail -3 "$T/runner.out")"))"
    fi
}
if [ -f "$T/copy/dev-copy.env" ]; then
    auto_pull_off "dev-copy start runs a copy with LMGW_AUTO_PULL=off" bash scripts/dev-copy.sh start "$T/copy" 127.0.0.1:8898
    echo "LMGW_AUTO_PULL=on" >> "$T/copy/dev-copy.env"
    auto_pull_off "dev-copy start keeps LMGW_AUTO_PULL=off over a dev-copy.env line saying on" \
        bash scripts/dev-copy.sh start "$T/copy" 127.0.0.1:8898
else
    fail "dev-copy start's LMGW_AUTO_PULL: no copy to start (the copy step above failed)"
fi
auto_pull_off "dev-copy fresh runs with LMGW_AUTO_PULL=off" bash scripts/dev-copy.sh fresh "$T/fresh" 127.0.0.1:8894
printf '#!/bin/sh\nenv > "%s"\nexit 0\n' "$T/runner.env" > "$T/runbin/cargo"
auto_pull_off "dev-instance.sh exports LMGW_AUTO_PULL=off" env LMGW_DATA_DIR="$T/inst" bash scripts/dev-instance.sh 127.0.0.1:8894
rm -f "$T"/copy.pid "$T"/fresh.pid "$T"/copy.log "$T"/fresh.log

# --- the headless runner ------------------------------------------------------------------------
if [ "${1:-}" != "--no-build" ]; then
    cargo build -p lmgw-core --example headless -j "${CARGO_BUILD_JOBS:-8}" > "$T/build.log" 2>&1 \
        || { tail -20 "$T/build.log"; exit 1; }
fi
cat > "$T/bin/podman" <<'EOF'
#!/bin/sh
echo "dev-guards-check: podman is stubbed out" >&2
exit 125
EOF
chmod +x "$T/bin/podman"
headless_refuses() {  # headless_refuses <label> <expected text> <LMGW_DATA_DIR> <dir that must stay empty>
    local out code=0
    out="$(cd "$T" && HOME="$T/home" XDG_DATA_HOME="$T/xdg" LMGW_DATA_DIR="$3" \
        LMGW_CONTAINER_PREFIX="lmgw-guardcheck-$$" PATH="$T/bin:$PATH" RUST_LOG=warn \
        timeout 20 "$OLDPWD/target/debug/examples/headless" 127.0.0.1:8898 2>&1)" || code=$?
    if [ "$code" = 0 ] || [ "$code" = 124 ]; then
        fail "$1 (exit $code: it ran)"
    elif ! grep -q "$2" <<< "$out"; then
        fail "$1 (not the guard: $out)"
    elif [ -e "$4/lmgw.sqlite" ]; then
        fail "$1 (it created $4/lmgw.sqlite)"
    else
        pass "$1"
    fi
}
headless_refuses "headless refuses ~/.local/share/lmgw while XDG_DATA_HOME points elsewhere" \
    "is the installed app's data dir" "$T/home/.local/share/lmgw" "$T/home/.local/share/lmgw"
headless_refuses "headless refuses \$XDG_DATA_HOME/lmgw" \
    "is the installed app's data dir" "$T/xdg/lmgw" "$T/xdg/lmgw"
headless_refuses "headless refuses an empty LMGW_DATA_DIR" "not set (or empty)" "" "$T"

# The runner reads the switch: its boot says so. In a network namespace of its own (nothing it would
# ask can leave it), podman stubbed, a scratch data dir; killed by its pid once the line is there.
if command -v ip >/dev/null && unshare -rn true 2>/dev/null; then
    mkdir -p "$T/boot"
    (cd "$T" && exec unshare -rn sh -c 'ip link set lo up && exec "$@"' sh env HOME="$T/home" \
        XDG_DATA_HOME="$T/xdg" LMGW_DATA_DIR="$T/boot" LMGW_CONTAINER_PREFIX="lmgw-guardcheck-$$" \
        LMGW_AUTO_PULL=off PATH="$T/bin:$PATH" RUST_LOG=info \
        "$OLDPWD/target/debug/examples/headless" 127.0.0.1:8898) > "$T/boot.log" 2>&1 &
    boot_pid=$!
    said=""
    for _ in $(seq 1 120); do
        if grep -q "automatic image downloads are off (LMGW_AUTO_PULL=off)" "$T/boot.log"; then said=1; break; fi
        kill -0 "$boot_pid" 2>/dev/null || break
        sleep 0.5
    done
    kill "$boot_pid" 2>/dev/null || true
    wait "$boot_pid" 2>/dev/null || true
    if [ -n "$said" ]; then
        pass "the headless runner says at boot that automatic image downloads are off"
    else
        fail "the headless runner's boot did not say LMGW_AUTO_PULL=off: $(tail -5 "$T/boot.log")"
    fi
else
    fail "SKIPPED the runner's LMGW_AUTO_PULL boot line: unshare -rn or ip is not available here"
fi

echo "$([ "$fails" = 0 ] && echo "all passed" || echo "$fails failed")"
[ "$fails" = 0 ]
