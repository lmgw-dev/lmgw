//! Models domain (mirrors of config.rs types; keep field-compatible — the
//! server serializes its own structs)

use super::*;
use serde::{Deserialize, Serialize};

/// `GET /api/models/full` — every configured model, all five kinds.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ModelsFull {
    pub aliases: Vec<AliasView>,
    /// Candidate aliases. Defaulted, like
    /// `image`, so a UI bundle newer than the gateway it is talking to still
    /// parses the payload.
    #[serde(default)]
    pub candidate_aliases: Vec<CandidateAliasView>,
    pub local: Vec<LocalModelView>,
    pub aux: Vec<AuxModelView>,
    pub audio: Vec<AudioModelView>,
    /// The stable-diffusion.cpp class. Defaulted
    /// rather than required, so a UI bundle newer than the gateway it is
    /// talking to still parses the payload.
    #[serde(default)]
    pub image: Vec<ImageModelView>,
    /// Enabled `expose_all` upstreams: (upstream name, request prefix).
    #[serde(default)]
    pub passthrough: Vec<PassthroughUpstream>,
    /// The local models whose last start failed, each kept until its next
    /// start succeeds (or until lmgw restarts: it is not stored).
    #[serde(default)]
    pub failed_starts: Vec<FailedStart>,
    /// The local models whose container ended while they were ready,
    /// without lmgw stopping it (a crash, the kernel's out-of-memory killer,
    /// `podman kill`): each is stopped, lmgw does not start it again by
    /// itself (a request may), and it is kept here until its next start (or
    /// until lmgw restarts: it is not stored).
    #[serde(default)]
    pub stopped_by_itself: Vec<StoppedByItself>,
}

/// A local model whose container ended by itself
/// ([`ModelsFull::stopped_by_itself`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct StoppedByItself {
    /// `chat | aux | audio | image`.
    pub class: String,
    pub model_id: String,
    /// When lmgw saw it end (UTC, `YYYY-MM-DD HH:MM:SS`).
    pub at: String,
    /// "stopped by itself: " and how it ended for an end from outside ("the
    /// container was killed (exit code 137)", "the container was stopped
    /// from outside lmgw (exit code 0)", "the container was removed"); for
    /// any other end the error line its container's output ends with,
    /// without llama.cpp's prefix, when nothing but shutdown lines follow it,
    /// else its exit code ("the container exited with code 134").
    pub line: String,
}

/// A local model's last start that failed ([`ModelsFull::failed_starts`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct FailedStart {
    /// `chat | aux | audio | image`.
    pub class: String,
    pub model_id: String,
    /// When it failed (UTC, `YYYY-MM-DD HH:MM:SS`).
    pub at: String,
    /// The line of what the start said that names its cause: the first
    /// error line this start's container printed, without llama.cpp's
    /// timestamp, level and function prefix and never its closing "exiting
    /// due to …", else the start's own message, a sentence that names no
    /// internal address ("the container exited with code 137 while the
    /// model was loading", "the model did not answer within the load
    /// timeout (300 s, Settings → GPU → Admission → Load timeout)").
    pub line: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PassthroughUpstream {
    pub upstream: String,
    pub id: i64,
    pub prefix: String,
    /// Bare (unprefixed) model ids hidden from `/v1/models` and the client
    /// catalog for this upstream — still reachable directly by name, just
    /// not advertised. `POST /api/op/model_visibility` toggles membership.
    #[serde(default)]
    pub hidden: Vec<String>,
}

