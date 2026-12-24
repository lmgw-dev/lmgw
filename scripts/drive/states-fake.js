// In-page fetch faker for the off-the-happy-path states (loading, errors, gateway gone, empty, overflow),
// as an init script: scripts/ui-drive.py ... --init-script scripts/drive/states-fake.js. Nothing of the
// app changes; every /api/ fetch passes through it (the login call excepted).
//
// Config lives in sessionStorage.__SF, so it survives the reloads (`nav`) inside one ui-drive run. Set it
// with a js step:  {"js": "window.__sf({delay: 1500, rules: [...], es: 'dead'}), true"}  (nav afterwards:
// the config is read at every fetch, but a page that loaded already shows what it loaded).
//   delay  ms added to every /api/ answer (a slow gateway: 1500 and 8000 were used)
//   es     'dead': the live EventSource never opens, as with the gateway gone
//   rules  [{m, method, a, ...}]: the first rule whose `m` (a regex on the URL) and `method` (GET, POST,
//          or left out for any) match wins; `ms` waits first. `a` is:
//            500      the admin plane's {code:"internal", message:"database is locked (STATES fake 500)"} (or `body`)
//            400      {code:"invalid_input", message:"name: must not be empty (STATES fake 400)"} (or `body`)
//            401      {code:"session_required", ...}: the sign-in gate
//            net      the fetch rejects (TypeError "Load failed"), as with the gateway gone
//            hang     the fetch never answers
//            json     answer `body` with `status` (default 200)
//            empty    the real answer with every array emptied (and total/count/n zeroed)
//            many     the real answer with its arrays grown to `n` rows (default 2000)
//            odd      the real answer with names replaced by the odd-name set (very long, emoji, CJK, RTL,
//                     markup, spaces); `keys` names the fields
//            msgs     a chat thread's messages replaced by a 400-char token, a 200-column table, a long
//                     code line, a 30-level list and a 6000x4000 picture
//            fig      numeric fields matching `re` (default tokens|requests|count|bytes|...) set to `val`
//            fn       the real answer through `new Function('v', rule.fn)`
//          e.g. every read failing but the session and the live bus:
//          {m: "^(?!.*(/api/session|/api/events|docs/requests)).*/api/", a: "500"}
// Every /api/ fetch is logged in window.__sflog as [method, url, status, ms]. window.__ps() reads where a
// page's head, first heading and first control sit and what it says while it loads, fails or is empty.
// The `tauri` class is put on <html>, as the app window has it.
//
// Reproduces a failed main read on /traffic (2026-11-25, dev copy, dark, 1152x768 at 125 %):
//   {"nav": "/usage/prices"}, {"js": "window.__sf({rules:[{m:\"^(?!.*(/api/session|/api/events|docs/requests)).*/api/\",a:'500'}]}), true"},
//   {"nav": "/traffic"}, {"wait": 1.0}, {"shot": "traffic"}
// The page then shows its "failed" notice with a Retry control, and window.__ps() lists the words.
(() => {
  const KEY = '__SF';
  const load = () => { try { return JSON.parse(sessionStorage.getItem(KEY) || '{}'); } catch (e) { return {}; } };
  window.__sf = (cfg) => { sessionStorage.setItem(KEY, JSON.stringify(cfg || {})); return true; };
  window.__sfget = load;
  window.__sflog = [];
  try { document.documentElement.classList.add('tauri'); } catch (e) {}
  const realFetch = window.fetch;
  const sleep = (ms) => new Promise(r => setTimeout(r, ms));
  const jsonResp = (status, obj) => new Response(typeof obj === 'string' ? obj : JSON.stringify(obj),
    {status, headers: {'content-type': 'application/json'}});
  const emptyIt = (v, depth = 0) => {
    if (Array.isArray(v)) return [];
    if (v && typeof v === 'object' && depth < 2) {
      const o = {};
      for (const [k, x] of Object.entries(v)) o[k] = Array.isArray(x) ? [] : (x && typeof x === 'object' ? emptyIt(x, depth + 1) : x);
      for (const k of ['total', 'count', 'n']) if (typeof o[k] === 'number') o[k] = 0;
      return o;
    }
    return v;
  };
  const many = (v, n) => {
    const grow = (arr) => {
      if (!arr.length) return arr;
      const out = [];
      for (let i = 0; i < n; i++) {
        const s = JSON.parse(JSON.stringify(arr[i % arr.length]));
        const bump = (o) => {
          for (const k of Object.keys(o)) {
            if ((k === 'id' || k === 'log_id') && typeof o[k] === 'number') o[k] = 900000 + i;
            else if (k === 'id' && typeof o[k] === 'string') o[k] = o[k] + '-' + i;
            else if (['name', 'title', 'alias', 'model_id', 'public_name'].includes(k) && typeof o[k] === 'string') o[k] = o[k] + '-' + i;
          }
        };
        bump(s);
        if (s.model && typeof s.model === 'object') bump(s.model);
        out.push(s);
      }
      return out;
    };
    if (Array.isArray(v)) return grow(v);
    if (v && typeof v === 'object') {
      const o = {};
      for (const [k, x] of Object.entries(v)) o[k] = Array.isArray(x) ? grow(x) : x;
      return o;
    }
    return v;
  };
  const LONG = ('Quarterly planning notes for the research assistant with a very long descriptive name ').repeat(4).slice(0, 300);
  const WORD = 'Supercalifragilisticexpialidocious'.repeat(4).slice(0, 120);
  const ODD = [LONG, WORD, '\u{1F999} Llama \u{1F680} test \u{1F389}\u{1F468}‍\u{1F469}‍\u{1F467}', '通义千问模型测试名称很长的中文名字用来测试换行',
    'نموذج اختبار عربي طويل abc 123', '   leading and trailing spaces   ', '<b>bold</b> <i>markup</i> &amp; <script>x</script>', 'x'];
  window.__ODD = ODD;
  const ODDKEYS = ['name', 'title', 'model_id', 'public_name', 'alias', 'requested_alias', 'label', 'display_name'];
  const oddIt = (v, keys) => {
    keys = keys || ODDKEYS;
    let n = 0;
    const walk = (x, d) => {
      if (Array.isArray(x)) { x.forEach((e, i) => { if (e && typeof e === 'object') { for (const k of keys) if (typeof e[k] === 'string') e[k] = ODD[i % ODD.length]; if (e.model && typeof e.model === 'object') for (const k of keys) if (typeof e.model[k] === 'string') e.model[k] = ODD[i % ODD.length]; walk(e, d + 1); } }); return; }
      if (x && typeof x === 'object' && d < 4) for (const y of Object.values(x)) walk(y, d + 1);
    };
    walk(v, 0); return v;
  };
  const BIG = (() => {
    const tok = 'A'.repeat(400);
    const cols = Array.from({length: 200}, (_, i) => 'c' + i);
    const table = '| ' + cols.join(' | ') + ' |\n|' + cols.map(() => '---').join('|') + '|\n| ' + cols.map((_, i) => String(i * 7)).join(' | ') + ' |\n';
    const code = '```rust\nlet x = ' + 'some_function_call(argument_number_one, argument_two) + '.repeat(20) + '0;\n```\n';
    let list = ''; for (let i = 0; i < 30; i++) list += '  '.repeat(i) + '- level ' + i + '\n';
    const img = '![huge](data:image/svg+xml;base64,' + btoa('<svg xmlns="http://www.w3.org/2000/svg" width="6000" height="4000"><rect width="6000" height="4000" fill="#357"/><text x="50" y="400" font-size="300" fill="#fff">6000x4000</text></svg>') + ')\n';
    return 'Unbroken token: ' + tok + '\n\nWide table:\n\n' + table + '\nLong code line:\n\n' + code + '\nNested list:\n\n' + list + '\nHuge image:\n\n' + img;
  })();
  const msgsIt = (v) => { (v.messages || []).forEach((m, i) => { if (i === 0 || m.role === 'assistant') m.content = BIG; }); if (v.thread) v.thread.title = LONG; return v; };
  const figIt = (v, val, re) => {
    const RX = new RegExp(re || 'tokens|requests|count|bytes|_ms|micro|spent|total|cost|calls|errors');
    const walk = (x, d) => {
      if (Array.isArray(x)) { x.forEach(e => walk(e, d + 1)); return; }
      if (x && typeof x === 'object' && d < 6) for (const [k, y] of Object.entries(x)) {
        if (typeof y === 'number' && RX.test(k)) x[k] = val;
        else walk(y, d + 1);
      }
    };
    walk(v, 0); return v;
  };
  window.fetch = async function (input, init) {
    const cfg = load();
    const method = ((init && init.method) || (input && input.method) || 'GET').toUpperCase();
    const url = typeof input === 'string' ? input : (input && input.url) || String(input);
    const isApi = /\/api\//.test(url) && !/\/api\/session\/login/.test(url);
    const rules = cfg.rules || [];
    const rule = isApi ? rules.find(r => new RegExp(r.m).test(url) && (!r.method || r.method === method)) : null;
    const rec = [method, url.replace(location.origin, ''), 0, performance.now() | 0];
    if (isApi) window.__sflog.push(rec);
    if (isApi && cfg.delay) await sleep(cfg.delay);
    if (rule) {
      if (rule.once) { rule.used = (rule.used || 0) + 1; }
      if (rule.ms) await sleep(rule.ms);
      switch (rule.a) {
        case '500': rec[2] = 500; return jsonResp(500, rule.body || {code: 'internal', message: 'database is locked (STATES fake 500)'});
        case '400': rec[2] = 400; return jsonResp(400, rule.body || {code: 'invalid_input', message: 'name: must not be empty (STATES fake 400)'});
        case '401': rec[2] = 401; return jsonResp(401, rule.body || {code: 'session_required', message: 'sign in to use the dashboard'});
        case 'net': rec[2] = -1; return Promise.reject(new TypeError('Load failed'));
        case 'hang': rec[2] = -2; return new Promise(() => {});
        case 'json': rec[2] = rule.status || 200; return jsonResp(rule.status || 200, rule.body);
        case 'empty': case 'many': case 'odd': case 'msgs': case 'fig': case 'fn': {
          const r = await realFetch.apply(this, arguments);
          rec[2] = r.status;
          if (!r.ok) return r;
          const v = await r.json();
          if (rule.a === 'fn') return jsonResp(200, (new Function('v', rule.fn))(v));
          if (rule.a === 'odd') return jsonResp(200, oddIt(v, rule.keys));
          if (rule.a === 'msgs') return jsonResp(200, msgsIt(v));
          if (rule.a === 'fig') return jsonResp(200, figIt(v, rule.val, rule.re));
          return jsonResp(200, rule.a === 'empty' ? emptyIt(v) : many(v, rule.n || 2000));
        }
      }
    }
    const r = await realFetch.apply(this, arguments);
    rec[2] = r.status;
    return r;
  };
  // A dead live stream: the EventSource never opens (as with the gateway gone).
  if (load().es === 'dead') {
    const ES = window.EventSource;
    window.EventSource = class extends ES {
      constructor(u, o) { super('/api/__states_dead_stream__', o); }
    };
  }
})();
// Page state probe: where the head, the first heading and the first control sit, and what the
// page says while it loads / fails / is empty.
window.__ps = () => {
  const main = document.querySelector('main.content') || document.body;
  const vis = (e) => { const r = e.getBoundingClientRect(); return r.width > 0 && r.height > 0; };
  const pos = (e) => { if (!e) return null; const r = e.getBoundingClientRect(); return [Math.round(r.left), Math.round(r.top), Math.round(r.width), Math.round(r.height)]; };
  const head = main.querySelector('[data-window-header] .title, [data-window-header] h1, [data-window-header] h2, .page-head h1, header h1');
  const heading = [...main.querySelectorAll('h1,h2,h3,.title,.hero-title,.pg-title')].find(vis);
  const ctl = [...main.querySelectorAll('button, input, select, textarea, [role=button], a.btn')].find(vis);
  const txt = (main.innerText || '').replace(/\s+/g, ' ');
  const words = (txt.match(/[^.]{0,40}(Loading|loading|Reading|reading|failed|Failed|error|Error|could not|Could not|Retry|No [a-z]+ (yet|match)|Nothing)[^.]{0,60}/g) || []).slice(0, 6);
  return {
    path: location.pathname + location.search,
    head: head && head.textContent.trim().slice(0, 40), headPos: pos(head),
    heading: heading && heading.textContent.trim().slice(0, 40), headingPos: pos(heading),
    ctl: ctl && (ctl.textContent || ctl.placeholder || ctl.getAttribute('aria-label') || ctl.tagName).trim().slice(0, 30), ctlPos: pos(ctl),
    spinners: [...main.querySelectorAll('.spinner, .spin, [class*=spinner], [class*=skeleton], progress, [aria-busy=true]')].filter(vis).map(e => e.className || e.tagName).slice(0, 4),
    notices: [...document.querySelectorAll('.notice, .toast, [role=alert], .err, .error')].filter(vis).map(e => (e.className + ': ' + e.innerText.replace(/\s+/g, ' ')).slice(0, 160)).slice(0, 5),
    words, len: txt.length, nodes: main.querySelectorAll('*').length,
    hscroll: document.scrollingElement.scrollWidth > innerWidth || main.scrollWidth > main.clientWidth + 1,
  };
};
