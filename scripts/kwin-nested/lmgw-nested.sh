#!/usr/bin/env bash
# The debug shell (target/debug/lmgw) on a dev copy, its window in the nested KWin, its bus the nested one.
#
# Usage: KWIN_NEST_DATA_DIR=<dev copy dir> scripts/kwin-nested/lmgw-nested.sh [lmgw args...]
#   The data dir is a dev copy made with scripts/dev-copy.sh copy (never production's: the shell refuses
#   it anyway); its gateway must not be running when this starts, the shell starts its own. The copy's
#   dev-copy.env (written by copy: the offline copy's mock endpoints) is passed to the shell; a copy without
#   one was not taken offline and is refused.
# Environment: KWIN_NEST_DATA_DIR (required), KWIN_NEST_ROOT, KWIN_NEST_SOCKET as in nest.sh,
#   LMGW_BIN (default <repo>/target/debug/lmgw), WEBKIT_INSPECTOR_HTTP_SERVER=127.0.0.1:<port> to let
#   ev.py read the webview, RUST_LOG.
# Only the nested compositor's Wayland socket is used: WAYLAND_DISPLAY is its absolute path, DISPLAY and
# WAYLAND_SOCKET are unset, so no window can open on the desktop session.
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo="$(cd "$here/../.." && pwd)"
root="${KWIN_NEST_ROOT:-$repo/target/kwin-nested}"
sock="${KWIN_NEST_SOCKET:-wayland-nested}"
dir="$root/nest"
: "${KWIN_NEST_DATA_DIR:?set KWIN_NEST_DATA_DIR to a dev copy (scripts/dev-copy.sh copy <dir> <addr>)}"
[ -S "$dir/run/$sock" ] || { echo "no nested session: start scripts/kwin-nested/nest.sh first" >&2; exit 1; }
[ -f "$KWIN_NEST_DATA_DIR/dev-copy.env" ] || { echo "refusing: $KWIN_NEST_DATA_DIR has no dev-copy.env, so it was not taken offline: make a fresh copy with scripts/dev-copy.sh copy" >&2; exit 1; }
while IFS= read -r line; do case "$line" in [A-Z]*=*) export "${line?}" ;; esac; done < "$KWIN_NEST_DATA_DIR/dev-copy.env"
unset LMGW_REGISTRY_TOKEN
unset DISPLAY WAYLAND_SOCKET
export WAYLAND_DISPLAY="$dir/run/$sock" DBUS_SESSION_BUS_ADDRESS="unix:path=$dir/run/bus" GDK_BACKEND=wayland \
  NO_AT_BRIDGE=1 XDG_CURRENT_DESKTOP=KDE LMGW_DATA_DIR="$KWIN_NEST_DATA_DIR" LMGW_DEV=1 \
  RUST_LOG="${RUST_LOG:-lmgw=debug,lmgw_core=info}"
exec "${LMGW_BIN:-$repo/target/debug/lmgw}" "$@"