/// A model alias plus its resolved upstream name.
// Mirror of `config::ModelAlias`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct AliasView {
    pub id: i64,
    pub alias: String,
    pub upstream_id: i64,
    #[serde(default)]
    pub upstream_name: Option<String>,
    pub upstream_model_id: String,
    #[serde(default)]
    pub param_overrides: Params,
    pub enabled: bool,
    /// Whether the upstream it points at is there and switched on (that
    /// upstream's own `enabled`). An enabled alias on an upstream that is off
    /// answers nothing itself: a request for it is handed to its fallback,
    /// as a disabled alias's is. `false` too when no upstream with its
    /// `upstream_id` is there (the store deletes an upstream's aliases with
    /// it, so only a snapshot read between the two sees one): the gateway
    /// reads that alias as on an upstream that is off, and hands it on the
    /// same way.
    #[serde(default)]
    pub upstream_enabled: bool,
    /// An alias's capabilities override for the derived `/v1/models` capability facts: a JSON
    /// object with optional keys `capabilities`, `max_output_tokens`, `notes`. `None` = no
    /// override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities_override: Option<serde_json::Value>,
    /// The alias's one fallback, as written; `None` = no fallback.
    #[serde(default)]
    pub fallback: Option<String>,
}

/// Per-request reasoning control: on/off, effort level, thinking-token budget.
// Mirror of `ir::ReasoningControl`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ReasoningControl {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(transform = crate::openapi_ext::non_null))]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(transform = crate::openapi_ext::non_null))]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(transform = crate::openapi_ext::non_null))]
    pub budget_tokens: Option<i64>,
}

/// Alias-level request overrides.
// Mirror of `ir::Params`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Params {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_p: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(transform = crate::openapi_ext::non_null))]
    pub top_k: Option<u32>,
    /// llama.cpp `min_p`; the llama.cpp and OpenAI-compatible egresses send it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_p: Option<f64>,
    /// llama.cpp `repeat_penalty`; the llama.cpp and OpenAI-compatible egresses send it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repeat_penalty: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(transform = crate::openapi_ext::non_null))]
    pub max_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub presence_penalty: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frequency_penalty: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(transform = crate::openapi_ext::non_null))]
    pub seed: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(transform = crate::openapi_ext::non_null))]
    pub reasoning: Option<ReasoningControl>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub stop: Vec<String>,
}

/// A local chat model row plus its client-facing public name.
// Mirror of `config::LocalModel`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct LocalModelView {
    pub public_name: String,
    pub model: LocalModel,
    /// The licence the row's GGUF header states; null when it states none
    /// or the file cannot be read.
    #[serde(default)]
    pub licence: Option<crate::ModelLicence>,
    /// How many requests for `public_name` were deferred (`gpu_deferred`) in
    /// the last 24 hours: background requests (`x-lmgw-background: on`) the
    /// model declined rather than disturb other work on the GPU.
    #[serde(default)]
    pub deferrals_24h: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct LocalModel {
    pub id: i64,
    pub model_id: String,
    /// Relative to the models dir — never an in-container `/models/…` path.
    pub gguf_path: String,
    #[serde(default)]
    pub params: LlamaParams,
    #[serde(default)]
    pub args: Vec<String>,
    pub idle_seconds: i64,
    pub enabled: bool,
    pub public: bool,
    /// Per-model container image override;
    /// `None` inherits the chat class settings' image.
    #[serde(default)]
    pub image: Option<String>,
    /// Per-model `podman run` args override; `None` inherits the chat
    /// class settings' `extra_run_args`.
    #[serde(default)]
    pub extra_run_args: Option<Vec<String>>,
    /// Start with lmgw: the model loads when lmgw starts, so its first
    /// request does not wait.
    #[serde(default)]
    pub warm_start: bool,
    /// The model or alias that answers whenever this one cannot (the GPU
    /// hold, VRAM outside lmgw, background traffic deferred, a disabled
    /// row), as written. `None` = no fallback.
    #[serde(default)]
    pub fallback: Option<String>,
    /// An alias's capabilities override for the derived `/v1/models` capability facts: a JSON
    /// object with optional keys `capabilities`, `max_output_tokens`, `notes`. `None` = no
    /// override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities_override: Option<serde_json::Value>,
    /// Ladder rungs above the base; empty = not a ladder. Absent in frames from before this
    /// field existed.
    #[serde(default)]
    pub ladder: Vec<Rung>,
}

