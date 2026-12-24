#!/usr/bin/env bash
# Run wkn.py (WebKitGTK 6.0 with GPU compositing, the real engine of the app window) inside a nested,
# virtual kwin_wayland on a private bus: nothing opens on the desktop.
#
# Usage: scripts/feel/wkn.sh [--scheme dark|light] BASE TOKEN_FILE STEPS.json OUT.jsonl [TIMEOUT_S]
#   --scheme    the system colour scheme the page sees (prefers-color-scheme); dark by default
#   BASE        the dashboard origin (a dev copy, or scripts/feel/proxy.py in front of one: use the proxy
#               and a release dist for numbers worth quoting; a debug bundle is about 6 times slower)
#   TOKEN_FILE  the dev copy's <dir>.token      STEPS.json  wkn.py's steps (its header lists them)
#   OUT.jsonl   results are appended, one {t, tag, v} per line      TIMEOUT_S  default 600
# Environment: WKN_PERSIST (the browser profile dir with its disk cache; default <repo>/target/feel/wkn-profile),
#   WKN_LOG (kwin's and the session's output; default <repo>/target/feel/wkn-kwin.log).
# The session sets __NV_DISABLE_EXPLICIT_SYNC=1 (the NVIDIA/Wayland workaround) and unsets DISPLAY.
# It runs on the private session bus dbus-run-session starts for the nested kwin, never on the desktop's:
# a portal, notification or MPRIS call from the page stays inside (wkn.py's steps need no other bus).
# Without dbus-run-session it refuses to start. Measured first on 2026-11-25
# (WebKitGTK 2.52, load average 0.9 to 2.9): see feel.py's header for the numbers.
set -euo pipefail
D="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo="$(cd "$D/../.." && pwd)"
scheme=dark
if [ "${1:-}" = --scheme ]; then
    case "${2:-}" in dark | light) scheme="$2" ;; *) echo "wkn.sh: --scheme takes dark or light" >&2; exit 2 ;; esac
    shift 2
fi
[ "$#" -ge 4 ] || { sed -n '2,10p' "$0" >&2; exit 2; }
log="${WKN_LOG:-$repo/target/feel/wkn-kwin.log}"
mkdir -p "$(dirname "$log")"
session="$(mktemp "${TMPDIR:-/tmp}/wkn-session.XXXXXX")"
trap 'rm -f "$session"' EXIT
command -v dbus-run-session > /dev/null || { echo "wkn.sh: dbus-run-session is missing: the nested session would get the desktop's bus" >&2; exit 2; }
export WKN_DESKTOP_BUS="${DBUS_SESSION_BUS_ADDRESS:-}"
cat > "$session" <<'IN'
#!/usr/bin/env bash
# dbus-run-session's bus, checked: never the desktop's.
if [ -z "${DBUS_SESSION_BUS_ADDRESS:-}" ] || [ "$DBUS_SESSION_BUS_ADDRESS" = "$WKN_DESKTOP_BUS" ]; then
    echo "wkn.sh: the nested session has no private bus; not starting the webview" >&2
    exit 2
fi
unset WKN_DESKTOP_BUS
export __NV_DISABLE_EXPLICIT_SYNC=1
unset DISPLAY
IN
# wkn.py's command line, each argument quoted as it is (a path with a space stays one argument).
printf 'exec python3 %q --scheme %q %q %q %q %q\n' "$D/wkn.py" "$scheme" "$1" "$2" "$3" "$4" >> "$session"
chmod +x "$session"
timeout "${5:-600}" dbus-run-session -- kwin_wayland --virtual --socket "wayland-feel-$$" \
  --width 1500 --height 1000 --no-lockscreen --no-global-shortcuts \
  --exit-with-session "$session" > "$log" 2>&1 || echo "kwin exit $? (log $log)"
