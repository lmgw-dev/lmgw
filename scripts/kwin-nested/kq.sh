#!/usr/bin/env bash
# Run a KWin script in the nested KWin and print its print() lines: window geometry and state.
#
# Usage: scripts/kwin-nested/kq.sh 'L().forEach(w => P(D(w)))'      (the body is JavaScript for KWin's scripting API)
#   Helpers the body can call: L() the normal windows, D(w) a window's caption, pid, frame/client/buffer
#   geometry as [x,y,w,h], active, maximizable, quickTileMode, fullScreen, minimized, noBorder, output,
#   minSize, resourceClass and desktopFileName; P(obj) prints obj as one JSON line; R(g) a rect as an array.
# Environment: KWIN_NEST_ROOT as in nest.sh. Needs the session (nest.sh) and qdbus-qt6.
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="${KWIN_NEST_ROOT:-$(cd "$here/../.." && pwd)/target/kwin-nested}"
[ -n "${1:-}" ] || { sed -n '2,8p' "$0" >&2; exit 2; }
js=$(mktemp -p "$root/nest/run" --suffix=.js)
tag="Q$$"
cat > "$js" <<J
function R(g){return g?[g.x,g.y,g.width,g.height]:null}
function D(w){return {cap:w.caption,pid:w.pid,frame:R(w.frameGeometry),client:R(w.clientGeometry),buf:R(w.bufferGeometry),active:workspace.activeWindow===w,max:w.maximizable,qt:w.quickTileMode,full:w.fullScreen,minimized:w.minimized,noBorder:w.noBorder,out:w.output?w.output.name:null,minSize:[w.minSize.width,w.minSize.height],cls:w.resourceClass,desk:w.desktopFileName}}
function P(o){print("$tag "+JSON.stringify(o))}
function L(){return workspace.windowList().filter(w=>w.normalWindow)}
$1
J
n=$(wc -l < "$root/nest/kwin.log")
id=$("$here/in.sh" qdbus-qt6 org.kde.KWin /Scripting org.kde.kwin.Scripting.loadScript "$js" "$tag")
"$here/in.sh" qdbus-qt6 org.kde.KWin /Scripting/Script$id org.kde.kwin.Script.run >/dev/null
sleep 0.3
"$here/in.sh" qdbus-qt6 org.kde.KWin /Scripting org.kde.kwin.Scripting.unloadScript "$tag" >/dev/null
rm -f "$js"
tail -n +$((n+1)) "$root/nest/kwin.log" | grep -o "$tag .*" | sed "s/^$tag //"
