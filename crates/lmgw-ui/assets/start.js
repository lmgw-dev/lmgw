// The app's loader, as a file. Trunk writes it as an inline module script by
// default, which a page under `script-src 'self' 'wasm-unsafe-eval'` (an
// extension page, chat-plane design "WP3a: the transport seam") refuses.
// Trunk.toml's `pattern_script` leaves this build's file names on
// <meta name="lmgw-wasm"> instead, and this does what the inline one did:
// load the wasm-bindgen glue, run the app, and say so with the event the
// desktop shell waits for (desktop.js, `TrunkApplicationStarted`).
//
// If the glue or the wasm does not load or start (refused, cut short, not
// a module), the boot skeleton (index.html) says so in its content area,
// with what to do, where it would otherwise look like a page still loading.
const meta = document.querySelector('meta[name="lmgw-wasm"]');
try {
  const bindings = await import(meta.dataset.js);
  const wasm = await bindings.default({ module_or_path: meta.dataset.wasm });
  window.wasmBindings = bindings;
  dispatchEvent(new CustomEvent("TrunkApplicationStarted", { detail: { wasm } }));
} catch (e) {
  console.error("lmgw: the interface did not load:", e);
  const shell = document.getElementById("boot-shell");
  const main = shell && shell.querySelector(".bs-main");
  if (main) {
    shell.removeAttribute("aria-hidden");
    const p = document.createElement("p");
    p.className = "bs-fail";
    p.setAttribute("role", "alert");
    p.textContent =
      `lmgw's interface did not load from ${location.origin}. ` +
      "Reload the page (Ctrl+R); if it still does not load, restart lmgw.";
    main.append(p);
  }
}
