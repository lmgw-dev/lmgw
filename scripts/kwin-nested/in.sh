#!/usr/bin/env bash
# Run a KDE/Qt/GTK client inside the nested session (nest.sh) with a private HOME.
#
# Usage: scripts/kwin-nested/in.sh <command> [args...]      e.g. in.sh qdbus-qt6 org.kde.KWin /KWin supportInformation
# Environment: KWIN_NEST_ROOT, KWIN_NEST_SOCKET as in nest.sh. Refuses when the session is not up.
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="${KWIN_NEST_ROOT:-$(cd "$here/../.." && pwd)/target/kwin-nested}"
sock="${KWIN_NEST_SOCKET:-wayland-nested}"
dir="$root/nest"
[ -S "$dir/run/$sock" ] || { echo "no nested session: start scripts/kwin-nested/nest.sh first ($dir/run/$sock is missing)" >&2; exit 1; }
exec env -i HOME="$dir/home" PATH="$PATH" LANG=C.UTF-8 XDG_RUNTIME_DIR="$dir/run" XDG_CONFIG_HOME="$dir/config" \
  XDG_DATA_HOME="$dir/data" XDG_CACHE_HOME="$dir/cache" XDG_STATE_HOME="$dir/state" \
  XDG_DATA_DIRS=/usr/local/share:/usr/share XDG_CONFIG_DIRS=/etc/xdg XDG_CURRENT_DESKTOP=KDE XDG_SESSION_TYPE=wayland \
  KDE_FULL_SESSION=true DBUS_SESSION_BUS_ADDRESS="unix:path=$dir/run/bus" WAYLAND_DISPLAY="$sock" \
  QT_QPA_PLATFORM=wayland GDK_BACKEND=wayland NO_AT_BRIDGE=1 KWIN_NEST=1 "$@"