/// One ladder rung above the base — its own weights and its own context. The base rung is
/// never one of these; it stays the row's own `gguf_path` and `ctx_size`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Rung {
    pub gguf_path: String,
    pub ctx_size: i64,
}

/// The full llama-server parameter surface of a local model row.
// Mirror of `config::LlamaParams`.
/// `None`/`false` = flag omitted from the rendered preset.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct LlamaParams {
    pub ctx_size: Option<i64>,
    /// `--n-predict`: the most tokens one response may generate. `None` =
    /// llama-server's own default (-1, unbounded). This is the number
    /// `/v1/models` reports as `max_output_tokens`.
    pub n_predict: Option<i64>,
    pub n_gpu_layers: Option<i64>,
    /// `--n-cpu-moe`: the routed experts of the first N layers of a
    /// mixture-of-experts model stay in host memory, the rest on the card.
    pub n_cpu_moe: Option<i64>,
    /// `--moe-cache-mib`: a cache on the card, in MiB, for the most used of
    /// the experts kept in host memory.
    pub moe_cache_mib: Option<i64>,
    pub threads: Option<i64>,
    pub batch_size: Option<i64>,
    pub ubatch_size: Option<i64>,
    pub parallel: Option<i64>,
    /// `--kv-unified` (true) / `--no-kv-unified` (false); `None` leaves
    /// llama-server's default (unified exactly when `parallel` is unset).
    pub kv_unified: Option<bool>,
    /// `--kv-unified-per-slot`: per-request context cap on a unified row.
    pub kv_unified_per_slot: Option<i64>,
    pub flash_attn: Option<String>,
    pub cache_type_k: Option<String>,
    pub cache_type_v: Option<String>,
    pub cache_ram: Option<i64>,
    /// `--lazy-mode`: `on` / `auto` / `off`, where llama.cpp keeps the
    /// per-layer embedding tables (resident in host memory, or read from
    /// disk as a batch needs them). `None` = llama.cpp's default (`auto`).
    pub lazy_mode: Option<String>,
    pub jinja: bool,
    pub chat_template_file: Option<String>,
    pub reasoning_format: Option<String>,
    pub reasoning: Option<String>,
    pub reasoning_budget: Option<i64>,
    pub reasoning_preserve: Option<bool>,
    pub reasoning_effort: Option<String>,
    pub chat_template_kwargs: serde_json::Map<String, serde_json::Value>,
    pub temp: Option<f64>,
    pub top_p: Option<f64>,
    pub top_k: Option<i64>,
    pub min_p: Option<f64>,
    pub repeat_penalty: Option<f64>,
    pub presence_penalty: Option<f64>,
    pub seed: Option<i64>,
    pub mmproj_path: Option<String>,
    pub no_mmproj: bool,
    pub draft_gguf_path: Option<String>,
    pub spec_type: Option<String>,
    pub spec_draft_n_max: Option<i64>,
    pub spec_draft_n_min: Option<i64>,
    pub spec_draft_ngl: Option<String>,
    pub fit: Option<String>,
    pub fit_ctx: Option<i64>,
}

