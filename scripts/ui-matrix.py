#!/usr/bin/env python3
# Usage: scripts/ui-matrix.py [--routes all|extra|full|/a,/b] [--sizes all|1440x900,...] [--shots DIR] [--json OUT]
#                            [--chat-drawer open|closed] [--side PERSIST=open|closed ...]
#                            [--dsf 1.25] [--tauri] [--init-script JS ...] [--expect-theme light|dark]
#                            [--scheme dark|light]
# Every route as a screenshot plus this verdict, in one command (own dev copy, runs, cleanup):
# scripts/ui-shots.sh.
"""Layout matrix for the dashboard: every route at every window size, measured.

The dashboard is used in a window that is resized all day, so "does this page
still fit" is a question per route *and* per size. This drives headless Chrome
over the dev instance (logged in with the owner token), resizes it through the
seven window sizes the layout is designed against, and measures what a
screenshot only hints at:

  metric             FAIL when
  content_scroll     main.content scrolls (or clips) on either axis
  nested_v           a vertical scroller sits inside another one
                     (textarea, dialog and [popover] content excluded)
  page_hscroll       .page-body / .fill-pane scroll sideways (.content when
                     the route has neither)
  gutter             the .page is more than 2px narrower than its pane
  wrapped_btns       a .btn whose label wraps or overflows its box
  primary_offscreen  the page's primary action is not fully on screen
  composer_input     the Chat composer's text box is under half of the
                     composer's width (its buttons squeeze it; a narrow
                     textarea wraps and never overflows, so nothing else
                     sees it), or is wider inside than it is (it would
                     scroll sideways: a classic scrollbar shows a bar)
  split_short        a list-beside-detail split (.nav-split) ends more than 2px
                     above the bottom of the window's content area (the
                     Docs corpora once stopped at its content height)
  under_panel        a card in a split's main pane reaches past that pane's
                     right edge, or under the split's open side panel (a
                     results grid that did not reflow beside the panel)
  hbars              (--tauri only) an element that scrolls sideways: its
                     overflow-x is auto or scroll and its content is more
                     than 1px wider than it (a fractional box reads 1px
                     over), so the app's classic scrollbar shows a bar.
                     A box that scrolls sideways by design (HBARS_BY_DESIGN:
                     the attribute data-scrolls-sideways, on the scroller or
                     on a box around it, and until the pages set it, the code
                     snippets pre.use-it-code) is listed as hbars_by_design
                     and does not fail; the pane it sits in is still measured
                     (page_hscroll, and hbars for the pane)

The browser reports a DARK system colour scheme unless --scheme light: the app's
theme is `system` when nothing is stored, so a run that stores no theme is dark. A
stored 'lmgw-theme' (an --init-script) wins over the emulated scheme.

Reported but never failing: screens (the main scroller's height in
viewports), clipped_inputs (text inputs whose value is wider than the box),
rail (sidebar collapsed) and nav_scroll (the sidebar itself scrolls).

--chat-drawer open|closed sets the Chat's thread settings panel (the
split's stored `lmgw.ui.side.chat.settings`) before the first route loads,
so the composer is measured beside it, or without it, whatever the profile
held (WP11 UI review m7: the drawer-open run needed a hand-set state).
--side does the same for any split (`lmgw.ui.side.<PERSIST>`), repeatable:
`--side voice-lab.library=open` measures the Voices lab beside its library.

--tauri measures the page the way the app window shows it: `html.tauri`
switches on the classic ::-webkit-scrollbar bars of app.css, which take
layout room and show for any overflow, where headless Chrome's own bars
would hide a pixel of it. The class is set after every navigation and the
page laid out afresh once, so every scroller is built with the classic bar.
--dsf is the device pixel ratio, as in ui-drive.py: sizes stay CSS pixels
(1536x864 at 1.25 is a 1080p screen at 125%; a 1152x768 shot is 1440x960 px),
and borders and fractional widths snap the way the app's 125% interface scale
snaps them. webkit-check.py's sizes are the other way round (window pixels, CSS
= size / --zoom): the WebKitGTK view of this matrix's 1152x768 at --dsf 1.25 is
its --sizes 1440x960 --zoom 1.25.

A route loads once at the first size and is then *resized* through the rest,
the way a window is dragged; --reload navigates afresh per size instead.
Browsing must never start a container: when podman is present, the containers labelled
lmgw.instance=<--podman-guard> are compared before and after the run, and any created in between
(podman events) counts too; the gateway's image-reading throwaways (<prefix>-libs-, -help-,
-sdcpp-help-) are printed as a note and pass (podman_guard.py).

Exit status: 0 clean, 1 on any FAIL, 3 when a container appeared or vanished.
"""
import argparse
import asyncio
import base64
import json
import re
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import urllib.request
from pathlib import Path

