#!/usr/bin/env python3
# Usage: scripts/feel/wkn.sh [--scheme dark|light] BASE TOKEN_FILE STEPS.json OUT.jsonl   (wkn.sh runs this inside a nested kwin_wayland --virtual)
"""Timing in the real engine: WebKitGTK 6.0 with GPU compositing in a nested, virtual
kwin (nothing on the desktop), the app's zoom 1.25 and a persistent network session
(disk cache, as the app window has), with instr.js injected at document start.
Steps: {"nav": path} {"js": expr, "tag": t} {"until": expr, "timeout": s} {"wait": s}
{"repeat": n, "steps": [...]}. Results (tag, value) are appended to OUT.jsonl.
The page sees a DARK system colour scheme unless --scheme light (the process's
gtk-application-prefer-dark-theme, which WebKitGTK reports as prefers-color-scheme)."""
import argparse
import json
import os
import time
from pathlib import Path

import gi
gi.require_version("Gtk", "4.0")
gi.require_version("WebKit", "6.0")
from gi.repository import Gtk, WebKit, GLib, Gio  # noqa: E402

ap = argparse.ArgumentParser()
ap.add_argument("base")
ap.add_argument("token_file")
ap.add_argument("steps_file")
ap.add_argument("out")
ap.add_argument("--scheme", choices=["dark", "light"], default="dark",
                help="the system colour scheme the page sees (prefers-color-scheme)")
cli = ap.parse_args()
base, token_file, steps_file, out = cli.base, cli.token_file, cli.steps_file, cli.out
token = Path(token_file).read_text().strip()
steps = json.loads(Path(steps_file).read_text())
here = Path(__file__).parent
init = (here / "instr.js").read_text()
persist = os.environ.get("WKN_PERSIST", str(here.parent.parent / "target" / "feel" / "wkn-profile"))
ZOOM = 1.25


def flat(st):
    for s in st:
        if "repeat" in s:
            for _ in range(s["repeat"]):
                yield from flat(s["steps"])
        else:
            yield s


queue = list(flat(steps))
outf = open(out, "a")


def emit(tag, val):
    outf.write(json.dumps({"t": round(time.time(), 3), "tag": tag, "v": val}) + "\n")
    outf.flush()


def cpu_ticks():
    """utime+stime (clock ticks) of every process whose parent chain reaches us, by name."""
    me = os.getpid()
    procs = {}
    for d in os.listdir("/proc"):
        if not d.isdigit():
            continue
        try:
            st = open(f"/proc/{d}/stat").read()
        except OSError:
            continue
        name = st[st.index("(") + 1:st.rindex(")")]
        f = st[st.rindex(")") + 2:].split()
        procs[int(d)] = (name, int(f[1]), int(f[11]) + int(f[12]))
    out = {}
    for pid, (name, ppid, t) in procs.items():
        p, hops = pid, 0
        while p and p != me and hops < 10:
            p = procs.get(p, (None, 0, 0))[1]
            hops += 1
        if p == me or pid == me:
            out[name] = out.get(name, 0) + t
    out["_hz"] = os.sysconf("SC_CLK_TCK")
    out["_t"] = time.monotonic()
    return out


def on_activate(app):
    # The system colour scheme (the page's prefers-color-scheme), dark by default as the other UI tools.
    Gtk.Settings.get_default().set_property("gtk-application-prefer-dark-theme", cli.scheme == "dark")
    win = Gtk.Window(application=app)
    win.set_decorated(False)
    win.set_default_size(1440, 960)
    os.makedirs(persist, exist_ok=True)
    session = WebKit.NetworkSession.new(persist + "/data", persist + "/cache")
    wv = WebKit.WebView(network_session=session)
    wv.set_zoom_level(ZOOM)
    wv.get_user_content_manager().add_script(WebKit.UserScript.new(
        init, WebKit.UserContentInjectedFrames.TOP_FRAME, WebKit.UserScriptInjectionTime.START, None, None))
    emit("hw_policy", str(wv.get_settings().get_hardware_acceleration_policy()))
    win.set_child(wv)
    win.present()
    load = {"cb": None}

    def on_load(_wv, ev):
        if ev == WebKit.LoadEvent.FINISHED and load["cb"]:
            cb, load["cb"] = load["cb"], None
            GLib.timeout_add(50, lambda: (cb(), False)[1])

    wv.connect("load-changed", on_load)

    def js(src, cb):
        def done(v, res):
            try:
                r = v.evaluate_javascript_finish(res)
                val = r.to_json(0) if r is not None else None
            except Exception as e:  # noqa: BLE001
                val = json.dumps("ERR " + str(e))
            cb(val)
        wv.evaluate_javascript(src, -1, None, None, None, done)

    def nxt():
        if not queue:
            outf.close()
            app.quit()
            return
        st = queue.pop(0)
        if "nav" in st:
            load["cb"] = nxt
            wv.load_uri(base + st["nav"])
        elif "js" in st:
            def got(v):
                try:
                    v = json.loads(v) if v is not None else None
                    if isinstance(v, str) and v[:1] in "{[":
                        v = json.loads(v)
                except (TypeError, ValueError):
                    pass
                if st.get("tag"):
                    emit(st["tag"], v)
                nxt()
            js(st["js"], got)
        elif "until" in st:
            t_end = time.monotonic() + st.get("timeout", 30)

            def poll():
                def got(v):
                    if v not in (None, "false", "null", "0", '""') or time.monotonic() > t_end:
                        if time.monotonic() > t_end:
                            emit("until-timeout", st["until"][:80])
                        nxt()
                    else:
                        GLib.timeout_add(100, lambda: (poll(), False)[1])
                js(st["until"], got)
            poll()
        elif "cpu" in st:
            emit("cpu " + st["cpu"], cpu_ticks())
            nxt()
        elif "wait" in st:
            GLib.timeout_add(int(st["wait"] * 1000), lambda: (nxt(), False)[1])
        else:
            nxt()

    load["cb"] = lambda: GLib.timeout_add(800, lambda: (nxt(), False)[1])
    wv.load_uri(f"{base}/api/session/login?token={token}")


app = Gtk.Application(application_id="dev.lmgw.feelwkn", flags=Gio.ApplicationFlags.NON_UNIQUE)
app.connect("activate", on_activate)
app.run([])
