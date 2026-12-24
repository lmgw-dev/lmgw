// In-page fake for scripts/drive/voices-fail-empty.json: GET /voice-lab/api/rounds answers no kept
// rounds, so the Voices lab starts with an empty results column. Loaded with ui-drive.py's
// --init-script AFTER scripts/drive/lab-fake.js, so it answers that read before the lab fake does.
(() => {
  "use strict";
  const f = window.fetch;
  window.fetch = (u, o) => {
    const s = String((u && u.url) || u);
    const method = ((o && o.method) || (u && u.method) || "GET").toUpperCase();
    if (s.includes("/voice-lab/api/rounds") && method === "GET") {
      const empty = { bytes: 0, dir: "/home/demo/.local/share/lmgw/voice-lab/rounds", rounds: [] };
      return Promise.resolve(new Response(JSON.stringify(empty), { status: 200, headers: { "content-type": "application/json" } }));
    }
    return f(u, o);
  };
})();
