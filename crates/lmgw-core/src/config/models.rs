//! Local/aux/audio/image model rows.

use lmgw_api_types::chat_media::{PreviewMode, PromptStyle};
use serde::{Deserialize, Serialize};

use super::*;

/// A local llama.cpp model, served by llama-server in its own container
/// (per-model-containers §3.1).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalModel {
    pub id: i64,
    /// Client-facing model id: what `--alias` makes llama-server answer to,
    /// what the container name is derived from, and what aliases point at.
    pub model_id: String,
    /// GGUF path relative to the models dir (mounted at /models in-container).
    pub gguf_path: String,
    /// Common llama-server params with dedicated form fields.
    #[serde(default)]
    pub params: LlamaParams,
    /// Extra llama-server flags without a dedicated field, e.g.
    /// ["--spec-type","draft-mtp"]; spliced into the rendered argv.
    pub args: Vec<String>,
    /// Idle seconds before lmgw stops this model's container and frees the
    /// GPU (§3.7; 0 = never).
    pub idle_seconds: i64,
    pub enabled: bool,
    /// Routable through the gateway without a manual alias: the model id
    /// (optionally under `RouterSettings::public_prefix`) resolves to the
    /// built-in router upstream and shows up in `GET /v1/models`.
    pub public: bool,
    /// Per-model container image override (per-model-containers design §3.1);
    /// `None` inherits [`RouterSettings::image`].
    pub image: Option<String>,
    /// Per-model `podman run` args override (§3.1); `None` inherits
    /// [`RouterSettings::extra_run_args`].
    pub extra_run_args: Option<Vec<String>>,
    /// Start this model's own container at app launch (§3.1, §3.4).
    pub warm_start: bool,
    /// The one fallback (openai egress design §14.2): the model or alias
    /// that answers whenever this row cannot — the GPU hold, a benchmark,
    /// VRAM outside lmgw, a deferred background request, a disabled row —
    /// as written, trimmed. `None` = no fallback. Re-validated at use, never
    /// trusted from save time ([`Snapshot::fallback_of`]).
    #[serde(default)]
    pub fallback: Option<String>,
    /// Owner override of the derived `/v1/models` capability facts
    /// (model-capabilities design §7): a JSON object with optional keys
    /// `capabilities` (deep-merged over what the GGUF/config derives),
    /// `max_output_tokens`, `notes` (appended). Applied by
    /// `capabilities::apply_owner_override`, which sets `source: "owner"` on
    /// the result. `None` = no override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities_override: Option<serde_json::Value>,
    /// Ladder rungs above the base (ladder design §4.1): the row's own
    /// `gguf_path` + `params.ctx_size` are rung 1, unchanged; each entry here
    /// is one higher rung. Empty (the default) means "not a ladder" — see
    /// [`Self::is_ladder`]. `#[serde(default)]` so a frame or a row written
    /// before this field existed reads as "not a ladder" rather than failing
    /// to parse.
    #[serde(default)]
    pub ladder: Vec<crate::ladder::Rung>,
}

impl LocalModel {
    /// Move any [`PROMOTED_ARGS`](crate::config::llama_params) out of `args` and into `params`.
    ///
    /// Only fills a slot that is still unset: an explicitly configured field
    /// always wins over a leftover arg, and the arg is dropped either way so
    /// the renderer cannot emit the same flag twice. Paths are stored
    /// relative to the models dir, matching `gguf_path`, so an arg written as
    /// the in-container `/models/foo/bar.gguf` loses that prefix here.
    pub fn hoist_promoted_args(&mut self) {
        hoist_promoted_args_into(&mut self.params, &mut self.args);
    }
}

