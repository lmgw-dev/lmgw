#!/usr/bin/env python3
# Usage: scripts/feel/feel.py PLAN --base URL --token-file F [--out DIR] [--runs N] [--routes /a,/b] [--block-writes]
#                              [--size 1152x768] [--dsf 1.25] [--tag T] [--extra warm] [--scheme dark|light]
#                              [--detail 'PAGE SELECTOR']
"""How fast and how steady the dashboard feels: headless Chrome over CDP, the same launch as
scripts/ui-drive.py (google-chrome --headless --disable-gpu, 1152x768 @ dsf 1.25,
login through /api/session/login), with in-page instrumentation installed before
the page's scripts: long tasks, layout shifts, paints, a MutationObserver log,
Event Timing (input to next paint), and the app's TrunkApplicationStarted time.
Plans: firstopen, routes, details, idle, leaks (the plan_* functions; --extra warm skips the cold pass
of firstopen; --detail '/chat?t=1 .thread-list [data-thread="2"]' gives details that one page and
the element to click on it, a row that is no link, instead of its own list). Writes JSON results to
--out/<plan><tag>.json (default <repo>/target/feel) and prints one summary line per route: first paint, started (wasm mounted), shell, api_done, shown (content), long
tasks, layout shift, nodes, wire bytes and the load average at the time.

Measure a RELEASE bundle (a debug bundle is about 6 times slower and says nothing about the shipped
app), served the way the gateway serves it: scripts/feel/proxy.py <dist> <gateway host:port> <port>, then
--base http://127.0.0.1:<port>. Example, on a dev copy (scripts/dev-copy.sh), a release `trunk build`
dist and the proxy on 8970:
  scripts/feel/feel.py firstopen --base http://127.0.0.1:8970 --token-file <dir>.token --routes /models --runs 5
The page needs a session: the token file is the dev copy's (<dir>.token). The browser reports a DARK
system colour scheme (prefers-color-scheme) unless --scheme light, as ui-drive.py does.

Headline numbers of the first run (2026-11-25, main 55a283a2, release bundle, headless Chrome at CSS
1152x768 and dsf 1.25, a dev copy with data in it, load average 1.2 to 1.9; median of 5, ms from
navigation start). Hold them as the state of that day, not a budget:
  first open, cold cache  /: shell 212, content 281   /models: 212 / 366   /chat: 261 / 449
                          /usage: 189 / 311           /settings: 180 / 348
  first open, warm cache  /: 98 / 218   /models: 104 / 252   /chat: 99 / 321   /usage: 105 / 184
  wire: cold 26 to 27 MiB per open of which 23.9 MiB is the wasm; warm 0.8 to 1.8 MiB.
  route change by sidebar click, content settled: /models 178, /chat 75, /usage 59, /settings 102,
  /traffic 40, /api-reference 118; most others 37 to 89.
The same day in WebKitGTK 6.0 (2.52) with GPU compositing (scripts/feel/wkn.sh, load 0.9 to 2.9): first
open of /models content 770 (wasm started 538), route change /models 221.
"""
import argparse
import asyncio
import json
import os
import socket
import statistics
import subprocess
import sys
import tempfile
import time
import urllib.request
from pathlib import Path

import websockets

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import chrome_profile  # noqa: E402

