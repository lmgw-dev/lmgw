// In-page timing instrumentation for scripts/feel: long tasks, layout shifts, Event Timing, a mutation log,
// the app's TrunkApplicationStarted time, a requestAnimationFrame recorder and a per-frame sampler of
// the main content (heading, node count, "loading" words). Injected at document start by wkn.py (the
// same code is inlined in feel.py for Chrome); results are read from window.__feel.
(() => {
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
})();
(() => { const T = window.__feel;
  document.addEventListener('DOMContentLoaded', () => document.documentElement.classList.add('tauri'));
  window.__shown = (t0 = 0) => { const s = T.samples.filter(x => x[0] >= t0); if (!s.length) return null;
    const fin = s[s.length - 1][2]; const old = s[0];
    const x = s.find(x => !x[3] && x[2] >= 0.9 * fin && x[2] > 0 && (t0 === 0 || x[1] !== old[1] || x[2] !== old[2]));
    return x ? Math.round(x[0] - t0) : null; };
  window.__collect = () => { const nav = performance.getEntriesByType('navigation')[0] || {};
    const paint = Object.fromEntries(performance.getEntriesByType('paint').map(p => [p.name, Math.round(p.startTime)]));
    const res = performance.getEntriesByType('resource');
    const w = res.find(r => /_bg\.wasm/.test(r.name));
    const api = res.filter(r => r.initiatorType === 'fetch' && !/api\/events/.test(r.name));
    return JSON.stringify({path: location.pathname, paint, marks: Object.fromEntries(Object.entries(T.marks).map(([k, v]) => [k, Math.round(v)])),
      wasm: w ? [Math.round(w.startTime), Math.round(w.responseEnd), w.transferSize] : null,
      dcl: Math.round(nav.domContentLoadedEventEnd || 0), shown: __shown(0),
      api_done: Math.round(Math.max(0, ...api.map(r => r.responseEnd))), api_n: api.length,
      nodes: document.querySelectorAll('*').length, ev: T.ev.length}); };
  window.__go = href => { const a = [...document.querySelectorAll('a[href]')].find(a => a.getAttribute('href') === href && a.checkVisibility());
    if (!a) return 'nolink'; T.samples = []; T.samp = true; T.goT0 = performance.now(); T.goMut0 = T.mut.length; a.click(); return 'ok'; };
  window.__goDone = () => { const s = T.samples; if (s.length < 2) return false; const last = T.mut[T.mut.length - 1];
    return performance.now() - T.goT0 > 400 && (!last || performance.now() - last[0] > 600); };
  window.__goRes = () => JSON.stringify({path: location.pathname, shown: __shown(T.goT0), muts: T.mut.length - T.goMut0,
    nodes: document.querySelectorAll('*').length, loadingFrames: T.samples.filter(x => x[3]).length});
})();
(() => { window.__blocked = []; const f = window.fetch;
  window.fetch = function(input, init) {
    const method = ((init && init.method) || (input && input.method) || 'GET').toUpperCase();
    const url = typeof input === 'string' ? input : (input && input.url) || String(input);
    if (method !== 'GET' && method !== 'HEAD') { window.__blocked.push(method + ' ' + url);
      return Promise.resolve(new Response(JSON.stringify({error: 'blocked'}), {status: 400, headers: {'content-type': 'application/json'}})); }
    return f.apply(this, arguments); }; })();
(() => { const T = window.__feel;
  T.settleMut = (t0, calm) => { const ts = T.mut.filter(m => m[0] >= t0 && (m[1] + m[2]) > 0).map(m => m[0]);
    for (let i = 0; i < ts.length; i++) if (i + 1 === ts.length || ts[i + 1] - ts[i] >= calm) return Math.round(ts[i] - t0); return null; };
  T.firstMut = t0 => { const m = T.mut.find(m => m[0] >= t0 && m[1] > 0); return m ? Math.round(m[0] - t0) : null; };
  T.fps = () => new Promise(res => { const f = []; const t = performance.now(); const k = ts => { f.push(ts); if (ts - t < 1000) requestAnimationFrame(k); else res(f.length); }; requestAnimationFrame(k); });
  const oc = window.__collect; window.__collect = () => { const o = JSON.parse(oc());
    o.firstMut = T.firstMut(0); o.domSettled = T.settleMut(o.firstMut || 0, 400) + (o.firstMut || 0); o.nsamples = T.samples.length; return JSON.stringify(o); };
  const og = window.__goRes; window.__goRes = () => { const o = JSON.parse(og());
    o.firstMut = T.firstMut(T.goT0); o.domSettled = T.settleMut(T.goT0, 300); o.nsamples = T.samples.length; return JSON.stringify(o); };
  window.__rafRate = () => { let n = 0; const t = performance.now(); const k = () => { n++; if (performance.now() - t < 1000) requestAnimationFrame(k); else window.__rate = n; }; window.__rate = null; requestAnimationFrame(k); return 'started'; };
})();
(() => {
  window.__scrollTest = (sel, px) => { const el = document.querySelector(sel); if (!el) return 'nosel';
    el.scrollTop = 0; const d = []; let last = null; window.__st = null; const max = el.scrollHeight - el.clientHeight;
    let dir = 1, bounced = false;
    const k = ts => { if (last !== null) d.push(ts - last); last = ts; el.scrollTop += px * dir;
      if (!bounced && el.scrollTop >= max - 1) { dir = -1; bounced = true; }
      if ((bounced && el.scrollTop <= 0) || d.length >= 900) { d.sort((a, b) => a - b);
        window.__st = {sel, n: d.length, p50: +d[d.length >> 1].toFixed(1), p95: +d[Math.floor(d.length * .95)].toFixed(1),
          p99: +d[Math.floor(d.length * .99)].toFixed(1), max: +d[d.length - 1].toFixed(1), over20: d.filter(x => x > 20).length,
          over33: d.filter(x => x > 33).length, sh: el.scrollHeight, nodes: el.querySelectorAll('*').length}; }
      else requestAnimationFrame(k); };
    requestAnimationFrame(k); return 'ok'; };
  // type into a field with untrusted input events, one char per 120 ms; time from the input to the second rAF after it
  window.__typeTest = (sel, text) => { const el = document.querySelector(sel); if (!el) return 'nosel'; el.focus(); window.__tt = null;
    const lat = []; let i = 0;
    const one = () => { if (i >= text.length) { lat.sort((a, b) => a - b); window.__tt = {sel, n: lat.length, p50: lat[lat.length >> 1], max: lat[lat.length - 1],
        focused: document.activeElement === el}; return; }
      const t0 = performance.now(); el.value += text[i++]; el.dispatchEvent(new InputEvent('input', {bubbles: true, data: text[i - 1], inputType: 'insertText'}));
      requestAnimationFrame(() => requestAnimationFrame(() => { lat.push(Math.round(performance.now() - t0)); setTimeout(one, 120); })); };
    one(); return 'ok'; };
})();
