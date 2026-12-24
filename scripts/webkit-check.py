#!/usr/bin/env python3
# Usage: scripts/webkit-check.py [--base URL] [--routes /a,/b,...] [--sizes WxH,...]
#                                 [--shots DIR] [--token-file PATH] [--json OUT]
#                                 [--backend auto|broadway|wayland] [--media] [--zoom 1.25]
#                                 [--drive STEPS.json] [--scheme dark|light]
"""WebKitGTK compatibility check for lmgw's dashboard.

Limits of --drive against ui-drive.py, first: a step that is one expression is
awaited when it gives a promise; a step that is a statement list runs as a
top-level script (its let and const reach the next steps, as in Chrome) and a
promise it ends on is NOT awaited here (WebKit does not hand it over, so such
an expect or until FAILs, saying so): end such a step on a plain value, or make
it one expression ((async () => { ... })()). No trusted input (click,
key, type, hover), --var or --init-script yet (below).

Every other UI script here (ui-matrix.py, ui-drive.py, screenshot.py) drives
headless Chrome over the Chrome DevTools Protocol. That is a different
rendering engine than the one the Tauri window actually uses (WebKitGTK
6.0/2.52 on this machine). This script loads the same routes in a real
WebKitWebView and runs the same kind of DOM probes, to catch engine-specific
breakage in the things the UX overhaul leans on: top-layer `popover`,
`<dialog>.showModal()`, `:has()`, container queries (`@container pane`),
`position: sticky` and ResizeObserver.

It never pops a window onto the desktop if it can help it: it tries the GTK
Broadway backend first (a virtual display served by `gtk4-broadwayd`, so the
WebView is realized and rendered without a Wayland surface ever appearing),
and only falls back to a real — brief — Wayland window if WebKit cannot
render there. The render path is picked the way the app picks it
(src-tauri/src/main.rs, render_workaround): on NVIDIA `__NV_DISABLE_EXPLICIT_SYNC=1`,
unless one of the WebKit render variables is already set. Each backend attempt
runs in a fresh subprocess: GDK picks its backend once per process and cannot
be steered mid-run.

--sizes are the view's (window) pixels, and --zoom (the app's interface
scale) divides them: at --zoom 1.25 a 1440x960 view is 1152x768 CSS px, the
size ui-matrix.py and ui-drive.py call 1152x768 at --dsf 1.25 (their sizes are
CSS pixels), while --sizes 1152x768 --zoom 1.25 is a 921x614 CSS page (the
rail sidebar, a one-pane window where they show two). A drive's {"size"} step
means the same window pixels here.

The page sees a DARK system colour scheme unless --scheme light (the process's
gtk-application-prefer-dark-theme, which WebKitGTK reports as prefers-color-scheme;
Broadway otherwise reports light): the app's theme is `system` when nothing is
stored, so a check that stores no theme renders dark, as it was written for.

Per (route, size) it evaluates one JS probe that checks CSS.supports() and
HTMLElement/HTMLDialogElement/ResizeObserver feature detection, main.content's
computed overflow and whether it actually scrolls, whether a known
`@container pane` rule is applying (the /usage grid's column span, and the
sidebar's `.app.rail` breakpoint), and whether a `table.data` header is really
sticky (scrolls its ancestor and checks the header's rect barely moved). Then
it saves a viewport PNG (`webkit_web_view_get_snapshot`).

On /chat it opens an existing thread (never "New chat" — that POSTs a real
thread) to reveal the model picker, clicks it, and checks the resulting
`[popover]` is `:popover-open` and inside the viewport. On /mcp-servers it
clicks the first server in the list to open its detail, checks the detail's
header and its first group are inside the viewport and the pane does not
scroll sideways — also at 1440x600, a short window the standard size list
does not cover — then goes back to the list (the narrow window's back
button, or the bare path). Neither interaction saves, deletes, tests,
starts, stops or toggles anything.

--media runs the page-audio probe of chat-voice WP6 (and WP7's dictation
round against a mock ASR answered in the page, and WP9's voice mode against
a bound session answered in the page, scripts/realtime-mock.js) instead of the route
probes: scripts/media-probe.js on /chat, in a view with WebKit's mock capture
devices and a permission handler of its own (audio granted, video denied, as
the app shell does). It opens "the microphone" (a mock device: no real one is
touched), runs the capture worklet at 24 and 16 kHz, plays through the player
worklet and the page's test tone while reading the output analysers, and
drives the Chat composer's audio devices popover (it opens a temporary chat,
which is never saved), then reloads the page and has Test microphone open the
input the first run stored, in a document that hides device ids again.
Playback goes to a private PipeWire graph whose only
sink is a null sink (pipewire, wireplumber's policy profile and
pipewire-pulse on their own runtime, config and state dirs, removed after),
so nothing is audible and the real audio graph is never touched; without
those daemons the probe refuses to run. Use it with --backend broadway.
The view runs with the private runtime dir, no session bus (a private one
stalls WebKit 6.0's sandboxed web process), an empty XDG_CONFIG_HOME (no
~/.config/pulse/client.conf) and no DISPLAY or WAYLAND_DISPLAY (no X11 root
PULSE_SERVER), and while it runs the private
graph is read every half second: a check fails unless the page's playback
streams showed up there. Everything it starts dies with it (PR_SET_PDEATHSIG)
and is stopped on exit, SIGTERM and SIGHUP; its work dir is
target/webkit-check-<pid>, removed after.

--drive STEPS.json runs a scripted interaction instead of the route probes,
in a subset of ui-drive.py's step language (a file that sticks to it serves
both engines):

  {"size": "1440x900"}               resize the view
  {"nav": "/chat"}                   load the URL afresh and wait until quiet
  {"js": "expr"}                     evaluate, the result printed
  {"expect": "expr", "label": "…"}   evaluate: truthy is PASS, anything else FAIL
  {"wait": 0.5}                      sleep (seconds)
  {"until": "expr", "timeout": 30}   re-evaluate every 0.25 s until truthy (PASS) or
                                     the timeout runs out (FAIL); a promise is
                                     awaited when the step is one expression
  {"shot": "name"}                   viewport PNG to --shots/name.png

There are no trusted key or mouse events here: type by setting a field's
value and dispatching `input`, click with `el.click()`. A result that is not
a string is shown as JSON; expect and until judge its JavaScript truthiness. A
step that is one expression is evaluated in an async function and its promise
awaited; any other step as a top-level script in the page's global scope, as
ui-drive.py does, so a statement list gives its last value and its let, const
and class are seen by the next steps (a second let of the same name throws,
as in Chrome); a promise such a step ends on is not awaited (first lines).

Not yet here: ui-drive.py's click, dblclick, hover, focus, key, keydown/keyup,
type, go and repeat steps, and its --var and --init-script, so a drive that
uses them (the kit drives, fallback-picker.json, labs-delete.json,
engines-deletes.json, ...) runs in Chrome only. What it would take: --var is
ui-drive's text substitution before the steps load; --init-script a
WebKit.UserScript at document start through the view's UserContentManager;
trusted clicks and keys need the input to come from outside the page, which
WebKitGTK gives only to an automation session (WebKitWebDriver's actions):
el.click() and a synthetic KeyboardEvent do not do what ui-drive's trusted
events do (no focus move on Tab, no default action of Enter or Escape, no
pointerdown before a click), so the same step files would not run unchanged.

Exit status: 0 the run completed (see the printed report for probe PASS/FAIL;
with --media, 2 when a media check failed; with --drive, 2 when an expect
failed), 1 if no backend could render
WebKit content at all.
"""
import argparse
import json
import os
import shutil
import socket
import subprocess
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import private_session  # noqa: E402