import websockets

sys.path.insert(0, str(Path(__file__).resolve().parent))
import chrome_profile  # noqa: E402
import podman_guard  # noqa: E402

SIZES = ["1024x700", "1280x800", "1440x900", "1920x1080", "2560x1400", "1440x600", "900x1200"]
# `{name}` placeholders are filled from the instance's own data by FILLERS below.
ROUTES = [
    "/", "/chat", "/audio-lab", "/image-lab", "/decision-lab", "/decision-lab/batches/{batch}",
    "/voice-lab",
    "/agents", "/agents/{agent}", "/agents/{agent_tab}",
    "/models", "/models/catalog", "/models/find", "/models/local/{local}", "/downloads", "/backends",
    "/backends/images", "/benchmarks", "/docs", "/docs/requests",
    "/docs/playground", "/docs/eval", "/knowledge", "/knowledge/{kb}",
    "/knowledge/{kb}/search", "/knowledge/{kb}/settings", "/upstreams", "/mcp-servers", "/traffic",
    "/traffic/conversations", "/usage", "/usage/keys", "/usage/prices", "/wiring", "/settings",
    "/settings/runtimes", "/api-reference", "/api-reference?op=post_v1_chat_completions",
    "/no-such-page",
]
SETTINGS_CATEGORIES = ["network", "retention", "usage-cost", "gpu", "runtimes", "backends", "chat",
                       "documents", "realtime", "agents", "docs", "tokens", "appearance", "about"]
# What `ROUTES` leaves out: the settings categories, one editor per model class, the details of
# upstreams, MCP servers, keys, traffic records, benchmark runs and builds, the chat profiles, a
# text chat thread, the other labs, Apps & devices and the debug-build widget sampler. `--routes extra` is these,
# `--routes full` is `all` plus these (`all` itself keeps its meaning for its older callers).
EXTRA_ROUTES = [
    "/documents-lab", "/chat?t={thread}", "/chat/profiles", "/chat/profiles/{profile}",
    "/chat/profiles/new", "/agents/{agent}/run",
    "/models/local/new", "/models/aux/{aux}", "/models/audio/{audio}", "/models/image/{image}",
    "/models/alias/{alias}", "/models/candidate/{candidate}", "/models/upstream/{upstream}",
    "/backends/builds/{build}", "/backends/windows", "/benchmarks/{bench}",
    "/docs/corpora/{corpus}", "/upstreams/{upstream}", "/upstreams/new", "/mcp-servers/{mcp}",
    "/traffic/{log}", "/traffic/conversations/{chain}", "/usage/keys/{key}", "/apps",
    "/dev/components",
] + [f"/settings/{c}" for c in SETTINGS_CATEGORIES]
ROUTE_SETS = {"all": ROUTES, "extra": EXTRA_ROUTES, "full": list(dict.fromkeys(ROUTES + EXTRA_ROUTES))}
FAILING = ["content_scroll", "nested_v", "page_hscroll", "gutter", "wrapped_btns",
           "primary_offscreen", "composer_input", "under_panel", "split_short", "hbars"]

# Boxes that scroll sideways by design (hbars lists them apart): what the page marks with
# data-scrolls-sideways (the scroller itself or a box around it), and the Use it snippets (Apps & devices, a key's page), whose lines are
# commands that must not wrap, until their <pre> carries that attribute.
HBARS_BY_DESIGN = "[data-scrolls-sideways], pre.use-it-code"

# html.tauri, then one fresh layout: a scroller built before the class keeps
# the bar it was built with.
TAURI = r"""(() => {
  const h = document.documentElement;
  h.classList.add('tauri');
  h.style.display = 'none'; void h.offsetHeight;
  h.style.display = ''; void h.offsetHeight;
  return true;
})()"""

