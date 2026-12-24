# Model capabilities on `/v1/models` + reasoning control — design (2026-09-17)

Revised after adversarial review (same day); changed decisions are marked
*(rev)*.

Request: `/v1/models` must tell a client what each model can do — modalities,
whether it reasons, whether effort is selectable and which levels exist, the
configured output cap, the tool-call format — plus agent-readable explanations
(how to send audio, how reasoning/effort are controlled), so an application
built against lmgw needs no human and no MCP access to learn any of it. The
consuming application's own minimum spec is
`~/workspace/agents/super-specific-solo-loop/docs/notes/lmgw-capability-fields.md`
(field names `max_output_tokens`, `capabilities.reasoning{kind,enabled,levels,default}`,
`capabilities.tool_calls{kind,parallel,format}`; "unknown is better than guessed").

## 1. Summary

1. Every model object on `GET /v1/models` (and a new `GET /v1/models/{id}`)
   gains `max_output_tokens`, a `capabilities` object and a `notes` array.
   Both dialects (OpenAI-shaped, Anthropic-shaped via `anthropic-version`).
2. The list response gains a top-level `lmgw` object: gateway-wide notes —
   endpoints, the control headers, the fallback / hold semantics — so the
   per-model notes can stay short.
3. Local chat models derive their capabilities **from the GGUF**: the chat
   template (`tokenizer.chat_template`) for reasoning / effort / tools, the
   configured mmproj's header (`clip.has_vision_encoder`,
   `clip.has_audio_encoder`) for modalities, joined with the row's
   llama-server params (`--reasoning`, `--reasoning-effort`,
   `--reasoning-budget`, `chat_template_kwargs`, `--mmproj`, `n_predict`).
   Cloud models take what their catalog publishes (OpenAI-protocol catalogs in
   the Kilo/OpenRouter shape, Gemini `models.list`, Anthropic `models.list`),
   nothing more. An alias onto a local model derives from the backing row
   *(rev)*.
4. Reasoning becomes controllable **per request on every route** through
   three headers (`x-lmgw-reasoning`, `x-lmgw-reasoning-effort`,
   `x-lmgw-reasoning-budget`) and through each dialect's native body fields,
   translated per egress. Today only an OpenAI-shaped `reasoning_effort`
   accidentally reaches an OpenAI-shaped upstream; Anthropic `thinking` and
   Responses `reasoning.effort` are dropped. A control the route cannot
   express is named in a response header, never dropped silently.
5. Audio becomes a chat input modality: an `input_audio` content part is
   accepted and forwarded (llama-server, Gemini). Without this, advertising
   `audio` for gemma4-e4b-mm would be a lie — lmgw rejects the part today.
6. Local models get an `n_predict` param (`--n-predict`) so "configured
   maximum output tokens" is a real, owner-set number.
7. *(rev)* The Anthropic egress' hidden `max_tokens = 4096` default goes: the
   default becomes the catalog's `max_tokens` for that model, and when that is
   unknown the substitution is surfaced (response header + log).

## 2. Wire shape

### 2.1 OpenAI shape (`GET /v1/models`, `GET /v1/models/{id}`)

```json
{
  "object": "list",
  "data": [
    {
      "id": "qwen3.8-27b-reason-maxctx",
      "object": "model",
      "created": 1789598772,
      "owned_by": "llama-server",
      "context_length": 130000,
      "max_output_tokens": 32768,
      "pricing": {"prompt": "0", "completion": "0"},
      "capabilities": {
        "task": "chat",
        "endpoints": ["/v1/chat/completions", "/v1/messages", "/v1/responses", "/v1/completions"],
        "input_modalities": ["text", "image"],
        "output_modalities": ["text"],
        "vision": true,
        "reasoning": {
          "kind": "levels",
          "enabled": true,
          "levels": ["low", "medium", "high", "xhigh"],
          "default": "low",
          "can_disable": true,
          "preserve_history": true,
          "control": ["x-lmgw-reasoning", "x-lmgw-reasoning-effort", "reasoning_effort", "chat_template_kwargs.enable_thinking"]
        },
        "tool_calls": {"kind": "native", "parallel": true, "format": "qwen-xml"},
        "structured_output": {"json_schema": true, "json_object": true},
        "source": "gguf+config"
      },
      "notes": [
        "Reasoning is ON by default at effort 'low' (--reasoning on, --reasoning-effort low). Per request: header x-lmgw-reasoning-effort: medium|high|xhigh, or body reasoning_effort; x-lmgw-reasoning: off (or reasoning_effort: \"none\") turns it off.",
        "The reasoning trace comes back as message.reasoning_content (delta.reasoning_content when streaming) on /v1/chat/completions, as a thinking block on /v1/messages, as a reasoning item on /v1/responses.",
        "Images: OpenAI image_url part (https URL or data: URI; jpeg/png/gif/bmp) or Anthropic image block. Projector: unsloth/Qwen3.8-27B-GGUF/mmproj-BF16.gguf.",
        "Tools: send OpenAI tools/tool_choice or Anthropic tools; llama-server parses the model's own <tool_call> XML into structured tool_calls. Never hand-format calls.",
        "max_output_tokens is the configured --n-predict: llama-server stops a response there even when the request asks for more."
      ]
    }
  ],
  "lmgw": {
    "version": "0.1.48",
    "endpoints": {
      "openai": ["/v1/chat/completions", "/v1/completions", "/v1/responses", "/v1/embeddings", "/v1/audio/speech", "/v1/audio/transcriptions", "/v1/models", "/v1/models/{id}"],
      "anthropic": ["/v1/messages", "/v1/messages/count_tokens", "/v1/models", "/v1/models/{id}"],
      "other": ["/v1/rerank", "/v1/tasks/run", "/v1/tasks/stream", "/tokenize", "/v1/count_tokens"]
    },
    "headers": {
      "x-lmgw-reasoning": "on|off — per-request thinking switch; wins over body fields.",
      "x-lmgw-reasoning-effort": "an effort level (see capabilities.reasoning.levels of the model); 'none' = off.",
      "x-lmgw-reasoning-budget": "integer thinking-token budget; 0 = off. Expressible on llama.cpp, Gemini and budget-style Anthropic models only.",
      "x-lmgw-fallback": "RESPONSE: the alias that actually answered while the GPU hold re-routed the request.",
      "x-lmgw-reasoning-ignored": "RESPONSE: comma-separated controls (enabled, effort, budget) the route could not express; absent when everything was applied.",
      "x-lmgw-max-tokens-defaulted": "RESPONSE: the max_tokens lmgw had to invent because the request set none, the route requires one, and the catalog publishes no maximum."
    },
    "notes": [
      "Model ids without a '/' are local llama.cpp models; 'embed/…' local embedders and rerankers; 'audio/…' local audio.cpp models; other prefixes are cloud upstreams passed through.",
      "A 503 whose error code is gpu_hold means local models are deliberately paused by the owner; cloud aliases still work. Do not retry in a loop.",
      "Local models start on first request; the first response after idle can take tens of seconds (weights load).",
      "capabilities.source says where the facts came from: gguf+config (read from the model files' chat template and projector header — a text heuristic over the template, cross-checked against llama-server /props by lmgw__local_model_test — plus the owner's settings), catalog (what the provider publishes), config (owner settings only), owner (set by hand). A missing capability field means unknown — do not guess."
    ]
  }
}
```

Field rules:

- `max_output_tokens` — present only when a real number exists: the local
  row's `n_predict`; an OpenAI-protocol catalog's
  `top_provider.max_completion_tokens`; Gemini `outputTokenLimit`; Anthropic
  `max_tokens`. Never derived from the context size — the consuming spec
  reads it as "one response may generate this many", and "the whole remaining
  context" is not that number. A local model without `n_predict` has no
  `max_output_tokens` and a note saying so. Emitted under this name in
  **both** dialects *(rev)*.