REPO = Path(__file__).resolve().parents[1]

DEFAULT_BASE = "http://127.0.0.1:8899"
DEFAULT_ROUTES = ["/chat", "/mcp-servers", "/settings", "/models", "/usage", "/api-reference"]
DEFAULT_SIZES = ["1440x900", "1024x700"]

# ---------------------------------------------------------------------------
# Orchestrator: picks a backend, launches the worker subprocess in it, cleans
# up. Nothing here imports gi — the backend must be chosen (via env vars)
# before GDK's default display is ever opened, and that only happens once per
# process, so each attempt is its own subprocess.
# ---------------------------------------------------------------------------


def slug(route: str) -> str:
    return route.strip("/").replace("/", "_") or "overview"


def broadway_sockets(n: int) -> list:
    # gtk4-broadwayd :N listens on a unix socket named for N+1 (observed:
    # `:5` -> broadway6.socket). Treat either name as the display's, to be
    # safe across versions.
    uid = os.getuid()
    return [Path(f"/run/user/{uid}/broadway{n + 1}.socket"),
            Path(f"/run/user/{uid}/broadway{n}.socket")]


def socket_in_use(path: Path) -> bool:
    """A socket file nobody answers on is what a stopped broadwayd leaves
    behind; only a live listener makes the display taken."""
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    try:
        s.connect(str(path))
        return True
    except (ConnectionRefusedError, FileNotFoundError):
        return False
    except OSError:
        return True
    finally:
        s.close()


def free_broadway_display(start=5, tries=20) -> int | None:
    for n in range(start, start + tries):
        paths = [p for p in broadway_sockets(n) if p.exists()]
        if any(socket_in_use(p) for p in paths):
            continue
        # Stale leftovers of an earlier run: without this every run used up
        # a display for good, and after twenty the check fell back to a
        # visible window on the desktop.
        for p in paths:
            p.unlink(missing_ok=True)
        return n
    return None


def stop_broadwayd(proc, display):
    stop_quietly(proc)
    if display is not None:
        for p in broadway_sockets(display):
            if p.exists() and not socket_in_use(p):
                p.unlink(missing_ok=True)


def start_broadwayd(display: int, log_path: Path, env=None):
    log = open(log_path, "wb")
    proc = private_session.track(subprocess.Popen(
        ["gtk4-broadwayd", f":{display}"],
        stdout=log,
        stderr=subprocess.STDOUT,
        start_new_session=True,
        preexec_fn=private_session.die_with_parent,
        env=env,
    ))
    # It either binds its socket in well under a second or it is not going to.
    for _ in range(20):
        if proc.poll() is not None:
            log.close()
            return None
        if "Listening on" in log_path.read_text(errors="ignore"):
            return proc
        time.sleep(0.1)
    return proc  # no confirmation line seen, but still alive: let it try


def stop_quietly(proc):
    """Stop one child; one that will not stop is reported, never raised, so the
    remaining stops and the work dir's removal still happen."""
    try:
        private_session.stop(proc, wait=5)
    except Exception as e:  # noqa: BLE001
        print(f"stopping pid {proc.pid}: {type(e).__name__}: {e}", file=sys.stderr)


# Same list and rule as src-tauri/src/main.rs (render_workaround): an explicit
# value of any of these wins; otherwise NVIDIA gets __NV_DISABLE_EXPLICIT_SYNC=1,
# which avoids the Wayland "Error 71" crash and keeps the zero-copy hardware
# renderer (WEBKIT_DISABLE_DMABUF_RENDERER=1 means software compositing).
RENDER_VARS = ("WEBKIT_DISABLE_DMABUF_RENDERER", "WEBKIT_DMABUF_RENDERER_FORCE_SHM",
               "__NV_DISABLE_EXPLICIT_SYNC")


def with_render_workaround(env: dict) -> dict:
    nvidia = Path("/dev/nvidiactl").exists() or Path("/sys/module/nvidia").exists()
    if nvidia and not any(v in env for v in RENDER_VARS):
        env["__NV_DISABLE_EXPLICIT_SYNC"] = "1"
    return env


def run_worker(env: dict, spec_path: Path, result_path: Path, timeout: float, watch=None):
    """Run the worker; `watch`, when given, is called about twice a second while
    it runs (the media probe reads the private graph with it)."""
    if result_path.exists():
        result_path.unlink()
    proc = private_session.track(subprocess.Popen(
        [sys.executable, __file__, "--_worker", "--spec", str(spec_path),
         "--result", str(result_path)],
        env=env, start_new_session=True, preexec_fn=private_session.die_with_parent,
    ))
    end = time.time() + timeout
    while proc.poll() is None:
        if time.time() > end:
            stop_quietly(proc)
            return None, "worker timed out"
        if watch:
            watch()
        time.sleep(0.5)
    if not result_path.exists():
        return None, f"worker exited {proc.returncode} with no result"
    try:
        return json.loads(result_path.read_text()), None
    except json.JSONDecodeError as e:
        return None, f"worker wrote unparseable result: {e}"


# A private PipeWire graph for --media: nothing the probe plays can reach a
# real device, stream or WirePlumber's memory (the same recipe as
# scripts/shell-check.py, with one null sink).
PW_CONF = """context.properties = {
    module.x11.bell = false
    module.jackdbus-detect = false
    module.raop = false
    module.portal = false
}
context.objects = [
    { factory = adapter
      args = { factory.name = support.null-audio-sink node.name = "probe_sink"
               node.description = "Probe sink (null)" media.class = "Audio/Sink"
               audio.position = [ FL FR ] priority.session = 2000 object.linger = true } }
]
"""

BUS_CONF = """<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:path={path}</listen>
  <auth>EXTERNAL</auth>
  <policy context="default"><allow send_destination="*"/><allow own="*"/></policy>
</busconfig>
"""


def clean_audio_env(env: dict) -> dict:
    for k in list(env):
        if k in ("PULSE_SERVER", "PIPEWIRE_REMOTE", "PIPEWIRE_RUNTIME_DIR", "PIPEWIRE_PROPS",
                 "PULSE_RUNTIME_PATH") or k.startswith("PULSE_PROP"):
            del env[k]
    return env