MEASURE = r"""(() => {
  const BY_DESIGN = @BY_DESIGN@;
  const vw = innerWidth, vh = innerHeight;
  const name = el => { let s = el.tagName.toLowerCase();
    if (el.id) s += '#' + el.id;
    if (typeof el.className === 'string' && el.className.trim())
      s += '.' + el.className.trim().split(/\s+/).slice(0, 3).join('.');
    return s; };
  // Laid out is not shown: a closed <details> keeps its body's boxes.
  const shown = el => { const r = el.getBoundingClientRect();
    return r.width > 0 && r.height > 0 && (!el.checkVisibility || el.checkVisibility()); };
  const vScroller = el => { const s = getComputedStyle(el);
    return (s.overflowY === 'auto' || s.overflowY === 'scroll') && el.scrollHeight > el.clientHeight + 2; };
  const out = { offenders: {} };
  const content = document.querySelector('main.content');
  if (!content) return { error: 'no main.content' };

  out.content_scroll = Math.max(0, content.scrollHeight - content.clientHeight,
                                content.scrollWidth - content.clientWidth);
  if (out.content_scroll > 1) out.offenders.content_scroll = [name(content)];

  const nested = [];
  for (const el of document.querySelectorAll('body *')) {
    if (el.tagName === 'TEXTAREA' || el.closest('dialog, [popover]') || !vScroller(el) || !shown(el))
      continue;
    for (let p = el.parentElement; p; p = p.parentElement)
      if (vScroller(p)) { nested.push(name(el) + ' in ' + name(p)); break; }
  }
  out.nested_v = nested.length; out.offenders.nested_v = nested.slice(0, 4);

  let panes = [...content.querySelectorAll('.page-body, .fill-pane')].filter(shown);
  if (!panes.length) panes = [content];
  out.page_hscroll = Math.max(0, ...panes.map(p => p.scrollWidth - p.clientWidth));
  out.offenders.page_hscroll = panes.filter(p => p.scrollWidth > p.clientWidth + 1)
    .map(p => name(p) + ' +' + (p.scrollWidth - p.clientWidth));

  const page = content.querySelector('.page');
  if (page) {
    const cs = getComputedStyle(content);
    const inner = content.clientWidth - parseFloat(cs.paddingLeft) - parseFloat(cs.paddingRight);
    out.gutter = Math.round(inner - page.getBoundingClientRect().width);
  } else out.gutter = null;

  // A label that wraps shows up as text boxes on more than one line; a label
  // that is clipped by the button's own height shows up as overflow.
  const lines = el => { const r = document.createRange(); r.selectNodeContents(el);
    const tops = [];
    // Boxes under 2px either way (a visually hidden file input inside a
    // label) are not text lines.
    for (const x of r.getClientRects()) if (x.width > 1 && x.height > 1 &&
        !tops.some(t => Math.abs(t - x.top) < 6)) tops.push(x.top);
    return tops.length; };
  // An icon button (the composer's Send) is named by its aria-label.
  const btnName = b => (b.getAttribute('aria-label') || b.textContent).trim().slice(0, 30);
  const wrapped = [...content.querySelectorAll('.btn')].filter(shown)
    .filter(b => lines(b) > 1 || b.scrollHeight > b.clientHeight + 2 || b.scrollWidth > b.clientWidth + 1);
  out.wrapped_btns = wrapped.length;
  out.offenders.wrapped_btns = wrapped.slice(0, 6).map(btnName);

  const prim = [...document.querySelectorAll(
      '.page-foot .btn.primary, .page-head .btn.primary, .action-bar .btn.primary, .composer .btn')]
    .filter(shown).filter(b => { const r = b.getBoundingClientRect();
      return r.left < -0.5 || r.top < -0.5 || r.right > vw + 0.5 || r.bottom > vh + 0.5; });
  out.primary_offscreen = prim.length;
  out.offenders.primary_offscreen = prim.map(btnName);

  // The Chat composer: the text box's share of the composer's content width.
  const comp = content.querySelector('.composer');
  const cta = comp && comp.querySelector('textarea.composer-input');
  if (comp && cta && shown(cta)) {
    const cs = getComputedStyle(comp);
    const inner = comp.clientWidth - parseFloat(cs.paddingLeft) - parseFloat(cs.paddingRight);
    const w = cta.getBoundingClientRect().width;
    out.composer_input = { px: Math.round(w), of: Math.round(inner), share: +(w / inner).toFixed(2),
      hscroll: cta.scrollWidth > cta.clientWidth + 1 };
  } else out.composer_input = null;

  // Cards in a split's main pane: inside it, and clear of its open panel.
  const under = [];
  for (const dock of document.querySelectorAll('.dock')) {
    const pane = dock.querySelector(':scope > .dock-main');
    if (!pane || !shown(pane)) continue;
    const pr = pane.getBoundingClientRect();
    const side = dock.querySelector(':scope > .dock-side');
    const sr = side && shown(side) ? side.getBoundingClientRect() : null;
    for (const c of pane.querySelectorAll('.card, .vl-cand')) {
      if (!shown(c)) continue;
      const r = c.getBoundingClientRect();
      const past = r.right > pr.right + 1;
      const covered = sr && r.right > sr.left + 1 && r.left < sr.right - 1 &&
        r.bottom > sr.top && r.top < sr.bottom;
      if (past || covered) under.push(name(c) + ' right ' + Math.round(r.right));
    }
  }
  const ns = content.querySelector('.nav-split');
  if (ns && ns.offsetParent) {
    const cb = content.getBoundingClientRect().bottom;
    const gap = Math.round(cb - ns.getBoundingClientRect().bottom);
    out.split_short = gap > 2 ? gap : 0;
  } else out.split_short = 0;
  out.under_panel = under.length; out.offenders.under_panel = under.slice(0, 4);

  // Sideways scrollers: a classic bar shows for every one of them. A box the
  // page declares as scrolling sideways by design is listed apart, and so is a
  // scroller inside such a box (a chat code block's <pre> in its marked
  // div.code-wrap).
  const hb = [], meant = [];
  for (const el of document.querySelectorAll('body *')) {
    const s = getComputedStyle(el);
    if ((s.overflowX === 'auto' || s.overflowX === 'scroll') && el.scrollWidth > el.clientWidth + 1
        && shown(el)) (el.closest(BY_DESIGN) ? meant : hb)
          .push(name(el) + ' +' + (el.scrollWidth - el.clientWidth));
  }
  out.hbars = hb.length; out.offenders.hbars = hb.slice(0, 6);
  out.hbars_by_design = meant;

  let main = null;
  for (const sel of ['.page-body', '.fill-pane', '.chat-scroll', '.lab-scroll', 'main.content']) {
    const el = [...content.parentElement.querySelectorAll(sel)].find(e => shown(e) &&
      ['auto', 'scroll'].includes(getComputedStyle(e).overflowY));
    if (el) { main = el; break; }
  }
  out.scroller = main ? name(main) : null;
  out.body_px = main ? main.scrollHeight : null;
  out.screens = main ? +(main.scrollHeight / main.clientHeight).toFixed(2) : null;

  const inputs = [...content.querySelectorAll('input.input')].filter(shown);
  const clipped = inputs.filter(i => i.scrollWidth > i.clientWidth + 1);
  out.clipped_inputs = clipped.length + '/' + inputs.length;

  const app = document.querySelector('.app'), nav = document.querySelector('.sidebar');
  out.rail = !!(app && app.classList.contains('rail'));
  out.sidebar_w = nav ? Math.round(nav.getBoundingClientRect().width) : null;
  out.nav_scroll = nav ? Math.max(0, nav.scrollHeight - nav.clientHeight) : null;
  return out;
})()""".replace("@BY_DESIGN@", json.dumps(HBARS_BY_DESIGN))