INSTR = r"""(() => {
  const T = window.__feel = {lt: [], ls: [], mut: [], ev: [], marks: {}, t0: 0};
  const po = (type, fn) => { try { new PerformanceObserver(l => l.getEntries().forEach(fn))
      .observe({type, buffered: true, durationThreshold: 16}); } catch (e) {} };
  po('longtask', e => T.lt.push([Math.round(e.startTime), Math.round(e.duration)]));
  const desc = n => !n ? '?' : n.nodeType !== 1 ? n.nodeName :
      n.tagName.toLowerCase() + (n.id ? '#' + n.id : '') +
      (typeof n.className === 'string' && n.className ? '.' + n.className.trim().split(/\s+/).slice(0, 3).join('.') : '');
  po('layout-shift', e => { if (!e.hadRecentInput) T.ls.push([Math.round(e.startTime), +e.value.toFixed(4),
      (e.sources || []).slice(0, 4).map(s => [desc(s.node), Math.round(s.previousRect.y), Math.round(s.currentRect.y),
        Math.round(s.previousRect.height), Math.round(s.currentRect.height)])]); });
  po('event', e => { if (['keydown','keypress','keyup','input','pointerdown','pointerup','click','mousedown','mouseup'].includes(e.name))
      T.ev.push([e.name, Math.round(e.startTime), Math.round(e.duration),
                 Math.round(e.processingStart - e.startTime), Math.round(e.processingEnd - e.processingStart)]); });
  addEventListener('TrunkApplicationStarted', e => { T.marks.started = performance.now();
      try { T.wasm = e.detail.wasm; } catch (_) {} });
  const mo = new MutationObserver(recs => { const t = performance.now(); let a = 0, r = 0, at = 0, tx = 0;
      for (const m of recs) { if (m.type === 'childList') { a += m.addedNodes.length; r += m.removedNodes.length; }
        else if (m.type === 'attributes') at++; else tx++; }
      T.mut.push([Math.round(t), a, r, at, tx]); if (T.mut.length > 200000) T.mut.splice(0, 100000); });
  mo.observe(document, {subtree: true, childList: true, attributes: true, characterData: true});
  const watch = () => { const t = performance.now();
    if (!T.marks.body && document.body && document.body.children.length) T.marks.body = t;
    if (!T.marks.shell && document.querySelector('.nav-item')) T.marks.shell = t;
    if (!T.marks.main && document.querySelector('main.content, main')) T.marks.main = t;
    if (!T.marks.shell || t < 30000) requestAnimationFrame(watch); };
  requestAnimationFrame(watch);
  // rAF frame recorder, switched on by T.rec = true.
  T.frames = []; T.rec = false;
  const fr = ts => { if (T.rec) T.frames.push(ts); requestAnimationFrame(fr); };
  requestAnimationFrame(fr);
  // screen sampler: per frame a signature of main content while T.samp.
  T.samp = true; T.samples = [];
  const sig = () => { const m = document.querySelector('main.content') || document.querySelector('main');
    const h = m && m.querySelector('h1, h2, .page-title, header');
    const txt = m ? m.innerText : '';
    return [Math.round(performance.now()), h ? h.textContent.trim().slice(0, 40) : '',
            m ? m.querySelectorAll('*').length : 0,
            /Loading|Reading|loading…|Loading…/.test(txt) ? 1 : 0,
            document.querySelectorAll('.spinner, [aria-busy=true], .skeleton').length]; };
  const sm = () => { if (T.samp && T.samples.length < 20000) T.samples.push(sig()); requestAnimationFrame(sm); };
  requestAnimationFrame(sm);
})();"""

BLOCK_WRITES = r"""(() => { window.__blocked = []; const f = window.fetch;
  window.fetch = function(input, init) {
    const method = ((init && init.method) || (input && input.method) || 'GET').toUpperCase();
    const url = typeof input === 'string' ? input : (input && input.url) || String(input);
    if (method !== 'GET' && method !== 'HEAD') { window.__blocked.push(method + ' ' + url);
      return Promise.resolve(new Response(JSON.stringify({error: 'blocked'}), {status: 400, headers: {'content-type': 'application/json'}})); }
    return f.apply(this, arguments); }; })();"""


def loadavg():
    return open("/proc/loadavg").read().split()[0]


def med(xs):
    xs = [x for x in xs if x is not None]
    return round(statistics.median(xs), 1) if xs else None


def spread(xs):
    xs = [x for x in xs if x is not None]
    return [round(min(xs), 1), round(max(xs), 1)] if xs else None