def private_audio(work: Path):
    """Start the private graph; returns the variables a client needs and the
    environment `pw-dump` reads the graph with, or None when the daemons are
    missing."""
    if not all(shutil.which(b) for b in ("pipewire", "wireplumber", "pipewire-pulse", "pw-dump",
                                          "dbus-daemon")):
        return None
    run = work / "run"
    run.mkdir(mode=0o700)
    conf = work / "pw-config"
    (conf / "pipewire" / "pipewire.conf.d").mkdir(parents=True)
    (conf / "pipewire" / "pipewire.conf.d" / "50-media-probe.conf").write_text(PW_CONF)
    (work / "bus.conf").write_text(BUS_CONF.format(path=run / "bus"))
    env = clean_audio_env(dict(os.environ))
    for k in ("DISPLAY", "WAYLAND_DISPLAY", "DBUS_SESSION_BUS_ADDRESS"):
        env.pop(k, None)

    def spawn(argv, log, env):
        private_session.spawn(argv, env, work / log)

    def wait(path: Path):
        for _ in range(100):
            if path.exists():
                return True
            time.sleep(0.1)
        return False

    spawn(["dbus-daemon", f"--config-file={work / 'bus.conf'}", "--nofork", "--nopidfile"],
          "dbus.log", env)
    if not wait(run / "bus"):
        return None
    env.update(XDG_RUNTIME_DIR=str(run), XDG_CONFIG_HOME=str(conf),
               XDG_STATE_HOME=str(work / "state"),
               DBUS_SESSION_BUS_ADDRESS=f"unix:path={run / 'bus'}")
    spawn(["pipewire"], "pipewire.log", env)
    if not wait(run / "pipewire-0"):
        return None
    spawn(["wireplumber", "-p", "policy"], "wireplumber.log", env)
    spawn(["pipewire-pulse"], "pipewire-pulse.log", env)
    if not wait(run / "pulse" / "native"):
        return None
    # The private runtime dir is the client's own XDG_RUNTIME_DIR, so the
    # default socket paths ($XDG_RUNTIME_DIR/pulse/native, pipewire-0) are
    # the private graph's. Not PULSE_SERVER: WebKit 6.0's web-process sandbox
    # (bubblewrap) aborts the UI process when it is set (measured on 2.54);
    # it binds $XDG_RUNTIME_DIR/pulse itself. Broadway's socket goes there
    # too. Nothing else may name another server (review m5): no DISPLAY (an
    # X11 root PULSE_SERVER property) and an empty XDG_CONFIG_HOME (a
    # default-server in ~/.config/pulse/client.conf). And no session bus at
    # all: the desktop's reaches its portals and a11y bus, and on the private
    # one the daemons use (which activates nothing) WebKit 6.0's sandboxed web
    # process stalled about a minute before its first load and never
    # rendered, and pw-dump hung (both measured, 2.54), while a bus that is
    # not there fails at once.
    config = work / "config"
    config.mkdir()
    client = {"XDG_RUNTIME_DIR": str(run), "XDG_CONFIG_HOME": str(config),
              "DBUS_SESSION_BUS_ADDRESS": f"unix:path={work / 'no-bus'}", "NO_AT_BRIDGE": "1",
              "GTK_A11Y": "none",
              # No GStreamer path to a sound card past the audio server.
              "GST_PLUGIN_FEATURE_RANK": "alsasink:0,alsasrc:0,alsadeviceprovider:0,"
                                         "oss4sink:0,osssink:0,pipewiresink:0,pipewiresrc:0"}
    probe_env = clean_audio_env(dict(os.environ))
    probe_env.update(client)
    probe_env["PIPEWIRE_RUNTIME_DIR"] = str(run)
    for _ in range(50):
        out = subprocess.run(["pw-dump"], env=probe_env, capture_output=True, timeout=10).stdout
        if b"probe_sink" in out:
            return client, probe_env
        time.sleep(0.2)
    return None


def graph_watch(probe_env: dict, seen: dict):
    """A run_worker watch: record every Stream/Output/Audio node of the private
    graph into `seen` (by id), and how many reads found one."""
    def watch():
        try:
            r = subprocess.run(["pw-dump"], env=probe_env, capture_output=True, timeout=5)
            dump = json.loads(r.stdout or b"[]")
        except (subprocess.TimeoutExpired, json.JSONDecodeError):
            return
        seen["reads"] = seen.get("reads", 0) + 1
        found = False
        for o in dump:
            props = (o.get("info") or {}).get("props") or {}
            if o.get("type") == "PipeWire:Interface:Node" and props.get("media.class") == "Stream/Output/Audio":
                found = True
                seen.setdefault("streams", {})[o["id"]] = {
                    k: props.get(k) for k in ("application.name", "application.process.binary",
                                              "client.api")}
        seen["reads_with_a_stream"] = seen.get("reads_with_a_stream", 0) + found
    return watch


