// The page's end of the CSD frame (src-tauri/src/window_chrome.rs, module
// docs): the window's state as classes on <html> and as `lmgwWindow.state`,
// headers marked `data-window-header` that move the window, buttons marked
// `data-window-button`, and `lmgwWindow.minimize()` and friends. Injected by
// the shell at document start, in the main frame, only while it draws the
// frame itself (the default on Linux; not with LMGW_WINDOW=kwin).
(function () {
  "use strict";
  const internals = window.__TAURI_INTERNALS__;
  if (!internals || window.lmgwWindow) return;

  const call = (action) => internals.invoke("window_chrome", { action });
  const quiet = (p) => p.catch((e) => console.warn("lmgw window:", e));
  const CLASSES = [
    "csd",
    "maximized",
    "fullscreen",
    "tiled",
    "tiled-top",
    "tiled-right",
    "tiled-bottom",
    "tiled-left",
    "inactive",
  ];

  const api = {
    state: null,
    minimize: () => quiet(call({ do: "minimize" })),
    maximize: () => quiet(call({ do: "maximize" })),
    close: () => quiet(call({ do: "close" })),
    menu: () => quiet(call({ do: "menu" })),
    radius: (px) => quiet(call({ do: "radius", px })),
  };
  window.lmgwWindow = api;

  function apply(s) {
    if (!s) return;
    api.state = s;
    const el = document.documentElement;
    if (el) {
      for (const c of CLASSES) el.classList.toggle(c, !!s[c]);
      el.style.setProperty("--csd-radius", s.radius / (s.zoom || 1) + "px");
    }
    window.dispatchEvent(new CustomEvent("lmgw-window", { detail: s }));
  }
  // The shell pushes every change here.
  window.__lmgwChrome = apply;
  quiet(call({ do: "state" }).then(apply));
  document.addEventListener("DOMContentLoaded", () => apply(api.state));

  // The page's theme (`data-theme`, set before first paint and by the
  // theme switch): the shell's outline and shadow follow it, as Breeze's
  // follow an app's own colour scheme.
  let theme = null;
  function reportTheme() {
    const t = document.documentElement && document.documentElement.getAttribute("data-theme");
    if ((t !== "dark" && t !== "light") || t === theme) return;
    theme = t;
    quiet(call({ do: "theme", dark: t === "dark" }));
  }
  function watchTheme() {
    reportTheme();
    new MutationObserver(reportTheme).observe(document.documentElement, {
      attributes: true,
      attributeFilter: ["data-theme"],
    });
  }
  if (document.documentElement) watchTheme();
  else document.addEventListener("DOMContentLoaded", watchTheme);

  // --- headers --------------------------------------------------------------
  // A press on a header, not on a control in it: a drag past a few pixels
  // moves the window (GTK's titlebar waits for the drag threshold too), a
  // double, middle or right click does what GTK's titlebar settings say.
  const CONTROL =
    "button, a, input, select, textarea, label, [contenteditable], [role=button], " +
    "[data-window-button], [data-no-drag], " +
    // Popovers, menus and dialogs rendered in place inside a header bar are
    // not the bar: a scrollbar drag or a text selection in them stays theirs.
    "[popover], dialog, [role=menu], [role=listbox], [role=dialog]";
  function onHeader(target) {
    if (!(target instanceof Element)) return false;
    const header = target.closest("[data-window-header]");
    if (!header) return false;
    const control = target.closest(CONTROL);
    return !(control && header.contains(control));
  }
  // An open modal dialog's backdrop covers the whole page, header bars
  // included, so a press outside the dialog's own box lands on the dialog
  // element. Where that point is on a visible window button or header bar,
  // the press is the frame's, as a title bar stays usable while a desktop
  // app shows a modal dialog: `{ button }` or `{ header }`. A press inside
  // the dialog's box, or one that hits neither, stays the dialog's.
  function underModal(e) {
    const d = e.target;
    if (!(d instanceof HTMLDialogElement) || !d.open || !d.matches(":modal")) return null;
    const x = e.clientX;
    const y = e.clientY;
    const inside = (r) => x >= r.left && x < r.right && y >= r.top && y < r.bottom;
    if (inside(d.getBoundingClientRect())) return null;
    const hit = (sel) =>
      [...document.querySelectorAll(sel)].find((el) => {
        const r = el.getBoundingClientRect();
        return r.width > 0 && r.height > 0 && inside(r);
      });
    const button = hit("[data-window-button]");
    if (button) return { button };
    const header = hit("[data-window-header]");
    return header ? { header } : null;
  }
  // Maximized, or tiled with the top and that side at the screen's edges,
  // Breeze's corner button reaches the screen's corner. Where the header at
  // the window's corner pixel is not that button (the icon rail's head, the
  // buttons at the start being in the page's header beside it), a press on
  // that pixel is the outermost button's on the corner's side, if the layout
  // puts buttons on that side. As on a button, the press and the release
  // both have to be on that pixel.
  function cornerButton(e) {
    const s = api.state;
    if (!s || !(s.maximized || s["tiled-top"]) || !(e.target instanceof Element)) return null;
    if (!e.target.closest("[data-window-header]") || e.target.closest(CONTROL)) return null;
    // The outermost CSS pixel: WebKit's clientX and clientY are whole CSS
    // pixels, so at 125 % that is the corner's first two device pixels.
    if (e.clientY >= 1) return null;
    const left = e.clientX < 1 && (s.maximized || s["tiled-left"]);
    const right = e.clientX >= window.innerWidth - 1 && (s.maximized || s["tiled-right"]);
    const layout = s.layout || {};
    if (!(left && (layout.start || []).length) && !(right && (layout.end || []).length)) return null;
    let best = null;
    for (const b of document.querySelectorAll("[data-window-button]")) {
      const r = b.getBoundingClientRect();
      if (r.width === 0 || r.height === 0) continue;
      const key = left ? r.left : -r.right;
      if (!best || key < best.key) best = { b, key };
    }
    return best && best.b;
  }
  let pressed = null;
  let cornerPressed = null;
  document.addEventListener(
    "mousedown",
    (e) => {
      // A window button never takes the focus (KWin's do not): the click
      // still fires, and the focused control keeps the focus across a
      // minimize and restore or a close and show.
      if (e.target instanceof Element && e.target.closest("[data-window-button]")) {
        e.preventDefault();
        return;
      }
      cornerPressed = e.button === 0 ? cornerButton(e) : null;
      if (cornerPressed) {
        e.preventDefault(); // no drag, no text selection: it is the button's
        pressed = null;
        return;
      }
      const modal = underModal(e);
      if (modal && modal.button) {
        e.preventDefault();
        return;
      }
      if (!modal && !onHeader(e.target)) return;
      if (e.button === 0) {
        e.preventDefault(); // no text selection from the header
        pressed = null;
        if (e.detail === 2) quiet(call({ do: "click", button: 1, count: 2 }));
        else if (e.detail === 1) pressed = { x: e.clientX, y: e.clientY };
      } else if (e.button === 1) {
        e.preventDefault();
        quiet(call({ do: "click", button: 2, count: 1 }));
      }
    },
    true,
  );
  document.addEventListener(
    "mousemove",
    (e) => {
      if (!pressed) return;
      if (!(e.buttons & 1)) {
        pressed = null;
        return;
      }
      if (Math.hypot(e.clientX - pressed.x, e.clientY - pressed.y) < 4) return;
      pressed = null;
      quiet(call({ do: "drag" }));
    },
    true,
  );
  document.addEventListener("mouseup", () => (pressed = null), true);
  document.addEventListener(
    "contextmenu",
    (e) => {
      const modal = underModal(e);
      if (!modal && !onHeader(e.target)) return;
      e.preventDefault();
      if (modal) e.stopPropagation();
      quiet(call({ do: "click", button: 3, count: 1 }));
    },
    true,
  );

  // --- buttons --------------------------------------------------------------
  function press(b, e) {
    const what = b.dataset.windowButton;
    if (what === "minimize" || what === "maximize" || what === "close") {
      e.preventDefault();
      api[what]();
    }
  }
  document.addEventListener("click", (e) => {
    const corner = cornerPressed;
    cornerPressed = null;
    const b =
      (e.target instanceof Element && e.target.closest("[data-window-button]")) ||
      (corner && cornerButton(e) === corner ? corner : null);
    if (b) press(b, e);
  });
  // Under a modal's backdrop the frame's click goes no further, so the
  // dialog does not take it for a backdrop click and close.
  document.addEventListener(
    "click",
    (e) => {
      const modal = underModal(e);
      if (!modal) return;
      e.stopPropagation();
      e.preventDefault();
      if (modal.button) press(modal.button, e);
    },
    true,
  );

  // --- fallback strip -------------------------------------------------------
  // A page with no visible header gets a thin strip on top: a drag area and
  // the window buttons in the desktop's order, so the window stays usable
  // (a page that has not mounted and has no boot skeleton either, or a route
  // that draws none). It also rounds the page's corners, which the shell cannot
  // clip (window_chrome/linux.rs): a background image on <html> keeps the
  // body's colour off the canvas, and a clip-path on <html> rounds
  // everything, fixed elements too.
  const ICONS = {
    minimize: '<path d="M6 12.5h12"/>',
    maximize: '<rect x="6.5" y="6.5" width="11" height="11" rx="1.5"/>',
    close: '<path d="M7 7l10 10M17 7 7 17"/>',
    // The kit's WinRestore: the maximize button of a maximized window.
    restore:
      '<rect x="5.5" y="8.5" width="10" height="10" rx="1.5"/>' +
      '<path d="M8.5 8.5V7A1.5 1.5 0 0 1 10 5.5h7A1.5 1.5 0 0 1 18.5 7v7a1.5 1.5 0 0 1-1.5 1.5h-1.5"/>',
  };
  const DEFAULT_LAYOUT = { start: [], end: ["minimize", "maximize", "close"] };
  const layoutNow = () => (api.state && api.state.layout) || DEFAULT_LAYOUT;
  // A button's title and glyph: maximized, the maximize button is Restore,
  // as Breeze's is.
  function face(n) {
    if (n === "maximize" && api.state && api.state.maximized) return ["Restore", ICONS.restore];
    return [n[0].toUpperCase() + n.slice(1), ICONS[n]];
  }
  const faceKey = () => JSON.stringify(layoutNow()) + "\n" + !!(api.state && api.state.maximized);
  const STRIP_CSS = `
html.csd-strip body { margin-top: 30px !important; height: calc(100% - 30px) !important; }
#lmgw-csd-strip { position: fixed; top: 0; left: 0; right: 0; height: 30px; z-index: 2147483647;
  display: flex; align-items: center; gap: 8px; padding: 0 8px; box-sizing: border-box;
  background: var(--desk-bg0, var(--bg0, #2a2d31)); color: var(--text, #e9ebee);
  font: 12px system-ui, sans-serif; user-select: none; cursor: default; }
#lmgw-csd-strip .grow { flex: 1; text-align: center; opacity: .7; }
#lmgw-csd-strip .btns { display: flex; gap: 8px; }
#lmgw-csd-strip button { width: 20px; height: 20px; border-radius: 50%; border: 0; padding: 0;
  background: rgba(127,127,127,.2); color: inherit; display: grid; place-items: center; }
#lmgw-csd-strip button:hover { background: rgba(127,127,127,.35); }
#lmgw-csd-strip svg { width: 12px; height: 12px; stroke: currentColor; fill: none; stroke-width: 2.2;
  stroke-linecap: round; stroke-linejoin: round; }
html.inactive #lmgw-csd-strip { opacity: .75; }
html.csd-strip:not(.maximized):not(.fullscreen):not(.tiled) {
  background: linear-gradient(transparent, transparent) !important;
  clip-path: inset(0 round var(--csd-radius)); }
html.csd-strip body { background: var(--bg1, #1e2125) !important; }`;
  // The buttons for `names` in a box of class `cls`; `kit` gives them the
  // app's own classes (frame.rs WindowButtons), so app.css draws them.
  function buttons(names, cls, kit) {
    const box = document.createElement("div");
    box.className = cls;
    for (const n of names) {
      if (n === "restore" || !ICONS[n]) continue;
      const [title, glyph] = face(n);
      const b = document.createElement("button");
      b.type = "button";
      if (kit) b.className = "wbtn";
      b.dataset.windowButton = n;
      b.tabIndex = -1;
      b.title = title;
      b.innerHTML = `<svg${kit ? ' class="i" aria-hidden="true"' : ""} viewBox="0 0 24 24">${glyph}</svg>`;
      box.append(b);
    }
    return box;
  }
  // Rebuilt only when the buttons' layout or the title changed: a rebuild
  // between a press and its click (every state push, such as the focus
  // change the press itself causes) replaces the button and loses the click.
  function fillStrip(strip) {
    const key = faceKey() + "\n" + document.title;
    if (strip.dataset.key === key) return;
    strip.dataset.key = key;
    const layout = layoutNow();
    const grow = document.createElement("div");
    grow.className = "grow";
    grow.textContent = document.title || "lmgw";
    strip.replaceChildren(buttons(layout.start, "btns"), grow, buttons(layout.end, "btns"));
  }

  // --- boot skeleton --------------------------------------------------------
  // The dashboard's boot skeleton (its index.html `#boot-shell`: the
  // sidebar's column and a header band over the content, up from the first
  // paint until the app mounts in its place, and kept when the app fails to
  // load) is the header meanwhile, so it gets no strip: its band over the
  // content becomes a header bar holding the window buttons, and a band at
  // the top of the sidebar's column one too. They carry the classes of the
  // app's own header bars (.page-head, .sidebar-head, .wctl, .wbtn), so
  // app.css draws the buttons where the mounted app has them and they do
  // not move when it mounts: the end buttons at the end of the content's
  // header, the start buttons in the sidebar's header, or at the start of
  // the content's on the icon rail, which has no room for them (as the app
  // places them).
  function fillSkeleton(shell) {
    const head = shell.querySelector(".bs-head");
    const side = shell.querySelector(".bs-side");
    if (!head || !side) return;
    // The rail: the column is the rail's 52 px (a chosen rail, or a window
    // under the app's rail breakpoint, by app.css).
    const rail = side.getBoundingClientRect().width < 100;
    const key = faceKey() + "\n" + rail;
    if (shell.dataset.windowKey === key) return;
    shell.dataset.windowKey = key;
    const layout = layoutNow();
    const main = document.createElement("div");
    main.className = "head-main";
    const parts = [];
    if (rail && layout.start.length) parts.push(buttons(layout.start, "wctl start", true));
    parts.push(main);
    if (layout.end.length) parts.push(buttons(layout.end, "wctl end", true));
    head.classList.add("page-head");
    head.setAttribute("data-window-header", "");
    head.replaceChildren(...parts);
    let band = side.querySelector(":scope > .sidebar-head");
    if (!band) {
      band = document.createElement("div");
      band.className = "sidebar-head";
      band.setAttribute("data-window-header", "");
      side.prepend(band);
    }
    band.replaceChildren(...(!rail && layout.start.length ? [buttons(layout.start, "wctl start", true)] : []));
  }
  // The strip stands in for a header while the page has none: from the
  // document's start (the dashboard's WASM draws its headers after it
  // loads, and a page whose WASM fails to mount never gets any) until a
  // visible header exists, and again if the last one goes. Watched with a
  // MutationObserver, checked at most once per frame.
  let stripEl = null;
  let styleEl = null;
  const hasHeader = () =>
    [...document.querySelectorAll("[data-window-header]")].some(
      (h) => h !== stripEl && !h.closest("[hidden]"),
    );
  function showStrip() {
    if (stripEl) return;
    if (!styleEl) {
      styleEl = document.createElement("style");
      styleEl.textContent = STRIP_CSS;
      document.head.append(styleEl);
    }
    stripEl = document.createElement("div");
    stripEl.id = "lmgw-csd-strip";
    stripEl.setAttribute("data-window-header", "");
    fillStrip(stripEl);
    document.body.append(stripEl);
    document.documentElement.classList.add("csd-strip");
  }
  function hideStrip() {
    if (!stripEl) return;
    stripEl.remove();
    stripEl = null;
    document.documentElement.classList.remove("csd-strip");
  }
  function sync() {
    if (!document.body) return;
    const shell = document.getElementById("boot-shell");
    if (shell) fillSkeleton(shell);
    if (hasHeader()) hideStrip();
    else showStrip();
  }
  window.addEventListener("lmgw-window", () => {
    if (stripEl) fillStrip(stripEl);
    const shell = document.getElementById("boot-shell");
    if (shell) fillSkeleton(shell);
  });
  function watch() {
    sync();
    let queued = false;
    const queue = () => {
      if (queued) return;
      queued = true;
      requestAnimationFrame(() => {
        queued = false;
        sync();
      });
    };
    // A resize across the rail's breakpoint moves the skeleton's buttons.
    window.addEventListener("resize", queue);
    new MutationObserver(queue).observe(document.body, {
      subtree: true,
      childList: true,
      attributes: true,
      attributeFilter: ["hidden", "data-window-header"],
    });
  }
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", watch);
  else watch();
})();
