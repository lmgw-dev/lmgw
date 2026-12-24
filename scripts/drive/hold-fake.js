// In-page fake of the GPU hold's switch, as an init script: scripts/ui-drive.py ... --init-script
// scripts/drive/hold-fake.js. A POST /api/op/hold_set never reaches the gateway: the fake answers it as
// the op does (lmgw-api-types HoldSet, its message saying it is the fake's) and hands the page the last
// real live `vram` frame again with hold_active as asked, so every surface reads the hold as switched.
// The instance's own hold is never touched: a drive can press Release hold on a dev copy whose card may
// be in use elsewhere (scripts/dev-copy.sh may-load), with the same checks.
//
// The faked state lives in sessionStorage.__HF ("on" or "off"), so it survives the reloads (`nav`) of one
// ui-drive run: every later `vram` frame says it too. window.__hfset(null) drops the fake's state (the
// frames read as the gateway sends them again); window.__hflog counts the hold_set calls it answered.
(() => {
  const KEY = '__HF';
  window.__hflog = 0;
  window.__hfset = (v) => { if (v === null) sessionStorage.removeItem(KEY); else sessionStorage.setItem(KEY, v ? 'on' : 'off'); return true; };
  const faked = (data) => {
    const v = sessionStorage.getItem(KEY);
    if (!v) return data;
    try {
      const f = JSON.parse(data);
      if (f && typeof f === 'object' && 'hold_active' in f) { f.hold_active = v === 'on'; return JSON.stringify(f); }
    } catch (e) { /* not JSON: as it came */ }
    return data;
  };
  let last = null;
  // The newest stream's listener only: an older stream's is gone with its stream.
  let heard = null;
  const ES = window.EventSource;
  window.EventSource = class extends ES {
    addEventListener(type, fn, opts) {
      if (type !== 'vram') return super.addEventListener(type, fn, opts);
      const wrapped = (ev) => {
        if (ev.__hf !== true) last = ev.data;
        const e = new MessageEvent('vram', { data: faked(ev.data) });
        return fn.call(this, e);
      };
      heard = wrapped;
      return super.addEventListener(type, wrapped, opts);
    }
  };
  const realFetch = window.fetch;
  window.fetch = function (input, init) {
    const url = typeof input === 'string' ? input : (input && input.url) || String(input);
    const method = ((init && init.method) || (input instanceof Request ? input.method : 'GET')).toUpperCase();
    if (method !== 'POST' || new URL(url, location.href).pathname !== '/api/op/hold_set') {
      return realFetch.apply(this, arguments);
    }
    const body = input instanceof Request ? input.clone().text() : Promise.resolve((init && init.body) || '{}');
    return body.then((text) => {
      let active = true;
      try { active = JSON.parse(text || '{}').active !== false; } catch (e) { /* default: on */ }
      sessionStorage.setItem(KEY, active ? 'on' : 'off');
      window.__hflog += 1;
      // The frame after the answer, as the gateway sends it.
      setTimeout(() => { if (heard && last !== null) { const ev = new MessageEvent('vram', { data: last }); ev.__hf = true; heard(ev); } }, 60);
      const answer = { ok: true, active, stopped: [], draining: [], failed: [],
        message: active ? 'GPU hold on (hold-fake.js: the instance was not asked)'
          : 'GPU hold released (hold-fake.js: the instance was not asked)' };
      return new Response(JSON.stringify(answer), { status: 200, headers: { 'content-type': 'application/json' } });
    });
  };
})();