def orchestrate(args) -> int:
    # SIGTERM/SIGHUP (a harness timeout) unwind through the `finally` below.
    private_session.unwind_on_signals()
    # Not /tmp: it is RAM, and a SIGKILL leaves the dir behind.
    workdir = REPO / "target" / f"webkit-check-{os.getpid()}"
    shutil.rmtree(workdir, ignore_errors=True)
    workdir.mkdir(parents=True)
    shots = Path(args.shots)
    shots.mkdir(parents=True, exist_ok=True)
    token = args.token or Path(args.token_file).read_text().strip()
    sizes = [tuple(int(v) for v in s.split("x")) for s in args.sizes]
    routes = args.routes
    spec = {
        "base": args.base,
        "token": token,
        "routes": routes,
        "sizes": sizes,
        "shots": str(shots),
        "settle_max_ms": args.wait * 1000,
        "media": args.media,
        "zoom": args.zoom,
        "scheme": args.scheme,
        "timeout": args.timeout,
        # The realtime phase's session mock rides along (chat-voice WP9).
        "probe": ((Path(__file__).parent / "realtime-mock.js").read_text() + "\n"
                  + (Path(__file__).parent / "media-probe.js").read_text()) if args.media else None,
        "probe_opts": {"inputLabel": "Mock audio device", "outputKind": "default"},
        "drive": json.loads(Path(args.drive).read_text()) if args.drive else None,
    }
    spec_path = workdir / "spec.json"
    result_path = workdir / "result.json"
    spec_path.write_text(json.dumps(spec))

    broadwayd = None
    display = None
    backend_used = None
    result = None
    audio_env = {}
    watch = None
    seen = {}
    try:
        if args.media:
            graph = private_audio(workdir)
            if graph is None:
                print("the media probe needs pipewire, wireplumber, pipewire-pulse, pw-dump and "
                      "dbus-daemon: it plays only into a private graph's null sink",
                      file=sys.stderr)
                return 1
            audio_env, probe_env = graph
            watch = graph_watch(probe_env, seen)
        attempts = []
        if args.media and args.backend in ("auto", "broadway") and shutil.which("gtk4-broadwayd"):
            # Its own display in the private runtime dir: nothing else is there.
            benv = clean_audio_env(dict(os.environ))
            for k in ("DISPLAY", "WAYLAND_DISPLAY"):
                benv.pop(k, None)
            benv.update(audio_env)
            broadwayd = start_broadwayd(5, workdir / "broadwayd.log", benv)
            if broadwayd is None or broadwayd.poll() is not None:
                print("gtk4-broadwayd would not start, skipping Broadway", file=sys.stderr)
                broadwayd = None
            else:
                base_env = with_render_workaround(benv)
                base_env["GDK_BACKEND"] = "broadway"
                base_env["BROADWAY_DISPLAY"] = ":5"
                attempts.append(("broadway", base_env))
        elif args.backend in ("auto", "broadway") and shutil.which("gtk4-broadwayd"):
            display = free_broadway_display()
            if display is None:
                print("no free Broadway display found in :5-:24, skipping it",
                      file=sys.stderr)
            else:
                broadwayd = start_broadwayd(display, workdir / "broadwayd.log")
                if broadwayd is None or broadwayd.poll() is not None:
                    print("gtk4-broadwayd would not start, skipping Broadway",
                          file=sys.stderr)
                    broadwayd = None
                else:
                    base_env = with_render_workaround(clean_audio_env(dict(os.environ)))
                    base_env.update(audio_env)
                    base_env["GDK_BACKEND"] = "broadway"
                    base_env["BROADWAY_DISPLAY"] = f":{display}"
                    attempts.append(("broadway", base_env))
                    soft_env = dict(base_env)
                    soft_env["WEBKIT_DISABLE_COMPOSITING_MODE"] = "1"
                    attempts.append(("broadway (software compositing)", soft_env))

        for name, env in attempts:
            r, err = run_worker(env, spec_path, result_path, timeout=args.timeout, watch=watch)
            if err:
                print(f"[{name}] {err}", file=sys.stderr)
                continue
            if r.get("backend_ok"):
                backend_used, result = name, r
                break
            print(f"[{name}] worker ran but the page never rendered "
                  f"(first probe: {r.get('first_probe_note')})", file=sys.stderr)
        if backend_used:
            stop_broadwayd(broadwayd, display)
            broadwayd = None

        # Never a visible window for the media probe: its audio and runtime
        # dir are private, and a Wayland window would be the desktop's.
        if backend_used is None and args.backend in ("auto", "wayland") and not args.media:
            print("falling back to a real (visible, brief) Wayland window",
                  file=sys.stderr)
            env = with_render_workaround(clean_audio_env(dict(os.environ)))
            env.update(audio_env)
            env.pop("GDK_BACKEND", None)
            env.pop("BROADWAY_DISPLAY", None)
            r, err = run_worker(env, spec_path, result_path, timeout=args.timeout)
            if err:
                print(f"[wayland] {err}", file=sys.stderr)
            elif r.get("backend_ok"):
                backend_used, result = "wayland (visible window)", r
            else:
                result = r

        if backend_used is None:
            print("\nNo backend could render WebKit content.", file=sys.stderr)
            if result:
                print(json.dumps(result, indent=1)[:2000], file=sys.stderr)
            return 1

        if args.media and isinstance(result.get("media"), dict):
            # Review m5: the page's audio went into the private graph, the only
            # server this view could reach.
            result["media"].setdefault("checks", []).append({
                "name": "the page's playback streams were in the private graph",
                "ok": bool(seen.get("streams")),
                "detail": {"graph reads": seen.get("reads", 0),
                           "reads with a stream": seen.get("reads_with_a_stream", 0),
                           "streams": seen.get("streams", {})}})
        report(backend_used, result, args)
        if args.json:
            Path(args.json).write_text(json.dumps(result, indent=1))
        if args.drive and any(i.get("drive_pass") is False
                              for i in result.get("interactions", [])):
            return 2
        if args.media:
            media = result.get("media") or {}
            if (media.get("error") or not media.get("checks")
                    or not all(c["ok"] for c in media["checks"])):
                return 2
        return 0
    finally:
        try:
            stop_broadwayd(broadwayd, display)
        except Exception as e:  # noqa: BLE001 - the rest still has to go
            print(f"stopping broadwayd: {e}", file=sys.stderr)
        private_session.stop_all(lambda m: print(m, file=sys.stderr))
        shutil.rmtree(workdir, ignore_errors=True)


def report(backend: str, result: dict, args) -> None:
    print(f"backend: {backend}\n")
    for m in result.get("measurements", []):
        if "error" in m:
            print(f"{m['route']:<14} {m['size']:<10} ERROR {m['error']}")
            continue
        feat = m.get("features", {})
        feat_line = (
            f"has():{feat.get('has_has')} popover:{feat.get('has_popover')} "
            f"showModal:{feat.get('has_show_modal')} "
            f"cq:{feat.get('has_container_queries')} "
            f"RO:{feat.get('has_resize_observer')}"
        )
        content = m.get("content", {})
        content_line = (
            f"overflow:{content.get('overflow')} "
            f"scrolls:{content.get('scrolls')} "
            f"(dh={content.get('scroll_h')} dw={content.get('scroll_w')})"
        )
        cq = m.get("container_query", {})
        cq_line = f"rail:{cq.get('app_rail')} page_pad:{cq.get('page_body_padding')}"
        if "usage_budget_grid_column" in cq:
            cq_line += f" usage.budget:{cq.get('usage_budget_grid_column')!r}"
        sticky = m.get("sticky")
        sticky_line = f" sticky:{sticky}" if sticky else ""
        print(f"{m['route']:<14} {m['size']:<10} {feat_line}")
        print(f"{'':<14} {'':<10} {content_line}  {cq_line}{sticky_line}")
    for i in result.get("interactions", []):
        d = i.get("detail") or {}
        # "ok" only means the script ran; a returned {"...": false} or an
        # {"error": ...} payload is itself the FAIL signal for a check step.
        semantic_fail = (
            not i.get("ok")
            or (isinstance(d, dict) and (
                "error" in d
                or d.get("popover_open") is False
                or d.get("dialog_open") is False
                or d.get("inside_viewport") is False
                or d.get("save_inside_viewport") is False
                or d.get("detail_open") is False
                or d.get("head_inside_viewport") is False
                or d.get("group_inside_viewport") is False
                or d.get("no_sideways_scroll") is False
            ))
            or i.get("drive_pass") is False
        )
        status = "FAIL" if semantic_fail else "PASS"
        print(f"\n[{status}] {i['name']}: {json.dumps(d)[:300]}")
    media = result.get("media")
    if media is not None:
        if "error" in media:
            print(f"\n[FAIL] media probe: {media['error']}")
        for c in media.get("checks", []):
            print(f"\n[{'PASS' if c['ok'] else 'FAIL'}] media: {c['name']}: "
                  f"{json.dumps(c.get('detail'))[:300]}")
        if media.get("info"):
            print(f"\nmedia info: {json.dumps(media['info'])[:1500]}")
    print(f"\nsnapshots: {args.shots}")