/// What an [`AuxModel`] is served as. Every kind is a llama.cpp GGUF in its
/// own container; they differ only in which flag the rendered argv carries
/// and which ingress may route to them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AuxKind {
    /// `--embeddings` — served through `/v1/embeddings`.
    Embed,
    /// `--reranking` — served through llama-server's `/v1/rerank`.
    ///
    /// **Never** through `/v1/embeddings`: llama-server answers an embeddings
    /// request against a reranker with HTTP 200 and an all-zero
    /// vector, which would poison whatever corpus is being built. The refusal
    /// lives in [`Snapshot::aux_model_for`]'s caller (`proxy::embeddings_inner`).
    Rerank,
    /// A decision model (decision-models design §3.1): its header carries
    /// `{arch}.decision.type`, and llama-server answers TypeSafe's System One
    /// questions on `/v1/systemone` from it. No kind flag: the server turns
    /// on embedding mode itself for the types that need it, and
    /// `--reranking` crashes it at load (§1.4, Appendix A.10).
    Decision,
}

impl AuxKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Embed => "embed",
            Self::Rerank => "rerank",
            Self::Decision => "decision",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "embed" => Some(Self::Embed),
            "rerank" => Some(Self::Rerank),
            "decision" => Some(Self::Decision),
            _ => None,
        }
    }

    /// The route that serves a row of this kind
    /// ([`lmgw_api_types::public_names::aux_endpoint`], which the aux editor
    /// names it by).
    pub fn endpoint(&self) -> &'static str {
        lmgw_api_types::public_names::aux_endpoint(self.as_str())
    }
}

/// Where an aux row computes when it says so (decision-models design §3.3).
/// The CPU is the only value: a row without one runs on the GPU, as every aux
/// row did before the field existed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AuxBackend {
    /// `--n-gpu-layers 0`, and the class's run args without the GPU
    /// passthrough: no VRAM charged, never evicted, served under the GPU
    /// hold ([`crate::runtime::Placement::Cpu`]).
    Cpu,
}

impl AuxBackend {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "cpu" => Some(Self::Cpu),
            _ => None,
        }
    }
}

/// A model served by the *second* llama-server router container — the **aux**
/// router (§8), so named because it hosts every small stateless model class:
/// embeddings, rerankers and decision models. Slimmer than [`LocalModel`] —
/// none of them uses chat sampling/jinja/speculative-decode params. Exposure
/// goes through the synthetic aux upstream under [`Settings::aux_router`]'s
/// prefix, so there is no `public` flag here: enabled = routable.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuxModel {
    pub id: i64,
    /// Client-facing id (under the aux upstream prefix); also what `--alias`
    /// makes llama-server answer to.
    pub model_id: String,
    /// GGUF path relative to the aux models dir (mounted at /models).
    pub gguf_path: String,
    /// Embedding, reranking or decisions; decides the flag the rendered argv
    /// carries.
    pub kind: AuxKind,
    /// `--pooling` strategy (`none` | `mean` | `cls` | `last` | `rank`);
    /// `None` lets llama-server pick the model's default. Always `None` for
    /// [`AuxKind::Rerank`] — `reranking = true` selects rank pooling itself and
    /// a second `pooling` key breaks it (spike-verified) — and for
    /// [`AuxKind::Decision`], whose server reads the head the file declares.
    pub pooling: Option<String>,
    /// `--ctx-size`; `None` = llama-server default.
    pub ctx_size: Option<i64>,
    /// `--ubatch-size` (decision-models design §3.3); `None` = llama-server's
    /// default. An encoder whose input llama-server cannot split
    /// ([`crate::runtime::aux_models::splits_input`]) evaluates a whole input in one
    /// ubatch, so this bounds every input it answers.
    pub ubatch_size: Option<i64>,
    /// `--batch-size`; `None` = llama-server's default. llama.cpp lowers the
    /// ubatch to the batch, and embedding mode lowers the batch to the ubatch,
    /// so a row that raises one raises both.
    pub batch_size: Option<i64>,
    /// `--mmproj`: a projector relative to the aux models dir, rendered onto
    /// `/models` like `gguf_path`. Charged in the row's VRAM footprint.
    pub mmproj_path: Option<String>,
    /// `Some(Cpu)` runs the row on the CPU (§3.3): `--n-gpu-layers 0`, no GPU
    /// passthrough in the inherited run args, no VRAM charged, served under
    /// the GPU hold. `None` runs it on the GPU.
    pub backend: Option<AuxBackend>,
    /// `--threads`. `None` renders nothing on the GPU, and on the CPU this
    /// machine's physical cores (the logical CPU count where the core
    /// topology cannot be read), as an audio row switched to the CPU does —
    /// unless the row's freeform args name a count, which then renders
    /// ([`crate::runtime::aux_models::threads_in_effect`]).
    pub threads: Option<i64>,
    /// Freeform extra llama-server flags without a dedicated field.
    pub args: Vec<String>,
    /// `--sleep-idle-seconds` (0 = never sleep).
    pub idle_seconds: i64,
    pub enabled: bool,
    /// Per-model container image override (§3.1); `None` inherits
    /// [`Settings::aux_router`]'s `image`.
    pub image: Option<String>,
    /// Per-model `podman run` args override (§3.1); `None` inherits
    /// [`Settings::aux_router`]'s `extra_run_args`.
    pub extra_run_args: Option<Vec<String>>,
    /// Start this model's own container at app launch (§3.1, §3.4).
    pub warm_start: bool,
    /// The one fallback (openai egress design §14.2): the model or alias
    /// that answers whenever this row cannot — the GPU hold, a benchmark,
    /// VRAM outside lmgw, a deferred background request, a disabled row —
    /// as written, trimmed. `None` = no fallback. Re-validated at use, never
    /// trusted from save time ([`Snapshot::fallback_of`]).
    #[serde(default)]
    pub fallback: Option<String>,
}

