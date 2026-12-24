// Before first paint: the theme and the interface scale. A classic script
// (not a module), so it runs while <head> is parsed, before anything is drawn.
// A file rather than inline script: a page under `script-src 'self'` (an
// extension page, chat-plane design "WP3a: the transport seam") refuses
// inline script.
(function () {
  "use strict";
  // Theme: a stored "dark" or "light" is kept; anything else ("system", or
  // nothing stored yet) follows the system as theme.rs resolves it: the
  // Windows shell's data-system-theme, the KDE shell's desk-dark/desk-light
  // mark, else the browser's prefers-color-scheme.
  try {
    var el = document.documentElement;
    var t = null;
    try { t = localStorage.getItem("lmgw-theme"); } catch (_) {}
    if (t !== "light" && t !== "dark") {
      var sys = el.getAttribute("data-system-theme");
      if (sys === "light" || sys === "dark") t = sys;
      else if (el.classList.contains("desk-dark")) t = "dark";
      else if (el.classList.contains("desk-light")) t = "light";
      else t = matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
    }
    el.dataset.theme = t;
  } catch (_) {}
  // The boot skeleton's sidebar column (index.html #boot-shell) is the
  // rail's width when the rail is the chosen sidebar (shell.rs,
  // lmgw.ui.sidebar); main.rs takes the mark off with the skeleton.
  try {
    if (localStorage.getItem("lmgw.ui.sidebar") === "rail")
      document.documentElement.classList.add("boot-rail");
  } catch (_) {}
  // The page's requests, for the scroll keeper (src/scroll_keep/reads.rs),
  // which puts a position back once the page has drawn what its reads
  // answered: every fetch is numbered as it is sent and is out until what
  // it answered can be drawn, a JSON or text body once it is read whole,
  // anything else (an event stream, audio, a file) at its headers, or its
  // failure. The fetch itself and its answer are left as they are.
  try {
    var reads = { next: 0, out: new Set(), top: -1 };
    reads.outFrom = function (n) {
      var found = false;
      reads.out.forEach(function (x) { if (x >= n) found = true; });
      return found;
    };
    var fetch0 = window.fetch;
    window.fetch = function () {
      var n = reads.next++;
      reads.out.add(n);
      var done = function () {
        reads.out.delete(n);
        if (n > reads.top) reads.top = n;
      };
      var answer = fetch0.apply(this, arguments);
      answer.then(function (r) {
        var kind = r.headers.get("content-type") || "";
        if (r.body && /json|^text\/(?!event-stream)/i.test(kind)) r.clone().arrayBuffer().then(done, done);
        else done();
      }, done);
      return answer;
    };
    window.lmgwReads = reads;
  } catch (_) {}
  // Interface scale, likewise before the app renders anything: real webview
  // zoom, so a restart comes up scaled instead of snapping when WASM mounts.
  // Browsers have their own zoom and no __TAURI_INTERNALS__ — see ui_scale.rs,
  // whose DEFAULT (125) is the fallback here too.
  try {
    var api = window.__TAURI_INTERNALS__;
    var s = parseInt(localStorage.getItem("lmgw-ui-scale"), 10);
    if (!(s >= 50 && s <= 300)) s = 125;
    if (api) api.invoke("plugin:webview|set_webview_zoom", { value: s / 100 });
  } catch (_) {}
})();