# ---------------------------------------------------------------------------
# Worker: everything below runs in the child process, with GDK_BACKEND/
# BROADWAY_DISPLAY/WEBKIT_* already set in its environment by the orchestrator
# above. It drives one WebKitWebView through the whole spec and writes one
# JSON result file, then exits — no interactive/long-lived state to clean up
# beyond the process itself (which the orchestrator waits on).
# ---------------------------------------------------------------------------

MEASURE_JS = r"""(() => {
  const out = { features: {}, content: {}, container_query: {} };
  try { out.features.has_has = CSS.supports('selector(:has(a))'); }
  catch (e) { out.features.has_has = 'error: ' + e; }
  out.features.has_popover = 'popover' in HTMLElement.prototype;
  out.features.has_show_modal =
    typeof (window.HTMLDialogElement && HTMLDialogElement.prototype.showModal);
  out.features.has_container_queries = CSS.supports('container-type: inline-size');
  out.features.has_resize_observer = typeof ResizeObserver !== 'undefined';

  const content = document.querySelector('main.content');
  out.has_content = !!content;
  if (content) {
    const cs = getComputedStyle(content);
    out.content.overflow = cs.overflow;
    out.content.scroll_h = content.scrollHeight - content.clientHeight;
    out.content.scroll_w = content.scrollWidth - content.clientWidth;
    out.content.scrolls = out.content.scroll_h > 1 || out.content.scroll_w > 1;
  }

  const appEl = document.querySelector('.app');
  out.container_query.app_rail = appEl ? appEl.classList.contains('rail') : null;
  const pageBody = document.querySelector('.page-body');
  if (pageBody) {
    const cs = getComputedStyle(pageBody);
    out.container_query.page_body_padding = [cs.paddingLeft, cs.paddingRight];
  }
  const budget = document.querySelector('.usage .u-budget');
  if (budget) out.container_query.usage_budget_grid_column = getComputedStyle(budget).gridColumn;
  const tiles = document.querySelector('.usage .tiles');
  if (tiles) out.container_query.usage_tiles_columns = getComputedStyle(tiles).gridTemplateColumns;

  const table = document.querySelector('table.data');
  const th = table ? table.querySelector('thead th') : null;
  if (th) {
    let scroller = table.parentElement;
    while (scroller && !(scroller.scrollHeight > scroller.clientHeight + 2)) {
      scroller = scroller.parentElement;
    }
    if (scroller) {
      const before = th.getBoundingClientRect().top;
      scroller.scrollTop += 150;
      const after = th.getBoundingClientRect().top;
      scroller.scrollTop -= 150;
      out.sticky = { position: getComputedStyle(th).position,
        before: before, after: after, delta: after - before,
        stuck: Math.abs(after - before) < 2 };
    } else {
      out.sticky = 'no-scrolling-ancestor-found';
    }
  }

  out.viewport = [innerWidth, innerHeight];
  out.body_text_len = document.body.innerText.length;
  return JSON.stringify(out);
})()"""

SETTLE_JS = (
    "JSON.stringify([document.querySelectorAll('*').length,"
    " document.body.innerText.length,"
    " !document.querySelector('main.content')"
    " || document.body.innerText.includes('Loading')])"
)

CHAT_OPEN_THREAD_JS = r"""(() => {
  const row = document.querySelector('.thread-list .thread-row');
  if (!row) return JSON.stringify({ error: 'no existing thread to open (none in sidebar)' });
  row.click();
  return JSON.stringify({ clicked: true });
})()"""

CHAT_PICKER_CLICK_JS = r"""(() => {
  const btn = document.querySelector('.model-picker button.select-btn')
    || document.querySelector('.model-picker .mp-btn');
  if (!btn) return JSON.stringify({ error: 'no model picker button found',
    has_model_picker: !!document.querySelector('.model-picker') });
  btn.click();
  return JSON.stringify({ clicked: true });
})()"""

POPOVER_CHECK_JS = r"""(() => {
  const pop = document.querySelector('[popover]:popover-open');
  if (!pop) return JSON.stringify({ popover_open: false });
  const r = pop.getBoundingClientRect();
  const inside = r.left >= -1 && r.top >= -1 && r.right <= innerWidth + 1 && r.bottom <= innerHeight + 1;
  return JSON.stringify({
    popover_open: pop.matches(':popover-open'),
    rect: { left: r.left, top: r.top, right: r.right, bottom: r.bottom, width: r.width, height: r.height },
    inside_viewport: inside, viewport: [innerWidth, innerHeight],
  });
})()"""

MCP_EDIT_CLICK_JS = r"""(() => {
  const row = document.querySelector('.mlist .lrow[data-key^="/mcp-servers/"]:not([data-key*="/builtin/"])');
  if (!row) return JSON.stringify({ error: 'no server row in the list' });
  row.click();
  return JSON.stringify({ clicked: true, server: row.querySelector('.lrow-name').textContent.trim() });
})()"""

MCP_DIALOG_CHECK_JS = r"""(() => {
  const head = document.querySelector('.mdetail-pane .mdetail-head');
  const group = document.querySelector('.mdetail-pane .pref-group');
  const scroll = document.querySelector('.mdetail-pane .mdetail-scroll');
  const rect = el => { if (!el) return null; const r = el.getBoundingClientRect(); return { left: r.left, top: r.top, right: r.right, bottom: r.bottom }; };
  const inside = r => !!r && r.left >= -1 && r.top >= -1 && r.right <= innerWidth + 1 && r.top <= innerHeight + 1;
  return JSON.stringify({
    detail_open: /^\/mcp-servers\/\d+$/.test(location.pathname),
    head_rect: rect(head), head_inside_viewport: inside(rect(head)),
    group_inside_viewport: inside(rect(group)),
    no_sideways_scroll: !!scroll && scroll.scrollWidth <= scroll.clientWidth + 1,
    viewport: [innerWidth, innerHeight],
  });
})()"""

MCP_DIALOG_CLOSE_JS = r"""(() => {
  const back = document.querySelector('.mdetail-head .icon-btn[title="Back to the list"]');
  if (back && back.offsetParent) { back.click(); return JSON.stringify({ back_clicked: true }); }
  history.pushState(null, '', '/mcp-servers'); dispatchEvent(new PopStateEvent('popstate'));
  return JSON.stringify({ went_to_list: true });
})()"""


