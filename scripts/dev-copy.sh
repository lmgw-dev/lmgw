#!/usr/bin/env bash
# A headless dev gateway on a copy of production's database, detached — the "dev copy" recipe.
#
# Usage: [LMGW_DEV_COPY_PREFIX=<name>] [LMGW_DEV_COPY_HOLD=1] [LMGW_DEV_COPY_REAL_UPSTREAMS=1] [LMGW_DEV_COPY_REAL_MCP=1] \
#          scripts/dev-copy.sh copy  [dir] [addr]   fresh copy of production's lmgw.sqlite into dir
#        scripts/dev-copy.sh start [dir] [addr]   build the headless runner and start it on dir, detached
#        scripts/dev-copy.sh fresh [dir] [addr]   like start, on an empty dir: a new, empty instance (no copy)
#        scripts/dev-copy.sh stop  [dir] [--keep-containers]   graceful stop (SIGINT, as Ctrl-C), waits for the exit
#        scripts/dev-copy.sh may-load [dir]   whether the instance at dir may load a local model (exit 0) or not
#
# may-load answers from <dir>/dev-copy.env alone, in one sentence (stdout when it may, stderr when not):
# LMGW_DEV_COPY_SOURCE_HOLD there is the GPU hold of the instance copy read the database from, as it
# was when the copy was made (1 on, 0 off; copy reads it from the copy it just made, before it puts the
# copy's own hold on, so nothing more of the source is read), or `unknown` for an instance with no
# source (fresh). The source's hold means its card is in use elsewhere, so a copy of an instance whose
# hold was on may not load a model, however small: 1 says no; unknown says no too unless
# LMGW_DEV_COPY_LOAD_DESPITE_UNKNOWN_HOLD=1 (the caller knows the card is free); 0 says yes. A dir
# without the file, or a file without the variable (a copy made before this step), is unknown. The
# value is from copy time: a hold switched on in the source after the copy was made is not seen yet
# (copy again to read it afresh). scripts/ui-shots.sh --with-model asks it before it loads a model.
#
# dir defaults to target/dev-copy, addr to 127.0.0.1:8899. Never /tmp: it is RAM.
#
# copy reads production's database with `sqlite3 -readonly … .backup` and nothing else of it, then
# sets the copy apart before anything boots on it: container_prefix (lmgw-dev unless
# LMGW_DEV_COPY_PREFIX), bind_addr addr, the device listener off (devices.listener: production's
# setting would make the copy try to bind production's device port, on every interface when production
# listens on all) and, for when a page turns it on in the copy, on loopback (devices.listen) at the
# copy's port + 200 (devices.port; LMGW_DEV_COPY_DEVICE_PORT in dev-copy.env), never production's
# address or port (fresh sets the same two through settings_set once it answers), every agent disabled, and legacy_container_names emptied — a boot sweeps those names, and they are
# production's (examples/headless.rs only steers the prefix of a dir still on the default one).
# Hugging Face downloads production had queued or in flight are marked failed in the copy (with a
# note saying why): a boot resumes those, and the copy's models dirs are production's, so it would
# write the same <models_dir>/<file>.part production resumes into. The gateway itself refuses every
# other write a dev instance would make into a models dir outside its data dir (downloads, deletes,
# voice-library clips); copy prints the ways that stay open. It refuses to overwrite a copy,
# and refuses production's own dir under every name it has.
#
# A copy is OFFLINE by default: copy sets it apart from the network and from production before it
# boots, so a started copy sends no request to a cloud upstream, an MCP server or production on its
# own or on a page view. Every upstream row not on loopback (and one on loopback at a port of
# production's own listeners) gets the base URL http://<bind host>:<bind port + 100><its path>, the
# copy's mock (scripts/mock-openai.py there answers its model listings; with nothing listening the
# row is unreachable), and its key and extra header values become the literal dev-copy; names,
# protocols, aliases and enabled flags stay, so the pages look as production's do (a disabled row is
# not enough: alias reads ignore the flag). Every MCP server row but the device rows (no command, no
# URL; served only over the device listener, off above) is disabled with autostart off, its env and
# header values dev-copy, an HTTP URL off loopback or on production's ports the mock's. The
# agent:<id> rows name the copy's own /agents/<id>/mcp, never production's port. The Hugging Face,
# update feed and forge tokens become dev-copy, the update check and the build update check
# (build_update_check_hours 0) are off, a configured TLS listener is off (its address is
# production's), and build runs whose log is in production's data dir lose that path (Promote and
# Verify append to it). copy writes <dir>/dev-copy.env, which start passes to the gateway: the
# copy's mode, its address (LMGW_DEV_COPY_ADDR; start refuses another one, since the mock is that
# address's port + 100, and the setup scripts in scripts/drive/ write only to that address), the source's
# GPU hold at copy time (LMGW_DEV_COPY_SOURCE_HOLD, see may-load above), when it was made
# (LMGW_DEV_COPY_MADE), and HF_ENDPOINT, LMGW_AUDIO_CATALOG_ENDPOINT, LMGW_GITHUB_API and
# LMGW_UPDATE_ENDPOINT on the mock, so an explicit Hugging Face search, audio catalog refresh,
# GitHub read or update check stays on this machine too. start (and fresh) also run the gateway with
# LMGW_AUTO_PULL=off, whatever the copy's file says: it downloads no container image by itself (the
# machine check's engine pre-fetch, the engine a model download fetches, a start's missing engine;
# the boot log says so once), so only an explicit Pull on the Engines page reaches a registry; there is
# no opt-out for it yet. start refuses a copy without that file
# (one made before this step, or whose step failed). copy's summary line says what it neutralised,
# with counts, and the mode. Still open, each an explicit step: an MCP server you re-enable or Test
# runs its command, an explicit Check, Build or Pull asks a git remote, a GitLab forge or an image
# registry (their tokens are dev-copy), and the items copy prints.
# Opt-outs, explicit and visible (each must be 1 or unset, as LMGW_DEV_COPY_HOLD): with
# LMGW_DEV_COPY_REAL_UPSTREAMS=1 copy keeps the upstream rows and their keys as production has them;
# with LMGW_DEV_COPY_REAL_MCP=1 it keeps the MCP server rows (the agent:<id> rows still name the
# copy). The summary line then says NOT OFFLINE and what the copy reaches, and every start of that
# copy prints "this copy can reach ...". Such a copy bills production's provider accounts on every
# page that reads a catalog.
# fresh and scripts/dev-instance.sh on an empty dir have no production rows, keys or tokens: they
# need none of this. fresh still writes a dev-copy.env (mode fresh, its address, its container prefix as
# LMGW_CONTAINER_PREFIX, the source's hold `unknown`), so a later start restarts it and the setup
# scripts take it for a dev instance; scripts/dev-instance.sh writes none.
#
# Two more environment variables for copy, both off by default (the copy is then as described above):
# LMGW_DEV_COPY_PREFIX=<name> is the copy's container_prefix instead of lmgw-dev; it must match
# [a-z0-9][a-z0-9-]* and not be production's: not lmgw, and not lmgw-<kind> or lmgw-<kind>-… for a
# kind production names containers with (chat, aux, audio, image, help, sdcpp, bench, agent, agentsvc,
# buildverify, libs: the names the gateway builds in lmgw-core), since production's own containers
# start with those. copy, fresh and stop all refuse such a prefix. Set it when several copies run at once, one
# prefix each: copies sharing a prefix fight over container names, and a boot's reconcile treats
# every container with its prefix as its own. Pass the same prefix to the UI drivers' --podman-guard.
# LMGW_DEV_COPY_HOLD=1 starts the copy with the GPU hold on (hold.active = true, the hold's other
# fields as production has them), so no local model can load. Set it for a copy that must not
# touch the card (a run that must not use the card, a check that needs no model). It works for copy
# and for fresh (fresh turns the hold on through the new instance's hold_set once it answers).
#
# stop removes the copy's stopped containers (created or exited; a running one is left alone) unless
# --keep-containers. It takes a container only when BOTH hold: its name starts with <prefix>- and it
# carries the label lmgw.instance=<prefix>, the label the gateway puts on every container it starts
# and the one its own listing filters on (runtime/launcher/podman/listing.rs). The prefix is the one
# in the copy's database. The default prefix lmgw-dev is shared by every instance started without
# LMGW_DEV_COPY_PREFIX (scripts/dev-instance.sh included): stop then also takes those instances'
# stopped containers; give each copy its own prefix.
#
# Production's dir is LMGW_PROD_DIR, else $XDG_DATA_HOME/lmgw, else ~/.local/share/lmgw (the app's
# own rule); dir may be none of those three, nor ~/.local/share/lmgw of the home the password database
# names, nor inside any of them, so a moved HOME, XDG_DATA_HOME or LMGW_PROD_DIR cannot make the real
# dir look like a copy.
#
# start writes <dir>.pid, <dir>.log and <dir>.token (0600: the owner bearer for /api/op/*, from
# the log's login line) next to dir. It waits for the gateway to answer HTTP on addr: it asks
# /health, a public route the request counters leave out (a keyless /v1/models would be a 401 that
# every copy's Overview then shows as "1 Errors / min"); any status counts, only a refused
# connection means "not yet". It fails at once, with the log's tail, when the process dies, and prints progress
# every 10 s. The wait is capped by LMGW_DEV_COPY_WAIT seconds (default 300; a small database boots
# within seconds once built; 0 = no cap, wait as long as the process lives).
# LMGW_DEV_COPY_RELEASE=1 (start and fresh) builds and runs the runner in release instead, with
# crates/lmgw-ui/dist embedded as it was at that build (a debug runner reads it from disk): the
# bundle served as an RPM serves it. Its .br copies are in it only when dist had them at that build:
# `trunk build --release --cargo-profile wasm-release` in crates/lmgw-ui, then
# ci/compress-dist.sh crates/lmgw-ui/dist, then the build. A release lmgw-core embeds the files
# rust-embed found when it last compiled, and cargo checks only those (include_bytes!), so .br
# copies added to an unchanged dist later are not embedded: cargo calls the runner up to date until
# an embedded file or lmgw-core's source changes (a new trunk build rewrites every file of dist;
# checked 2026-11-26 on a scratch crate, rust-embed 8.11.0, cargo 1.98.1). A cold release build
# takes many minutes: run it first as its own long command in a build slot, the cargo line start runs,
#   scripts/long-run.sh target/headless-release.log scripts/build-slot.sh \
#     cargo build --release -p lmgw-core -j 8 --example headless
# so start finds it built (CARGO_PROFILE_* in the environment must be the same both times, or it
# builds again). `-p lmgw-core` resolves features apart from the RPM's build: its own units.
# On a timeout the process is left running: look at <dir>.log, then re-run start (it reports
# "already running") or stop. The copy's owner:self-admin key is production's; /mcp/admin takes it
# as the bearer.
set -euo pipefail
cd "$(dirname "$0")/.."