# "dark" or "light" by the page's own background, whatever way the theme was chosen.
THEME = r"""(() => { const c = getComputedStyle(document.body).backgroundColor.match(/[\d.]+/g) || [];
  const [r, g, b] = c.map(Number);
  return 0.2126 * r + 0.7152 * g + 0.0722 * b < 128 ? 'dark' : 'light'; })()"""


def fails(m: dict, tauri: bool = False) -> list:
    bad = []
    if m.get("content_scroll", 0) > 1:
        bad.append("content_scroll")
    if m.get("nested_v", 0) > 0:
        bad.append("nested_v")
    if m.get("page_hscroll", 0) > 1:
        bad.append("page_hscroll")
    if m.get("gutter") is not None and m["gutter"] > 2:
        bad.append("gutter")
    if m.get("wrapped_btns", 0) > 0:
        bad.append("wrapped_btns")
    if m.get("primary_offscreen", 0) > 0:
        bad.append("primary_offscreen")
    if m.get("composer_input") and (m["composer_input"]["share"] < 0.5
                                    or m["composer_input"].get("hscroll")):
        bad.append("composer_input")
    if m.get("under_panel", 0) > 0:
        bad.append("under_panel")
    if m.get("split_short", 0) > 0:
        bad.append("split_short")
    if tauri and m.get("hbars", 0) > 0:
        bad.append("hbars")
    return bad


