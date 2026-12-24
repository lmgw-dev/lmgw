// In-page fake of running models, as an init script: scripts/ui-drive.py ... --init-script
// scripts/drive/running-fake.js. Every `runtime` frame of the live stream gets the configured entries
// appended, so the Overview's Running models table shows rows no container stands behind: no model
// loads, and nothing is sent to the gateway (a press on a fake row's Stop asks the real gateway about a
// container it does not have, and gets its refusal).
//
// Config lives in sessionStorage.__RF, so it survives the reloads (`nav`) inside one ui-drive run. Set it
// with a js step, then nav:  {"js": "window.__rf([{class: 'aux', model_id: 'x', ...}]), true"}
// An entry is a RuntimeStatus (lmgw-api-types status.rs); left-out fields get a ready container's:
//   class 'chat', state 'ready', port 18080, in_flight 0, started 3600 s and last used 60 s ago.
// window.__rf() with no rows (or null) switches the fake off; window.__rflog counts the frames it touched.
// window.__rfpush() hands the last real frame to the page again with the config as it is now: a row that
// starts or stops without a container (set the rows, then push), since the gateway sends a frame only
// when its own containers change.
(() => {
  const KEY = '__RF';
  const load = () => { try { return JSON.parse(sessionStorage.getItem(KEY) || 'null'); } catch (e) { return null; } };
  window.__rf = (rows) => {
    if (rows && rows.length) sessionStorage.setItem(KEY, JSON.stringify(rows));
    else sessionStorage.removeItem(KEY);
    return true;
  };
  window.__rflog = 0;
  const full = (r, i) => Object.assign({
    class: 'chat', container_name: 'running-fake-' + i, port: 18080 + i, state: 'ready', in_flight: 0,
    started_at_age_seconds: 3600, last_used_age_seconds: 60,
  }, r);
  let last = '[]';
  // The newest stream's listener only: an older stream's is gone with its stream.
  let heard = null;
  window.__rfpush = () => { if (heard) heard(new MessageEvent('runtime', { data: last })); return !!heard; };
  const ES = window.EventSource;
  window.EventSource = class extends ES {
    addEventListener(type, fn, opts) {
      if (type !== 'runtime') return super.addEventListener(type, fn, opts);
      const wrapped = (ev) => {
        last = ev.data;
        const rows = load();
        if (!rows) return fn.call(this, ev);
        let frame = [];
        try { frame = JSON.parse(ev.data) || []; } catch (e) { return fn.call(this, ev); }
        const add = rows.map(full).filter(r => !frame.some(f => f.class === r.class && f.model_id === r.model_id));
        window.__rflog += 1;
        return fn.call(this, new MessageEvent('runtime', { data: JSON.stringify(frame.concat(add)) }));
      };
      heard = wrapped;
      return super.addEventListener(type, wrapped, opts);
    }
  };
})();