class Cdp:
    def __init__(self, ws):
        self.ws, self.mid, self.req, self.es_msgs = ws, 0, {}, []
        self.waiters = {}
        self.reader = asyncio.create_task(self.read())

    async def read(self):
        async for raw in self.ws:
            m = json.loads(raw)
            if "id" in m:
                fut = self.waiters.pop(m["id"], None)
                if fut and not fut.done():
                    fut.set_result(m)
                continue
            self.on_event(m.get("method"), m.get("params", {}))

    def on_event(self, m, p):
        now = time.monotonic()
        if m == "Network.requestWillBeSent":
            self.req[p["requestId"]] = {"url": p["request"]["url"], "method": p["request"]["method"],
                                        "type": p.get("type"), "ts": p["timestamp"], "wall": now,
                                        "cached": False}
        elif m == "Network.responseReceived":
            r = self.req.get(p["requestId"])
            if r is not None:
                rp = p["response"]
                t = rp.get("timing") or {}
                r["status"] = rp.get("status")
                r["fromcache"] = rp.get("fromDiskCache") or rp.get("fromMemoryCache") or False
                if t:
                    r["server_ms"] = round(t.get("receiveHeadersEnd", 0) - t.get("sendStart", 0), 1)
                r["enc"] = rp.get("headers", {}).get("content-encoding") or rp.get("headers", {}).get("Content-Encoding")
        elif m == "Network.requestServedFromCache":
            r = self.req.get(p["requestId"])
            if r is not None:
                r["cached"] = True
        elif m == "Network.loadingFinished":
            r = self.req.get(p["requestId"])
            if r is not None:
                r["end"] = p["timestamp"]
                r["bytes"] = p.get("encodedDataLength")
        elif m == "Network.loadingFailed":
            r = self.req.get(p["requestId"])
            if r is not None:
                r["end"] = p["timestamp"]
                r["failed"] = p.get("errorText")
        elif m == "Network.eventSourceMessageReceived":
            self.es_msgs.append((p["timestamp"], p.get("eventName"), len(p.get("data", ""))))

    async def call(self, method, **params):
        self.mid += 1
        fut = asyncio.get_event_loop().create_future()
        self.waiters[self.mid] = fut
        await self.ws.send(json.dumps({"id": self.mid, "method": method, "params": params}))
        r = await asyncio.wait_for(fut, 120)
        return r.get("result", {})

    async def ev(self, expr):
        r = await self.call("Runtime.evaluate", expression=expr, returnByValue=True, awaitPromise=True)
        if "exceptionDetails" in r:
            return {"error": r["exceptionDetails"].get("exception", {}).get("description", "")[:300]}
        return r.get("result", {}).get("value")

    def pending(self, since=0):
        return [r for r in self.req.values() if r["wall"] >= since and "end" not in r
                and r.get("type") != "EventSource"]

    async def quiet(self, since, cap=20.0, calm_ms=800):
        """Wait until no request of ours is pending and no DOM mutation for calm_ms."""
        t_end = time.monotonic() + cap
        while time.monotonic() < t_end:
            await asyncio.sleep(0.2)
            if self.pending(since):
                continue
            last = await self.ev("(() => { const m = __feel.mut; return m.length ? performance.now() - m[m.length-1][0] : 1e9 })()")
            if isinstance(last, (int, float)) and last >= calm_ms:
                return True
        return False

    async def click_point(self, x, y):
        await self.call("Input.dispatchMouseEvent", type="mouseMoved", x=x, y=y)
        for t in ("mousePressed", "mouseReleased"):
            await self.call("Input.dispatchMouseEvent", type=t, x=x, y=y, button="left", clickCount=1)