def side_arg(spec: str):
    """`voice-lab.library=open` -> ("voice-lab.library", "true")."""
    persist, _, state = spec.partition("=")
    if not persist or state not in ("open", "closed"):
        raise argparse.ArgumentTypeError(f"--side wants PERSIST=open|closed, not {spec!r}")
    return persist, "true" if state == "open" else "false"


def api_get(base: str, token: str, path: str):
    req = urllib.request.Request(base + path, headers={"Authorization": f"Bearer {token}"})
    with urllib.request.urlopen(req, timeout=10) as r:
        return json.load(r)


def _agents(base, token):
    return api_get(base, token, "/api/agents")


def _models(base, token):
    return api_get(base, token, "/api/models/full")


def _first_row(rows):
    return [str(rows[0]["model"]["id"])] if rows else []


def _text_thread(base, token):
    # A typed thread: not temporary, no agent, no tools, nothing stored of a voice conversation
    # (voice, languages, seed: a text thread has an empty voice object).
    for t in api_get(base, token, "/chat/api/threads").get("threads", []):
        if (t.get("kind") == "chat" and not t.get("agent_id") and not t.get("temporary")
                and not t.get("voice") and not t.get("mcp_tools")):
            return [str(t["id"])]
    return []


def _keys(base, token):
    # One key per kind (internal, device, agent, ...): they lay out differently.
    seen, out = set(), []
    for k in api_get(base, token, "/api/usage/keys").get("keys", []):
        if k.get("kind") not in seen:
            seen.add(k.get("kind"))
            out.append(str(k["id"]))
    return out


def _mcp(base, token):
    # The first server and the first of a different shape (an agent's, a device's, a plain one).
    seen, out = set(), []
    for m in api_get(base, token, "/api/mcp-servers").get("mcp_servers", []):
        shape = (bool(m.get("agent_id")), bool(m.get("device")))
        if shape not in seen:
            seen.add(shape)
            out.append(str(m["id"]))
    return out


# placeholder -> ids from the instance's own data (admin API, owner token). An empty list skips
# the route with a note: a kind the data has no row of is not a failure.
FILLERS = {
    # every installed agent: chat, app and script agents lay out differently
    "agent": lambda b, t: [a["id"] for a in _agents(b, t)],
    # each agent's other tabs (`<id>/runs`, `<id>/definition`, `<id>/ui` for one serving an app)
    "agent_tab": lambda b, t: [f"{a['id']}/{x}" for a in _agents(b, t)
                               for x in ("runs", "definition") + (("ui",) if a.get("app") else ())],
    "local": lambda b, t: _first_row(_models(b, t).get("local", [])),
    "aux": lambda b, t: _first_row(_models(b, t).get("aux", [])),
    "audio": lambda b, t: _first_row(_models(b, t).get("audio", [])),
    "image": lambda b, t: _first_row(_models(b, t).get("image", [])),
    "alias": lambda b, t: [str(a["id"]) for a in _models(b, t).get("aliases", [])[:1]],
    "candidate": lambda b, t: [str(a["id"]) for a in _models(b, t).get("candidate_aliases", [])[:1]],
    "upstream": lambda b, t: [str(u["id"]) for u in api_get(b, t, "/api/upstreams")
                              .get("upstreams", [])[:1]],
    "mcp": _mcp,
    "key": _keys,
    "log": lambda b, t: [str(r["log_id"]) for r in api_get(b, t, "/api/logs").get("logs", [])[:1]],
    "chain": lambda b, t: [r["chain_id"] for r in api_get(b, t, "/api/responses")
                           .get("chains", [])[:1]],
    "bench": lambda b, t: [str(r["id"]) for r in api_post(b, t, "/api/op/bench_runs")
                           .get("runs", [])[:1]],
    "build": lambda b, t: [str(r["build"]["id"]) for r in api_post(b, t, "/api/op/builds")
                           .get("builds", [])[:1]],
    "profile": lambda b, t: [str(p["id"]) for p in api_get(b, t, "/chat/api/profiles")
                             .get("profiles", [])[:1]],
    "thread": _text_thread,
    "corpus": lambda b, t: [str(c["id"]) for c in api_get(b, t, "/api/docs/corpora")
                            .get("corpora", [])[:1]],
    # the first knowledge base / the newest Decision lab set run
    "kb": lambda b, t: [str(x["id"]) for x in api_get(b, t, "/api/knowledge/bases")
                        .get("bases", [])[:1]],
    "batch": lambda b, t: [str(x["id"]) for x in api_get(b, t, "/decision-lab/api/batches")
                           .get("batches", [])[:1]],
}