/// A model served by the audio.cpp container (`audiocpp_server`). One entry
/// per `models[]` item in the generated `server.json`. Exposure and aliasing
/// go through a managed upstream row (see [`Settings::audio`]), the same
/// pattern as the aux router: enabled = in the config = in the upstream's
/// catalog = routable.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioModel {
    pub id: i64,
    /// Server id / client-facing id (under the audio upstream prefix).
    pub model_id: String,
    /// audio.cpp model-loader family (`qwen3_tts`, `pocket_tts`, …).
    pub family: String,
    /// Model root directory, relative to the audio models dir (mounted at
    /// /models in-container); rendered as `/models/<path>` in server.json.
    pub path: String,
    /// `--task`: tts | asr | gen | clon | vc | svc | s2s | sep | vad | diar |
    /// align | vdes | spk | midi.
    pub task: String,
    /// `offline` (default) or `streaming` (families with streaming support).
    pub mode: String,
    /// Per-model override of [`AudioSettings::lazy_load`]: `Some(false)` loads
    /// this model at container start even though the class defers loads,
    /// `Some(true)` the other way round. `None` inherits the class.
    #[serde(default)]
    pub lazy: Option<bool>,
    /// Per-model `busy_timeout_ms`, and the **ceiling** a request's own
    /// `busy_timeout_ms` is clamped to. `None` inherits
    /// [`AudioSettings::busy_timeout_ms`]. Model runtimes differ by orders of
    /// magnitude — a TTS clip is seconds, a music generation is minutes — so
    /// one class-wide bound is either too tight for the slow rows or useless
    /// for the fast ones.
    #[serde(default)]
    pub busy_timeout_ms: Option<i64>,
    /// Per-model override of [`AudioSettings::backend`]: `Some("cpu")` runs
    /// this row on the CPU — no VRAM charged, never evicted, served under
    /// the GPU hold ([`crate::runtime::Placement`]). `None` inherits the
    /// class. Only `cpu` is accepted per row: another GPU backend is a class
    /// setting, tied to the image.
    #[serde(default)]
    pub backend: Option<String>,
    /// Per-model override of [`AudioSettings::threads`]. `None` inherits:
    /// the class's figure for a row on the class's backend, this machine's
    /// physical cores for a row switched to the CPU
    /// ([`crate::runtime::audio::engine_settings`]).
    #[serde(default)]
    pub threads: Option<i64>,
    /// `default_request_options`: request options applied to every request for
    /// this model, each overridable by the request that names it. Where
    /// `load_options` and `session_options` configure the *model*, these are
    /// defaults for the *call* — a language, a speaking rate, a step count.
    #[serde(default)]
    pub default_request_options: serde_json::Map<String, serde_json::Value>,
    /// `model_spec_override`: a `<family>.json` spec file (or a directory of
    /// them) that replaces the catalog lookup for this row, as a path relative
    /// to the audio models dir. This is what serves a family whose spec the
    /// container image does not carry yet — the engine binary's `model_specs`
    /// are baked in at build time, and the family list moves faster than the
    /// image does.
    #[serde(default)]
    pub model_spec_override: Option<String>,
    /// `config` / `weight`: which named asset to load when the model directory
    /// holds more than one — a spec's discovered configs and weights are
    /// addressed by id. `None` lets the loader pick, which is right whenever
    /// the directory is unambiguous.
    #[serde(default)]
    pub config_id: Option<String>,
    #[serde(default)]
    pub weight_id: Option<String>,
    /// Model-load options (`load_options` in server.json), e.g. language.
    pub load_options: serde_json::Map<String, serde_json::Value>,
    /// Session/runtime options (`session_options` in server.json), e.g.
    /// quantization weight types.
    pub session_options: serde_json::Map<String, serde_json::Value>,
    /// Named voice presets (`voice_presets` in server.json): name -> either
    /// `{"voice_id": …}` (a voice the model ships) or `{"voice_ref": …,
    /// "reference_text": …}` (a clip to clone from). A request's `voice` picks
    /// one by name. Without presets a cloning TTS model draws a new random
    /// speaker per request, so this is what makes a voice repeatable.
    pub voice_presets: serde_json::Map<String, serde_json::Value>,
    /// `default_voice_preset`: used when a request names no voice. Either a
    /// preset name from the map above or an inline preset object; `None`
    /// leaves the key out of server.json entirely.
    pub default_voice_preset: Option<serde_json::Value>,
    pub enabled: bool,
    /// Per-model container image override (§3.1); `None` inherits
    /// [`AudioSettings::image`].
    pub image: Option<String>,
    /// Per-model `podman run` args override (§3.1); `None` inherits
    /// [`AudioSettings::extra_run_args`].
    pub extra_run_args: Option<Vec<String>>,
    /// Start this model's own container at app launch (§3.1, §3.4).
    pub warm_start: bool,
    /// The one fallback (openai egress design §14.2): the model or alias
    /// that answers whenever this row cannot — the GPU hold, a benchmark,
    /// VRAM outside lmgw, a deferred background request, a disabled row —
    /// as written, trimmed. `None` = no fallback. Re-validated at use, never
    /// trusted from save time ([`Snapshot::fallback_of`]).
    #[serde(default)]
    pub fallback: Option<String>,
    /// What this model's container was measured to hold on the GPU once it
    /// had served a request (realtime design §9.4, [`crate::vram::residency`]).
    ///
    /// `None` is "not learned yet", and the row is then charged at its
    /// on-disk size — never at a guessed multiple of it. Learned by the
    /// gateway, never written by the owner's edits; `audio_model_set`'s
    /// `clear: "residency"` is the owner's reset.
    #[serde(default)]
    pub residency: Option<LearnedResidency>,
}