- `created` — stable per process (the gateway's start time) for rows that
  have no timestamp of their own; the catalog's `created` for cloud entries
  that publish one *(rev — today it is `now()` on every call)*.
- `capabilities.task` — `chat` | `embedding` | `rerank` | `tts` | `asr` |
  the audio.cpp task name for the other audio tasks (`gen`, `clon`, `vc`,
  `svc`, `s2s`, `sep`, `vad`, `diar`, `align`, `vdes`, `spk`) |
  `image_generation` | `image_edit` | `video_generation`
  *(rev 2026-09-21: the stable-diffusion.cpp class)* | `realtime` *(rev
  2026-10-02: an OpenAI Realtime model, which no lmgw route serves — its
  `endpoints` are empty)*. Drives `endpoints` (`capabilities::task`).
  The three image values are picked by the row's own columns, not by a probe,
  because exposure cannot wait for a container: `edit` ⇒ `image_edit`, a
  `modes` list that is `vid_gen` and nothing else ⇒ `video_generation`,
  otherwise `image_generation`. *(rev 2026-12-11: a local `video_generation`
  row publishes no `endpoints`, as a cloud one does: no lmgw route serves
  video, and the images routes refuse a pipeline that draws no still. A row
  whose modes name both keeps the image task and routes and lists `image` and
  `video` as its output; video-generation design §3.)* Cloud: `image_generation` when the catalog's
  `output_modalities` contain `image` and **no** `text` — "contains image"
  would take the chat routes away from every chat model that can also draw.
- `capabilities.endpoints` — the lmgw routes that accept this model id.
  `/v1/completions` only on OpenAI-protocol routes (`handle_legacy_completions`
  refuses the others); `/v1/responses`, `/v1/chat/completions`,
  `/v1/messages` on every chat route; `/v1/images/generations` on every image
  model and `/v1/images/edits` on the ones that take reference images
  *(rev 2026-09-21)* — the second is a gate rather than a hint, because
  sd-server segfaults on a reference-image request to a pipeline that cannot
  take one, so lmgw refuses the route for a row that does not list it. Both are
  OpenAI-dialect only: the Anthropic API has no image endpoint, so they appear
  under `openai` in the list-level `lmgw.endpoints` and in no Anthropic list.
- `capabilities.input_modalities` / `output_modalities` — subsets of
  `text`, `image`, `audio`, `video`, `file`, `embedding`. Omitted when
  unknown (a cloud catalog that says nothing).
- `capabilities.vision` — `true`/`false` = `input_modalities` contains
  `image`; omitted when `input_modalities` is unknown. Redundant with the
  list on purpose: the consuming spec (revised 2026-09-17) reads this boolean
  to decide whether a session gets a screenshot tool.
- `capabilities.reasoning` — per the consuming spec, extended:
  - `kind`: `fixed` (nothing to change per request), `toggle` (on/off per
    request), `levels` (effort selectable per request).
  - `enabled`: the default state as this alias is configured. **Omitted when
    no source states it** *(rev)* — a catalog that says "supports reasoning"
    does not say whether it is on by default.
  - `levels`: the values the model accepts, least → most in the canonical
    order `minimal < low < medium < high < xhigh < max`. Only for `levels`.
    Aliases the template folds together (Qwen3.8's `high` → `xhigh`) are
    listed as accepted values; they are.
  - `default`: the effort in force when the request sets none (the row's
    `--reasoning-effort` / `chat_template_kwargs.reasoning_effort`, else the
    template's `|default('…')`). Omitted when unknown (every cloud catalog).
  - `can_disable`: whether the request can switch thinking off entirely.
    Present only when a source states it *(rev)*: local `levels`/`toggle`
    ⇒ `enable_thinking_var` (llama-server maps effort `none` and
    `x-lmgw-reasoning: off` to `enable_thinking = false`, which only a
    template reading that variable honours); OpenAI-protocol catalog ⇒
    `opencode.variants ∋ none`; Gemini ⇒ absent; Anthropic ⇒
    `thinking.types.disabled.supported` where the catalog publishes it,
    absent otherwise *(rev 2026-11-05)*.
  - `budget_tokens`: the configured default budget (`--reasoning-budget`)
    when set and non-zero *(rev)*; a zero budget is reported as
    `enabled: false` (§3.2), not as a budget.
  - `preserve_history` *(rev)*: whether replayed reasoning of earlier turns
    reaches the model again — `params.reasoning_preserve` when set, else
    `chat_template_kwargs.preserve_thinking` when that is a bool *(rev 3: it
    reaches the same template variable, so dropping it published the template's
    default over the owner's setting)*, else true when the template reads
    `preserve_thinking`, else absent.
  - `control`: the exact header and body fields that work on this route —
    only the ones that reach *this* model *(rev 3)*. For a local row that is
    per group: `x-lmgw-reasoning` + `chat_template_kwargs.enable_thinking`
    only when the template reads `enable_thinking`, and
    `x-lmgw-reasoning-effort` + `reasoning_effort` only when it reads
    `reasoning_effort` / `resolved_reasoning_effort` (the names llama-server
    fills from a request's `reasoning_effort`). A template whose only effort
    variable is its own `reasoning_strength` gets neither, plus a note saying
    lmgw does not set that variable — and, having nothing a request can
    change, it is `kind: fixed`, not a `toggle` whose switch is wired to
    nothing.
  - `thinking_types` *(rev 2026-11-05)*: the Messages `thinking` types the
    model takes, as an Anthropic catalog publishes them
    (`capabilities.thinking.types.<type>.supported: true`), every type it
    names, sorted — Anthropic's own order for the four it defines
    (`adaptive`, `between_tools`, `disabled`, `enabled`); a newer type is
    kept too. Only on an Anthropic route, the one that sends Messages' own
    `thinking` field; omitted when the catalog names none. `adaptive` is
    what "on" and an effort level go out as there, `enabled` what a budget
    goes out as, `between_tools` what an off goes out as on a model that
    takes it and not `disabled` (§5.6).
  - Absent as a whole ⇒ unknown (a cloud model with no catalog signal).
- `capabilities.tool_calls` — `kind`: `native` (lmgw returns structured
  `tool_calls`; every local row whose template renders `tools` in a syntax the
  marker table below names, every cloud model whose catalog says `tools`),
  `none` (template renders no tools;
  aux/audio rows), `text` when the template renders tools in a syntax that
  matches none of the known markers (`format: unknown`; llama-server may
  return such calls as prose) *(rev 3)* — or through an owner override. `--jinja` is on by default in the shipped build and lmgw's
  typed params never emit `--no-jinja`, so `params.jinja` does not enter this *(rev)*.
  A `--no-jinja` or `--chat-template` in a row's freeform args is not read
  for tool calls yet *(rev 2026-11-26)*; reasoning reads it (§3.2).
  `parallel`: true when the template loops over `tool_calls` (cloud: absent).
  `format`: the native syntax family the template renders, informational:
  `hermes-json` (`<tool_call>{json}</tool_call>`), `qwen-xml`
  (`<tool_call><function=…><parameter=…>`), `gemma` (`<|tool_call>call:name{…}`),
  `mistral` (`[TOOL_CALLS]`), `llama3` (`<|python_tag|>`), `lfm2`
  (`<|tool_call_start|>`), `gpt-oss` (`<|channel|>commentary to=`),
  `deepseek` (`<｜tool▁calls▁begin｜>`), `granite` (`<|tool_call|>`),
  `inkling` (`<|content_invoke_tool_json|>`, *rev 2026-11-24*: llama-server
  b12648 returned two structured calls in one turn for Inkling 2 Mini),
  `provider` for cloud, `unknown` when the template renders tools with none
  of these markers.
- `capabilities.structured_output` — `json_schema` / `json_object` booleans.
  Local llama-server: both true (grammar-backed `response_format`). Cloud
  OpenAI-protocol: from `supported_parameters` when the catalog lists them,
  else absent. Anthropic / Gemini upstreams: absent — lmgw drops
  `response_format` on those egress paths today, unchanged here.
  *(Changed 2026-10-22, structured-output design
  [2026-10-22-structured-output-design.md](2026-10-22-structured-output-design.md)
  §10: every egress translates the format now. Anthropic rows publish
  `json_schema` from `capabilities.structured_outputs.supported` and
  `json_object: false`; Gemini rows stay absent, their catalog says nothing
  per model. An explicit `false` is refused before any upstream call.)*
- `capabilities.context_editing` *(rev 2026-11-05)* — Anthropic's context
  management (`context_management` on `/v1/messages`) on this route, named
  apart because the Anthropic shape puts Anthropic's own
  `context_management` block beside lmgw's object (§2.2). Present only on an
  Anthropic-protocol chat route, the one that sends a Messages request's
  `context_management` on as written (gateway design §6.1); absent
  everywhere else, where the field is left out and named in
  `x-lmgw-params-ignored`. `supported`: the catalog's
  `capabilities.context_management.supported`, absent when it publishes
  none. `edits`: every key under that object whose `supported` is `true`
  and that lmgw sends on (`clear_thinking_20251015`,
  `clear_tool_uses_20250919`, `compact_20260112`, or a newer one), sorted;
  omitted when none. *(changed 2026-11-05: a compaction edit was left out
  while the egress refused it; the egress now sends it and carries its
  `compaction` block back, gateway design §6.1.)* `compaction`
  *(rev 2026-11-05)*: the on-demand compaction types (`summarize`, or a
  newer one) of the catalog's `capabilities.compaction` whose `supported`
  is `true`, sorted; omitted when none (and when that block says
  `supported: false`).
- `capabilities.source` — `gguf+config`, `gguf+props+config` *(rev
  2026-11-24: a local chat row whose llama-server has said what its chat
  template takes, §3.7)*, `catalog`, `config` (aux, audio and
  image rows, where there is no GGUF signal to read — an image row's
  `files`/`args`/`modes`/`edit` are the whole story *(rev 2026-09-21)*),
  `owner` (a per-model override, §7).
- `notes` — plain-language, per model, generated from the same facts. Every
  sentence must be true for *this* alias; no generic boilerplate (that lives
  in `lmgw.notes`). The reasoning-trace sentence branches on
  `reasoning_format` *(rev)*: `none` ⇒ "thoughts stay inside
  `message.content`"; `deepseek-legacy` ⇒ "`<think>` tags stay in content and
  the text is also copied to `reasoning_content`"; `auto`/`deepseek`/unset ⇒
  the `reasoning_content` sentence.

### 2.2 Anthropic shape

Same objects with the Anthropic top level (`type: "model"`, `display_name`,
`created_at`) plus the Anthropic SDK's typed names as **aliases**
*(rev)*: `max_input_tokens` (= `context_length`) and `max_tokens`
(= `max_output_tokens`); `max_output_tokens`, `context_window`, `notes`,
`pricing` and the list-level `lmgw` object are identical to the OpenAI shape.
`capabilities` is the OpenAI shape's object, unchanged, **plus** Anthropic's
ten `{feature: {supported}}` blocks merged into it (§2.2.1), so an agent
still reads one contract whichever SDK it holds, and Anthropic's schema, which
requires the ten blocks, is met; an eleventh, beta `compaction`, is beside
them *(rev 2026-11-05)*. The key sets do not overlap (lmgw's
`structured_output`/`reasoning`, Anthropic's `structured_outputs`/`thinking`),
and extra keys are safe: Anthropic's `ModelCapabilities` takes unknown keys,
and both SDKs' model types accept unknown fields (the existing
`pricing`/`context_length` already rely on that). A model whose facts could
not be read has no `capabilities` in either shape (Anthropic's field is
optional and nullable).

#### 2.2.0 Paging *(rev 2026-11-12)*

The Anthropic shape of `GET /v1/models` pages as Anthropic's own list does
(`server/models_page.rs`). `limit` is an integer from 1 to 1000, default 20;
`after_id` answers the page immediately after that id in the list's order,
`before_id` the page immediately before it. The answer holds `data`,
`has_more` (more entries exist in the direction of travel: beyond the page for
`after_id` and for the first page, before it for `before_id`), `first_id` and
`last_id` (the page's first and last id, `null` for an empty page) and the
`lmgw` block. The order is the name order of `exposed_entries`, the same on
every call, so `after_id = last_id` walks the whole list and `before_id =
first_id` walks back. Anthropic's reference is silent on three cases, which
are a 400 `invalid_request_error` in the Anthropic error envelope: a `limit`
that is not an integer in 1 to 1000, `after_id` together with `before_id`, and
a cursor id that is not in the list (the message names it). The OpenAI shape
has no paging and ignores these parameters.

Not yet: Anthropic's `lifecycle` filter is not served, and the list is in
name order where Anthropic lists the most recently released models first.

#### 2.2.1 Anthropic's blocks, mapped from lmgw's facts

Built by `capabilities::anthropic_blocks` from the same `ModelCapabilities`
the OpenAI shape publishes, nothing else. The rule for every block:
`supported: true` only when a `/v1/messages` request that uses the feature,
sent to lmgw for this model, really works: lmgw translates it, or passes it
through to an upstream that does it. Anthropic's schema has no "unknown", so
whatever lmgw does not serve yet, or does not know, is `false`; lmgw's own
fields beside the blocks keep "absent means unknown". A model whose
`endpoints` lack `/v1/messages` (embedders, audio, image rows) is `false` in
every block. The mapping is the inverse of how the catalog reads an
Anthropic upstream's blocks (§4).

| Block | `supported: true` when | Why |
|---|---|---|
| `batch` | never yet | lmgw serves no `/v1/messages/batches` yet. |
| `citations` | never yet | *(rev 2026-11-06)* A `document` or `search_result` block reaches an Anthropic route as written and an answer's citations come back to a Messages client (gateway design §6.1, "Citations"), but lmgw does not read the catalog's `citations` block yet, so it cannot say per model. |
| `code_execution` | never yet | A server tool; the ingress refuses every tool without `input_schema` yet. |
| `compaction` *(rev 2026-11-05)* | `capabilities.context_editing` is present (an Anthropic route) and its `compaction` names a type | On-demand compaction (the top-level `compaction`, beta `compact-2026-09-04`) goes to an Anthropic route as written and its `compaction` block comes back as Anthropic wrote it (gateway design §6.1). Not gated on `context_editing.supported`: it is a field of its own. `summarize`: `context_editing.compaction` names it. The catalog reads Anthropic's `capabilities.compaction`, which Anthropic lists under the beta flag, so the catalog fetch sends it. |
| `context_management` | `capabilities.context_editing` is present (an Anthropic route) and its `supported` is `true` *(rev 2026-11-05: was "not `false`", which said yes where the catalog said nothing)* | Only an Anthropic route sends a request's `context_management` on, as written (gateway design §6.1); every other route leaves it out and names it in `x-lmgw-params-ignored`. Unpublished is `false`, as for the thinking types. `clear_thinking_20251015` / `clear_tool_uses_20250919`: `context_editing.edits` names it, as the provider's catalog published it per model; unknown is `false`. `compact_20260112` *(rev 2026-11-05: was never, while the egress refused a compaction edit)*: `context_editing.edits` names it; the edit goes out as written and its `compaction` block comes back through the IR (`ContentPart::Compaction`). |
| `effort` | `reasoning.kind` is `levels` | `output_config.effort` becomes the IR's effort, rendered per protocol (§5.3). Each of `low`, `medium`, `high`, `xhigh`, `max`: `reasoning.levels` contains it. |
| `image_input` | `vision` is `true` | The ingress takes `image` blocks (base64 and URL sources). |
| `pdf_input` *(rev 2026-11-06: was never)* | `capabilities.context_editing` is present (an Anthropic route) and `input_modalities` names `pdf`, which the catalog sets from Anthropic's `pdf_input` | A `document` block (base64, URL or Files API source) reaches an Anthropic route as the client wrote it (gateway design §6.1, "Anthropic blocks lmgw does not model"); every other route is sent none of it and names it `content.document`. |
| `server_tools` (+ `code_execution`, `web_search`) | never yet | As `code_execution`: server tools are refused before any upstream sees them, on every protocol. |
| `structured_outputs` | `structured_output.json_schema` is `true` | The ingress reads `output_config.format` (and the older `output_format`) of type `json_schema`. |
| `thinking` | the model reasons: `reasoning.kind` is `toggle` or `levels`, or `fixed` with `enabled: true` | Thinking reaches the client as `thinking` blocks. Every type below is `false` when this is. |
| `thinking.types.adaptive` | An Anthropic route (`reasoning.control` names `thinking`): `reasoning.thinking_types` names `adaptive` *(rev 2026-11-05)*. Elsewhere: `reasoning.enabled` is `true`, or "on" reaches the model through `chat_template_kwargs.enable_thinking` (a local row) | Adaptive is lmgw's bare "on" (§5.2), which an Anthropic route renders as type adaptive: the model's own published types decide there, and unpublished is `false`. OpenAI-protocol and Gemini routes have no spelling for a bare "on" (§5.3), so there it works only where the model thinks by default. |
| `thinking.types.enabled` | An Anthropic route: `reasoning.thinking_types` names `enabled` *(rev 2026-11-05)*. Elsewhere: `reasoning.control` names `x-lmgw-reasoning-budget` | The budget form needs the budget to reach the model: a Gemini route (`thinkingBudget`), or an Anthropic route, which forwards the form as written, for a model whose catalog says it takes it. A local row's llama-server ignores the budget (§5.3). |
| `thinking.types.disabled` | `reasoning.can_disable` is `true` (on an Anthropic route the catalog's `thinking.types.disabled`) | A cloud off the model cannot take is fitted (§5.6), not honoured. |
| `thinking.types.between_tools` | An Anthropic route: `reasoning.thinking_types` names `between_tools` *(rev 2026-11-05)*. Elsewhere: never | The Messages ingress reads the type into the IR as an off spelled `between_tools` (§5.1); an Anthropic route sends it as written, so the model's own published types decide there, and unpublished is `false`. Every other route sends its own off instead and names `between_tools` in `x-lmgw-reasoning-ignored`. Earlier this block followed `reasoning.preserve_history`, which is a different thing. |

`GET /v1/models/{id}` — 404 in the caller's error dialect when the id is not
exposed. The id may contain `/` (`kilo/anthropic/claude-sonnet-5`): axum
`/{*id}` capture.

## 3. Deriving local-model capabilities

### 3.1 Template signals (new, `gguf::TemplateSignals`, pure text heuristics)

Computed from `tokenizer.chat_template`, or from the row's
`chat_template_file` when set — that file wins, as it does for llama-server.

| Signal | Rule |
|---|---|
| `thinking_markers` | template contains any of `<think>`, `<\|channel>thought`, `<\|thinking\|>`, `[THINK]`, `<reasoning>`, `<\|inner_monologue_start\|>`, or renders `reasoning_content` |
| `enable_thinking_var` | references `enable_thinking` |
| `enable_thinking_default` | `enable_thinking \| default(false)` / `default(true)` → that; an `enable_thinking is undefined or … is true`-style guard → true; else unknown |
| `reasoning_effort_var` | references `reasoning_effort` or `reasoning_strength` |
| `effort_levels` | every quoted literal (single or double quotes) compared against `reasoning_effort` / `resolved_reasoning_effort` (`==`, `!=`, `in (…)`, `not in (…)`, `default('…')`), filtered to the canonical vocabulary, sorted canonically. `none` is never a level. *(rev 2026-11-24)* Also the keys of the template's own table of levels: a `{% set X = {…} %}` mapping keyed by effort words alone (`none` or not among them), at least two of them levels, in a template that reads an effort variable. Inkling 2 compares the variable with no literal and looks the level up in such a table (`effort_map = {"none": 0.0, "minimal": 0.1, …}`). |
| `effort_default` | the literal in `reasoning_effort \| default('…')`. *(rev 2026-11-24)* Where the template falls back to a number of its table of levels (Inkling 2: `… else 0.9`), the first level, in canonical order, the table gives that number (`high`). |
| `preserve_thinking_var` | references `preserve_thinking` |
| `tools_var` | references `tools` as a variable (`if tools`, `for tool in tools`, `tools is`, `tools \|`) |
| `parallel_tool_calls` | loops over `tool_calls` (`for … in ….tool_calls`) |
| `tool_call_format` | first marker match from the table in §2.1 |

Live-verified on 2026-09-17 through lmgw: gemma4-e4b (`--reasoning off`) thinks
when the request carries `chat_template_kwargs: {"enable_thinking": true}`;
qwen3.5-4b (`--reasoning on`) stops thinking with `{"enable_thinking": false}`.
So a configured `off`/`on` is a default, not a cap — `toggle`/`levels` is the
right kind for both rows of a `-reason` pair.

Verified against the 25 distinct templates on this box on 2026-09-17 (ten of
them are checked in under `crates/lmgw-core/tests/fixtures/chat_templates/`):
Qwen3.8 yields `levels = [low, medium, high, xhigh]`, `default = xhigh`,
toggle var, `<think>`, `qwen-xml`, parallel; Qwen3.5/3.6 the same minus
effort; gemma4 `enable_thinking` default false (a signal only: llama-server
never lets it apply, so an unconfigured gemma4 row is on, §3.2 rev
2026-11-26), `<|channel>thought`, `gemma`;
DeepSeek V4 Flash toggle + `<think>`; Cohere North `reasoning_effort` only as
`== "none"` → `levels = []` ⇒ treated as `toggle`; gemma3 / medgemma /
qwen2vl nothing ⇒ `fixed`, `enabled: false`, `tool_calls.kind: none` unless
`tools_var`.

These are heuristics over Jinja text. Runtime truth stays available: when the
model's container is up, llama-server `/props` reports `chat_template_caps`
(`supports_tools`, `supports_parallel_tool_calls`,
`supports_reasoning_effort`, `supports_preserve_reasoning`) and
`modalities {vision, audio, video}`. `/v1/models` does not read it (the
answer must not depend on a container being up), but `lmgw__local_model_test`
reports both and names any disagreement *(rev — pulled forward from
follow-ups; the dashboard model page is still a follow-up)*.
*(rev 2026-11-24)* The answer still does not depend on a container being up,
and it now follows the server where the server spoke: the last `/props`
answer about a row's template is remembered after its container stops
(§3.7).

### 3.2 Reasoning kind for a local row *(rev: folds in budget and kwargs; rev 3: only a control a request can reach counts)*

```
markers      = thinking_markers || enable_thinking_var || reasoning_effort_var
kwargs_on    = params.chat_template_kwargs["enable_thinking"] as bool   // Option
configured_on =                                      // rev 2026-11-26 (2): typed and
    if budget in effect == 0                     → Some(false)   // freeform, in argv order
    else the last writer of enable_thinking on the argv lmgw renders:
         --reasoning on|off (typed, then a freeform -rea / --reasoning),
         then chat_template_kwargs.enable_thinking (rendered after --reasoning)
effective_on = configured_on.unwrap_or(markers)     // rev 2026-11-26: the engine's rule;
                                                    // enable_thinking_default decides nothing
default_effort = params.reasoning_effort            // fold_reasoning_effort() already
                 .or(effort_default)                 // merged kwargs.reasoning_effort in

// rev 3: llama-server fills `reasoning_effort` / `resolved_reasoning_effort`
// from a request and nothing else, so a template reading only its own
// `reasoning_strength` has no request-reachable effort at all.
settable_effort = effort_var_names ∩ {reasoning_effort, resolved_reasoning_effort} ≠ ∅

kind =
    if !markers                                   → fixed, enabled=false
    else if settable_effort && !effort_levels.is_empty()
                                                  → levels, enabled=effective_on,
                                                    default=default_effort,
                                                    can_disable=enable_thinking_var
    else if enable_thinking_var || settable_effort
                                                  → toggle, enabled=effective_on,
                                                    can_disable=enable_thinking_var
    else                                          → fixed, enabled=(reasoning_budget != 0)
                                                    (nothing a request can turn; the note
                                                    says budget 0 is the only brake)
budget_tokens    = params.reasoning_budget.filter(|b| *b > 0)
preserve_history = params.reasoning_preserve
                   .or(params.chat_template_kwargs["preserve_thinking"] as bool)
                   .or(preserve_thinking_var.then_some(true))
```

`params.reasoning == "off"` on a `levels` template is still `levels` with
`enabled: false` — the request can turn it on (`x-lmgw-reasoning: on`), which
is exactly what the consuming spec's `kind` is meant to convey.

**The unconfigured default is the engine's** *(rev 2026-11-26)*. Until this
revision `effective_on` was `configured_on.or(enable_thinking_default)
.unwrap_or(markers)`, so a Gemma 4 row with `reasoning` unset published
`enabled: false` and "Reasoning is OFF by default". Measured on a CI build of lmgw
with llama.cpp b12767, on gemma-4-12b-it-qat and nemotron-3.5-bolt-e4b,
`reasoning` unset, no reasoning control in the requests: 12 of 13 and 6 of 6
answers carried `reasoning_content` while `/v1/models` said off;
`x-lmgw-reasoning: off` switched it off. The decision: publish what the engine
does. What lmgw sends to llama-server is unchanged, and no row gets
`--reasoning off`.

The engine's rule, read at llama.cpp b12648 and b12767
(`tools/server/server-context.cpp`, where the chat template params are
populated):

```
template_supports_thinking = params_base.use_jinja
                             && common_chat_templates_support_enable_thinking(tmpls)
enable_thinking            = params_base.enable_reasoning != 0 && template_supports_thinking
```

- `enable_reasoning` is `-1` for `--reasoning auto` (the default), `1` for
  `on`, `0` for `off`; `on`/`off` also put `enable_thinking` into the
  default template kwargs (`common/arg.cpp`). `--reasoning-budget` does not
  touch it: a budget of 0 leaves `enable_thinking` true and the budget
  sampler ends the trace at once, so 0 stays `enabled: false` here.
- `use_jinja` is on by default in llama-server, and lmgw's typed params
  never pass `--no-jinja`. A row's freeform args can *(rev 2026-11-26, 3)*:
  the last of `--jinja` / `--no-jinja` there being `--no-jinja` publishes
  `fixed`, `enabled: false`, with a note that llama-server then renders no
  chat template and hands the model no switch. A freeform `--chat-template`
  (or an unhoisted `--chat-template-file`) makes the server render a template
  lmgw does not read yet: the published reasoning stays the one read from the
  model file's template (or the row's `chat_template_file`), and a note says
  so. Beside `--no-jinja` (`--no-jinja --chat-template chatml` is the pair
  llama-server's own startup error suggests) the server still renders no
  template: it formats the turns in the built-in format it matches to that
  template, and the row's one reasoning note says so. Not read yet: the same
  switches for tool calls (§2.1), and the
  environment spellings `LLAMA_ARG_JINJA` / `LLAMA_ARG_CHAT_TEMPLATE` in a
  row's extra run args. An ik row with `jinja: false` cannot be told from an
  official one (`false` renders no flag, which is jinja on there); see
  below.
- `common_chat_templates_support_enable_thinking` (`common/chat.cpp`) renders
  one user message with `enable_thinking: true` and returns the result's
  `supports_thinking`. That is set by the family's specialised parser where
  the template matches one (`common/parsers/*.cpp`: true for Gemma 4, gpt-oss,
  DeepSeek V3.2/V4, Kimi, LFM2, Ministral 3, MiniMax M3 and others, false for
  GigaChat V3 and TranslateGemma), else by the differential analysis
  (`common/chat-diff-analyzer.cpp`): the template renders an assistant
  message's `reasoning_content` between markers, or its generation prompt
  gains a start marker or loses an end marker when `enable_thinking` flips
  from false to true, or one of its named workarounds applies (old Qwen
  `content.split('</think>')`, Granite 3.3, Nemotron Nano v2).
- The value is handed to every render (`{"enable_thinking", …}` in
  `common_chat_template_direct_apply_impl`), so a template's own
  `enable_thinking | default(…)` never applies.
- Per request (`tools/server/server-common.cpp`): the merged
  `chat_template_kwargs.enable_thinking` (the row's kwargs, then the
  request's) replaces it both ways, and `reasoning_effort: "none"` sets it
  false. That is the `x-lmgw-reasoning` path of §5.3, unchanged.

**The row's switch is the one the engine ends up with** *(rev 2026-11-26,
2)*. `common/arg.cpp` parses the argv in order: `-rea`/`--reasoning` on and
off (its words: `on`, `enabled`, `true`, `1` and `off`, `disabled`, `false`,
`0`; `auto` and `-1` write nothing) set `enable_reasoning` and write
`enable_thinking` into the default template kwargs, and
`--chat-template-kwargs` writes the same map, so the later of the two decides.
`--reasoning-budget` has that one spelling. The argv lmgw renders
(`runtime::argv`) has the typed flags first, `--reasoning` before
`--chat-template-kwargs`, then the freeform args ("Extra llama-server flags"),
a freeform flag whose key a typed one took dropped. The loader hoists the long
`--reasoning`, `--reasoning-budget`, `--chat-template-kwargs` and
`--chat-template-file` into typed params; the short `-rea` stays freeform.
`capabilities::row_switches` reads the argv `runtime::argv::chat_row_argv`
assembles through the same functions as `render_llama_args` (a test pins the
two token for token), the way llama-server's parser reads it: `_` as `-` in a
`--` argument, no `--flag=value` spelling, a flag that takes a value taking
the next argument whatever it is. So a row with `-rea off` in its freeform
args publishes off and its note says "(-rea off in the extra llama-server
flags)". A reasoning flag there llama-server will not start with (an `=`
spelling such as `-rea=off`, no value, a word or number it does not take,
kwargs that are not a JSON object) is published as if it were not there, and
a note names it and why; so is an `enable_thinking` kwarg that is not a
boolean, with which the server answers every request that does not set
`enable_thinking` itself with 400. Until this revision the freeform args were not read, and
`reasoning` beat the kwarg. Two configured combinations publish differently
now: `reasoning: on` with `chat_template_kwargs.enable_thinking: false` is off
(was on), and `reasoning: off` with the kwarg `true` is on (was off), because
the kwarg is rendered later and llama-server takes it; the notes of such a row
say so ("The row sets thinking both ways: llama-server reads
chat_template_kwargs.enable_thinking false after --reasoning on, and the later
one decides."). Open question: whether
the model editor should say so when a row sets both and they disagree.
Not read yet: llama-server's environment spellings (`LLAMA_ARG_REASONING`,
`LLAMA_ARG_THINK_BUDGET`) that a row's extra run args could set.

The same expression and test since b8287 (`--reasoning` replaced
`params_base.reasoning_budget != 0` in it) and b8227 (before it the test
rendered the prompt with `enable_thinking` false and true and compared). In
b8226 to b8286 a row with `--reasoning-budget 0` was off in the template
itself; published the same either way. ik_llama.cpp computes the same
expression with the same test (`examples/server/server-context.cpp`,
`common/chat.cpp`, read at 7ff619c and 479a41aa), so its rows follow the
same rule; its `use_jinja` is off unless the row passes `--jinja`, and the
derivation does not know a row's engine yet, so an ik row without `--jinja`
is published as if its template were rendered (as its tools are, §3.4).

`markers` is lmgw's stand-in for the support test. They can differ in three
ways; none of the 34 local rows checked falls in any of
them (2026-11-26, templates read from their GGUF headers):

- **Gap 1.** A template that reads `enable_thinking` (or an effort variable)
  and renders no trace the analysis finds (the variable only changes a
  sentence in the middle of the prompt): lmgw publishes on, the engine
  renders it with `enable_thinking` false. No such template is known: one
  whose prompt changes at the generation tail when the switch flips is
  caught by the analysis. Not mirrored yet; mirroring would mean copying
  the engine's family table, and for the only class seen (Gemma 4) its
  parser says true.
- **Gap 2.** A family whose specialised parser says `supports_thinking: true`
  while the text has none of lmgw's markers (LFM2, Ministral 3): lmgw
  publishes `fixed` off, the engine renders `enable_thinking` true into a
  template that does not read it. This is **not** the class of error that
  started this revision: the non-thinking variants (LFM2-1.2B,
  Ministral-3-8B-Instruct-2512) read no switch and carry no marker, so
  nothing reaches the model and it does not think, which is what lmgw
  publishes; the thinking variants (LFM2.5-1.2B-Thinking,
  Ministral-3-8B-Reasoning-2512) carry `<think>` / `[THINK]`, which lmgw
  sees. Left as is.
- **Gap 3.** An ik row without `--jinja` (above). ik_llama.cpp switches jinja
  on by itself for the `lfm2` and `lfm2moe` architectures
  (`examples/server/server-context.cpp:331-335` at 479a41aa), so the gap is
  every other ik row without the flag. Not read yet: the builder does not
  know a row's engine; `capabilities::exposed` resolves the row's image, and
  telling an ik preset from it (with `jinja` and the arch) would close it
  for reasoning and tool calls together.

No engine output names the value: `/props` at b12648 and b12767 has no
thinking field (`chat_template_caps` carries `supports_preserve_reasoning`
and `supports_reasoning_effort` among its booleans; `default_generation_settings`
carries sampling parameters and no reasoning switch), and the only line that
states it, `SRV_TRC("chat template, thinking = %d")` in
`server-context.cpp`, is logged at TRACE, above llama-server's default
verbosity. So no remembered answer (§3.7) decides `enabled`; one reaches it
only through the effort signals `with_server` folds in.
`enable_thinking_default` stays a template signal in `/api` model reads.

Open question *(2026-11-26)*: a row that sets both `reasoning` and
`chat_template_kwargs.enable_thinking` with different values publishes the
kwarg's value since rev 2026-11-26 (2), as llama-server takes it; before, lmgw
published the `reasoning` value. Whether the model editor should flag the
combination, or one of the two settings should go, is undecided.

### 3.3 Modalities for a local row *(rev: explicitly configured projector only)*

- `text` always in, `text` always out.
- llama-server started with `-m <path>` does **not** scan the directory for a
  projector (`--mmproj-auto` is the `-hf` manifest path). The projector in
  use is therefore exactly the configured one: `params.mmproj_path`, else a
  `--mmproj <path>` in the row's freeform `args` (argv.rs leaves the flag to
  `args` when the field is unset). No projector ⇒ `["text"]`, plus — when a
  sibling `*mmproj*.gguf` sits next to the weights — a note that a projector
  exists but is not configured.
- Read the projector's header (cached, §3.5): `clip.has_vision_encoder` →
  `image`, `clip.has_audio_encoder` → `audio`. `ModelSummary` gains
  `has_vision_encoder` / `has_audio_encoder` (`Option<bool>` — absent key ≠
  false; a projector with neither key but a `clip.vision.*` block counts as
  vision, as llama.cpp's loader does). An unreadable projector ⇒ modalities
  omitted + note.

### 3.4 Tools, structured output

`tool_calls.kind = native` iff `tools_var`; `parallel` from the template.
`structured_output = {json_schema: true, json_object: true}` for every local
chat row (llama-server grammar).

### 3.5 GGUF summary cache

`/v1/models` must stay cheap: 23 local rows × a header read that walks the
tokenizer arrays is tens of MB of I/O per call. `AppState` gets
`gguf_cache: GgufSummaryCache` keyed by absolute path, validated by
`(len, mtime)` on every hit; `summarize_cached(path)` runs the read on
`spawn_blocking` (one task per row; the blocking pool absorbs a cold start).
Errors are **not** cached and yield absent capabilities plus a note naming
the file — never a 500. Projectors go through the same cache.
`modelinfo::summarize` switches to it; `vram::plan` may (out of scope).

### 3.6 Aliases onto local rows *(rev)*

`Snapshot::exposed_models` lets an alias shadow a local row of the same name
and tags it `alias`. When an alias resolves to an `UpstreamKind::LlamaServer`
upstream, its capabilities are derived from the backing local row (looked up
by `upstream_model_id`) exactly as in §3.2–3.4, with `param_overrides`
(including `max_tokens` and, after §5, `reasoning`) applied over the row's
defaults. `AudioCpp`-kind aliases derive from the audio row.

### 3.7 What the row's llama-server said about its template *(new 2026-11-24, owner-approved)*

**Why.** The text rules of §3.1 lag every template they have not seen.
Inkling 2 Mini was published with `tool_calls.kind: text`, format `unknown`
and a `toggle` without levels, while its llama-server (b12648) returned two
structured tool calls in one turn and took six effort levels. The server
renders the template and says what came of it in `GET /props`; lmgw read
that at every start and used it for nothing `/v1/models` publishes, because
the answer went with the container.

**The rule.** The template's part of a chat container's last `/props` answer
is kept after the container stops: `chat_template_caps`' booleans, and from
builds that send them (b12648) `reasoning_effort_levels` and
`reasoning_effort_rejected`, with the build that said so
(`llama_facts::TemplateSaid`). In memory on the state and in the store
(migration 0116, one line per model id, which goes with its row when the row
is deleted or renamed), so it holds across a restart of lmgw. Taken for the
one container that settled, after its start or climb, and after a local
model test read its `/props` again (`llama_facts::remember`). One line per
row is the base weights' answer: a ladder rung that loads another file than
the row's own is not remembered. A container boot adopted is not remembered
either (see below). `/v1/models` then answers the same whether or not the
model runs, as before, and by the server's word from the row's first start
on.

**Keyed, not reset.** An answer belongs to the chat template in effect (the
row's `chat_template_file`, else the one in the weights' header), the image
in effect and the row's own arguments (`llama_facts::template_key`); the
weights, context, slots, projector and reasoning defaults change nothing the
template's booleans say and are out. The key is the **started** container's:
worked out once per start from the template as it is when the start begins,
read ahead of the container's own read and without holding the start up, and
kept on its registry entry (`LlamaEntry::template_key`). An edit of the
template file or the weights' header while the container runs changes the
key `/v1/models` looks up, never the one the answer is filed under, so a
container still running a previous configuration never answers for the new
one. A container boot adopted after lmgw was down has no such key: what its
template was at its start is not known, so nothing it says is remembered
until the row starts again (its stored line from before still reads where
its key matches). A row edited to another key keeps its line until its next
start replaces it and is published from the text meanwhile. A rebuilt image
under the same tag is not detected; the row's next start reads the answer
again.

**How it enters the derivation** (`capabilities::with_server`, over the
signals of §3.1, before §3.2–§3.4 judge them):

| Server said | Effect |
|---|---|
| `supports_tools: true` | `tools_var`; `tool_calls.kind: native` even where no marker of §2.1 matched (`format: unknown`): the server has the parser lmgw's table lacks. |
| `supports_tools: false` | `tool_calls.kind: none`, whatever the text names. This boolean decides what llama-server does with a request's tools (the template's syntax, or its generic prompt-injected format), so it wins both ways. |
| `supports_parallel_tool_calls` | `tool_calls.parallel`. |
| `supports_reasoning_effort: true`, or a level in `reasoning_effort_levels` | A request's `reasoning_effort` reaches the template (the effort controls are published), and the levels it took are **added** to the ones the text names. Added, not put in their place: the server lists two levels that render alike once, under the later name (Qwen3.8 folds `high` into `xhigh` and lists `xhigh`; Inkling 2's `xhigh` and `max` are one number and it lists `max`). |
| a level in `reasoning_effort_rejected` | Taken out of the levels (Qwen3.8: `minimal`, `max`), and the text's default with it when it names that level (the row's own setting stays). |
| `supports_reasoning_effort: false` | Nothing. The boolean decides nothing in llama-server, which hands the variable to the template either way, and what the text saw compared against it stands. `lmgw__local_model_test` still names the disagreement. |
| `reasoning_effort_levels` sent at all | An off also goes out as `reasoning_effort: "none"` (§5.3; *rev 2026-12-10*, before only where the list names `none`): the server reads it by this list, and where the list does not name `none` it takes the level out of the render, its own `--reasoning-effort` too (llama egress design §7). |
| `none` in `reasoning_effort_levels` | That `none` reaches the template as a level, and the row's note says so. `can_disable` stays the template's `enable_thinking`: at its lowest effort Inkling 2 Mini still thought, only less. |

`capabilities.source` is `gguf+props+config` for a row published this way.
`preserve_history`, the modalities and the context stay §3.2's and §3.3's:
the row and its projector's header say them without a start.

`lmgw__local_model_test` remembers what its live `/props` read says before
it derives the row, so it compares the server with what `/v1/models`
publishes from that read on: tool calls and effort levels no longer
disagree, and what it lists is what lmgw keeps publishing against the
server's word (an effort no beside levels the text names, `preserve_history`,
a modality).

## 4. Cloud catalogs (`catalog::ModelInfo` grows; the Anthropic arm is split off the OpenAI one) *(rev)*

| Field | OpenAI-protocol catalog (fields exist in the Kilo/OpenRouter shape; a stock `api.openai.com` publishes none of them) | Gemini `models.list` | Anthropic `models.list` |
|---|---|---|---|
| `max_output_tokens` | `top_provider.max_completion_tokens` | `outputTokenLimit` | `max_tokens` |
| `context_length` | as today | `inputTokenLimit` | `max_input_tokens` (new; `context_window` kept) |
| `input_modalities` | `architecture.input_modalities` | absent | `[text, image]` when `capabilities.image_input.supported`; `[text]` when the key is present and false; absent otherwise |
| `output_modalities` | `architecture.output_modalities` | absent | `[text]` when `capabilities` is present |
| `task` | `embedding` when `output_modalities == [embedding]`, else `chat` | `embedContent` in `supportedGenerationMethods` ⇒ `embedding`; `generateContent` ⇒ `chat`; neither ⇒ `chat` with a note that lmgw has no route to it (`bidiGenerateContent` is a live-session API) | `chat` |
| `reasoning` | `supported_parameters ∋ reasoning \| reasoning_effort` ⇒ supported. `opencode.variants` keys (minus `none`) ⇒ kind `levels`, `can_disable = variants ∋ none`; supported without variants ⇒ `toggle`. No `enabled`, no `default`. Not supported ⇒ absent (not `fixed/false` — the catalog does not say the model cannot reason, only that no parameter controls it) | `thinking: true` ⇒ `toggle`, no `enabled`, no `can_disable` (Gemini 2.5 Pro refuses budget 0; the catalog does not say which do); `thinking` absent/false ⇒ `fixed`, `enabled: false` | `capabilities.thinking.supported` ⇒ `levels` from `capabilities.effort.<level>.supported`; no `enabled`; `can_disable` from `thinking.types.disabled.supported` and `thinking_types` from the types that say `supported: true` *(rev 2026-11-05)*; `thinking.supported == false` ⇒ `fixed`, `enabled: false` |
| `tool_calls` | `supported_parameters ∋ tools` ⇒ `native`, `format: provider` | `native` for `generateContent` models | `native` |
| `structured_output` | `response_format` / `structured_outputs` ∈ `supported_parameters` | absent | absent *(2026-10-22: `json_schema` from `capabilities.structured_outputs.supported`, `json_object: false` — structured-output design §10)* |
| `context_editing` *(rev 2026-11-05)* | absent | absent | `capabilities.context_management`: its `supported` and the edit types under it that say `supported: true` (§2.1) |
| `source` | `catalog` | `catalog` | `catalog` |

A field the catalog does not publish is **absent**, never defaulted. Gemini's
catalog says nothing about modalities; the model-name hints (`-tts`,
`-image`, `native-audio`) are not promoted to facts — the note says "the
provider catalog does not state input modalities".

*(rev 2026-10-14, decision-models design §6.2)* The OpenAI-protocol `task`
row has grown: an entry whose `output_modalities` name no `text` takes the
task of the first of `decisions` → `decision`, `rerank` → `rerank`,
`speech` → `tts`, `transcription` → `asr`, `image` → `image_generation`,
`video` → `video_generation` it names; `[embedding]` and OpenRouter's
`[embeddings]` stay `embedding`, and everything else with stated outputs is
`chat`. The catalog of an `openai` upstream of kind `generic` is read with
`?output_modalities=all` (per-upstream `catalog_all_modalities`), without
which OpenRouter lists none of those non-text models. A cloud
`image_generation` or `video_generation` entry publishes no `endpoints`,
with a note: no lmgw route is verified to reach it (OpenRouter documents
`POST /images` and `POST /videos`).

*(rev 2026-10-02, realtime live run 3 D1)* **One exception, for `task` on
the OpenAI protocol.** A stock `api.openai.com` list states no modalities at
all, so every entry was `chat`: `gpt-4o-mini-tts` and
`gpt-4o-mini-transcribe` advertised the chat routes and `/v1/realtime`, and
a realtime session, the realtime settings' save and the Chat's
transcription setting refused them as the speech models they are. When an
OpenAI-protocol entry states no output modalities (`ModelInfo.task` is then
`None`, and the dashboard's catalog table shows none), its task is what
OpenAI's naming says (`capabilities::task::by_name`): `tts` as a word of the
name (`tts-1`, `tts-1-hd`, `gpt-4o-mini-tts`) ⇒ `tts`; `transcribe` in it or
a word starting `whisper` (`whisper-1`, `distil-whisper-…`) ⇒ `asr`; an
OpenAI Realtime name (`gpt-realtime*`, `gpt-4o*-realtime*`) ⇒ `realtime`,
no endpoints — never a chat model; anything else `chat`. A note says the
name decided. The routes come from one table (`capabilities::task::endpoints`):
`/v1/audio/speech` for `tts`/`vdes`, `/v1/audio/transcriptions` for `asr`,
on the OpenAI protocol only. Gemini's hints stay unpromoted: its catalog
does state its methods.

The 5-minute catalog cache already exists; the new fields ride in it.

## 5. Reasoning control plane

### 5.1 IR

```rust
pub struct ReasoningControl {
    pub enabled: Option<bool>,     // None = leave the route's default
    pub effort: Option<String>,    // verbatim level
    pub budget_tokens: Option<i64>,
    pub between_tools: bool,       // an off spelled as Anthropic's between_tools (rev 2026-11-05)
}
// Params.reasoning: Option<ReasoningControl>
```

`between_tools` *(rev 2026-11-05)* is a spelling of off, not a fourth knob:
normalisation makes it `enabled = Some(false)`, and drops it from anything
that is not an off. A Messages client's `thinking: {type: "between_tools"}`
sets it, and so does the fit (§5.6). In a merge it goes with `enabled`: a
lower tier's spelling survives while the merged control is still an off
the higher tier did not turn on. It is not in the API mirror of the type
(alias overrides) yet.

`Params::with_defaults` merges `reasoning` **field-wise** *(rev)*: a client
that sets only `enabled` keeps the alias's `effort` default.

Normalisation to a total triple, applied once after all sources are merged
*(rev)*: `effort == "none"` ⇒ `enabled = Some(false), effort = None`;
`budget_tokens == Some(0)` ⇒ `enabled = Some(false), budget_tokens = None`;
`enabled == Some(false)` clears `effort` and `budget_tokens`. Every egress
maps the normalised triple, so no cell can contradict another.

### 5.2 Sources, precedence (highest first)

1. Headers: `x-lmgw-reasoning: on|off`, `x-lmgw-reasoning-effort: <level>`,
   `x-lmgw-reasoning-budget: <int>`. Parsed in `server.rs` into
   `RequestCtx.reasoning`, which the handlers merge field-wise over the parsed
   body. A malformed value (not on/off, not an integer) or a contradiction
   within the header tier (`x-lmgw-reasoning: on` with effort `none` or
   budget `0`) is a 400 in the caller's dialect naming the header *(rev)*.
2. Body, per dialect:
   - OpenAI chat: `reasoning_effort` (string); `reasoning` object
     (`{effort, max_tokens, enabled, exclude}` — OpenRouter shape);
     `reasoning_budget_tokens` / `thinking_budget_tokens` (llama-server
     shape). `reasoning_effort`, `reasoning_budget_tokens`,
     `thinking_budget_tokens` become modeled keys. The `reasoning` object is
     read for control but **stays in passthrough** *(rev)* so `exclude` /
     `max_tokens` still reach an OpenRouter-style upstream; egress rewrites
     its `effort`/`enabled` keys to the resolved control (§5.3) so the two
     cannot disagree. `chat_template_kwargs` stays passthrough; its
     `enable_thinking` key is read as a source at the same tier as
     `reasoning_effort`.
   - Anthropic messages: `thinking {type: enabled|adaptive|disabled|
     between_tools, budget_tokens}` and `output_config.effort`. *(rev
     2026-11-05)* `between_tools` is an off in Anthropic's spelling (§5.1);
     any other type, or a `thinking` without a string type, is a 400 naming
     it, never dropped. `thinking.display` is not a reasoning control: it
     rides on the IR beside it and goes only to an Anthropic upstream, inside
     a type that takes it (gateway design §6.1).
   - Responses: `reasoning {effort}`; on the native passthrough for
     `supports_responses` upstreams *(rev)* the header controls are injected
     into the forwarded body as `reasoning.effort` (the only control that API
     has), an off fitted to the model as in §5.6, the rest reported ignored.
3. Alias `param_defaults.reasoning`.
4. Nothing ⇒ `None`, egress emits nothing, the model's own configuration
   applies.

### 5.3 Egress rendering of the normalised triple

| Route | `enabled=false` | `enabled=true` alone | `effort=L` | `budget=N` |
|---|---|---|---|---|
| llama-server (`UpstreamKind::LlamaServer`, local rows) | `chat_template_kwargs.enable_thinking: false` and no `reasoning_effort` key at all *(rev 2: a live probe of the shipped build showed `reasoning_effort: "none"` does not switch thinking off there — that special case is newer than the build — and Qwen3.8's template raises on an unknown level; rev 2026-11-24: where the server's `/props` lists `none` among the efforts its template took (§3.7; Inkling 2, which reads no `enable_thinking`), `reasoning_effort: "none"` goes out beside the kwarg — the kwarg alone left such a model at its default effort; rev 2026-12-10: beside the kwarg to every server whose `/props` sent an effort list at all, since such a server then also takes its own `--reasoning-effort` default out of the render, which Qwen4's template raises on beside the kwarg, llama egress design §7)* | `chat_template_kwargs.enable_thinking: true` | `reasoning_effort: L` + `chat_template_kwargs.enable_thinking: true` (so a `--reasoning off` row honours it) | `reasoning_budget_tokens: N` — forwarded; whether the running llama.cpp build honours a per-request budget is the build's business (the shipped build did not in the probe), so `control` for local rows does not list the budget header |
| generic OpenAI-protocol upstream | `reasoning_effort: "none"` — fitted to the model (§5.6) | ignored ⇒ `enabled` | `reasoning_effort: L` | ignored ⇒ `budget` |
| Anthropic upstream | `thinking: {type: "disabled"}` — fitted to the model (§5.6); `thinking: {type: "between_tools"}` when the control is spelled so, with no effort beside it | `thinking: {type: "adaptive"}` | `thinking: {type: "adaptive"}`, `output_config: {effort: L}` | `thinking: {type: "enabled", budget_tokens: N}`; `max_tokens` raised to `N + 1024` when smaller (the API requires it) |
| Gemini upstream | `generationConfig.thinkingConfig.thinkingBudget: 0` — fitted to the model (§5.6): `thinkingLevel: "minimal"` unless known otherwise | ignored ⇒ `enabled` | `thinkingConfig.thinkingLevel: L` | `thinkingConfig.thinkingBudget: N` |

`chat_template_kwargs` on the llama-server route is an **object-level deep
merge** *(rev)*: the client's object (from passthrough) first, control keys
over it. This is a named step in the OpenAI egress, not the whole-key
`passthrough` rule (which would silently discard the client's object).
Likewise the passthrough `reasoning` object gets its `effort` / `enabled`
keys rewritten to the resolved control.

Values are passed verbatim — no vocabulary check in lmgw. A level the
template does not know is the template's business (Qwen3.8 raises; the
llama-server 400 comes back with its message), a level the provider rejects
is the provider's 400. `budget_tokens` on a current Anthropic model is
likewise the provider's 400 (they removed it) — the model's `levels` say
effort is the way, the notes say so too. *(rev 2026-11-05)* The reverse
holds for a model whose catalog publishes `thinking.types` without
`adaptive` (`reasoning.thinking_types`, §2.1): "on" and an effort level
still go out as type adaptive, and the provider's 400 comes back. The model's
notes say so. Rendering "on" as the budget form there is not built yet: it
needs a budget, and a request with only "on" names none, so lmgw would have
to invent one.

**Ignored controls** *(rev)*: computed in the **handler** by a pure function
`reasoning_ignored(protocol, upstream_kind, &control) -> Vec<&'static str>`
(the table's "ignored" cells) and stamped on the response as
`x-lmgw-reasoning-ignored: enabled,budget` next to `x-lmgw-fallback`. The
`Egress` trait signature does not change. An off the fit (§5.6) sent in
another form adds `enabled`. *(rev 2026-11-05)* An off spelled
`between_tools` on any route but an Anthropic one adds `between_tools`:
that route sends its own off, the nearest meaning, and the notes between
tool calls are not kept.

### 5.4 Anthropic `max_tokens` default *(rev)*

`egress/anthropic.rs` defaults `max_tokens` to 4096 when neither client nor
alias set one — a hidden cap the moment `/v1/models` publishes 64000 for the
same alias. The handler resolves the catalog's `max_tokens` for the route
(cached lookup, same call `/v1/models` makes) into `route.param_defaults`
before egress. When the catalog has none, 4096 stays as the last resort but
is surfaced: `x-lmgw-max-tokens-defaulted: 4096` on the response and a
`warn!` line. The same default applies to the Anthropic-shaped ingress'
required `max_tokens`? No — that field is required by the *client* dialect
and already parsed; only the egress default changes.

### 5.5 Responses API

`reasoning.effort` is finally read (`ingress/responses.rs`) and feeds the
same control; the agent loop in `agent.rs` inherits it through `Params`.

### 5.6 Fitting an off to a cloud model *(rev 2026-10-04)*

The `enabled=false` cells above are each protocol's own spelling of off, and
not every cloud model takes it. The Chat asks for off by itself — every voice
turn whose thread leaves reasoning alone (chat-voice design §8.5), realtime
the same (realtime §7.6) — so a model that refused it broke a conversation
nobody had configured reasoning for, including a cloud fallback under the
GPU hold. Probed through a dev gateway on 2026-10-04, one-line synthetic
prompts:

| Model | What it does with an off |
|---|---|
| `gpt-4.1-nano` | 400 "Unrecognized request argument supplied: reasoning_effort"; no `reasoning_effort` at all answers |
| `gpt-5-nano` | 400 "Unsupported value: 'reasoning_effort' does not support 'none' with this model. Supported values are: 'minimal', 'low', 'medium', and 'high'." |
| `gpt-5.4-nano` | takes `"none"` (0 reasoning tokens) |
| `gemini-flash-lite-latest` | 400 "Request contains an invalid argument." on `thinkingBudget: 0`; takes `thinkingLevel: "minimal"` (0 reasoning tokens), `"low"`, a positive budget, and no config |
| `gemini-flash-latest` | takes `thinkingBudget: 0` and thinks anyway (51 reasoning tokens); 400 "Thinking level MINIMAL is not supported for this model. Please retry with other thinking level." |
| `gemini-pro-latest` | the same refusal of `minimal` |
| `gemini-2.5-flash` | takes `thinkingBudget: 0` (0 reasoning tokens); 400 "Thinking level is not supported for this model." |

No Anthropic-protocol upstream was configured to probe.

**The rule.** An off on a cloud route (`UpstreamKind::Generic`) is fitted
before it goes out (`proxy/reasoning_fit`):

- a model that does not reason, or has no control to take, gets **no
  reasoning control**;
- a model that reasons and cannot stop gets **its lowest level**;
- a model that can stop gets the protocol's own off (the table above).

Decided, in this order, from:

1. **The model's capabilities**, as `/v1/models` derives them — the upstream
   catalog's entry (cached, the listing's own lookup) with the owner's
   override of an alias onto that model over it. `kind: fixed`, or
   `enabled: false` ⇒ no control. `can_disable: true`, or `none` among the
   levels ⇒ the off. `can_disable: false` ⇒ the lowest level, or no control
   when there are no levels. Levels without `none` ⇒ the lowest level — on
   the OpenAI protocol, where the levels are the values of the very control
   the off is one of, and on Gemini, whose off is a level anyway; not on
   Anthropic, whose off is a thinking type of its own that the effort levels
   say nothing about. A bare `toggle` settles nothing.
2. **What the provider said before** on this route (below).
3. **The protocol's default**: the off on OpenAI and Anthropic;
   `thinkingLevel: "minimal"` on Gemini, whose catalog says only *that* a
   model thinks — the current models cannot stop, and `minimal` is the least
   level there is.

*(rev 2026-11-05)* On an Anthropic route `can_disable` is the catalog's own
`thinking.types.disabled.supported` (§4), so step 1 settles the off wherever
the catalog publishes it: `true` ⇒ `thinking: {type: "disabled"}`, as
before; `false` ⇒ the lowest effort level (`thinking: {type: "adaptive"}`
with `output_config.effort` at it, `x-lmgw-reasoning-ignored: enabled`), or
no control on a model without levels, with no refused send first. Where the
catalog publishes no `types.disabled`, nothing changed: the off goes out, and
a refusal takes the path below.

*(rev 2026-11-05)* A model whose catalog names `between_tools` among its
`thinking_types` and does not say `can_disable: true` gets that type:
`thinking: {type: "between_tools"}`, bare. Anthropic documents it as Claude
Sonnet 5.5's lowest thinking setting (it refuses `disabled`): no up-front
thinking, and without tools the answer is text only. It is checked before
`can_disable: false`, so such a model no longer goes out at its lowest
effort level. It counts as the off honoured, as the protocol's own off does
— it is the model's own documented off — so `x-lmgw-reasoning-ignored`
does not list `enabled` for it; the short progress notes the model still
writes between tool calls come back as thinking blocks, and a caller that
reads the answer (the Chat) observes them as reasoning and says so
(`enabled`, and its note "at its lowest setting it still reasons between
tool calls"). A model that takes neither type (Claude Opus 5.5, Fable,
Mythos) keeps its lowest effort level. A refusal of `between_tools` takes
the path below like any other form.

A Messages client's own `between_tools` is not fitted on an Anthropic
route: it is that protocol's spelling, chosen by the client, and goes as
asked like an explicit level. Elsewhere it is an off like any other, fitted
to the model.

*Effort beside an off.* `between_tools` is accepted only at effort `high`
or below, and Claude Haiku 5.5 and Claude Opus 5 take `disabled` only at
`high` or below; an `xhigh` or `max` beside either is the provider's 400.
No such combination goes out: an off carries no effort (§5.1 normalisation
clears it, whichever tier set the level — an alias default of `xhigh` under
`x-lmgw-reasoning: off` included), so the model's own default effort
applies: `high` on Sonnet 5.5 and `medium` on Haiku 5.5 (Anthropic's models
overview, read 2026-11-05); Opus 5's default was not checked. The catalog does not publish which effort a type is limited
to, so no clamp is decided from facts. The same normalisation also drops a
client's own `output_config.effort` beside its `disabled` or
`between_tools`, which Anthropic would take at `high` or below; keeping it
is not built yet.

**A refusal, and the last resort** *(rev 2026-10-04, the owner's ruling: a
model that cannot run without reasoning runs with it, not into an error)*.
When an off went out in any form but none and the provider answers `400` (or
`422`), the send is made again:

1. **once** with what the message says the model takes, when it names the
   control (`reasoning_effort`; Gemini and Anthropic `thinking…`): the least
   of a "Supported values are: …" list; one level up when the refused level
   is named; Gemini's budget off when its level control itself is refused
   (2.5); otherwise no control;
2. otherwise, or when that form is refused too: with **no reasoning control
   at all**, so the model reasons as it does by default. A refusal that names
   nothing — Gemini's bare "invalid argument" — goes here directly: only the
   retry can tell whether the off was what it refused, and a refusal about
   something else is refused again and stands. One lmgw can tell is about
   something else — the prompt does not fit the context (llama-server's own
   refusal, or a message naming the context length) — stands at once, rather
   than sending the prompt twice.

At most three sends. Each refused attempt keeps a request row of its own
(status 400, its message saying what was retried with); an answer that is
not an error makes the form what the route gets from now on, kept in memory
per upstream, base URL and model for the process's life — together with the
form that was refused, so a lesson corrects the capabilities only where the
provider refused exactly the form they give. This applies whatever decided
the first form: capabilities can be wrong too.

*Rev 2026-11-05 (the review of the native passthrough's off):* the form is
kept only when every refusal retried on the request was about the control
alone: its `param`, where the provider names one, is the control; its
`code`, where it sends one, is about one parameter (`unsupported_value`,
`unsupported_parameter`, `unknown_parameter`); and its words name nothing
else the request carried — a native body's hosted tool types and top-level
keys, a chat request's tools, tool choice, format and the client's own keys.
A refusal that names no control at all counts unless the request carried a
hosted tool or a key of the client's; function tools, a tool choice and a
response format are on nearly every chat request and no provider refuses them
with a control, so they are not held against it (a refusal that names one of
them still is about it). Any other one is still retried for its request, but the form
that answered is not kept, which its note and the INFO line say with the
reason: "The following tools cannot be used with reasoning.effort 'minimal':
web_search" would otherwise teach every later off of the route, chat and
native alike, the level only that request needed. The bare-refusal case on a
request with function tools (the in-process Chat's tool turns) learns; on one
with a hosted tool it retries each time.

**Nothing silent.** Every off sent in another form is an INFO line naming
the model, what went out, and why; each retry is one more. The response
reports `enabled` in `x-lmgw-reasoning-ignored`, the Chat's `done` in
`reasoning_ignored`. The model's `/v1/models` notes say what an off becomes
there. The Chat also reads the answer: a model that reasoned although the
off went out — a local template that does not read `enable_thinking`, a
cloud model that thinks anyway — is an INFO line and `enabled` too, and the
`done` frame's `reasoning_note` says in one sentence what happened (its
lowest level, every off refused, or reasoned anyway), for the composer's
and voice mode's status lines (chat-voice design §8.5).

**Only off is fitted.** An explicit "on", level or budget goes out as asked,
and a model that refuses it answers with the provider's own error: a request
that wants thinking from a model without it should hear so rather than be
served something else. Local llama-server rows are unchanged: their off is
the template's `enable_thinking: false`, with no `reasoning_effort` beside
it. Nothing there errors on it: llama-server reads the kwarg (over a row's
`--reasoning` default), its one refusal around it (a prefill) is for
thinking *on*, and a template that does not read the variable — a model that
always thinks — simply reasons, which the Chat observes and reports as
above. Not fitted: the token counters, which send nothing to generate.

**The native `/v1/responses` passthrough** *(rev 2026-11-05,
owner-approved)* fits an off the same way: the same rule, the same retries
and the same per-route memory, so a form learned on a chat send is what the
native forward sends first, and the other way round. The forms go into the
client's body as `reasoning.effort` (`responses/native/reasoning_off.rs`):
the off as `"none"` (what the synthesized Responses wire sends too), the
lowest level as that level, no control as no `effort` key (the client's
other `reasoning` keys stay; an object left empty goes). Each refused
attempt is a row of its own, with the note spelled `reasoning.effort: …`;
a stream's refusal is an HTTP status before its first byte, so its retry is
invisible on the wire. `x-lmgw-reasoning-ignored` says `enabled` when the
off went out in another form than `"none"`; a bare "on" with no level is
reported as before. The retries run in one loop with the parameters' (§5.7)
before any hand-on decision, and a fallback that answers names nothing of
the hop's off. The fit runs after the out-of-quota skip: a hop that sends
nothing reads no facts and logs no form. A refusal whose body never arrived
(empty, its read timed out) earns no retry. A stream whose client left after
a `4xx` refusal sends no retry; its one row is the `499` with no local
count, since an error answer ran nothing upstream (as on the chat stream),
and it names the refusal and says nothing was retried — the refused attempt
writes no row of its own then. A `5xx` whose body its client did not wait
for is the plain hang-up, its prompt the budgets' lower bound. Not yet on
that route: a retry of a refused reasoning summary, and reading whether
the model reasoned although the off went out (the public chat routes do
not read it either; the in-process Chat does).

### 5.7 A parameter the model refuses *(rev 2026-11-04, owner-approved)*

The same mechanic for the sampling parameters current models no longer
take, as the first live compatibility runs met them (api-compat design §9):
Anthropic answers `400` "`temperature` is deprecated for this model." (the
same for `top_p`, `top_k`, …), OpenAI `400 invalid_request_error`
"Unsupported parameter: 'temperature' is not supported with this model."
or "Unsupported value: 'temperature' does not support 0 with this model.
Only the default (1) value is supported." (`param` naming it, code
`unsupported_parameter` / `unsupported_value`).

- **What is read** (`proxy/reasoning_fit/params.rs`): a `400` (or `422`) to
  a cloud send whose words are one of those wordings and name a parameter
  the send carried — one lmgw models: `temperature`, `top_p`, `top_k`,
  `min_p`, `repeat_penalty`, `presence_penalty`, `frequency_penalty`,
  `seed`. OpenAI's relayed `param` counts with its code. `stop` is not one of
  them: leaving it out changes what the answer says rather than how it is
  sampled, and the owner's ruling of 2026-10-24 (openai egress design
  §7.2.5) has OpenAI's own refusal of it (GPT-6) reach the client. Whether
  it joins is the owner's call, not decided yet. Wording it does not know is no parameter refusal:
  it goes to the off's retry above, or stands. A client's passthrough keys
  are not read yet.
- **The retry**: once more without **exactly** that parameter, every other
  one as it was; a further refused parameter earns one more, each at most
  once. Checked before the summary's and the off's retries; the off's
  forms keep the parameters left out.
- **On record**: each refused attempt is a request row of its own (status
  400, its note "… — the model refused temperature; lmgw retried once
  without it, and leaves it out of this model's requests when it answers"),
  and an INFO line. When the retry answers, the parameters are remembered
  per upstream, base URL and model for the process's life (the third kind
  of lesson in `Learned`), and every later send to that model leaves them
  out, with an INFO line.
- **Visible**: the answer names what was left out in
  `x-lmgw-params-refused` (comma separated), on the request that met the
  refusal and every later one; on `/v1/chat/completions` and `/v1/messages`
  streamed and unary, on `/v1/responses` unary after its run (what the
  run's own sends left out, not the route's record, which a concurrent
  request or a fallback's turn may differ from). A streamed
  `/v1/responses` run's headers leave before its first turn, so they name
  what was on record when it opened; a refusal that run meets itself is in
  its refused attempt's row, not yet in its headers.
- **Never pre-emptive**: nothing is left out without a refusal on record
  for that model; a model that takes the parameter keeps getting it.
- Not yet: `/v1/completions` (the client's body goes as it came, through
  no fitted send), the Chat's own display of it (the Chat shows nothing yet;
  its rows and INFO lines say it), a log-row note for a later send that
  leaves out a remembered parameter (that send has the header and the INFO
  line only; only the refused attempt's row carries a note), and a refusal of
  a parameter lmgw does not model.
- Should anything start persisting `FinishReason`: `FinishReason::StopSequence`
  serializes as `{"stop_sequence": "…"}` (the matched sequence inside), where
  every other reason is a bare string.

## 6. Audio input for chat

- IR: `ContentPart::Audio { mime: String, data: String /* base64 */ }`.
- OpenAI chat ingress: `{"type": "input_audio", "input_audio": {"data": <b64 or data: URI>, "format": "wav"|"mp3"|"flac"|…}}` — `format` → mime (`audio/<format>`), a `data:` URI keeps its own mime.
- Responses ingress: `input_audio` item, same fields.
- Anthropic messages ingress: no audio block exists in that API ⇒ unchanged
  (`Unsupported` error with the same wording as today).
- Egress: OpenAI/llama-server → `input_audio` part (`data` as raw base64,
  `format` from the mime — llama-server ignores `format` and sniffs; cloud
  OpenAI wants it). Gemini → `inlineData {mimeType, data}`. Anthropic →
  `Unsupported("audio input has no Anthropic block type")`.
- Formats: whatever the model's decoder takes; the note for a local model
  says "wav, mp3, flac (llama.cpp's miniaudio)".

`video` is not added (no local model here has a video projector; the shape is
analogous and can follow).

## 7. Owner overrides

A `capabilities_override` JSON column on `local_models` and `models`
(aliases), patched through `lmgw__local_model_set` / `lmgw__model_set` (and
the dashboard forms), deep-merged **over** the derived object; `source` is
reported as `owner` when the `capabilities` object was touched *(rev 3:
`source` describes that object only — an overridden `max_output_tokens`
is announced by an auto-appended note instead)*. This is the consuming spec's "explicit
per-model field the owner sets by hand" and the only way to fill a hole the
catalog leaves (a stock OpenAI alias's modalities, `tool_calls.kind: text`
with a `format`). Sequenced after the derived path but inside this change
*(rev — it is the escape hatch that keeps "unknown" from meaning "ask the
owner")*.

*(rev 2026-10-02, realtime live run 3 N6)* **A `task` that changes the
task brings its routes.** Merged field by field, an override of `task`
alone left the derived `endpoints` in place — a cloud alias the owner
declared a TTS model went on advertising the chat routes. Unless the
override names `endpoints` too, they become the new task's on the model's
protocol (`capabilities::task::endpoints`); over an unreadable row, `task`
alone now makes a whole object. *(rev 2026-10-02, realtime R4 M3)* That
needed `source` too — the schema has no default for it, so `{task}` alone
failed "missing field `source`", the capabilities stayed unknown, and
realtime and its settings refused the alias. `source` is lmgw's to set
(`owner` after any override), so one the merged object lacks is filled in
before the shape check.

## 8. Work packages *(rev: controls land before they are advertised)*

1. **gguf** — `TemplateSignals`, `has_vision_encoder` / `has_audio_encoder`,
   `GgufSummaryCache`. Unit tests on the checked-in template fixtures and on
   hand-built GGUF headers.
2. **catalog** — the parsed fields of §4 with the Anthropic arm split off;
   tests on captured catalog fixtures (Kilo entry with `opencode.variants`,
   Gemini entry with `thinking`, Anthropic entry with `capabilities`).
3. **n_predict** — `LlamaParams.n_predict` (`--n-predict`), api-types
   mirror, MCP `local_model_set` field, dashboard field, `MANAGED_FLAGS`.
4. **reasoning control** — §5 entire: IR + field-wise merge, headers →
   `RequestCtx`, three ingress parsers, four egress renderers incl. the
   deep-merge step, `agent.rs` / Responses passthrough, ignored-header
   function, Anthropic `max_tokens` default. Tests: ingress round-trip per
   source, egress adapters per cell of §5.3, e2e header precedence and the
   400s, the Responses `reasoning.effort` regression, the passthrough
   `chat_template_kwargs` merge.
5. **audio content part** — §6 with ingress/egress tests and one e2e through
   a mock upstream.
6. **capabilities module** — `capabilities.rs`: schema structs (serde,
   `skip_serializing_if = Option::is_none`), `for_local_row` (incl. §3.6
   alias path), `for_aux`, `for_audio`, `for_catalog`. Unit tests per class.
7. **notes writer** — its own module and fixtures: one expected-notes test
   per class × reasoning kind × `reasoning_format`, so every sentence is
   checked against the row it describes.
8. **/v1/models** — `ExposedEntry` grows; `list_models` emits §2 in both
   dialects; `GET /v1/models/{id}`; the `lmgw` block; stable `created`.
   `web_pages.rs` table-driven test gains capability assertions per class;
   e2e test for `/v1/models/{id}` in both dialects and its 404s.
9. **MCP** — `lmgw__models` carries `capabilities` + `max_output_tokens`
   (same builder); `lmgw__local_model_test` reports `/props`
   `chat_template_caps` + `modalities` beside the static derivation and names
   disagreements.
10. **owner overrides** (§7).
11. **docs** — README "Model capabilities & reasoning control" section (the
    headers table, the JSON, the audio shape), `core-notes.md` pointers, the
    consuming app's notes file updated with the final names.

1–3 are independent (parallel); 4 and 5 are independent of 1–3 but 5 follows
4 (same files); 6–7 need 1–2; 8 needs 4–7; 9–11 last.

## 9. Out of scope / follow-ups

- Dashboard model page showing static vs `/props` capabilities.
- `video` input part.
- Alias-level reasoning defaults in the alias form / `lmgw__model_set`
  (the IR field exists after WP4; the UI does not expose it yet).
- Gemini effort ↔ `thinkingLevel` vocabulary per model generation; passed
  verbatim, the provider validates.
- Translating `response_format` to Anthropic / Gemini egress. *(Done
  2026-10-22: [2026-10-22-structured-output-design.md](2026-10-22-structured-output-design.md).)*
- `vram::plan` on the GGUF summary cache.