fn default_aux_kind() -> String {
    "embed".into()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct AuxModelView {
    pub public_name: String,
    pub model: AuxModel,
    /// The licence the row's GGUF header states; null when it states none
    /// or the file cannot be read.
    #[serde(default)]
    pub licence: Option<crate::ModelLicence>,
    /// The thread count its container starts with: the row's `threads`, else
    /// a count its extra args name, else on the CPU this machine's cores.
    /// Null when nothing names one (a GPU row: llama-server picks) or the
    /// args' value is not a number.
    pub threads_in_effect: Option<i64>,
    /// Where `threads_in_effect` comes from.
    pub threads_source: crate::aux_engine::AuxThreadsSource,
    /// [`LocalModelView::deferrals_24h`], for this row's `public_name`.
    #[serde(default)]
    pub deferrals_24h: u64,
}

/// An aux container model row — embedders, rerankers and decision models
/// alike.
// Mirror of `config::AuxModel`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct AuxModel {
    pub id: i64,
    pub model_id: String,
    pub gguf_path: String,
    /// `embed` | `rerank` | `decision`.
    #[serde(default = "default_aux_kind")]
    pub kind: String,
    #[serde(default)]
    pub pooling: Option<String>,
    #[serde(default)]
    pub ctx_size: Option<i64>,
    /// `--ubatch-size`; null takes llama-server's default.
    #[serde(default)]
    pub ubatch_size: Option<i64>,
    /// `--batch-size`; null takes llama-server's default.
    #[serde(default)]
    pub batch_size: Option<i64>,
    /// A projector (`--mmproj`), relative to the aux models dir.
    #[serde(default)]
    pub mmproj_path: Option<String>,
    /// `cpu` runs the row on the CPU (no VRAM charged, served under the GPU
    /// hold); null runs it on the GPU.
    #[serde(default)]
    pub backend: Option<String>,
    /// `--threads`; null renders none on the GPU, and on the CPU this
    /// machine's physical cores (the logical CPU count where the core
    /// topology cannot be read) unless the row's extra args name a count.
    #[serde(default)]
    pub threads: Option<i64>,
    #[serde(default)]
    pub args: Vec<String>,
    pub idle_seconds: i64,
    pub enabled: bool,
    /// Per-model container image override;
    /// `None` inherits the aux class settings' image.
    #[serde(default)]
    pub image: Option<String>,
    /// Per-model `podman run` args override; `None` inherits the aux
    /// class settings' `extra_run_args`.
    #[serde(default)]
    pub extra_run_args: Option<Vec<String>>,
    /// Start with lmgw: the model loads when lmgw starts, so its first
    /// request does not wait.
    #[serde(default)]
    pub warm_start: bool,
    /// The model or alias that answers whenever this one cannot (the GPU
    /// hold, VRAM outside lmgw, background traffic deferred, a disabled
    /// row), as written. `None` = no fallback.
    #[serde(default)]
    pub fallback: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct AudioModelView {
    pub public_name: String,
    pub model: AudioModel,
    /// What the row is charged on the GPU and why, in one sentence: its learned residency, or the
    /// on-disk size it is charged
    /// at instead — not learned yet, learned for a previous configuration, or
    /// not learnable on this host (and why).
    #[serde(default)]
    #[cfg_attr(feature = "schema", schemars(transform = crate::openapi_ext::non_null))]
    pub residency_note: Option<String>,
    /// The learned residency admission charges this row: `model.residency`'s
    /// figure while it belongs to the row's current configuration, `None`
    /// otherwise (not learned, or learned for a previous configuration — the
    /// on-disk size is charged then).
    #[serde(default)]
    pub residency_charged_bytes: Option<u64>,
    /// Where the row runs as configured now: `gpu` | `cpu` (its own
    /// `backend`, else the class's). A running container keeps the placement
    /// it was started with until it stops.
    #[serde(default)]
    pub runs_on: String,
    /// The thread count its `server.json` renders.
    #[serde(default)]
    pub threads_in_effect: i64,
    /// Where that count comes from: `row` | `class` | `cores` (this
    /// machine's physical cores, for a row switched to the CPU that names
    /// none) | `logical_cpus` (the same, where the core topology could not
    /// be read and the figure is the logical CPU count).
    #[serde(default)]
    pub threads_source: String,
    /// [`LocalModelView::deferrals_24h`], for this row's `public_name`.
    #[serde(default)]
    pub deferrals_24h: u64,
}

/// An audio model row (JSON-map fields stay dynamic).
// Mirror of `config::AudioModel`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct AudioModel {
    pub id: i64,
    pub model_id: String,
    pub family: String,
    pub path: String,
    pub task: String,
    pub mode: String,
    /// Per-model override of the class's `lazy_load`; `None` inherits.
    #[serde(default)]
    pub lazy: Option<bool>,
    /// Per-model `busy_timeout_ms` and the ceiling a request's own value is
    /// clamped to, in ms; `None` inherits the class.
    #[serde(default)]
    pub busy_timeout_ms: Option<i64>,
    /// `cpu` runs this row on the CPU (no VRAM, served under the GPU hold);
    /// `None` inherits the class's backend.
    #[serde(default)]
    pub backend: Option<String>,
    /// Per-row thread count; `None` inherits (this machine's physical cores
    /// for a row switched to the CPU itself, else the class's — for a row
    /// that inherits a class backend of `cpu` too).
    #[serde(default)]
    pub threads: Option<i64>,
    #[serde(default)]
    pub load_options: serde_json::Map<String, serde_json::Value>,
    #[serde(default)]
    pub session_options: serde_json::Map<String, serde_json::Value>,
    /// Request-option defaults applied to every call to this model.
    #[serde(default)]
    pub default_request_options: serde_json::Map<String, serde_json::Value>,
    /// A `<family>.json` model spec (or a directory of them) under the audio models
    /// dir that replaces the container image's own catalog for this row.
    #[serde(default)]
    pub model_spec_override: Option<String>,
    /// Named config/weights asset ids, for a model directory holding several.
    #[serde(default)]
    pub config_id: Option<String>,
    #[serde(default)]
    pub weight_id: Option<String>,
    #[serde(default)]
    pub voice_presets: serde_json::Map<String, serde_json::Value>,
    #[serde(default)]
    pub default_voice_preset: Option<serde_json::Value>,
    pub enabled: bool,
    /// Per-model container image override;
    /// `None` inherits the audio class settings' image.
    #[serde(default)]
    pub image: Option<String>,
    /// Per-model `podman run` args override; `None` inherits the audio
    /// class settings' `extra_run_args`.
    #[serde(default)]
    pub extra_run_args: Option<Vec<String>>,
    /// Start with lmgw: the model loads when lmgw starts, so its first
    /// request does not wait.
    #[serde(default)]
    pub warm_start: bool,
    /// The model or alias that answers whenever this one cannot (the GPU
    /// hold, VRAM outside lmgw, background traffic deferred, a disabled
    /// row), as written. `None` = no fallback.
    #[serde(default)]
    pub fallback: Option<String>,
    /// What this model's container was measured to hold on the GPU once it
    /// had served a request. Learned by the gateway,
    /// never by the editor; `audio_model_set`'s `clear: "residency"` resets
    /// it. `None` = not learned, charged at the on-disk size.
    #[serde(default)]
    pub residency: Option<LearnedResidency>,
}

