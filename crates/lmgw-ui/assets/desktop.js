// Desktop shell: when the UI runs inside the lmgw Tauri webview, mark the page
// (app.css draws its own scrollbars there), give the clickable parts the
// desktop's arrow cursor, keep Ctrl+A to text, go back and forward on
// Alt+Left and Alt+Right, keep both those keys and the mouse's back and
// forward buttons still while a modal dialog is open, and tell the shell when
// the app has drawn itself. No-op in ordinary LAN browsers.
//
// The window's frame is the shell's business: on Linux its own frame by
// default, whose script (src-tauri/src/window_chrome/page.js) wires the
// header bars and the window buttons the app draws (crate::frame), and
// KWin's title bar with LMGW_WINDOW=kwin; elsewhere the system's own frame.
// Nothing here does. The right-click
// menu is trimmed in the shell (src-tauri/src/context_menu.rs), on WebKit's
// own menu. The window's caption follows the page's title (the shell's
// document-title handler, main.rs).
//
// A file dropped into the window on Linux reaches the page with no files yet:
// WebKitGTK 2.54.2 hands it none (plain MiniBrowser shows the same), and
// nothing here works around that yet.
(function () {
  "use strict";
  const internals = window.__TAURI_INTERNALS__;
  if (!internals) return;

  document.documentElement.classList.add("tauri");

  // --- first show ---------------------------------------------------------
  // The shell keeps the window hidden until the app has mounted, so it opens
  // drawn instead of as an empty pane while the WASM loads
  // (src-tauri/src/reveal.rs). Trunk's boot script dispatches this once
  // `init` has run the app's main(), which mounts the UI synchronously.
  window.addEventListener(
    "TrunkApplicationStarted",
    () => {
      internals
        .invoke("plugin:event|emit", { event: "lmgw:mounted", payload: null })
        .catch(() => {}); // the shell shows the window on its own then
    },
    { once: true },
  );

  // --- desktop cursor -----------------------------------------------------
  // A desktop app keeps the arrow over its buttons, rows and tabs; the
  // pointing hand is a web-page convention. app.css sets it in many rules,
  // so the shell rewrites those declarations once the stylesheets are in,
  // and the browser view keeps them. Links in running text keep the hand
  // from the browser's own stylesheet, as they do in desktop apps.
  function walk(rules) {
    for (const r of rules) {
      if (r.style && r.style.cursor === "pointer") r.style.cursor = "default";
      // @media, @container and @supports blocks nest their rules.
      if (r.cssRules) walk(r.cssRules);
    }
  }
  function arrowCursors() {
    for (const sheet of document.styleSheets) {
      let rules;
      try {
        rules = sheet.cssRules;
      } catch (_) {
        continue; // a cross-origin sheet: not ours
      }
      walk(rules);
    }
  }
  if (document.readyState === "complete") arrowCursors();
  else window.addEventListener("load", arrowCursors);

  // --- select all ---------------------------------------------------------
  // Ctrl+A selects the text of the field it is typed in, or of an element
  // marked `data-select-all`; anywhere else it selects nothing, as in a
  // desktop app, rather than every word on the page. A field is one that
  // takes typed text: from a checkbox, radio, slider or button input the
  // page would be selected.
  const TEXT_ENTRY =
    "input:not([type]), input:is([type=text], [type=search], [type=email], [type=url], " +
    "[type=tel], [type=password], [type=number]), textarea, " +
    '[contenteditable]:not([contenteditable="false"]), [data-select-all]';
  document.addEventListener("keydown", (e) => {
    if (!(e.ctrlKey || e.metaKey) || e.altKey || e.shiftKey) return;
    if (e.key !== "a" && e.key !== "A") return;
    const t = e.target;
    if (t instanceof Element && t.closest(TEXT_ENTRY)) return;
    e.preventDefault();
  });

  // --- back and forward ---------------------------------------------------
  // Alt+Left and Alt+Right go back and forward through the pages, as in
  // Dolphin and System Settings, from a text field too (as browsers do).
  // AltGr is not Alt: with Right Alt as AltGr (EurKEY) AltGr+arrows stay the
  // layout's. They move through the history as the mouse's back and forward
  // buttons do (WebKit's own), so the page's history handling (the router,
  // the unsaved-edits guard) sees the same popstate for both.
  //
  // While a modal dialog is open neither moves: the dialog belongs to the
  // page under it, and a move would leave it open over another page. The
  // mouse's buttons are kept from WebKit by their events' default.
  const modalOpen = () => document.querySelector("dialog:modal") !== null;
  const BACK_FORWARD = [3, 4]; // MouseEvent.button of the back and forward buttons
  for (const type of ["mousedown", "mouseup", "auxclick"]) {
    document.addEventListener(
      type,
      (e) => {
        if (!BACK_FORWARD.includes(e.button) || !modalOpen()) return;
        e.preventDefault();
        e.stopPropagation();
      },
      true,
    );
  }
  document.addEventListener("keydown", (e) => {
    if (!e.altKey || e.ctrlKey || e.shiftKey || e.metaKey) return;
    if (e.isComposing || e.getModifierState("AltGraph")) return;
    if (e.key !== "ArrowLeft" && e.key !== "ArrowRight") return;
    if (modalOpen()) {
      e.preventDefault();
      return;
    }
    if (e.key === "ArrowLeft") {
      e.preventDefault();
      history.back();
    } else {
      e.preventDefault();
      history.forward();
    }
  });
})();
