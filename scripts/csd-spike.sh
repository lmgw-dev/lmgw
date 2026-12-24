#!/usr/bin/env bash
# Usage: scripts/csd-spike.sh [--demo]   build the shell, run it on a copy of the installed app's data; --demo shows the design sample instead of the dashboard
#
# The shell draws its own window frame by default now (LMGW_WINDOW=csd below is redundant but harmless);
# this script's value is the separate data copy.
# The copy lives in target/csd-spike/data (made once with scripts/dev-copy.sh copy, bound to
# 127.0.0.1:8871) and is set apart before its first boot: container_prefix lmgw-csd, the GPU hold on
# (no local model starts; both set by dev-copy.sh's variables), the device listener off, and offline as
# every dev copy is (dev-copy.sh copy: upstreams on its mock at 127.0.0.1:8971 with the key dev-copy, MCP
# servers off); the shell gets the copy's dev-copy.env, so Hugging Face, GitHub and the update feed are
# read from that mock too. A copy made before that step is refused: remove target/csd-spike. It still holds
# the installed app's other data: remove target/csd-spike when done. Ctrl-C quits the shell (its teardown runs).
set -euo pipefail
cd "$(dirname "$0")/.."

demo=0
case "${1:-}" in
    "") ;;
    --demo) demo=1 ;;
    *) sed -n '2p' "$0" >&2; exit 2 ;;
esac

dir="$(realpath -m target/csd-spike/data)"
if [ ! -e "$dir/lmgw.sqlite" ]; then
    LMGW_DEV_COPY_PREFIX=lmgw-csd LMGW_DEV_COPY_HOLD=1 scripts/dev-copy.sh copy "$dir" 127.0.0.1:8871
    python3 - "$dir/lmgw.sqlite" <<'EOF'
import json, sqlite3, sys
c = sqlite3.connect(sys.argv[1])
s = json.loads(c.execute("SELECT value FROM settings WHERE key = 'settings'").fetchone()[0])
s.setdefault("devices", {})["listener"] = False
c.execute("UPDATE settings SET value = ? WHERE key = 'settings'", (json.dumps(s),))
c.commit()
print(f"set apart: prefix {s['container_prefix']}, hold {s['hold']['active']}, "
      f"device listener {s['devices']['listener']}")
EOF
fi
[ -f "$dir/dev-copy.env" ] || { echo "refusing: $dir has no dev-copy.env, so it was not taken offline (made before scripts/dev-copy.sh copy did that): remove target/csd-spike and run again" >&2; exit 1; }

# The shell (cargo) and the dashboard it serves from crates/lmgw-ui/dist (trunk): a debug
# shell reads that folder from disk, so a stale dist shows an old UI. Both wait for the
# shared build lock, which a running gate can hold for minutes.
echo "csd-spike: building the shell and the dashboard (waits for the build lock) …" >&2
flock -o /tmp/lmgw-cargo-build.lock cargo build --workspace -j 8
(cd crates/lmgw-ui && flock -o /tmp/lmgw-cargo-build.lock trunk build)
echo "csd-spike: starting; the window shows once the dashboard has loaded (a debug build takes a few seconds)" >&2

while IFS= read -r line; do case "$line" in [A-Z]*=*) export "${line?}" ;; esac; done < "$dir/dev-copy.env"
unset LMGW_REGISTRY_TOKEN
export LMGW_DATA_DIR="$dir" LMGW_DEV=1 LMGW_WINDOW=csd
if [ "$demo" = 1 ]; then export LMGW_WINDOW_DEMO=1; fi
exec target/debug/lmgw
