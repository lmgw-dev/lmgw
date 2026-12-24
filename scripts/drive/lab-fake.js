// In-page fakes for the labs' shots (modern design WP5): populated Image, Decision and Voices labs
// without a model, a container or a GPU. It answers, in the page:
//   image:    GET /labs/api/image/groups and /usage — one kept ask with two pictures (SVG data URLs)
//             and one that failed;
//   decision: GET /decision-lab/api/models — a local CPU decision row with its header facts and a
//             cloud one; GET /labs/api/decision/groups and /usage — two asks, one with a choice, a
//             score and a noul answer on two cells (as written, order reversed);
//   voices:   GET /voice-lab/api/model (the facts of a voice-design model) and /voice-lab/api/rounds
//             (one round of three candidates, silent WAVs as data URLs).
//   audio:    GET /audio-lab/api/models (one text-to-speech model, audio/tts-demo, so the page has one to
//             pick) and its voice list (empty), the history of the groups this page made (empty to start with);
//   documents: the history of the groups this page made (empty to start with).
// Everything else goes to the dev instance as it is.
//
// The runs (a press of Generate / Ask / Convert / Run) are answered too, with a canned answer per lab,
// and the group a press made is kept in the page (its history shows it, newest first, and reading it by id
// finds it, so the card lands as it does after a real run). No request reaches a model:
//   image:     POST /image-lab/api/groups, .../groups/{id}/run: one 512x512 SVG data-URL picture;
//   audio:     POST /audio-lab/api/groups, then /speech (a one-second silent WAV), /transcriptions and
//              /tasks/run (a short transcript as JSON);
//   decision:  POST /decision-lab/api/groups, .../groups/{id}/cells/{n}, /decision-lab/api/count: one
//              choice with its probabilities, a score and a noul per question the form has;
//   documents: POST /documents-lab/api/groups, .../groups/{id}/run: one converted file with a short
//              Markdown text (GET /labs/api/artifacts/<id> answers it);
//   voices:    POST /voice-lab/api/rounds: one round of the number of candidates asked, silent WAVs.
// The answers have the shapes of lmgw-api-types (`LabGroupView`, `ImageLabAnswer`, `LabCellResult`,
// `DocumentsLabAnswer`, `VoiceRound`), not a guess.
//
// Loaded with `scripts/ui-matrix.py --init-script scripts/drive/lab-fake.js` (or ui-drive.py), before
// the page's own scripts. The scenario is sessionStorage's "lmgw.fake.lab", a JSON object
// {image, decision, voices, audio, documents: bool}; `?fake-lab=all` on any URL sets image, decision
// and voices (the histories and facts the shots need, the real audio and documents labs left as they
// are); `?fake-lab=runs` sets all five (what labs-run.json uses). Without either nothing is faked. window.__labFakeAnswered counts the answers by key.
//
// Forced failure, one lab at a time: sessionStorage's "lmgw.fake.lab.fail", a JSON object of the same
// keys, or `?fake-lab-fail=image,audio` (a comma list; `all` for every lab) on any URL. The run request
// of a lab named there answers 500 with the admin plane's flat error body,
// {"code": "fake_failure", "message": "fake failure: ..."}, which every lab's run call reads with
// `api::checked`. The group is kept all the same, with no run, as the gateway keeps it when a run
// fails to start. Reload after setting it by hand.
//
// The data is made up and looks it: models are *-demo, texts are about example.com tickets.
(() => {
  "use strict";
  let want = null;
  let fail = {};
  try {
    const q = new URL(location.href).searchParams;
    if (q.get("fake-lab") === "all") {
      sessionStorage.setItem("lmgw.fake.lab", JSON.stringify({ image: true, decision: true, voices: true }));
    }
    if (q.get("fake-lab") === "runs") {
      sessionStorage.setItem("lmgw.fake.lab", JSON.stringify(
        { image: true, decision: true, voices: true, audio: true, documents: true }));
    }
    const f = q.get("fake-lab-fail");
    if (f !== null) {
      const names = f === "all" ? ["image", "decision", "voices", "audio", "documents"] : f.split(",");
      sessionStorage.setItem("lmgw.fake.lab.fail", JSON.stringify(Object.fromEntries(names.map((n) => [n, true]))));
    }
    want = JSON.parse(sessionStorage.getItem("lmgw.fake.lab") || "null");
    fail = JSON.parse(sessionStorage.getItem("lmgw.fake.lab.fail") || "{}") || {};
  } catch (_) {
    want = null;
  }
  if (!want) return;
  const answered = (window.__labFakeAnswered = {});
  const count = (k) => { answered[k] = (answered[k] || 0) + 1; };
  const json = (v, status = 200) => new Response(JSON.stringify(v), {
    status, headers: { "content-type": "application/json" },
  });
  const T = "2026-01-01T12:00:00.000Z";

  // --- media ---------------------------------------------------------------------------------
  const svg = (a, b, label) => "data:image/svg+xml;utf8," + encodeURIComponent(
    `<svg xmlns="http://www.w3.org/2000/svg" width="512" height="512" viewBox="0 0 512 512">` +
    `<defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="${a}"/>` +
    `<stop offset="1" stop-color="${b}"/></linearGradient></defs><rect width="512" height="512" fill="url(#g)"/>` +
    `<circle cx="256" cy="230" r="120" fill="rgba(255,255,255,.25)"/>` +
    `<text x="256" y="440" font-family="sans-serif" font-size="28" fill="#fff" text-anchor="middle">${label}</text></svg>`);
  // One second of silence, 8 kHz mono 16-bit.
  const wav = (() => {
    const n = 8000, buf = new ArrayBuffer(44 + n * 2), v = new DataView(buf);
    const s = (o, t) => [...t].forEach((c, i) => v.setUint8(o + i, c.charCodeAt(0)));
    s(0, "RIFF"); v.setUint32(4, 36 + n * 2, true); s(8, "WAVE"); s(12, "fmt ");
    v.setUint32(16, 16, true); v.setUint16(20, 1, true); v.setUint16(22, 1, true);
    v.setUint32(24, 8000, true); v.setUint32(28, 16000, true); v.setUint16(32, 2, true);
    v.setUint16(34, 16, true); s(36, "data"); v.setUint32(40, n * 2, true);
    let bin = ""; new Uint8Array(buf).forEach((b) => { bin += String.fromCharCode(b); });
    return "data:audio/wav;base64," + btoa(bin);
  })();

  // --- the Image lab -------------------------------------------------------------------------
  const art = (id, run, name, href, size) => ({ id, run_id: run, role: "output", ord: id % 10, name,
    mime: "image/svg+xml", size, sha256: "0".repeat(64), data_url_head: null, href, created_at: T });
  const run = (o) => Object.assign({ id: null, group_id: 0, cell: 0, variant: "", endpoint: "",
    model_asked: "", answered_by: "", fallback_reason: null, upstream_model: null, http_status: 200,
    error_code: null, error_message: null, request: "{}", response: null, response_type: null,
    headers: {}, input_tokens: null, output_tokens: null, latency_ms: 0, created_at: T, artifacts: [] }, o);
  const imageGroups = [
    { id: 9102, lab: "image", title: "a lighthouse on a cliff at dusk, watercolour", form: {},
      plan: [{ model: "image/sdxl-demo", variant: "" }], override: null, created_at: T, artifacts: [],
      item: null, in_flight: false,
      runs: [run({ id: 9202, group_id: 9102, endpoint: "/v1/images/generations", model_asked: "image/sdxl-demo",
        answered_by: "image/sdxl-demo", latency_ms: 18400,
        request: JSON.stringify({ model: "image/sdxl-demo", prompt: "a lighthouse on a cliff at dusk, watercolour", n: 2, size: "1024x1024" }),
        artifacts: [art(9301, 9202, "image-sdxl-demo-1.png", svg("#3b6ea8", "#e0a65a", "1 of 2"), 734003),
          art(9302, 9202, "image-sdxl-demo-2.png", svg("#5a3b8a", "#d97757", "2 of 2"), 801126)] })] },
    { id: 9101, lab: "image", title: "a red cube on a white table", form: {},
      plan: [{ model: "image/sdxl-demo", variant: "" }], override: null, created_at: T, artifacts: [],
      item: null, in_flight: false,
      runs: [run({ id: 9201, group_id: 9101, endpoint: "/v1/images/generations", model_asked: "image/sdxl-demo",
        answered_by: "image/sdxl-demo", http_status: 503, error_code: "gpu_hold",
        error_message: "The GPU is held: local models are paused.", latency_ms: 12,
        request: JSON.stringify({ model: "image/sdxl-demo", prompt: "a red cube on a white table" }),
        response: JSON.stringify({ error: { code: "gpu_hold", message: "The GPU is held: local models are paused." } }),
        response_type: "application/json" })] },
  ];
  const usage = (lab, groups, runs, files, bytes) => ({ lab, groups, batches: 0, runs, artifacts: files,
    artifact_files: files, text_bytes: 2048, artifact_bytes: bytes, orphan_files: 0, orphan_bytes: 0 });

  // --- the Decision lab ----------------------------------------------------------------------
  const decisionModels = {
    hold: false, currency: "USD",
    models: [
      { name: "decide/laya-demo", owner: "lmgw", local: true, model_id: "laya-demo", input_modalities: ["text"],
        context_length: 8192, notes: [], state: "stopped", warnings: [], held: false, fallback: null,
        reads_images: false,
        facts: { header_error: null, decision_type: "choice-head", max_head_tokens: 512, shape: "causal_head",
          ctx_size: 8192, n_ctx_slot: null, ubatch: 512, ubatch_source: "row", batch: 2048,
          batch_source: "llama_cpp_default", backend: "cpu", threads_in_effect: 8, threads_source: "cores" },
        limits: [
          { applies_to: "state_and_question", tokens: 8192, of: "ctx_size", rule: "the state and one question must fit one slot" },
          { applies_to: "option_span", tokens: 512, of: "decision.max_head_tokens", rule: "past it llama.cpp truncates the options" },
        ],
        price: { local: true, rows: [], unresolved: null } },
      { name: "demo-cloud/decide-mini", owner: "demo-cloud", local: false, model_id: null, input_modalities: ["text", "image"],
        context_length: 32768, notes: [], state: null, warnings: [], held: false, fallback: null,
        reads_images: true, facts: null, limits: [], price: { local: false, rows: [], unresolved: null } },
    ],
  };
  const form = {
    state_mode: "text",
    state: "Our whole team cannot load the dashboard at app.example.com, it is down for everyone right now.",
    images: [],
    questions: [
      { id: "team", instructions: "Which team should take this ticket?", kind: { type: "choice", options: [
        { name: "billing", description: "payments, invoices, refunds" },
        { name: "technical", description: "bugs, outages, errors" },
        { name: "account", description: "sign-in, profile, access" },
        { name: "other", description: "" }] } },
      { id: "urgency", instructions: "How urgent is it?", kind: { type: "score", levels: [
        "can wait a week", "this week", "today", "right now"] } },
      { id: "needs_human", instructions: "Does a person have to answer it?", kind: { type: "noul", yes: "a person answers", no: "a canned reply does" } },
    ],
  };
  const answers = (team, p, score, yes) => JSON.stringify({ model: "decide/laya-demo", answers: {
    team: { type: "choice", choice: team, probabilities: p, confidence: 0.62 },
    urgency: { type: "score", score, legend: { 0: "can wait a week", 1: "this week", 2: "today", 3: "right now" },
      probabilities: { 0: 0.02, 1: 0.05, 2: 0.18, 3: 0.75 }, confidence: 0.5 },
    needs_human: { type: "noul", noul: yes, confidence: Math.abs(yes - 0.5) * 2 },
  }, usage: { input_tokens: 212, output_tokens: 0 } });
  const drun = (id, gid, cell, variant, body) => run({ id, group_id: gid, cell, variant, endpoint: "/v1/systemone",
    model_asked: "decide/laya-demo", answered_by: "decide/laya-demo", latency_ms: 140 + cell * 30,
    request: "{}", response: body, input_tokens: 212, output_tokens: 0 });
  const decisionGroups = [
    { id: 9402, lab: "decision", title: form.state, form, override: null, created_at: T, artifacts: [], item: null,
      in_flight: false,
      plan: [{ model: "decide/laya-demo", variant: "as_written" }, { model: "decide/laya-demo", variant: "reversed" }],
      runs: [drun(9502, 9402, 0, "as_written", answers("technical", { technical: 0.81, account: 0.1, billing: 0.06, other: 0.03 }, 2.66, 0.91)),
        drun(9503, 9402, 1, "reversed", answers("technical", { technical: 0.74, account: 0.14, billing: 0.08, other: 0.04 }, 2.58, 0.88))] },
    { id: 9401, lab: "decision", title: "Where can I download the invoice for my March subscription?",
      form: Object.assign({}, form, { state: "Where can I download the invoice for my March subscription?" }),
      override: null, created_at: T, artifacts: [], item: null, in_flight: false,
      plan: [{ model: "decide/laya-demo", variant: "as_written" }],
      runs: [drun(9501, 9401, 0, "as_written", answers("billing", { billing: 0.9, account: 0.05, technical: 0.03, other: 0.02 }, 0.4, 0.12))] },
  ];

  // --- the Voices lab ------------------------------------------------------------------------
  const voiceFacts = (alias) => ({ alias, local: true, row: { model_id: "voice-design-demo", family: "qwen3_tts", variant: "voice_design" },
    description: "voice_design", description_required: true, description_default: false, takes_voice: false,
    default_voice: null, reads_seed: true, row_pins_seed: false, languages: ["en", "de"], language_note: null,
    clones: false, clone_note: null, held: false, fallback: null, licence: null });
  const rounds = { bytes: 3 * 16044, dir: "/home/demo/.local/share/lmgw/voice-lab/rounds", rounds: [
    { id: "r-demo-1", created_at: T, alias: "audio/voice-design-demo", answered_by: "audio/voice-design-demo",
      fallback_reason: null, upstream: "lmgw", upstream_model: "voice-design-demo",
      row: { model_id: "voice-design-demo", family: "qwen3_tts", variant: "voice_design" }, licence: null,
      text: "The North Wind and the Sun were disputing which was the stronger.", sent_text: null, language: "en",
      language_note: null, description: "a warm, calm voice, unhurried", voice: null, seeds_sent: true,
      shaping: null, asked: 3, stopped: null,
      candidates: [1, 2, 3].map((i) => ({ index: i - 1, seed: 4100 + i, duration_ms: 1000, bytes: 16044, mime: "audio/wav", url: wav })) },
  ] };

  // --- the runs ------------------------------------------------------------------------------
  // Groups the page made, newest first, and the texts a run kept (GET /labs/api/artifacts/<id>).
  const made = { image: [], audio: [], decision: [], documents: [] };
  const texts = {};
  let seq = 9600;
  const next = () => ++seq;
  const refuse = () => json({ code: "fake_failure", message: "fake failure: the run was refused by lab-fake.js" }, 500);
  const bodyOf = async (input, init) => {
    try {
      if (init && init.body !== undefined && init.body !== null) {
        if (typeof init.body === "string") return JSON.parse(init.body);
        return init.body;
      }
      if (typeof Request !== "undefined" && input instanceof Request) {
        const c = input.clone();
        if ((input.headers.get("content-type") || "").includes("multipart")) return await c.formData();
        const t = await c.text();
        return t ? JSON.parse(t) : null;
      }
    } catch (_) { /* no body */ }
    return null;
  };
  const wavBytes = () => {
    const n = 8000, buf = new Uint8Array(44 + n * 2), v = new DataView(buf.buffer);
    const s = (o, t) => [...t].forEach((c, i) => v.setUint8(o + i, c.charCodeAt(0)));
    s(0, "RIFF"); v.setUint32(4, 36 + n * 2, true); s(8, "WAVE"); s(12, "fmt ");
    v.setUint32(16, 16, true); v.setUint16(20, 1, true); v.setUint16(22, 1, true);
    v.setUint32(24, 8000, true); v.setUint32(28, 16000, true); v.setUint16(32, 2, true);
    v.setUint16(34, 16, true); s(36, "data"); v.setUint32(40, n * 2, true);
    return buf;
  };
  const group = (lab, title, form, plan) => {
    const g = { id: next(), lab, title, form, plan, override: null, created_at: T, runs: [], artifacts: [],
      item: null, in_flight: false };
    made[lab].unshift(g);
    return g;
  };
  const find = (lab, id) => made[lab].find((g) => g.id === Number(id));
  const attach = (g, o) => {
    const r = run(Object.assign({ id: next(), group_id: g.id, cell: g.runs.length }, o));
    r.artifacts.forEach((a) => { a.run_id = r.id; });
    g.runs.push(r);
    return r;
  };
  const art2 = (name, mime, href, size, role) => ({ id: next(), run_id: null, role: role || "output", ord: 0, name, mime,
    size, sha256: "0".repeat(64), data_url_head: null, href, created_at: T });

  // Answers a request of the runs' plane, or null when it is not one of them.
  const runRoute = async (path, method, input, init) => {
    let m;
    if (method === "POST" && want.image && path === "/image-lab/api/groups") {
      const f = (await bodyOf(input, init)) || {};
      return json(group("image", f.prompt || "a picture", { form: f, image: null, mask: null },
        [{ model: f.model || "image/sdxl-demo", variant: "" }]));
    }
    if (method === "POST" && want.image && (m = path.match(/^\/image-lab\/api\/groups\/(\d+)\/run$/))) {
      const g = find("image", m[1]);
      if (!g) return json({ code: "not_found", message: "no such group" }, 404);
      if (fail.image) return refuse();
      const model = (g.plan[0] || {}).model || "image/sdxl-demo";
      attach(g, { endpoint: "/v1/images/generations", model_asked: model, answered_by: model, latency_ms: 9100,
        request: JSON.stringify({ model, prompt: g.title, n: 1, size: "512x512" }),
        artifacts: [art2("image-demo-1.png", "image/svg+xml", svg("#3b6ea8", "#e0a65a", "1 of 1"), 734003)] });
      return json({ group: g, store_error: null });
    }
    if (method === "POST" && want.audio && path === "/audio-lab/api/groups") {
      const a = (await bodyOf(input, init)) || {};
      const f = a.form || {};
      const title = (f.speech && f.speech.input) || f.input || "a spoken line";
      return json(group("audio", title, f, [{ model: a.model || "audio/tts-demo", variant: "" }]));
    }
    if (method === "POST" && want.audio
      && (m = path.match(/^\/audio-lab\/api\/(speech|transcriptions|tasks\/run)$/))) {
      return { route: m[1] };
    }
    if (method === "POST" && want.decision && path === "/decision-lab/api/groups") {
      const a = (await bodyOf(input, init)) || {};
      const f = a.form || {};
      const variants = ["as_written", ...(a.variants || []).filter((v) => v !== "as_written")];
      const plan = (a.models || []).flatMap((model) => variants.map((variant) => ({ model, variant })));
      const g = group("decision", (f.state || "").split("\n")[0] || "a question", f, plan);
      g.override = a.override || null;
      return json(g);
    }
    if (method === "POST" && want.decision && (m = path.match(/^\/decision-lab\/api\/groups\/(\d+)\/cells\/(\d+)$/))) {
      const g = find("decision", m[1]);
      const cell = Number(m[2]);
      if (!g || !g.plan[cell]) return json({ code: "not_found", message: "no such cell" }, 404);
      if (fail.decision) return refuse();
      const ans = {};
      for (const q of (g.form.questions || [])) {
        const k = q.kind || {};
        if (k.type === "choice") {
          const names = (k.options || []).map((o) => o.name);
          const probs = Object.fromEntries(names.map((n, i) => [n, i === 0 ? 0.7 : 0.3 / Math.max(1, names.length - 1)]));
          ans[q.id] = { type: "choice", choice: names[0] || "", probabilities: probs, confidence: 0.7 };
        } else if (k.type === "score") {
          const lv = k.levels || [];
          ans[q.id] = { type: "score", score: 1.8, legend: Object.fromEntries(lv.map((l, i) => [i, l])),
            probabilities: Object.fromEntries(lv.map((l, i) => [i, i === 2 ? 0.6 : 0.4 / Math.max(1, lv.length - 1)])), confidence: 0.6 };
        } else {
          ans[q.id] = { type: "noul", noul: 0.8, confidence: 0.6 };
        }
      }
      const model = g.plan[cell].model;
      const r = attach(g, { cell, variant: g.plan[cell].variant, endpoint: "/v1/systemone", model_asked: model,
        answered_by: model, latency_ms: 140, request: "{}", input_tokens: 212, output_tokens: 0,
        response: JSON.stringify({ model, answers: ans, usage: { input_tokens: 212, output_tokens: 0 } }) });
      return json({ run: r, store_error: null });
    }
    if (method === "POST" && want.decision && path === "/decision-lab/api/count") {
      const a = (await bodyOf(input, init)) || {};
      return json({ model: a.model || "", not_counted: "counting is not available in the demo", state: null,
        questions: [], approx: [], estimates: [], answered_by: null });
    }
    if (method === "POST" && want.documents && path === "/documents-lab/api/groups") {
      const data = await bodyOf(input, init);
      let form = {};
      let files = [];
      try {
        if (data && typeof data.get === "function") {
          form = JSON.parse(data.get("form") || "{}");
          files = data.getAll("file");
        }
      } catch (_) { /* a form that does not read */ }
      const refs = [];
      const inputs = [];
      let up = 0;
      for (const ref of (form.files || [])) {
        if (ref.id) { refs.push(ref); continue; }
        const f = files[up++];
        const a = art2(ref.name, (f && f.type) || "text/plain", "/labs/api/artifacts/0", (f && f.size) || 0, "input");
        a.href = "/labs/api/artifacts/" + a.id;
        inputs.push(a);
        refs.push({ id: a.id, name: ref.name });
      }
      form.files = refs;
      const g = group("documents", refs.length === 1 ? refs[0].name : (refs[0] ? refs[0].name + " and " + (refs.length - 1) + " more" : "no files"),
        form, [{ model: "documents/convert", variant: "native" }]);
      g.artifacts = inputs;
      return json(g);
    }
    if (method === "POST" && want.documents && (m = path.match(/^\/documents-lab\/api\/groups\/(\d+)\/run$/))) {
      const g = find("documents", m[1]);
      if (!g) return json({ code: "not_found", message: "no such group" }, 404);
      if (fail.documents) return refuse();
      const outs = [];
      const docs = (g.form.files || []).map((f, index) => {
        const id = next();
        texts[id] = "# " + f.name + "\n\nA short converted text from example.com.\n\n- the first point\n- the second point\n";
        outs.push(Object.assign(art2(f.name.replace(/\.[^.]*$/, "") + ".md", "text/markdown", "/labs/api/artifacts/" + id, texts[id].length), { id, ord: index }));
        return { index, name: f.name, status: "converted", format: "txt", parts: 1, content: "lab-artifact:" + id, structure: null,
          warnings: [], error: null, stats: { parts_by_source: { text_layer: 1, ocr: 0, vision: 0, native: 0 },
            headings: [1, 0, 0, 0, 0, 0], tables: 0, table_cells: 0, pictures: 0, model_calls: 0, time_ms: 12 } };
      });
      attach(g, { variant: "native", endpoint: "/v1/documents/convert", model_asked: "documents/convert",
        answered_by: "documents/convert", latency_ms: 40, request: "{}", response_type: "application/json",
        response: JSON.stringify({ documents: docs, summary: { files: docs.length, converted: docs.length, partial: 0, failed: 0, skipped: 0 },
          tools: [], warnings: [] }), artifacts: outs });
      return json({ group: g, store_error: null, job: null });
    }
    if (method === "POST" && want.voices && path === "/voice-lab/api/rounds") {
      const a = (await bodyOf(input, init)) || {};
      if (fail.voices) return refuse();
      const r = Object.assign({}, rounds.rounds[0], { id: "r-demo-" + next(), alias: a.alias || "audio/voice-design-demo",
        answered_by: a.alias || "audio/voice-design-demo", text: a.text || "", description: a.description || null,
        language: a.language || "en", voice: a.voice || null, asked: a.count || 3,
        candidates: Array.from({ length: a.count || 3 }, (_, i) => ({ index: i, seed: 4200 + i, duration_ms: 1000,
          bytes: 16044, mime: "audio/wav", url: wav })) });
      rounds.rounds.unshift(r);
      return json(r);
    }
    if (method === "GET" && (m = path.match(/^\/labs\/api\/artifacts\/(\d+)$/)) && texts[m[1]] !== undefined) {
      return new Response(texts[m[1]], { status: 200, headers: { "content-type": "text/markdown" } });
    }
    if (method === "GET" && (m = path.match(/^\/labs\/api\/(image|audio|decision|documents)\/groups\/(\d+)$/)) && want[m[1]]) {
      const g = find(m[1], m[2]) || (m[1] === "image" ? imageGroups : m[1] === "decision" ? decisionGroups : []).find((x) => x.id === Number(m[2]));
      return g ? json(g) : json({ code: "not_found", message: "no such group" }, 404);
    }
    if (method === "GET" && (m = path.match(/^\/labs\/api\/(audio|documents)\/groups$/)) && want[m[1]]) {
      return json({ groups: made[m[1]], total: made[m[1]].length, older: 0 });
    }
    if (method === "GET" && (m = path.match(/^\/labs\/api\/(audio|documents)\/usage$/)) && want[m[1]]) {
      return json(usage(m[1], made[m[1]].length, made[m[1]].length, 0, 0));
    }
    if (method === "GET" && want.audio && path === "/audio-lab/api/voices") {
      return json({ voices: [], missing: [] });
    }
    if (method === "GET" && want.audio && path === "/audio-lab/api/models") {
      return json({ models: [{ alias: "audio/tts-demo", model_id: "tts-demo", family: "demo_tts", task: "tts", mode: "offline" }] });
    }
    return null;
  };
  // A speech, transcription or task run of the Audio lab, once its group is known.
  const audioRun = (route, g) => {
    if (!g) return json({ error: "no such group" }, 404);
    if (fail.audio) return refuse();
    const model = (g.plan[0] || {}).model || "audio/tts-demo";
    if (route === "speech") {
      attach(g, { endpoint: "/v1/audio/speech", model_asked: model, answered_by: model, latency_ms: 800, request: "{}",
        response_type: "audio/wav", artifacts: [art2("speech.wav", "audio/wav", wav, 16044)] });
      return new Response(wavBytes(), { status: 200, headers: { "content-type": "audio/wav" } });
    }
    const out = { text: "The North Wind and the Sun were disputing which was the stronger." };
    attach(g, { endpoint: route === "transcriptions" ? "/v1/audio/transcriptions" : "/v1/tasks/run", model_asked: model,
      answered_by: model, latency_ms: 600, request: "{}", response_type: "application/json", response: JSON.stringify(out) });
    return json(out);
  };

  const realFetch = window.fetch;
  window.fetch = function (input, init) {
    const url = typeof input === "string" ? input : (input && input.url) || String(input);
    const u = new URL(url, location.href);
    const path = u.pathname;
    const method = ((init && init.method) || (input && input.method) || "GET").toUpperCase();
    if (method !== "GET" && method !== "HEAD") {
      const self = this, args = arguments;
      return runRoute(path, method, input, init).then((r) => {
        if (r && r.route) { count("audio_" + r.route); return audioRun(r.route, find("audio", u.searchParams.get("group"))); }
        if (r) { count("run " + path.replace(/\d+/g, "N")); return r; }
        return realFetch.apply(self, args);
      });
    }
    if (method === "GET") {
      const hit = runRoute(path, method, input, init);
      return hit.then((r) => r || fake(path, u, this, arguments));
    }
    return fake(path, u, this, arguments);
  };
  const fake = (path, u, self, args) => {
    const input = args[0];
    if (want.image && path === "/labs/api/image/groups") {
      count("image_groups");
      const all = made.image.concat(imageGroups);
      return Promise.resolve(json({ groups: all, total: all.length, older: 0 }));
    }
    if (want.image && path === "/labs/api/image/usage") {
      return Promise.resolve(json(usage("image", 2, 2, 2, 1535129)));
    }
    if (want.decision && path === "/decision-lab/api/models") {
      count("decision_models");
      return Promise.resolve(json(decisionModels));
    }
    if (want.decision && path === "/labs/api/decision/groups") {
      count("decision_groups");
      const all = made.decision.concat(decisionGroups);
      return Promise.resolve(json({ groups: all, total: all.length, older: 0 }));
    }
    if (want.decision && path === "/labs/api/decision/usage") {
      return Promise.resolve(json(usage("decision", 2, 3, 0, 0)));
    }
    if (want.voices && path === "/voice-lab/api/model") {
      count("voice_model");
      return Promise.resolve(json(voiceFacts(u.searchParams.get("alias") || "audio/voice-design-demo")));
    }
    if (want.voices && path === "/voice-lab/api/rounds") {
      count("voice_rounds");
      return Promise.resolve(json(rounds));
    }
    return realFetch.apply(self, args);
  };
})();