/// A learned audio residency: the figure, when it was read, and the
/// configuration it was read under ([`crate::vram::residency::resident_key`]).
/// A row whose configuration changed keeps the figure but is not charged by
/// it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LearnedResidency {
    pub bytes: u64,
    /// `datetime('now')` of the reading.
    pub learned_at: String,
    /// The 12-hex configuration key the figure belongs to.
    pub key: String,
}

/// One image-generation pipeline, served by stable-diffusion.cpp's
/// `sd-server` in its own container (image-generation design §4).
///
/// The fourth local class, and the one that names its weights as a **map**
/// rather than as columns: one row is one pipeline, and which files a pipeline
/// needs depends on its family (a standalone DiT plus a VAE plus one to three
/// text encoders, or a single all-in-one checkpoint). sd.cpp adds a family —
/// and its flag — every few weeks, so [`Self::files`]' keys are validated
/// against the image's own `--help` ([`crate::sdcpp_caps`]) instead of being
/// frozen into a Rust enum here.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageModel {
    pub id: i64,
    /// Client-facing id under the image prefix (`image/<model_id>`), and what
    /// the container name is derived from.
    pub model_id: String,
    /// Flag key → path **relative to the image models dir**: `model`,
    /// `diffusion_model`, `vae`, `clip_l`, `clip_g`, `t5xxl`, `llm`,
    /// `llm_vision`, `clip_vision`, `taesd`, `control_net`, `ip_adapter`,
    /// `photo_maker`, `upscale_model`, `high_noise_diffusion_model`,
    /// `tokenizer`, `lora_model_dir`, `hires_upscalers_dir`, `embd_dir`, …
    ///
    /// Keys are the long flag with `-` → `_`
    /// ([`crate::sdcpp_caps::canonical_key`]); the renderer maps each back to
    /// the image's exact spelling, which mixes separators (`--clip_l` but
    /// `--diffusion-model`). **Exactly one of `model` / `diffusion_model` is
    /// required** — an all-in-one checkpoint or a standalone diffusion model,
    /// never both and never neither.
    #[serde(default)]
    pub files: serde_json::Map<String, serde_json::Value>,
    /// Runtime + default-generation flags, same canonical-key convention:
    /// `type`, `offload_to_cpu`, `diffusion_fa`, `vae_tiling`, `cfg_scale`,
    /// `steps`, `sampling_method`, `width`, `height`, … A JSON `true` renders
    /// as a bare switch, anything else as `--flag value`.
    #[serde(default)]
    pub args: serde_json::Map<String, serde_json::Value>,
    /// What the operator says this pipeline does: `["img_gen"]` or
    /// `["img_gen","vid_gen"]`. Drives `task`/`endpoints` on `/v1/models`
    /// before the container has ever run, and is compared against the probed
    /// `supported_modes` at start — a mismatch is a warning, never a silent
    /// correction.
    #[serde(default)]
    pub modes: Vec<String>,
    /// The pipeline takes reference images (Kontext, Qwen-Image-Edit,
    /// Z-Image-Omni) and may serve `/v1/images/edits`.
    ///
    /// Load-bearing rather than descriptive: sd-server **segfaults** on a
    /// reference-image request against a pipeline that cannot take one
    /// (measured, §12.8), so lmgw refuses that request itself.
    #[serde(default)]
    pub edit: bool,
    pub enabled: bool,
    /// Per-model container image override; `None` inherits
    /// [`ImageSettings::image`].
    pub image: Option<String>,
    /// Per-model `podman run` args override; `None` inherits
    /// [`ImageSettings::extra_run_args`].
    pub extra_run_args: Option<Vec<String>>,
    /// Start this model's own container at app launch.
    pub warm_start: bool,
    /// Idle seconds before lmgw stops this model's container and frees the
    /// GPU (0 = never). A real column from day one, unlike audio's: a loaded
    /// pipeline is 7–13 GiB nothing else can use (§3, §9).
    pub idle_seconds: i64,
    /// The one fallback (openai egress design §14.2): the model or alias
    /// that answers whenever this row cannot — the GPU hold, a benchmark,
    /// VRAM outside lmgw, a deferred background request, a disabled row —
    /// as written, trimmed. `None` = no fallback. Re-validated at use, never
    /// trusted from save time ([`Snapshot::fallback_of`]).
    #[serde(default)]
    pub fallback: Option<String>,
    /// Owner override of the derived `/v1/models` capability facts
    /// (model-capabilities design §7), exactly as [`LocalModel`] types it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities_override: Option<serde_json::Value>,
    /// The learned transient peak: the largest `used − idle` delta the VRAM
    /// sampler has measured on the device while this row had a request in
    /// flight (§9, and [`crate::vram::peak`]).
    ///
    /// `None` is "not learned yet" and is charged as nothing — never as a
    /// guessed multiple of the file sizes. This is the only number in the row
    /// lmgw writes by itself; everything else here is the owner's.
    #[serde(default)]
    pub peak_extra_bytes: Option<u64>,
    /// When [`Self::peak_extra_bytes`] was observed (`datetime('now')`), so a
    /// surface can say how old the figure is. `None` whenever the peak is.
    #[serde(default)]
    pub peak_learned_at: Option<String>,
    /// The learned idle residency (migration 0103): what the container of
    /// a row whose weights all wait off the card (`offload_to_cpu`, a whole
    /// `params_backend cpu|disk`) was read holding per process while it was
    /// up and idle — sd-server's own context, outside the budget admission's
    /// partial fit holds it to ([`crate::vram::partial`]); no working budget
    /// (that is [`Self::work_bytes`]). `None` is "not measured yet"; written
    /// by lmgw only, reset with the peak.
    #[serde(default)]
    pub idle_bytes: Option<u64>,
    /// The smallest `--max-vram` budget a generation of this row completed
    /// under (migration 0104): what VRAM admission knows it renders with
    /// when the whole does not fit ([`crate::vram::partial`]). `None` is
    /// "not measured yet"; written by lmgw only, lowered by each smaller
    /// budget that works, reset with the peak.
    #[serde(default)]
    pub work_bytes: Option<u64>,
    /// The engine [`Self::peak_extra_bytes`], [`Self::idle_bytes`] and
    /// [`Self::work_bytes`] were learned under
    /// ([`crate::vram::plan::image::engine_key`], migration 0105): figures
    /// under another key than the row resolves to now count as not measured.
    /// `None`: learned before the key existed, so none of them count.
    #[serde(default)]
    pub learned_key: Option<String>,
    /// How the chat model writes this row's prompts (chat-media-tools design
    /// §3.4). `None` derives it from the recipe
    /// [`crate::image_recipes::match_path`] finds for the row's weights.
    #[serde(default)]
    pub prompt_style: Option<PromptStyle>,
    /// How a running generation's preview is drawn (design §5.2). `None` is
    /// the default: `proj` where the probed build offers it, else none.
    #[serde(default)]
    pub preview_mode: Option<PreviewMode>,
}