def worker_main(spec_path: str, result_path: str) -> int:
    import gi

    gi.require_version("Gtk", "4.0")
    gi.require_version("WebKit", "6.0")
    from gi.repository import Gtk, WebKit, GLib, Gio  # noqa: E402

    spec = json.loads(Path(spec_path).read_text())
    base, token = spec["base"], spec["token"]
    routes = spec["routes"]
    sizes = [tuple(s) for s in spec["sizes"]]
    shots = Path(spec["shots"])
    settle_max = spec["settle_max_ms"]

    measurements = []
    interactions = []

    max_w = max([w for w, h in sizes] + [1440]) + 40
    max_h = max([h for w, h in sizes] + [900]) + 40

    # NON_UNIQUE: a second run at the same time would otherwise find the id
    # already owned on the session bus, hand its activation to the first run
    # and exit 0 without ever running on_activate (no result).
    app = Gtk.Application(application_id="dev.lmgw.webkitcheck",
                          flags=Gio.ApplicationFlags.NON_UNIQUE)

    def on_activate(app):
        # The page's prefers-color-scheme is the process's GTK setting: the app follows
        # it while no theme is stored.
        Gtk.Settings.get_default().set_property(
            "gtk-application-prefer-dark-theme", spec.get("scheme", "dark") == "dark")
        win = Gtk.Window(application=app)
        win.set_decorated(False)
        win.set_default_size(max_w, max_h)
        session = WebKit.NetworkSession.new_ephemeral()
        if spec.get("media"):
            # The probe's clicks are script clicks, not a user's gesture:
            # allow sound without one, as a click in the app window would.
            webview = WebKit.WebView(
                network_session=session,
                website_policies=WebKit.WebsitePolicies(autoplay=WebKit.AutoplayPolicy.ALLOW))
        else:
            webview = WebKit.WebView(network_session=session)
        # The app window's interface scale is the webview's own zoom
        # (lmgw-ui's ui_scale.rs): --zoom 1.25 shows a page as the app does
        # at its default 125%, the window size unchanged.
        webview.set_zoom_level(spec.get("zoom") or 1.0)
        media = None
        if spec.get("media"):
            media = {}
            ws = webview.get_settings()
            ws.set_enable_media_stream(True)
            ws.set_enable_mock_capture_devices(True)
            ws.set_enable_webaudio(True)
            ws.set_media_playback_requires_user_gesture(False)

            # The app shell's rule (src-tauri/src/media.rs): audio only.
            def on_permission(_wv, req):
                if isinstance(req, WebKit.UserMediaPermissionRequest):
                    if (WebKit.user_media_permission_is_for_audio_device(req)
                            and not WebKit.user_media_permission_is_for_video_device(req)
                            and not WebKit.user_media_permission_is_for_display_device(req)):
                        req.allow()
                    else:
                        req.deny()
                    return True
                if isinstance(req, WebKit.DeviceInfoPermissionRequest):
                    req.allow()
                    return True
                return False

            webview.connect("permission-request", on_permission)
        # Sized before first present, so the login page (before any resize
        # step runs) is not rendered into a 0x0 view.
        webview.set_size_request(*sizes[0])
        fixed = Gtk.Fixed()
        fixed.put(webview, 0, 0)
        win.set_child(fixed)
        win.present()

        def ev(script, cb):
            def inner(wv, gres, data):
                try:
                    val = wv.evaluate_javascript_finish(gres)
                    cb(val.to_string() if val is not None else "null", None)
                except Exception as e:  # noqa: BLE001 - reported, not raised
                    cb(None, str(e))

            webview.evaluate_javascript(script, -1, None, None, None, inner, None)

        def wait_ms(ms, cb):
            GLib.timeout_add(ms, lambda: (cb(), False)[1])

        def wait_for_load(cb, timeout_ms=30000):
            state = {"done": False, "handler": None, "timeout_id": None}

            def finish():
                if state["done"]:
                    return
                state["done"] = True
                if state["handler"] is not None:
                    webview.disconnect(state["handler"])
                if state["timeout_id"] is not None:
                    GLib.source_remove(state["timeout_id"])
                cb()

            def on_load(wv, event, *a):
                if event == WebKit.LoadEvent.FINISHED:
                    finish()

            state["handler"] = webview.connect("load-changed", on_load)

            def on_timeout():
                state["timeout_id"] = None
                finish()
                return False

            state["timeout_id"] = GLib.timeout_add(timeout_ms, on_timeout)

        def settle(done_cb, min_wait_ms=800):
            st = {"last": None, "calm": 0, "waited": 0}

            def poll():
                def cb(v, e):
                    try:
                        sig = json.loads(v) if v else None
                    except (TypeError, ValueError):
                        sig = None
                    busy = not isinstance(sig, list) or sig[2]
                    st["calm"] = st["calm"] + 1 if sig == st["last"] and not busy else 0
                    st["last"] = sig
                    st["waited"] += 300
                    if st["calm"] >= 3 or st["waited"] >= settle_max:
                        done_cb()
                    else:
                        GLib.timeout_add(300, poll)

                ev(SETTLE_JS, cb)
                return False

            GLib.timeout_add(min_wait_ms, poll)

        def snapshot(name, done_cb):
            def cb(wv, gres, data):
                try:
                    tex = wv.get_snapshot_finish(gres)
                    tex.save_to_png(str(shots / f"{name}.png"))
                except Exception as e:  # noqa: BLE001
                    interactions.append({"name": f"snapshot:{name}", "ok": False, "detail": str(e)})
                done_cb()

            webview.get_snapshot(WebKit.SnapshotRegion.VISIBLE, WebKit.SnapshotOptions(0), None, cb, None)

        # --- step queue -----------------------------------------------
        queue = []

        def add(fn):
            queue.append(fn)

        def run_next():
            if not queue:
                finish_run()
                return
            queue.pop(0)(run_next)

        def step_login(nxt):
            wait_for_load(lambda: wait_ms(500, nxt))
            webview.load_uri(f"{base}/api/session/login?token={token}")

        def make_nav(route):
            def step(nxt):
                wait_for_load(lambda: settle(nxt))
                webview.load_uri(f"{base}{route}")

            return step

        def make_resize(w, h):
            # A fixed delay after set_size_request was not reliable: chained
            # through many resizes in one run, the widget's own reallocation
            # (and, downstream, the app's `resize` listener redrawing the
            # rail) sometimes lands well after 500ms and sometimes before —
            # so poll innerWidth/innerHeight for the resize to actually take,
            # then give the app's listener a moment to react to it.
            # A zoomed view's innerWidth is the window's over the zoom: at
            # 1.25 a 1440 px window is 1152 CSS px, and waiting for 1440
            # spent the whole poll (3 s) on every resize.
            zoom = spec.get("zoom") or 1.0
            want = (w / zoom, h / zoom)

            def step(nxt):
                webview.set_size_request(w, h)

                def poll(n):
                    def cb(v, e):
                        try:
                            dims = json.loads(v) if v else None
                        except (TypeError, ValueError):
                            dims = None
                        took = (isinstance(dims, list) and len(dims) == 2
                                and abs(dims[0] - want[0]) <= 1 and abs(dims[1] - want[1]) <= 1)
                        if took or n <= 0:
                            wait_ms(500, nxt)
                        else:
                            GLib.timeout_add(150, lambda: (poll(n - 1), False)[1])

                    ev("JSON.stringify([innerWidth, innerHeight])", cb)

                GLib.timeout_add(100, lambda: (poll(20), False)[1])

            return step

        def make_measure(route, w, h):
            def step(nxt):
                def cb(v, e):
                    if e:
                        measurements.append({"route": route, "size": f"{w}x{h}", "error": e})
                    else:
                        try:
                            m = json.loads(v)
                        except (TypeError, ValueError) as ex:
                            m = {"error": f"bad JSON from probe: {ex}: {v!r}"}
                        m["route"], m["size"] = route, f"{w}x{h}"
                        measurements.append(m)
                    nxt()

                ev(MEASURE_JS, cb)

            return step

        def make_snapshot(name):
            return lambda nxt: snapshot(name, nxt)

        def make_click(script, name):
            def step(nxt):
                def cb(v, e):
                    detail = json.loads(v) if v and not e else {"error": e}
                    interactions.append({"name": name, "ok": e is None and "error" not in (detail or {}),
                                          "detail": detail})
                    nxt()

                ev(script, cb)

            return step

        def make_wait(ms):
            return lambda nxt: wait_ms(ms, nxt)

        def make_check(script, name):
            def step(nxt):
                def cb(v, e):
                    detail = json.loads(v) if v and not e else {"error": e}
                    interactions.append({"name": name, "ok": e is None, "detail": detail})
                    nxt()

                ev(script, cb)

            return step

        def make_media(opts, prefix=""):
            # Started, then polled: a promise that never settles (an audio
            # context that never runs) ends as a timeout naming the stage.
            # A later phase's checks are appended, named with `prefix`.
            def step(nxt):
                start = (spec["probe"] + "\nwindow.__probeDone = null; window.lmgwMediaProbe("
                         + json.dumps(opts) + ").then(r => { window.__probeDone = r; },"
                         " e => { window.__probeDone = JSON.stringify({checks: [{name: 'the probe ran',"
                         " ok: false, detail: String(e)}], info: {}}); }); 'started'")
                st = {"waited": 0}
                limit = int(os.environ.get("LMGW_WK_MEDIA_MS", "240000"))

                def land(out):
                    for c in out.get("checks") or []:
                        c["name"] = prefix + c["name"]
                        media.setdefault("checks", []).append(c)
                    media.setdefault("info", {}).update(out.get("info") or {})
                    if out.get("error"):
                        media["error"] = out["error"]

                def poll():
                    def cb(v, e):
                        try:
                            done, where, so_far = json.loads(v) if v else (None, None, None)
                        except (TypeError, ValueError):
                            done, where, so_far = None, None, None
                        if done:
                            land(json.loads(done))
                            nxt()
                        elif st["waited"] >= limit:
                            land({"error": f"no answer after {limit // 1000} s (stage: {where})",
                                  "checks": so_far or []})
                            nxt()
                        else:
                            st["waited"] += 500
                            GLib.timeout_add(500, lambda: (poll(), False)[1])

                    ev("JSON.stringify([window.__probeDone || null, window.__probeStage || null,"
                       " window.__probeChecks || null])", cb)

                ev(start, lambda v, e: poll())

            return step

        def step_reload(nxt):
            # A fresh document: WebKitGTK hides device names and ids again.
            wait_for_load(lambda: settle(nxt))
            webview.reload()

        add(step_login)
        if media is not None:
            w, h = sizes[0]
            add(make_nav("/chat"))
            add(make_resize(w, h))
            add(make_measure("/chat", w, h))
            add(make_media(spec["probe_opts"]))
            add(step_reload)
            add(make_media({"phase": "reopen"}, "reopen: "))
            # Chat voice WP7: a dictation round against a mock ASR.
            add(make_media({"phase": "dictation"}, "dictation: "))
            # Chat voice WP9: voice mode against an in-page bound session.
            add(make_media({"phase": "realtime"}, "realtime: "))
            add(make_snapshot("chat_realtime_after"))
            add(make_click("(() => { const b = document.querySelector('[data-voice-devices-btn]');"
                           " if (!b) return JSON.stringify({error: 'no devices button'}); b.click();"
                           " return JSON.stringify({clicked: true}); })()", "media_popover_open"))
            add(make_wait(800))
            add(make_snapshot("chat_media_popover"))
        drive = spec.get("drive")

        # A drive step, as ui-drive.py's Runtime.evaluate runs it (a script in the page's
        # global scope whose promise is awaited), in the two ways WebKit has: a step that is
        # one expression runs in call_async_javascript_function, which awaits a promise (an
        # expression declares nothing, so nothing is lost by its function scope); any other
        # step (a statement list) runs as a top-level script with evaluate_javascript, so its
        # let, const and class reach the next steps, as in Chrome; a promise it ends on is not
        # awaited (header). Which of the two is asked of the page's own parser first (the
        # Function constructor only parses). cb(value_text, truthy, error): the value as
        # text (a string as it is, anything else as JSON), and its JavaScript truthiness.
        def run_step(expr, cb):
            probe = ("(() => { try { new Function('return (' + " + json.dumps(expr) + " + '\\n)');"
                     " return 'expression'; } catch (e) { return 'statements'; } })()")

            def done(val, e):
                if e is not None and "Unsupported result type" in e:
                    # A node, a function, or a promise a statement list ended on: shown,
                    # never judged (truthy None: no expect or until passes on it).
                    cb("(not handed over by WebKit: a node, a function or a promise)", None, None)
                    return
                if e is not None:
                    cb(None, False, e)
                    return
                if val is None or val.is_undefined() or val.is_null():
                    text = "null"
                elif val.is_string():
                    text = val.to_string()
                else:
                    try:
                        text = val.to_json(0) or "null"
                    except Exception:  # noqa: BLE001 - a value JSON cannot hold
                        text = val.to_string()
                cb(text, bool(val is not None and val.to_boolean()), None)

            def finish(finisher):
                def inner(wv, gres, data):
                    try:
                        done(finisher(gres), None)
                    except Exception as e:  # noqa: BLE001 - reported, not raised
                        done(None, str(e))
                return inner

            def kind(v, e):
                if v == "expression":
                    body = "return await (0, eval)(" + json.dumps("(" + expr + "\n)") + ");"
                    webview.call_async_javascript_function(
                        body, -1, None, None, None, None,
                        finish(webview.call_async_javascript_function_finish), None)
                else:
                    webview.evaluate_javascript(expr, -1, None, None, None,
                                                finish(webview.evaluate_javascript_finish), None)

            ev(probe, kind)

        def make_drive_eval(expr, name, expect):
            def step(nxt):
                def cb(v, truthy, e):
                    entry = {"name": name, "ok": e is None,
                             "detail": {"value": v} if e is None else {"error": e}}
                    if expect:
                        entry["drive_pass"] = e is None and truthy is True
                    interactions.append(entry)
                    nxt()

                run_step(expr, cb)

            return step

        def make_drive_until(expr, name, timeout_s):
            # ui-drive.py's `until`: the step's truthiness (a promise awaited, as run_step
            # says), re-read every 0.25 s. What a fixed wait cannot cover is the page's own
            # clock: under Broadway WebKit draws an idle page seldom (an animation frame asked
            # for has waited over a second), so work that lands on a frame lands late.
            def step(nxt):
                t0 = time.monotonic()

                def poll():
                    def cb(v, truthy, e):
                        waited = round(time.monotonic() - t0, 2)
                        if e is None and truthy is True:
                            interactions.append({"name": name, "ok": True, "drive_pass": True,
                                                 "detail": {"waited_s": waited}})
                            nxt()
                        elif waited >= timeout_s:
                            interactions.append({"name": name, "ok": e is None, "drive_pass": False,
                                                 "detail": {"waited_s": waited, "last": v or e}})
                            nxt()
                        else:
                            wait_ms(250, poll)

                    run_step(expr, cb)

                poll()

            return step

        if drive:
            # The backend check reads the first measurement: one of the
            # page the drive starts on.
            first = next((st["nav"] for st in drive if "nav" in st), "/")
            add(make_nav(first))
            add(make_measure(first, *sizes[0]))
        for n, st in enumerate(drive or []):
            if "size" in st:
                add(make_resize(*(int(v) for v in st["size"].split("x"))))
            elif "nav" in st:
                add(make_nav(st["nav"]))
            elif "js" in st:
                add(make_drive_eval(st["js"], st.get("label") or f"js #{n}", False))
            elif "expect" in st:
                add(make_drive_eval(st["expect"], st.get("label") or f"expect #{n}", True))
            elif "until" in st:
                add(make_drive_until(st["until"], st.get("label") or f"until #{n}",
                                     float(st.get("timeout", 30))))
            elif "wait" in st:
                add(make_wait(int(float(st["wait"]) * 1000)))
            elif "shot" in st:
                add(make_snapshot(st["shot"]))
            else:
                interactions.append({"name": f"step #{n}", "ok": False,
                                     "detail": {"error": f"unknown step {st!r}"}})
        for route in (routes if media is None and not drive else []):
            add(make_nav(route))
            for w, h in sizes:
                add(make_resize(w, h))
                add(make_measure(route, w, h))
                add(make_snapshot(f"{slug(route)}_{w}x{h}"))

            if route == "/chat":
                for w, h in sizes:
                    add(make_resize(w, h))
                    add(make_click(CHAT_OPEN_THREAD_JS, f"chat_open_thread_{w}x{h}"))
                    add(make_wait(600))
                    add(make_click(CHAT_PICKER_CLICK_JS, f"chat_picker_click_{w}x{h}"))
                    add(make_wait(500))
                    add(make_check(POPOVER_CHECK_JS, f"chat_popover_{w}x{h}"))
                    add(make_snapshot(f"chat_popover_{w}x{h}"))

            if route == "/mcp-servers":
                for w, h in sizes + [(1440, 600)]:
                    add(make_resize(w, h))
                    add(make_click(MCP_EDIT_CLICK_JS, f"mcp_server_click_{w}x{h}"))
                    add(make_wait(600))
                    add(make_check(MCP_DIALOG_CHECK_JS, f"mcp_detail_{w}x{h}"))
                    add(make_snapshot(f"mcp_detail_{w}x{h}"))
                    add(make_click(MCP_DIALOG_CLOSE_JS, f"mcp_detail_back_{w}x{h}"))
                    add(make_wait(400))

        def finish_run():
            first_ok = bool(measurements) and measurements[0].get("has_content")
            note = None
            if measurements:
                note = {"has_content": measurements[0].get("has_content"),
                        "body_text_len": measurements[0].get("body_text_len")}
            out = {
                "backend_ok": first_ok,
                "first_probe_note": note,
                "measurements": measurements,
                "interactions": interactions,
                "media": media,
            }
            Path(result_path).write_text(json.dumps(out, indent=1))
            app.quit()

        # Global watchdog: however far the queue got, always write a result —
        # inside --timeout (the parent kills the worker there), and saying
        # what it cut: a long drive used to end at 240 s with its last steps
        # silently missing.
        cut_ms = max(10000, int((spec.get("timeout") or 250) - 10) * 1000)
        default_ms = min(330000, cut_ms) if media is not None else cut_ms
        watchdog_ms = int(os.environ.get("LMGW_WK_WATCHDOG_MS", str(default_ms)))

        def watchdog():
            if queue:
                entry = {"name": "watchdog", "ok": False,
                         "detail": {"error": f"{len(queue)} steps left after {watchdog_ms // 1000} s"
                                             " (raise --timeout)"}}
                if drive:
                    entry["drive_pass"] = False
                interactions.append(entry)
            if queue or not Path(result_path).exists():
                finish_run()
            return False

        GLib.timeout_add(watchdog_ms, watchdog)

        run_next()

    app.connect("activate", on_activate)
    app.run(None)
    return 0


