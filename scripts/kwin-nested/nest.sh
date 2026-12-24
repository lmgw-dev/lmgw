#!/usr/bin/env bash
# A nested, invisible kwin_wayland --virtual on a private D-Bus (no activation): a KWin/Breeze session for
# checking the Tauri shell's window behaviour without a window on the desktop.
#
# Usage: scripts/kwin-nested/nest.sh      runs in the foreground until it is stopped: kill the pids in
#        <root>/nest/pids by PID (kwin first, then dbus); or Ctrl-C when it runs in a terminal.
#
# Environment: KWIN_NEST_ROOT (default <repo>/target/kwin-nested; the session lives in <root>/nest, which
#   is deleted and made again on every start, so keep nothing else there), KWIN_NEST_SOCKET (the
#   compositor's Wayland socket name, default wayland-nested), KWIN_NEST_FAKEIN (the fakein binary KWin
#   lets drive fake input, default <root>/fakein; build it first: see fakein.c).
# Companions: in.sh runs a Qt/GTK client inside, lmgw-nested.sh the debug shell, kq.sh asks KWin for
# window geometry, fakein.c drives pointer and keys, snw.py gives the tray a StatusNotifierWatcher,
# ev.py evaluates JavaScript in the shell's webview.
# The session gets the desktop's KDE look by COPYING ~/.config/{kdeglobals,kwinrc,breezerc,kcminputrc,
# kglobalshortcutsrc,kwinrulesrc,kxkbrc} and gtk-3.0/settings.ini into <root>/nest/config at run time
# (the repo holds none of them). It runs with `env -i`, so no WAYLAND_DISPLAY, DISPLAY or bus of the
# desktop session reaches it. First used 2026-11-25 with KWin 6.8.3 and two virtual 2560x1440 outputs.
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="${KWIN_NEST_ROOT:-$(cd "$here/../.." && pwd)/target/kwin-nested}"
sock="${KWIN_NEST_SOCKET:-wayland-nested}"
fakein="${KWIN_NEST_FAKEIN:-$root/fakein}"
dir="$root/nest"
rm -rf "$dir"; mkdir -p "$dir"/{run,config/gtk-3.0,data/applications,cache,state,home}
chmod 700 "$dir/run"
for f in kdeglobals kwinrc breezerc kcminputrc kglobalshortcutsrc kwinrulesrc kxkbrc; do [ -e ~/.config/$f ] && cp ~/.config/$f "$dir/config/"; done
[ -e ~/.config/gtk-3.0/settings.ini ] && cp ~/.config/gtk-3.0/settings.ini "$dir/config/gtk-3.0/"
cat > "$dir/data/applications/nested-fakein.desktop" <<D
[Desktop Entry]
Type=Application
Name=nested fakein
Exec=$fakein
NoDisplay=true
X-KDE-Wayland-Interfaces=org_kde_kwin_fake_input
D
cat > "$dir/bus.conf" <<B
<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN" "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig><type>session</type><listen>unix:path=$dir/run/bus</listen><auth>EXTERNAL</auth>
<policy context="default"><allow send_destination="*" eavesdrop="true"/><allow eavesdrop="true"/><allow own="*"/></policy></busconfig>
B
dbus-daemon --config-file="$dir/bus.conf" --nofork --nopidfile & dpid=$!
echo "dbus $dpid" > "$dir/pids"
trap 'kill $dpid 2>/dev/null || true' EXIT
for _ in $(seq 50); do [ -S "$dir/run/bus" ] && break; sleep 0.1; done
env -i HOME="$dir/home" PATH="$PATH" LANG=C.UTF-8 XDG_RUNTIME_DIR="$dir/run" XDG_CONFIG_HOME="$dir/config" \
  XDG_DATA_HOME="$dir/data" XDG_CACHE_HOME="$dir/cache" XDG_STATE_HOME="$dir/state" \
  XDG_DATA_DIRS=/usr/local/share:/usr/share XDG_CONFIG_DIRS=/etc/xdg XDG_CURRENT_DESKTOP=KDE XDG_SESSION_TYPE=wayland \
  KDE_FULL_SESSION=true DBUS_SESSION_BUS_ADDRESS="unix:path=$dir/run/bus" \
  QT_FORCE_STDERR_LOGGING=1 QT_LOGGING_RULES="js.debug=true" \
  kwin_wayland --virtual --output-count 2 --width 2560 --height 1440 --socket "$sock" --no-lockscreen \
  > "$dir/kwin.log" 2>&1 & kpid=$!
echo "kwin $kpid" >> "$dir/pids"
wait $kpid || true