cmd="${1:-}"
keep_containers=0
args=()
for a in "$@"; do
    if [ "$a" = "--keep-containers" ]; then keep_containers=1; else args+=("$a"); fi
done
set -- "${args[@]}"
if [ "$keep_containers" = 1 ] && [ "$cmd" != stop ]; then
    echo "--keep-containers is for stop" >&2
    exit 2
fi
dir="$(realpath -m "${2:-target/dev-copy}")"
addr="${3:-127.0.0.1:8899}"
home_prod="$(realpath -m "$HOME/.local/share/lmgw")"
pw_prod="$(getent passwd "$(id -u)" | cut -d: -f6 || true)"
if [ -z "$pw_prod" ]; then
    echo "refusing: the password database names no home for this account" >&2
    exit 1
fi
pw_prod="$(realpath -m "$pw_prod/.local/share/lmgw")"
xdg_prod=""
[ -n "${XDG_DATA_HOME:-}" ] && xdg_prod="$(realpath -m "$XDG_DATA_HOME/lmgw")"
prod="$(realpath -m "${LMGW_PROD_DIR:-${xdg_prod:-$home_prod}}")"

for p in "$prod" "$home_prod" "$pw_prod" "$xdg_prod"; do
    if [ -n "$p" ]; then
        case "$dir/" in
        "$p"/*)
            echo "refusing: $dir is production's data dir or inside it" >&2
            exit 1 ;;
        esac
    fi
done

# Succeeds for a usable container prefix; otherwise says why on stderr and fails.
valid_prefix() {
    local k
    case "$1" in '' | [!a-z0-9]* | *[!a-z0-9-]*)
        echo "'$1' is not a container prefix: it must match [a-z0-9][a-z0-9-]*" >&2; return 1 ;;
    lmgw)
        echo "'lmgw' is production's container prefix" >&2; return 1 ;;
    esac
    # The container names lmgw-core builds: runtime::container_name (<prefix>-<class>-…), the help
    # throwaways, bench, agent and agentsvc, sdcpp-help, the build verify and GPU libs containers.
    for k in chat aux audio image help sdcpp bench agent agentsvc buildverify libs; do
        case "$1" in
            lmgw-"$k" | lmgw-"$k"-*)
                echo "'$1' would begin the names of production's own containers (lmgw-$k-…): a prefix the copy's cleanup or boot reconcile could mistake them for" >&2
                return 1 ;;
        esac
    done
}

# Removes the stopped model containers of the copy at $dir (its container_prefix, read from its database).
remove_stopped_containers() {
    [ "$keep_containers" = 0 ] || { echo "kept the copy's containers (--keep-containers)"; return 0; }
    [ -e "$dir/lmgw.sqlite" ] && command -v podman > /dev/null || return 0
    local prefix name state
    prefix="$(sqlite3 -readonly "$dir/lmgw.sqlite" "SELECT json_extract(value, '\$.container_prefix') FROM settings WHERE key = 'settings'" 2>/dev/null || true)"
    if ! valid_prefix "$prefix" 2>/dev/null; then
        echo "container cleanup skipped: the copy's container_prefix is '$prefix', not one a copy may have (see the header)" >&2
        return 0
    fi
    while read -r name state; do
        case "$name" in "$prefix"-*) ;; *) continue ;; esac
        case "$state" in
            exited | created) podman rm -v "$name" > /dev/null && echo "removed container $name ($state)" ;;
            *) echo "left container $name alone ($state)" ;;
        esac
    done < <(podman ps -a --filter "name=^$prefix-" --filter "label=lmgw.instance=$prefix" --format '{{.Names}} {{.State}}')
}

# What copy writes into the copy's dir for start: the copy's mode and the endpoints it reads.
env_file=dev-copy.env

alive() { [ -f "$dir.pid" ] && kill -0 "$(cat "$dir.pid")" 2>/dev/null; }

case "$cmd" in
copy)
    if [ -e "$dir/lmgw.sqlite" ]; then
        echo "refusing: $dir/lmgw.sqlite exists (remove it for a fresh copy)" >&2
        exit 1
    fi
    prefix="${LMGW_DEV_COPY_PREFIX:-lmgw-dev}"
    valid_prefix "$prefix" || { echo "refusing: LMGW_DEV_COPY_PREFIX='$prefix'" >&2; exit 2; }
    hold="${LMGW_DEV_COPY_HOLD:-}"
    case "$hold" in '' | 0 | 1) ;; *) echo "refusing: LMGW_DEV_COPY_HOLD must be 1 (or unset), got '$hold'" >&2; exit 2 ;; esac
    real_up="${LMGW_DEV_COPY_REAL_UPSTREAMS:-}"
    case "$real_up" in '' | 1) ;; *) echo "refusing: LMGW_DEV_COPY_REAL_UPSTREAMS must be 1 (or unset), got '$real_up'" >&2; exit 2 ;; esac
    real_mcp="${LMGW_DEV_COPY_REAL_MCP:-}"
    case "$real_mcp" in '' | 1) ;; *) echo "refusing: LMGW_DEV_COPY_REAL_MCP must be 1 (or unset), got '$real_mcp'" >&2; exit 2 ;; esac
    case "${addr##*:}" in '' | *[!0-9]*) echo "refusing: '$addr' has no port" >&2; exit 2 ;; esac
    [ "${addr##*:}" -le 65335 ] || { echo "refusing: '$addr': the copy's mock listens on its port + 100 and its device listener on its port + 200" >&2; exit 2; }
    mkdir -p "$dir"
    sqlite3 -readonly "$prod/lmgw.sqlite" ".backup '$dir/lmgw.sqlite'"
    # A copy whose step below failed is not left behind half set apart: start would boot it.
    python3 - "$dir/lmgw.sqlite" "$addr" "$prefix" "$hold" "$real_up" "$real_mcp" "$prod" "$dir/$env_file" <<'EOF' \
        || { rm -f "$dir/lmgw.sqlite" "$dir/lmgw.sqlite-wal" "$dir/lmgw.sqlite-shm" "$dir/$env_file"; echo "the copy step failed; the copy was removed" >&2; exit 1; }
import datetime, ipaddress, json, sqlite3, sys, urllib.parse
db, addr, prefix, hold, real_up, real_mcp, prod, env_path = sys.argv[1:9]
NOTE = ("not resumed in this dev copy (scripts/dev-copy.sh copy): production had it queued or "
        "in flight, and the copy's models dirs are production's; retry it in production")
DEV = "dev-copy"  # what every secret of a neutralised row or setting holds in the copy


def split_addr(a):
    host, _, port = a.rpartition(":")
    return host.strip("[]"), int(port) if port.isdigit() else None


def url_host(h):
    return f"[{h}]" if ":" in h else h


def loopback(h):
    if h == "localhost":
        return True
    try:
        return ipaddress.ip_address(h).is_loopback
    except ValueError:
        return False


host, port = split_addr(addr)
host = "127.0.0.1" if host in ("", "0.0.0.0", "::") else host
own, mock = f"http://{url_host(host)}:{port}", f"http://{url_host(host)}:{port + 100}"
c = sqlite3.connect(db)
s = json.loads(c.execute("SELECT value FROM settings WHERE key = 'settings'").fetchone()[0])
# The source's GPU hold as the copy holds it, read before the copy's own hold is put on below: an
# absent hold or active false is off (HoldSettings' serde default), anything else on.
src_hold = 0 if (s.get("hold") or {}).get("active", False) is False else 1
# Production's own listeners, read before the copy's settings replace them: a loopback URL on one
# of these ports is production's gateway, not a local service.
prod_ports = {split_addr(s.get("bind_addr") or "127.0.0.1:8001")[1], 8001,
              (s.get("devices") or {}).get("port")}
if (s.get("tls") or {}).get("listen"):
    prod_ports.add(split_addr(s["tls"]["listen"])[1])
# dev-copy.env records the address, and the setup scripts in scripts/drive/ write to the one it records.
if port in prod_ports:
    sys.exit(f"refusing: {addr} is on port {port}, one production listens on")
device_port = port + 200
if device_port in prod_ports:
    sys.exit(f"refusing: {addr}'s device listener port {device_port} (its port + 200) is one production listens on")


def offline(url):
    """The mock's URL for one that leaves the machine or reaches production; None to keep it."""
    try:
        u = urllib.parse.urlsplit(url or "")
        h, p = u.hostname or "", u.port or (443 if u.scheme == "https" else 80)
    except ValueError:
        return mock
    if not url or (loopback(h) and p not in prod_ports):
        return None
    return mock + u.path.rstrip("/")


def blank_pairs(raw):
    """[[name, value], ...] with every value DEV; the pairs and how many held a value."""
    try:
        pairs = json.loads(raw) if raw else []
    except ValueError:
        return json.dumps([]), 1
    n = sum(1 for p in pairs if isinstance(p, list) and len(p) == 2 and p[1])
    return json.dumps([[p[0], DEV if p[1] else p[1]] for p in pairs
                       if isinstance(p, list) and len(p) == 2]), n


s.update(container_prefix=prefix, bind_addr=addr, legacy_container_names=[])
# Off, and should a page turn it on: loopback only, on a port of the copy's own (production's device CA
# is in the copy, so never on production's address or port).
s.setdefault("devices", {}).update(listener=False, listen="loopback", port=device_port)
if hold == "1":
    s.setdefault("hold", {})["active"] = True
# Tokens production sends to Hugging Face, its update feed and the forges, and the background
# checks that would send them: off whatever the opt-outs say.
tokens = 0
for k in ("hf_token", "update_token"):
    if s.get(k):
        s[k], tokens = DEV, tokens + 1
forge = s.get("forge_tokens") or {}
tokens += sum(1 for v in forge.values() if v)
s["forge_tokens"] = {h: DEV if v else v for h, v in forge.items()}
s["update_check_enabled"] = False
s["build_update_check_hours"] = 0
tls_off = bool((s.get("tls") or {}).get("listen"))
if tls_off:
    s["tls"]["listen"] = ""
c.execute("UPDATE settings SET value = ? WHERE key = 'settings'", (json.dumps(s),))
c.execute("UPDATE agents SET enabled = 0")
stopped = c.execute("UPDATE hf_models SET status = 'failed', error = ? "
                    "WHERE status IN ('queued', 'downloading')", (NOTE,)).rowcount
# A build run's log in production's data dir: Promote and Verify append to it.
logs = c.execute("UPDATE build_runs SET log_path = NULL WHERE log_path LIKE ? || '/%'",
                 (prod,)).rowcount

ups = moved = keys = hdrs = 0
if real_up != "1":
    for uid, base, key, extra in c.execute(
            "SELECT id, base_url, api_key, extra_headers FROM upstreams").fetchall():
        ups += 1
        new = offline(base)
        if new is None:
            continue
        extra, n = blank_pairs(extra)
        c.execute("UPDATE upstreams SET base_url = ?, api_key = ?, extra_headers = ? WHERE id = ?",
                  (new, DEV if key else key, extra, uid))
        moved, keys, hdrs = moved + 1, keys + bool(key), hdrs + n

mcps = mcp_off = mcp_vals = agent_rows = 0
for mid, transport, url, env, headers, agent in c.execute(
        "SELECT id, transport, url, env, headers, agent_id FROM mcp_servers").fetchall():
    mcps += 1
    if agent:
        # Always the copy's own proxy, the one address an agent row may name (agents::service::mcp_url).
        c.execute("UPDATE mcp_servers SET url = ? WHERE id = ?", (f"{own}/agents/{agent}/mcp", mid))
        agent_rows += 1
    if real_mcp == "1" or transport == "device":
        # A device row has no command and no URL: it is served over the device listener, off above.
        continue
    env, n1 = blank_pairs(env)
    headers, n2 = blank_pairs(headers)
    new = None if agent else offline(url)
    c.execute("UPDATE mcp_servers SET enabled = 0, autostart = 0, env = ?, headers = ?, "
              "url = COALESCE(?, url) WHERE id = ?", (env, headers, new, mid))
    mcp_off, mcp_vals = mcp_off + 1, mcp_vals + n1 + n2
c.commit()

s = json.loads(c.execute("SELECT value FROM settings WHERE key = 'settings'").fetchone()[0])
on = c.execute("SELECT count(*) FROM agents WHERE enabled = 1").fetchone()[0]
live = c.execute("SELECT count(*) FROM hf_models "
                 "WHERE status IN ('queued', 'downloading')").fetchone()[0]
mcp_on = c.execute("SELECT count(*) FROM mcp_servers WHERE enabled = 1").fetchone()[0]
reaches = [w for w, o in (("cloud upstreams with production's keys (LMGW_DEV_COPY_REAL_UPSTREAMS=1)",
                           real_up), ("production's MCP servers (LMGW_DEV_COPY_REAL_MCP=1)", real_mcp))
           if o == "1"]
mode = "reaches " + " and ".join(reaches) if reaches else "offline"
up_part = ("upstreams kept as production has them" if real_up == "1" else
           f"upstreams re-pointed to {mock} {moved} of {ups} ({keys} keys and {hdrs} header values "
           f"now '{DEV}', left on loopback {ups - moved})")
mcp_part = ("MCP servers kept as production has them" if real_mcp == "1" else
            f"MCP servers off {mcp_off} of {mcps} ({mcp_vals} env and header values now '{DEV}'; "
            f"left on {mcp_on}: device rows)")
print(f"copied: prefix {s['container_prefix']}, bind {s['bind_addr']}, "
      f"device listener off (loopback, port {device_port}), source's GPU hold {'on' if src_hold else 'off'} (recorded), "
      f"{'hold on, ' if hold == '1' else ''}"
      f"legacy names {s['legacy_container_names']}, agents enabled {on}, "
      f"hf downloads marked failed {stopped} (left to resume {live}); "
      f"{'offline' if mode == 'offline' else 'NOT OFFLINE, ' + mode}: {up_part}, "
      f"{mcp_part}, agent MCP rows on the copy's own address {agent_rows}, tokens now '{DEV}' "
      f"{tokens} (Hugging Face, update feed, forges), update checks off, build update check off, "
      f"{'TLS listener off, ' if tls_off else ''}build logs in production's dir unlinked {logs}; "
      f"Hugging Face, the audio catalog, GitHub's API and the update feed are read from {mock}")
with open(env_path, "w") as f:
    f.write("# Written by scripts/dev-copy.sh copy: start passes these to the gateway (the endpoints of\n"
            "# the copy's mock) and reports LMGW_DEV_COPY_MODE; may-load reads LMGW_DEV_COPY_SOURCE_HOLD.\n"
            f"LMGW_DEV_COPY_MODE={mode}\n"
            f"LMGW_DEV_COPY_ADDR={addr}\n"
            f"LMGW_DEV_COPY_SOURCE_HOLD={src_hold}\n"
            f"LMGW_DEV_COPY_DEVICE_PORT={device_port}\n"
            f"LMGW_DEV_COPY_MADE={datetime.datetime.now().astimezone().isoformat(timespec='seconds')}\n"
            f"HF_ENDPOINT={mock}\n"
            f"LMGW_AUDIO_CATALOG_ENDPOINT={mock}\n"
            f"LMGW_GITHUB_API={mock}\n"
            f"LMGW_UPDATE_ENDPOINT={mock}/update/manifest.json\n")
EOF
    echo "still reaching production's paths or the network: a row's own extra run args, any agent you re-enable here (its read-write mounts are production's), an MCP server you re-enable or Test (its command runs as configured), and a forge, git remote or image registry an explicit Check, Build or Pull asks"
    ;;
start|fresh)
    if [ "$cmd" = fresh ]; then
        if [ -e "$dir" ] && [ -n "$(ls -A "$dir" 2>/dev/null)" ]; then
            echo "refusing: $dir exists and is not empty (fresh needs an empty or missing dir)" >&2
            exit 1
        fi
        prefix="${LMGW_DEV_COPY_PREFIX:-lmgw-dev}"
        valid_prefix "$prefix" || { echo "refusing: LMGW_DEV_COPY_PREFIX='$prefix'" >&2; exit 2; }
        hold="${LMGW_DEV_COPY_HOLD:-}"
        case "$hold" in '' | 0 | 1) ;; *) echo "refusing: LMGW_DEV_COPY_HOLD must be 1 (or unset), got '$hold'" >&2; exit 2 ;; esac
        case "${addr##*:}" in '' | *[!0-9]*) echo "refusing: '$addr' has no port" >&2; exit 2 ;; esac
        [ "${addr##*:}" -le 65335 ] || { echo "refusing: '$addr': its device listener goes on its port + 200" >&2; exit 2; }
        device_port=$((${addr##*:} + 200))
        mkdir -p "$dir"
        # No source, so no source hold to record: may-load reads unknown as "no".
        printf '%s\n' "# Written by scripts/dev-copy.sh fresh: start passes these to the gateway; may-load reads" \
            "# LMGW_DEV_COPY_SOURCE_HOLD (a fresh instance has no source whose hold it could record)." \
            "LMGW_DEV_COPY_MODE=fresh" "LMGW_DEV_COPY_ADDR=$addr" "LMGW_DEV_COPY_SOURCE_HOLD=unknown" \
            "LMGW_DEV_COPY_DEVICE_PORT=$device_port" "LMGW_DEV_COPY_MADE=$(date -Iseconds)" "LMGW_CONTAINER_PREFIX=$prefix" > "$dir/$env_file"
    else
        [ -e "$dir/lmgw.sqlite" ] || { echo "no copy at $dir (scripts/dev-copy.sh copy first)" >&2; exit 1; }
        [ -f "$dir/$env_file" ] || { echo "refusing: $dir has no $env_file, so its copy step did not set it apart (a copy made before the step took upstreams and MCP servers offline, or one whose step failed): remove it and copy again" >&2; exit 1; }
        # The copy's endpoints for Hugging Face, the audio catalog, GitHub's API and the update feed
        # (its mock), and its mode; never a registry token from this shell.
        runner_env=()
        while IFS= read -r line; do
            case "$line" in [A-Z]*=*) runner_env+=("$line") ;; esac
        done < "$dir/$env_file"
        mode="$(sed -n 's/^LMGW_DEV_COPY_MODE=//p' "$dir/$env_file")"
        case "$mode" in offline | fresh) ;; *) echo "this copy can reach ${mode#reaches }" ;; esac
        made_for="$(sed -n 's/^LMGW_DEV_COPY_ADDR=//p' "$dir/$env_file")"
        if [ -n "$made_for" ] && [ "$made_for" != "$addr" ]; then
            echo "refusing: $dir was made for $made_for (its mock is that port + 100, and the setup scripts write only there), not $addr: start it on $made_for" >&2
            exit 1
        fi
    fi
    if alive; then
        echo "already running: pid $(cat "$dir.pid")" >&2
        exit 1
    fi
    case "${LMGW_DEV_COPY_RELEASE:-}" in
        '') profile=() runner=target/debug/examples/headless ;;
        1) profile=(--release) runner=target/release/examples/headless ;;
        *) echo "refusing: LMGW_DEV_COPY_RELEASE must be 1 (or unset), got '${LMGW_DEV_COPY_RELEASE}'" >&2; exit 2 ;;
    esac
    cargo build "${profile[@]}" -p lmgw-core -j 8 --example headless > "$dir.build.log" 2>&1 \
        || { tail -20 "$dir.build.log" >&2; exit 1; }
    if [ "$cmd" = start ]; then
        # A copy deleted while the build ran must not boot an empty instance on a dir that is gone.
        [ -e "$dir/lmgw.sqlite" ] || { echo "refusing to start: $dir/lmgw.sqlite vanished while the build ran" >&2; exit 1; }
    else
        [ -d "$dir" ] || { echo "refusing to start: $dir vanished while the build ran" >&2; exit 1; }
        runner_env=(LMGW_CONTAINER_PREFIX="$prefix")
    fi
    # Nor a deployment from this shell: LMGW_DEPLOYMENT=container seeds devices.listen (to every
    # address unless LMGW_DEVICES_LISTEN says otherwise) on a database it has not seeded yet.
    # And no image download it begins by itself (LMGW_AUTO_PULL=off, last, so no line of dev-copy.env
    # turns it on): no engine pre-fetch, no engine with a model download, no start's missing engine.
    env -u LMGW_REGISTRY_TOKEN -u LMGW_DEPLOYMENT -u LMGW_DEVICES_LISTEN "${runner_env[@]}" LMGW_DATA_DIR="$dir" LMGW_DEV=1 LMGW_AUTO_PULL=off setsid nohup "$runner" "$addr" \
        > "$dir.log" 2>&1 < /dev/null &
    echo $! > "$dir.pid"
    wait_s="${LMGW_DEV_COPY_WAIT:-300}"
    case "$wait_s" in '' | *[!0-9]*) echo "LMGW_DEV_COPY_WAIT must be whole seconds, got '$wait_s'" >&2; exit 2 ;; esac
    t0=$SECONDS
    while :; do
        # curl prints 000 when nothing answered; every real status means up.
        code="$(curl -s -o /dev/null -m 5 -w '%{http_code}' "http://$addr/health" || true)"
        [ "$code" != "000" ] && break
        alive || { echo "the gateway exited before it answered:" >&2; tail -20 "$dir.log" >&2; exit 1; }
        waited=$((SECONDS - t0))
        if [ "$wait_s" -gt 0 ] && [ "$waited" -ge "$wait_s" ]; then
            echo "no answer from http://$addr after ${waited} s (pid $(cat "$dir.pid") still running, LMGW_DEV_COPY_WAIT=$wait_s)." >&2
            echo "last log lines:" >&2; tail -5 "$dir.log" >&2
            echo "a slow boot: read $dir.log, then re-run with a larger LMGW_DEV_COPY_WAIT (0 = no cap); or stop it: scripts/dev-copy.sh stop $dir" >&2
            exit 1
        fi
        [ "$waited" -gt 0 ] && [ $((waited % 10)) -eq 0 ] && echo "still booting after ${waited} s: $(tail -1 "$dir.log" | sed 's/\x1b\[[0-9;]*m//g' | cut -c1-140)" >&2
        sleep 1
    done
    # The login line is logged just before the listener answers; strip colour codes, then take it.
    token=""
    for _ in 1 2 3 4 5; do
        token="$(sed 's/\x1b\[[0-9;]*m//g' "$dir.log" | grep -m1 -o 'login?token=[A-Za-z0-9_-]*' | cut -d= -f2 || true)"
        [ -n "$token" ] && break
        sleep 1
    done
    if [ -z "$token" ]; then
        echo "UP, BUT NO OWNER TOKEN: the gateway answers on http://$addr (pid $(cat "$dir.pid")) yet $dir.log has no 'login?token=' line; $dir.token not written." >&2
        echo "the login line's format probably changed: grep -n token $dir.log, then fix this script." >&2
        exit 1
    fi
    (umask 077; printf '%s\n' "$token" > "$dir.token")
    if [ "$cmd" = fresh ]; then
        # The device listener's defaults are loopback and the HTTP port + 1, a port the next dev
        # instance may take: the copy's rule instead, port + 200, written before anything turns it on.
        dcode="$(curl -s -o /dev/null -m 10 -w '%{http_code}' -X POST -H "Authorization: Bearer $token" -H 'content-type: application/json' -d "{\"devices\":{\"listen\":\"loopback\",\"port\":$device_port}}" "http://$addr/api/op/settings_set" || true)"
        [ "$dcode" = 200 ] || { echo "UP, BUT THE DEVICE LISTENER'S ADDRESS WAS NOT SET (settings_set: HTTP $dcode): stop it, or set Settings → Devices to loopback, port $device_port, by hand" >&2; exit 1; }
    fi
    if [ "$cmd" = fresh ] && [ "${hold:-}" = 1 ]; then
        hcode="$(curl -s -o /dev/null -m 10 -w '%{http_code}' -X POST -H "Authorization: Bearer $token" -H 'content-type: application/json' -d '{"active":true}' "http://$addr/api/op/hold_set" || true)"
        [ "$hcode" = 200 ] || { echo "UP, BUT THE GPU HOLD WAS NOT SWITCHED ON (hold_set: HTTP $hcode): stop it or set it by hand" >&2; exit 1; }
        echo "gpu hold on"
    fi
    echo "up after $((SECONDS - t0)) s (/health: HTTP $code): http://$addr (pid $(cat "$dir.pid"), log $dir.log, owner bearer in $dir.token)"
    ;;
stop)
    if ! alive; then
        echo "not running"
        rm -f "$dir.pid"
        remove_stopped_containers
        exit 0
    fi
    pid="$(cat "$dir.pid")"
    kill -INT "$pid"
    for _ in $(seq 1 60); do
        kill -0 "$pid" 2>/dev/null || { rm -f "$dir.pid"; echo "stopped (pid $pid)"; remove_stopped_containers; exit 0; }
        sleep 1
    done
    echo "pid $pid still running after 60 s" >&2
    exit 1
    ;;
may-load)
    override="${LMGW_DEV_COPY_LOAD_DESPITE_UNKNOWN_HOLD:-}"
    case "$override" in '' | 1) ;; *) echo "refusing: LMGW_DEV_COPY_LOAD_DESPITE_UNKNOWN_HOLD must be 1 (or unset), got '$override'" >&2; exit 2 ;; esac
    src="" made="an unknown time"
    if [ -f "$dir/$env_file" ]; then
        src="$(sed -n 's/^LMGW_DEV_COPY_SOURCE_HOLD=//p' "$dir/$env_file")"
        made="$(sed -n 's/^LMGW_DEV_COPY_MADE=//p' "$dir/$env_file")"
        made="${made:-an unknown time}"
    fi
    case "$src" in
    0) echo "$dir may load a model: its source's GPU hold was off when it was made ($made; a hold switched on since is not seen)" ;;
    1) echo "$dir may not load a model: its source's GPU hold was on when it was made ($made), so the card is in use elsewhere" >&2; exit 1 ;;
    *)
        if [ "$override" = 1 ]; then
            echo "$dir may load a model: it has no source whose GPU hold it recorded, and LMGW_DEV_COPY_LOAD_DESPITE_UNKNOWN_HOLD=1 says the card is free"
        else
            echo "$dir may not load a model: whether the card is in use elsewhere is unknown (it records no source's GPU hold$([ -f "$dir/$env_file" ] || echo ": it has no $env_file")); set LMGW_DEV_COPY_LOAD_DESPITE_UNKNOWN_HOLD=1 when you know the card is free" >&2
            exit 1
        fi
        ;;
    esac
    ;;
*)
    sed -n '2,10p' "$0" >&2
    exit 2
    ;;
esac