def main() -> int:
    ap = argparse.ArgumentParser(
        description=__doc__.splitlines()[0],
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    ap.add_argument("--_worker", action="store_true", help=argparse.SUPPRESS)
    ap.add_argument("--spec", help=argparse.SUPPRESS)
    ap.add_argument("--result", help=argparse.SUPPRESS)
    ap.add_argument("--base", default=DEFAULT_BASE, help="dashboard origin")
    ap.add_argument("--token", help="owner token (default: read --token-file)")
    ap.add_argument("--token-file", default="/tmp/lmgw-ux-token")
    ap.add_argument("--routes", default=",".join(DEFAULT_ROUTES),
                     help="comma-separated routes")
    ap.add_argument("--sizes", default=",".join(DEFAULT_SIZES),
                     help="comma-separated WxH window sizes")
    ap.add_argument("--shots", default="/tmp/lmgw-ux-shots/webkit",
                     help="directory for snapshot PNGs")
    ap.add_argument("--json", metavar="OUT", help="write the full result as JSON")
    ap.add_argument("--backend", choices=["auto", "broadway", "wayland"], default="auto")
    ap.add_argument("--timeout", type=float, default=280.0,
                     help="seconds allowed per backend attempt (a long --drive needs more: the run"
                          " stops 10 s before it, failing with the steps it had left)")
    ap.add_argument("--wait", type=float, default=20.0,
                     help="most seconds to wait for a route to settle")
    ap.add_argument("--media", action="store_true",
                     help="run the page-audio probe (chat-voice WP6) on /chat instead")
    ap.add_argument("--drive", metavar="STEPS.json",
                     help="run a scripted interaction instead of the route probes")
    ap.add_argument("--zoom", type=float, default=1.0,
                     help="the webview's zoom, as the app's interface scale (1.25: its default)")
    ap.add_argument("--scheme", choices=["dark", "light"], default="dark",
                     help="the system colour scheme the page sees (prefers-color-scheme), dark by "
                          "default: the app follows it while no theme is stored")
    args = ap.parse_args()

    if args._worker:
        return worker_main(args.spec, args.result)

    if args.media and args.timeout == 280.0:
        args.timeout = 400.0
    args.routes = [r.strip() for r in args.routes.split(",") if r.strip()]
    args.sizes = [s.strip() for s in args.sizes.split(",") if s.strip()]
    return orchestrate(args)


if __name__ == "__main__":
    sys.exit(main())