def api_post(base: str, token: str, path: str):
    req = urllib.request.Request(base + path, data=b"{}", method="POST",
                                 headers={"Authorization": f"Bearer {token}",
                                          "Content-Type": "application/json"})
    with urllib.request.urlopen(req, timeout=10) as r:
        return json.load(r)


def expand_routes(spec: str, base: str, token: str) -> list:
    """`--routes` is a set name (`all`, `extra`, `full`) or comma-separated paths. A `{name}`
    in a route is every id FILLERS finds for it on the instance; a route whose kind has
    no row there, or whose list the API will not give, is skipped with a note."""
    routes = ROUTE_SETS.get(spec) or [r.strip() for r in spec.split(",") if r.strip()]
    fill = {}
    out = []
    for r in routes:
        m = re.search(r"\{(\w+)\}", r)
        if m is None:
            out.append(r)
            continue
        key = m.group(1)
        if key not in fill:
            if key not in FILLERS:
                sys.exit(f"route {r}: no filler for {{{key}}}")
            try:
                fill[key] = FILLERS[key](base, token)
            except (OSError, ValueError, KeyError) as e:
                print(f"skip {r}: reading the instance's {key} failed ({e})", file=sys.stderr)
                fill[key] = []
        if not fill[key]:
            print(f"skip {r}: the instance has no {key}", file=sys.stderr)
        out.extend(r.replace("{" + key + "}", v) for v in fill[key])
    return out


def slug(route: str) -> str:
    s = route.strip("/").replace("/", "_").replace("?", "_").replace("=", "_")
    return s or "overview"