/// The one mode every image row has unless it says otherwise.
pub const IMAGE_MODE_DEFAULT: &str = "img_gen";

/// The mode of a pipeline that makes video (`POST /sdcpp/v1/vid_gen`).
pub const IMAGE_MODE_VIDEO: &str = "vid_gen";

impl ImageModel {
    /// Whether the row says its pipeline makes video (`vid_gen` among its
    /// modes).
    pub fn makes_video(&self) -> bool {
        self.modes.iter().any(|m| m == IMAGE_MODE_VIDEO)
    }

    /// Whether the row says its pipeline draws stills: `img_gen` among its
    /// modes, which a row that names none has.
    pub fn makes_images(&self) -> bool {
        self.modes().iter().any(|m| m == IMAGE_MODE_DEFAULT)
    }

    /// Whether the row says its pipeline makes video and no still: the rows
    /// the image routes refuse and `/v1/models` publishes without a route
    /// (video-generation design §3). A row whose modes name neither word
    /// (`modes` is not checked when a row is saved) is none of these: it
    /// stays the image row it was published and served as before video.
    pub fn video_only(&self) -> bool {
        self.makes_video() && !self.makes_images()
    }

    /// The declared modes, with the default applied for a row that names
    /// none — so a caller never has to decide what an empty list means.
    pub fn modes(&self) -> Vec<String> {
        if self.modes.is_empty() {
            vec![IMAGE_MODE_DEFAULT.to_string()]
        } else {
            self.modes.clone()
        }
    }
}