/// A learned audio residency.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct LearnedResidency {
    pub bytes: u64,
    /// When it was read (`YYYY-MM-DD HH:MM:SS`, UTC).
    pub learned_at: String,
    /// The configuration it was read under. A row whose configuration has
    /// changed since keeps the figure but is not charged by it.
    pub key: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ImageModelView {
    pub public_name: String,
    pub model: ImageModel,
    /// The prompt style the shipped recipe matching this row's weights
    /// gives it (chat-media-tools design §3.4): what applies while the
    /// row's own `prompt_style` is unset. `null` when no recipe matches.
    #[serde(default)]
    pub derived_prompt_style: Option<crate::chat_media::PromptStyle>,
    /// [`LocalModelView::deferrals_24h`], for this row's `public_name`.
    #[serde(default)]
    pub deferrals_24h: u64,
}

/// An image model row — one stable-diffusion.cpp pipeline.
// Mirror of `config::ImageModel`.
///
/// The two JSON-map fields stay dynamic on purpose, exactly as the server
/// types them: sd.cpp adds a model family and its flag every few weeks, and
/// the keys are validated against the container image's own `--help` rather
/// than against any enum on either side of this wire.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ImageModel {
    pub id: i64,
    pub model_id: String,
    /// Flag key → path relative to the image models dir. Exactly one of
    /// `model` / `diffusion_model` is present on a valid row.
    #[serde(default)]
    pub files: serde_json::Map<String, serde_json::Value>,
    /// Runtime + default-generation flags, same key convention. A `true`
    /// renders as a bare switch.
    #[serde(default)]
    pub args: serde_json::Map<String, serde_json::Value>,
    /// `img_gen` / `vid_gen`; empty means the default (`img_gen`).
    #[serde(default)]
    pub modes: Vec<String>,
    /// The pipeline takes reference images and may serve `/v1/images/edits`.
    #[serde(default)]
    pub edit: bool,
    pub enabled: bool,
    /// Per-model container image override; `None` inherits the image class
    /// settings' image.
    #[serde(default)]
    pub image: Option<String>,
    /// Per-model `podman run` args override; `None` inherits the class's.
    #[serde(default)]
    pub extra_run_args: Option<Vec<String>>,
    #[serde(default)]
    pub warm_start: bool,
    /// Seconds idle before the container is stopped; `0` never reaps.
    #[serde(default)]
    pub idle_seconds: i64,
    /// The model or alias that answers whenever this one cannot (the GPU
    /// hold, VRAM outside lmgw, background traffic deferred, a disabled
    /// row), as written. `None` = no fallback.
    #[serde(default)]
    pub fallback: Option<String>,
    /// An alias's capabilities override for the derived `/v1/models` capability facts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities_override: Option<serde_json::Value>,
    /// The learned transient peak: what one generation was measured to need
    /// above this pipeline's idle residency. Written by
    /// the gateway, not by the editor — a `files` or `args` change resets it
    /// to `None`, because a different pipeline has a different peak.
    #[serde(default)]
    pub peak_extra_bytes: Option<u64>,
    /// When that figure was observed; `None` whenever the peak is.
    #[serde(default)]
    pub peak_learned_at: Option<String>,
    /// The learned idle residency of a row whose weights all wait off the
    /// card: sd-server's own context, outside the budget VRAM admission
    /// holds it to. Written by the gateway, reset with the peak.
    #[serde(default)]
    pub idle_bytes: Option<u64>,
    /// The smallest `--max-vram` budget a generation of this row completed
    /// under: what VRAM admission knows it renders with when it does not fit
    /// whole. Written by the gateway, reset with the peak.
    #[serde(default)]
    pub work_bytes: Option<u64>,
    /// The engine the learned figures above belong to (the resolved engine
    /// image, run args and native build, hashed): figures under another key
    /// than the row resolves to now count as not measured. Written by the
    /// gateway.
    #[serde(default)]
    pub learned_key: Option<String>,
    /// How the chat model writes this row's prompts (chat-media-tools
    /// design §3.4); `None` derives it from the matching recipe.
    #[serde(default)]
    pub prompt_style: Option<crate::chat_media::PromptStyle>,
    /// How a running generation's preview is drawn (design §5.2); `None`
    /// is the default: a quick sketch where the build offers it, else off.
    #[serde(default)]
    pub preview_mode: Option<crate::chat_media::PreviewMode>,
}

/// The dashboard's generic reader of a mutating `/api/op/{name}` answer: the
/// `{ ok, message?, id? }` keys most ops share, whatever else they send. No op
/// is documented with it: each answers a type of its own (`MessageAck`,
/// `RowSaved`, …), and a page that only toasts the sentence reads this instead.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct OpOutcome {
    pub ok: bool,
    pub message: Option<String>,
    pub id: Option<i64>,
    /// What a model's or alias's save or delete says about fallbacks (openai
    /// egress design §14.2): a delete names the rows it leaves without a
    /// working fallback; empty when it says nothing.
    pub fallback_notes: Vec<String>,
}