async def run(args, routes, sizes, token) -> list:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]
    # /tmp is a tmpfs on Fedora: a Chrome profile left behind is ~200 MB of RAM,
    # and a few dozen runs of them got the desktop OOM-killed on 2026-09-24.
    profile = tempfile.mkdtemp(prefix="lmgw-matrix-")
    tmp_before = chrome_profile.snapshot()
    chrome = subprocess.Popen(
        ["google-chrome", "--headless", "--disable-gpu", f"--remote-debugging-port={port}",
         "--window-size=1440,900", f"--user-data-dir={profile}",
         "about:blank"],
        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    results = []
    try:
        pages = []
        for _ in range(50):
            try:
                with urllib.request.urlopen(f"http://127.0.0.1:{port}/json/list") as r:
                    pages = [t for t in json.load(r) if t.get("type") == "page"]
                if pages:
                    break
            except OSError:
                pass
            await asyncio.sleep(0.2)
        async with websockets.connect(pages[0]["webSocketDebuggerUrl"],
                                      max_size=256 * 1024 * 1024) as ws:
            mid = 0
            # Requests still in flight. A section that renders nothing until
            # its fetch lands (an upstream's live catalog) looks settled to
            # the DOM, so "loaded" also means the network went quiet. The SSE
            # bus never finishes and is not counted.
            pending = set()

            def on_event(msg):
                m, p = msg.get("method"), msg.get("params", {})
                if m == "Network.requestWillBeSent" and p.get("type") != "EventSource":
                    pending.add(p["requestId"])
                elif m in ("Network.loadingFinished", "Network.loadingFailed"):
                    pending.discard(p["requestId"])

            async def call(method, **params):
                nonlocal mid
                mid += 1
                await ws.send(json.dumps({"id": mid, "method": method, "params": params}))
                while True:
                    reply = json.loads(await ws.recv())
                    if reply.get("id") == mid:
                        return reply.get("result", {})
                    on_event(reply)

            async def ev(expr):
                r = await call("Runtime.evaluate", expression=expr, returnByValue=True,
                               awaitPromise=True)
                if "exceptionDetails" in r:
                    return {"error": r["exceptionDetails"].get("exception", {})
                            .get("description", "")[:300]}
                return r.get("result", {}).get("value")

            # Loaded means mounted and quiet: the app shell is there, the DOM
            # stops changing and no "Loading…" is left — bounded by --wait,
            # since a live page may never go fully quiet.
            async def settle(least):
                await asyncio.sleep(least)
                last, calm, waited = None, 0, least
                while waited < args.wait and calm < 3:
                    sig = await ev("[document.querySelectorAll('*').length,"
                                   " document.body.innerText.length,"
                                   " !document.querySelector('main.content')"
                                   " || document.body.innerText.includes('Loading')]")
                    busy = not isinstance(sig, list) or sig[2] or bool(pending)
                    calm = calm + 1 if sig == last and not busy else 0
                    last = sig
                    await asyncio.sleep(0.3)
                    waited += 0.3

            async def resize(size):
                w, h = map(int, size.split("x"))
                await call("Emulation.setDeviceMetricsOverride", width=w, height=h,
                           deviceScaleFactor=args.dsf, mobile=False)

            await call("Page.enable")
            await call("Network.enable")
            # The system's colour scheme, for every document and navigation: the app follows
            # it while the stored theme (localStorage 'lmgw-theme') is `system` or absent.
            await call("Emulation.setEmulatedMedia", features=[
                {"name": "prefers-color-scheme", "value": args.scheme}])
            for path in args.init_script:
                await call("Page.addScriptToEvaluateOnNewDocument",
                           source=Path(path).read_text())
            await call("Page.navigate", url=f"{args.base}/api/session/login?token={token}")
            await settle(1.5)
            if args.chat_drawer:
                # The split reads its stored state when it is built: set it
                # before the first route loads.
                flag = "true" if args.chat_drawer == "open" else "false"
                await ev(f"localStorage.setItem('lmgw.ui.side.chat.settings', '{flag}')")
            for persist, flag in args.side:
                await ev(f"localStorage.setItem('lmgw.ui.side.{persist}', '{flag}')")
            for route in routes:
                for i, size in enumerate(sizes):
                    await resize(size)
                    if i == 0 or args.reload:
                        pending.clear()
                        await call("Page.navigate", url=f"{args.base}{route}")
                        await settle(1.0)
                        if args.tauri:
                            await ev(TAURI)
                            await asyncio.sleep(0.2)
                        if args.js:
                            await ev(args.js)
                            await asyncio.sleep(args.settle)
                    else:
                        await asyncio.sleep(args.settle)
                    m = await ev(MEASURE) or {"error": "no result"}
                    m.update(route=route, size=size, fails=fails(m, args.tauri))
                    if args.expect_theme:
                        m["theme"] = await ev(THEME)
                        if m["theme"] != args.expect_theme:
                            m["fails"].append("theme")
                            m.setdefault("offenders", {})["theme"] = [
                                f"expected {args.expect_theme}, the page is {m['theme']}"]
                    results.append(m)
                    report(m, args.verbose)
                    if args.shots:
                        shot = await call("Page.captureScreenshot", format="png")
                        path = Path(args.shots) / f"{slug(route)}-{size}.png"
                        path.write_bytes(base64.b64decode(shot["data"]))
    finally:
        chrome.terminate()
        chrome.wait()
        chrome_profile.remove(profile, tmp_before)
    return results


def report(m: dict, verbose: bool) -> None:
    if "error" in m:
        print(f"{m['route']:<24} {m['size']:<9} ERROR {m['error']}")
        return
    status = "FAIL " + ",".join(m["fails"]) if m["fails"] else "ok"
    print(f"{m['route']:<24} {m['size']:<9} cs={m['content_scroll']:<5} nv={m['nested_v']} "
          f"hs={m['page_hscroll']:<4} gut={m['gutter']!s:<5} wb={m['wrapped_btns']:<2} "
          f"po={m['primary_offscreen']} | screens={m['screens']} ({m['body_px']}px "
          f"{m['scroller']}) inputs={m['clipped_inputs']} rail={int(m['rail'])} "
          f"nav={m['nav_scroll']}"
          + (f" composer={m['composer_input']['px']}/{m['composer_input']['of']}px"
             if m.get("composer_input") else "")
          + f" hb={m['hbars']}"
          + (f" hb_by_design={len(m['hbars_by_design'])}" if m.get("hbars_by_design") else "")
          + f"  {status}")
    if verbose or m["fails"]:
        for k in m["fails"]:
            if m["offenders"].get(k):
                print(f"    {k}: {m['offenders'][k]}")
    if verbose and m.get("hbars_by_design"):
        print(f"    hbars by design (not counted): {m['hbars_by_design']}")


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0],
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--base", default="http://127.0.0.1:8899", help="dashboard origin")
    ap.add_argument("--token", help="owner token (default: read --token-file)")
    ap.add_argument("--token-file", default="/tmp/lmgw-ux-token")
    ap.add_argument("--routes", default="all",
                    help="'all' (the base set), 'extra' (what all leaves out: settings categories, "
                         "editors, details), 'full' (both) or comma-separated paths; "
                         "{name} placeholders are filled from the instance's data")
    ap.add_argument("--sizes", default="all", help="'all' or comma-separated WxH")
    ap.add_argument("--shots", metavar="DIR", help="write a viewport PNG per route and size")
    ap.add_argument("--json", metavar="OUT", help="write every measurement as JSON")
    ap.add_argument("--js", help="JavaScript evaluated after each navigation")
    ap.add_argument("--init-script", action="append", default=[], metavar="JS",
                    help="evaluate JS in every new document before the page's own scripts "
                         "(repeatable), as in ui-drive.py: an in-page fake")
    ap.add_argument("--expect-theme", choices=["dark", "light"],
                    help="FAIL every measurement whose page background is not this theme "
                         "(proves a --init-script that sets the stored theme took effect)")
    ap.add_argument("--scheme", choices=["dark", "light"], default="dark",
                    help="the system colour scheme the browser reports (prefers-color-scheme), dark "
                         "by default: the app follows it while no theme is stored; a stored theme "
                         "(an --init-script setting 'lmgw-theme') wins")
    ap.add_argument("--wait", type=float, default=15.0,
                    help="most seconds to wait for a route to go quiet after navigating")
    ap.add_argument("--settle", type=float, default=0.8, help="seconds after a resize")
    ap.add_argument("--reload", action="store_true", help="navigate afresh for every size")
    ap.add_argument("--chat-drawer", choices=["open", "closed"],
                    help="the Chat's thread settings panel open or closed before the run")
    ap.add_argument("--side", action="append", default=[], metavar="PERSIST=open|closed",
                    type=side_arg,
                    help="a split's stored panel state before the run (repeatable)")
    ap.add_argument("--dsf", type=float, default=1.0, metavar="SCALE",
                    help="device pixel ratio; sizes stay CSS pixels (1.25: the app's 125%%)")
    ap.add_argument("--tauri", action="store_true",
                    help="set html.tauri (the app's classic scrollbars) and FAIL sideways scrollers")
    ap.add_argument("--podman-guard", default="lmgw-dev", metavar="PREFIX",
                    help="the instance whose containers (label lmgw.instance=PREFIX) to watch: the running "
                         "ones before/after and any created in between ('' disables); a dev copy made with "
                         "LMGW_DEV_COPY_PREFIX needs that prefix here")
    ap.add_argument("-v", "--verbose", action="store_true", help="list offenders for every row")
    args = ap.parse_args()
    # Started in the background by a script, SIGINT is ignored and SIGTERM kills outright: turn both
    # into an exit that unwinds, so the Chrome process and its /tmp profile still go.
    signal.signal(signal.SIGINT, signal.default_int_handler)
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))

    token = args.token or Path(args.token_file).read_text().strip()
    sizes = SIZES if args.sizes == "all" else [s.strip() for s in args.sizes.split(",")]
    routes = expand_routes(args.routes, args.base, token)
    if args.shots:
        Path(args.shots).mkdir(parents=True, exist_ok=True)

    guard = podman_guard.Guard(args.podman_guard)
    results = asyncio.run(asyncio.wait_for(run(args, routes, sizes, token), timeout=3600))
    containers_changed, containers_text = guard.verdict()

    if args.json:
        Path(args.json).write_text(json.dumps(results, indent=1))
    failed = [r for r in results if r.get("fails") or "error" in r]
    print(f"\n{len(results)} measurements, {len(failed)} FAIL"
          + (f" (shots in {args.shots})" if args.shots else ""))
    if containers_changed:
        print(f"CONTAINERS CHANGED while browsing: {containers_text}", file=sys.stderr)
        return 3
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