async def with_chrome(args, body):
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]
    profile = tempfile.mkdtemp(prefix="lmgw-shot-")
    before = chrome_profile.snapshot()
    chrome = subprocess.Popen(["google-chrome", "--headless", "--disable-gpu", f"--remote-debugging-port={port}",
                               "--window-size=1440,900", f"--user-data-dir={profile}", "about:blank"],
                              stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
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
        async with websockets.connect(pages[0]["webSocketDebuggerUrl"], max_size=512 * 1024 * 1024) as ws:
            c = Cdp(ws)
            w, h = map(int, args.size.split("x"))
            await c.call("Emulation.setDeviceMetricsOverride", width=w, height=h, deviceScaleFactor=args.dsf, mobile=False)
            for d in ("Page", "Network", "Runtime", "Performance"):
                await c.call(f"{d}.enable")
            # The system colour scheme (the app follows it while no theme is stored), as ui-drive.py has it.
            await c.call("Emulation.setEmulatedMedia", features=[{"name": "prefers-color-scheme", "value": args.scheme}])
            await c.call("Page.addScriptToEvaluateOnNewDocument", source=INSTR)
            await c.call("Page.addScriptToEvaluateOnNewDocument",
                         source="document.addEventListener('DOMContentLoaded',()=>document.documentElement.classList.add('tauri'))")
            if args.block_writes:
                await c.call("Page.addScriptToEvaluateOnNewDocument", source=BLOCK_WRITES)
            token = Path(args.token_file).read_text().strip()
            await c.call("Page.navigate", url=f"{args.base}/api/session/login?token={token}")
            await asyncio.sleep(1.0)
            await c.quiet(0, cap=60)
            return await body(c)
    finally:
        chrome.terminate()
        try:
            chrome.wait(10)
        except subprocess.TimeoutExpired:
            chrome.kill()
        chrome_profile.remove(profile, before)


PAGE_STATE = r"""(() => { const T = __feel; const nav = performance.getEntriesByType('navigation')[0] || {};
  const paint = Object.fromEntries(performance.getEntriesByType('paint').map(p => [p.name, Math.round(p.startTime)]));
  const res = performance.getEntriesByType('resource').map(r => ({n: r.name.replace(location.origin, ''), s: Math.round(r.startTime),
     e: Math.round(r.responseEnd), t: r.transferSize, b: r.encodedBodySize, d: r.decodedBodySize, i: r.initiatorType}));
  return {nav: {dcl: Math.round(nav.domContentLoadedEventEnd || 0), load: Math.round(nav.loadEventEnd || 0),
          resp: Math.round(nav.responseEnd || 0)}, paint, marks: Object.fromEntries(Object.entries(T.marks).map(([k, v]) => [k, Math.round(v)])),
          res, lt: T.lt, ls: T.ls, nodes: document.querySelectorAll('*').length,
          wasm_mem: T.wasm && T.wasm.memory ? T.wasm.memory.buffer.byteLength : null,
          lastmut: T.mut.length ? T.mut[T.mut.length - 1][0] : null }; })()"""


def settle_time(mut, start, calm=500):
    """Time of the last mutation of the first burst: the first mutation after which
    there is a gap of >= calm ms (live ticks come later)."""
    ts = [m[0] for m in mut if m[0] >= start]
    for i, t in enumerate(ts):
        if i + 1 == len(ts) or ts[i + 1] - t >= calm:
            return t
    return None


async def plan_firstopen(args, c):
    out = {}
    for cold in ((False,) if args.extra == "warm" else (True, False)):
        await c.call("Network.setCacheDisabled", cacheDisabled=cold)
        for route in args.routes:
            runs = []
            for i in range(args.runs):
                la = loadavg()
                since = time.monotonic()
                c.req.clear()
                await c.call("Page.navigate", url=f"{args.base}{route}")
                await asyncio.sleep(0.5)
                await c.quiet(since, cap=40, calm_ms=1000)
                st = await c.ev(PAGE_STATE)
                mut = await c.ev("__feel.mut")
                start = st["marks"].get("shell") or 0
                st["settled"] = settle_time(mut, start)
                smp = await c.ev("__feel.samples")
                fin = smp[-1][2] if smp else 0
                st["shown"] = next((x[0] for x in smp if not x[3] and x[2] >= 0.9 * fin and x[2] > 0), None)
                lo = [x[0] for x in smp if x[3]]
                st["loading_ms"] = round(max(lo) - min(lo)) if lo else 0
                api = [r for r in st["res"] if r["i"] == "fetch" and "/api/events" not in r["n"]]
                st["api_done"] = max((r["e"] for r in api), default=None)
                st["api_n"] = len(api)
                st["load"] = la
                st["wire"] = sum((r.get("bytes") or 0) for r in c.req.values())
                st["n_req"] = len(c.req)
                st["n_before_fp"] = sum(1 for r in st["res"] if r["s"] < (st["paint"].get("first-paint") or 1e9))
                st["slow"] = [(r["url"].split("/", 3)[-1][:60], round(((r.get("end") or 0) - r["ts"]) * 1000), r.get("server_ms"))
                              for r in c.req.values() if r.get("end") and (r["end"] - r["ts"]) > 1.0 and r.get("type") != "EventSource"]
                if st["slow"]:
                    print("   SLOW", route, st["slow"], flush=True)
                runs.append(st)
            key = f"{'cold' if cold else 'warm'} {route}"
            out[key] = runs
            def col(f):
                return [f(r) for r in runs]
            print(f"{key:24} fp {med(col(lambda r: r['paint'].get('first-paint')))} "
                  f"fcp {med(col(lambda r: r['paint'].get('first-contentful-paint')))} "
                  f"started {med(col(lambda r: r['marks'].get('started')))} shell {med(col(lambda r: r['marks'].get('shell')))} "
                  f"{spread(col(lambda r: r['marks'].get('shell')))} api_done {med(col(lambda r: r['api_done']))} "
                  f"shown {med(col(lambda r: r['shown']))} {spread(col(lambda r: r['shown']))} loading {med(col(lambda r: r['loading_ms']))} "
                  f"wire {med(col(lambda r: r['wire']))} req {med(col(lambda r: r['n_req']))} api {med(col(lambda r: r['api_n']))} "
                  f"lt {med(col(lambda r: sum(x[1] for x in r['lt'])))} cls {med(col(lambda r: sum(x[1] for x in r['ls'])))} "
                  f"nodes {med(col(lambda r: r['nodes']))} load {[r['load'] for r in runs]}", flush=True)
    await c.call("Network.setCacheDisabled", cacheDisabled=False)
    return out


async def visible_link(c, href):
    return await c.ev(f"""(() => {{ const el = [...document.querySelectorAll('a[href]')].find(a =>
        a.getAttribute('href') === {json.dumps(href)} && a.checkVisibility());
        if (!el) return null; el.scrollIntoView({{block: 'nearest'}}); const r = el.getBoundingClientRect();
        return [r.left + r.width / 2, r.top + r.height / 2]; }})()""")


async def go(c, href, sel=None):
    """In-app navigation by a trusted click; returns the measurement."""
    if sel:
        pt = await c.ev(f"""(() => {{ const el = document.querySelector({json.dumps(sel)}); if (!el) return null;
            el.scrollIntoView({{block: 'nearest'}}); const r = el.getBoundingClientRect(); return [r.left + r.width/2, r.top + r.height/2]; }})()""")
    else:
        pt = await visible_link(c, href)
    if not isinstance(pt, list):
        return {"error": f"no link {href or sel}"}
    la = loadavg()
    await c.ev("__feel.samples = []; __feel.samp = true; true")
    t0 = await c.ev("performance.now()")
    since = time.monotonic()
    ts0 = None
    nreq0 = set(c.req)
    await c.click_point(*pt)
    await asyncio.sleep(0.3)
    await c.quiet(since, cap=30, calm_ms=700)
    d = await c.ev(f"""(() => {{ const T = __feel; T.samp = false; const t0 = {t0};
        return {{lt: T.lt.filter(x => x[0] >= t0).map(x => [x[0] - t0, x[1]]),
                ls: T.ls.filter(x => x[0] >= t0).map(x => [x[0] - t0, x[1], x[2]]),
                mut: T.mut.filter(x => x[0] >= t0).map(x => [x[0] - t0, x[1], x[2], x[3], x[4]]),
                samples: T.samples.map(s => [s[0] - t0, s[1], s[2], s[3], s[4]]),
                path: location.pathname + location.search,
                nodes: document.querySelectorAll('*').length}}; }})()""")
    reqs = [dict(r, id=k) for k, r in c.req.items() if k not in nreq0 and r.get("type") != "EventSource"]
    if reqs:
        base = min(r["ts"] for r in reqs)
    for r in reqs:
        r["start_rel"] = round((r["ts"] - base) * 1000)
        r["dur"] = round(((r.get("end") or r["ts"]) - r["ts"]) * 1000)
    d["reqs"] = [{"u": r["url"].split("//", 1)[-1].split("/", 1)[-1], "m": r["method"], "s": r["start_rel"],
                  "dur": r["dur"], "srv": r.get("server_ms"), "b": r.get("bytes"), "st": r.get("status")} for r in reqs]
    d["settled"] = settle_time([[m[0]] for m in d["mut"]], 0, calm=400)
    s = d["samples"]
    if s:
        old_h, final_n = s[0][1], s[-1][2]
        left = next((x[0] for x in s if x[1] != old_h or x[2] != s[0][2]), None)
        shown = next((x[0] for x in s if x[0] > 0 and not x[3] and x[2] >= 0.9 * final_n
                      and (x[1] != old_h or x[2] != s[0][2])), None)
        lo = [x[0] for x in s if x[3]]
        d["left"], d["shown"] = left, shown
        d["loading_ms"] = round(max(lo) - min(lo)) if lo else 0
        d["loading_first"] = min(lo) if lo else None
        d["main_nodes"] = final_n
    d["load"] = la
    # first frame showing the new page's heading vs the old one
    return d


ROUTES_SIDEBAR = ["/chat", "/models", "/downloads", "/backends", "/benchmarks", "/docs", "/knowledge",
                  "/upstreams", "/mcp-servers", "/agents", "/traffic", "/traffic/conversations", "/usage",
                  "/usage/keys", "/usage/prices", "/wiring", "/settings", "/api-reference", "/audio-lab",
                  "/image-lab", "/decision-lab", "/documents-lab", "/voice-lab", "/chat/profiles"]


async def unfold_all(c):
    await c.ev("""(() => { document.querySelectorAll('.nav-branch .nav-caret, .nav-branch .nav-head').forEach(b => {
        if (b.getAttribute('aria-expanded') === 'false') b.click(); }); return true; })()""")
    await asyncio.sleep(0.5)


async def plan_routes(args, c):
    out = {}
    await c.call("Page.navigate", url=f"{args.base}/")
    await asyncio.sleep(1)
    await c.quiet(0, cap=30)
    await unfold_all(c)
    routes = args.routes if args.routes != ["/"] else ROUTES_SIDEBAR
    # warm-up visit so the first sample is not a template-cache miss
    for rep in range(args.runs):
        for r in routes:
            back = await go(c, "/")
            if "error" in back:
                await c.call("Page.navigate", url=f"{args.base}/")
                await asyncio.sleep(1)
                await c.quiet(0, cap=30)
                await unfold_all(c)
            m = await go(c, r)
            out.setdefault(r, []).append(m)
            if "error" in m:
                print(f"{r}: {m['error']}", flush=True)
                continue
            print(f"rep{rep} {r:24} left {m.get('left')} shown {m.get('shown')} loading {m.get('loading_ms')} settled {m['settled']} req {len(m['reqs'])} lt {sum(x[1] for x in m['lt'])} "
                  f"cls {round(sum(x[1] for x in m['ls']), 3)} nodes {m['nodes']} load {m['load']}", flush=True)
    return out


async def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("plan")
    ap.add_argument("--base", required=True)
    ap.add_argument("--token-file", required=True)
    ap.add_argument("--out", default=str(Path(__file__).resolve().parents[2] / "target" / "feel"),
                    help="where <plan>.json goes (default <repo>/target/feel)")
    ap.add_argument("--runs", type=int, default=5)
    ap.add_argument("--routes", default="/")
    ap.add_argument("--size", default="1152x768")
    ap.add_argument("--dsf", type=float, default=1.25)
    ap.add_argument("--tag", default="")
    ap.add_argument("--block-writes", action="store_true")
    ap.add_argument("--extra", default="")
    ap.add_argument("--scheme", choices=["dark", "light"], default="dark",
                    help="the system colour scheme the browser reports (prefers-color-scheme)")
    ap.add_argument("--detail", default="",
                    help="details plan: 'PAGE SELECTOR', the one page to open and the element to click on it")
    args = ap.parse_args()
    if args.detail and args.plan != "details":
        ap.error(f"--detail is for the details plan, not {args.plan}")
    if args.detail:
        page, _, sel = args.detail.strip().partition(" ")
        if not page.startswith("/") or not sel.strip():
            ap.error("--detail takes 'PAGE SELECTOR', e.g. '/chat .thread-list [data-thread=\"1\"]'")
        args.detail = (page, sel.strip(), f"{page} {sel.strip()}")
    args.routes = args.routes.split(",")
    fn = globals()[f"plan_{args.plan}"]
    res = await with_chrome(args, lambda c: fn(args, c))
    p = Path(args.out) / f"{args.plan}{args.tag}.json"
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_text(json.dumps(res, indent=1))
    print("wrote", p)



async def metrics(c):
    m = await c.call("Performance.getMetrics")
    return {x["name"]: x["value"] for x in m.get("metrics", [])}


async def plan_idle(args, c):
    out = {}
    secs = float(args.extra or 60)
    for route in args.routes:
        await c.call("Page.navigate", url=f"{args.base}{route}")
        await asyncio.sleep(1.0)
        await c.quiet(0, cap=30, calm_ms=1500)
        await asyncio.sleep(2.0)
        await c.ev("__feel.mut = []; __feel.samp = false; __feel.samples = []; true")
        m0 = await metrics(c)
        n0 = set(c.req)
        es0 = len(c.es_msgs)
        la = loadavg()
        await asyncio.sleep(secs)
        m1 = await metrics(c)
        mut = await c.ev("__feel.mut")
        reqs = [c.req[k] for k in c.req if k not in n0 and c.req[k].get("type") != "EventSource"]
        es = c.es_msgs[es0:]
        cnt = {}
        for r in reqs:
            u = r["url"].split("//", 1)[-1].split("/", 1)[-1].split("?")[0]
            cnt[u] = cnt.get(u, 0) + 1
        esc = {}
        for e in es:
            esc[e[1]] = esc.get(e[1], 0) + 1
        d = {k: round(m1.get(k, 0) - m0.get(k, 0), 3) for k in ("TaskDuration", "ScriptDuration", "LayoutDuration",
                                                               "RecalcStyleDuration", "LayoutCount", "RecalcStyleCount")}
        d.update(route=route, secs=secs, load=la, mut_records=len(mut), nodes_added=sum(m[1] for m in mut),
                 nodes_removed=sum(m[2] for m in mut), attrs=sum(m[3] for m in mut), texts=sum(m[4] for m in mut),
                 reqs=cnt, req_bytes=sum((r.get("bytes") or 0) for r in reqs), es=esc,
                 es_bytes=sum(e[2] for e in es), heap=m1.get("JSHeapUsedSize"), nodes=m1.get("Nodes"))
        # which elements get replaced: sample one more burst with targets
        tgt = await c.ev("""new Promise(res => { const seen = {}; const mo = new MutationObserver(rs => { for (const r of rs) if (r.type === 'childList' && (r.addedNodes.length || r.removedNodes.length)) {
            const t = r.target; const k = (t.closest && t.closest('[class]') ? t.closest('[class]').className : t.nodeName).toString().slice(0, 60);
            seen[k] = (seen[k] || 0) + r.addedNodes.length + r.removedNodes.length; } });
            mo.observe(document.body, {subtree: true, childList: true}); setTimeout(() => { mo.disconnect(); res(seen); }, 12000); })""")
        d["replaced_where_12s"] = dict(sorted(tgt.items(), key=lambda x: -x[1])[:8]) if isinstance(tgt, dict) else tgt
        out[route] = d
        print(json.dumps(d), flush=True)
    return out


async def plan_leaks(args, c):
    await c.call("Page.navigate", url=f"{args.base}/")
    await asyncio.sleep(1)
    await c.quiet(0, cap=30)
    await unfold_all(c)
    routes = ["/models", "/chat", "/traffic", "/usage", "/settings", "/upstreams", "/mcp-servers", "/backends", "/docs", "/api-reference"]

    async def snap():
        await c.call("HeapProfiler.collectGarbage")
        await asyncio.sleep(0.5)
        m = await metrics(c)
        dom = await c.call("Memory.getDOMCounters")
        w = await c.ev("__feel.wasm && __feel.wasm.memory ? __feel.wasm.memory.buffer.byteLength : null")
        return {"heap": m.get("JSHeapUsedSize"), "dom_nodes": dom.get("nodes"), "listeners": dom.get("jsEventListeners"),
                "docs": dom.get("documents"), "wasm_mem": w}
    for r in routes:  # warm-up
        await go(c, r)
    s0 = await snap()
    print("after warm-up", s0, flush=True)
    snaps = [s0]
    for rep in range(3):
        for r in routes:
            await go(c, r)
        snaps.append(await snap())
        print(f"after {(rep + 1) * len(routes)} more changes", snaps[-1], flush=True)
    return snaps



DETAILS = [
    ("/models", ".mlist .lrow[data-key='/models/local/11']", "local model editor (row 11)"),
    ("/models", ".mlist .lrow[data-key^='/models/local/']", "first local model"),
    ("/models", ".mlist .lrow[data-key^='/models/aux/']", "first aux model"),
    ("/models", ".mlist .lrow[data-key^='/models/alias']", "first alias"),
    ("/traffic", ".mlist .lrow", "traffic row"),
    ("/upstreams", ".mlist .lrow, .lrow", "first upstream"),
    ("/mcp-servers", ".lrow", "first MCP server"),
    ("/usage", "a[href='/usage/keys']", "Usage > Keys tab"),
    ("/usage", "a[href='/usage/prices']", "Usage > Prices tab"),
    ("/traffic", "a[href='/traffic/conversations']", "Traffic > Conversations tab"),
    ("/settings", ".lrow:nth-of-type(3), .nav-split .lrow", "Settings 2nd category"),
    ("/chat", ".thread-list .thread-row", "Chat: open first thread"),
]


async def plan_details(args, c):
    out = {}
    for rep in range(args.runs):
        for page, sel, label in ([args.detail] if args.detail else DETAILS):
            await c.call("Page.navigate", url=f"{args.base}{page}")
            await asyncio.sleep(1.0)
            await c.quiet(0, cap=30, calm_ms=800)
            m = await go(c, None, sel)
            out.setdefault(label, []).append(m)
            if "error" in m:
                print(label, m["error"], flush=True)
                continue
            print(f"rep{rep} {label:32} {m.get('path')} shown {m.get('shown')} settled {m['settled']} req {len(m['reqs'])} "
                  f"lt {sum(x[1] for x in m['lt'])} cls {round(sum(x[1] for x in m['ls']), 3)} nodes {m['nodes']} load {m['load']}", flush=True)
    return out


if __name__ == "__main__":
    asyncio.run(main())
