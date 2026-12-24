//! Settings

use super::*;
use serde::{Deserialize, Serialize};

/// `GET /api/settings-full`. Secrets never round-trip — only `has_*` flags.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct SettingsFull {
    pub bind_addr: String,
    pub auth_enabled: bool,
    pub retention_days: i64,
    pub retention_max_rows: i64,
    pub jobs_retention_days: i64,
    pub jobs_max_rows: i64,
    /// Days an ended async document-conversion job and its stored results
    /// are kept; `0` keeps them (document-conversion design §7.3).
    pub documents_job_retention_days: i64,
    /// The page-reading model (Settings › Document conversion › Model help, "Read
    /// pages with a model"); empty: none chosen. Read only here: the
    /// `settings_set` op is its one writer.
    pub documents_page_reader: String,
    /// The picture-description model (Settings › Document conversion › Model help,
    /// "Describe pictures with"); empty: none chosen. Read only here, like
    /// `documents_page_reader`.
    pub documents_picture_alias: String,
    /// Settings › Document conversion' "Transcribe audio with": the alias audio and
    /// video files are transcribed with in a conversion; empty: none chosen,
    /// so they are not transcribed (document-conversion design §4.4, WP7).
    pub documents_asr_alias: String,
    /// Keep hourly usage rollups this many months; `0` = forever.
    pub usage_retention_months: i64,
    /// The label every amount on the Usage page is shown under. One currency,
    /// no conversion — changing it relabels, it never converts.
    pub currency: String,
    /// Alias whose price answers the local-vs-cloud counterfactual; empty =
    /// the panel says no reference is configured.
    pub local_reference_alias: String,
    /// Spend ceiling across every key, in currency micro-units. `0` = none.
    pub global_budget_micro: i64,
    /// `day | month | total`.
    pub global_budget_period: String,
    /// Seconds before an upstream remembered out of quota is asked again,
    /// when its answer carried no `Retry-After`; until then a model with a
    /// fallback on it answers with the fallback.
    pub quota_recheck_seconds: u64,
    pub max_body_mb: u32,
    /// The system prompt new Chat threads start with, as in force: the
    /// configured prompt, or the built-in one when none was written.
    pub chat_system_prompt: String,
    /// The built-in default, which saving `chat_system_prompt` as this text
    /// returns to.
    pub chat_system_prompt_builtin: String,
    /// How a text PDF attached in Chat starts out: `text | images | ask`.
    pub chat_pdf_mode: String,
    /// The Chat's speech-to-text alias — dictation, realtime mode and audio
    /// attachments; empty = `realtime.asr_alias`.
    pub chat_stt_alias: String,
    /// The Chat's text-to-speech alias; empty = `realtime.tts_alias`.
    pub chat_tts_alias: String,
    /// The Chat's voice, chosen for the Chat's text-to-speech model; empty =
    /// none named, so realtime's chain decides (`realtime.default_voice`,
    /// then the model's default). A thread that speaks with another model
    /// does not take it.
    pub chat_voice: String,
    /// The Chat's speech instructions; empty = `realtime.speech_instructions`.
    pub chat_speech_style: String,
    /// The language the user speaks (ISO 639-1), what the speech-to-text
    /// model is told; empty = none.
    pub chat_voice_language: String,
    /// The language replies are in (ISO 639-1): the model answers in it
    /// and the voice speaks it; empty = `chat_voice_language`.
    pub chat_voice_reply_language: String,
    /// Where the Chat's own speech models (as saved) do not take their
    /// language as set — an ASR that detects `chat_voice_language` itself, a
    /// voice that cannot speak the reply language; empty without a language.
    pub chat_voice_language_notes: Vec<crate::chat_voice::LanguageNote>,
    /// Read Chat replies aloud as they stream.
    pub chat_read_aloud: bool,
    /// `semantic_vad | server_vad | push_to_talk`.
    pub chat_turn_detection: String,
    /// `off | on`: whether a voice turn goes to the chat model as audio
    /// when the model that answers it takes audio input, wherever it runs
    /// (experimental).
    pub chat_voice_audio_input: String,
    /// Tokens of knowledge-base excerpts one Chat turn may carry (> 0).
    pub chat_kb_budget_tokens: u32,
    /// Titles from cloud models: a conversation answered by a cloud model
    /// gets a title from it after its first reply too. Off (the default):
    /// only a conversation on a local model gets a title from its model.
    pub chat_titles_from_cloud: bool,
    /// The image and audio tools' default models (`GET
    /// /chat/api/media/defaults` lists the choices and says which no longer
    /// resolve); an absent field is no default. A folder and a thread can
    /// override each.
    pub chat_media_defaults: crate::chat_media::MediaDefaults,
    /// The personality profile new Chat threads start with
    /// (`GET /chat/api/profiles`); `null` for none ("Default").
    pub chat_profile: Option<i64>,
    /// Archive a Chat thread this many days after its last activity; `0`
    /// disables auto-archive. Reversible: a pin, a restore or a message sent
    /// into the thread brings it back.
    pub chat_archive_days: i64,
    /// Delete an archived, unpinned Chat thread this many days after it was
    /// archived; `0` keeps archived threads forever.
    pub chat_purge_days: i64,
    /// Days the Chat change feed keeps its records; `0` = all.
    pub chat_feed_retention_days: i64,
    /// Seconds between the Chat feed's keep-alive comments (1 to
    /// `chat_feed_keepalive_max_s`).
    pub chat_feed_keepalive_s: u32,
    /// The longest keep-alive a feed may ask for itself (`?keepalive_s=`),
    /// in seconds (1 to `chat_feed::MAX_KEEPALIVE_S`).
    pub chat_feed_keepalive_max_s: u32,
    /// Records the Chat feed reads per query while a client catches up
    /// (≥ 1).
    pub chat_feed_page_size: u32,
    /// Live Chat feed events held for a slow client before it gets a fresh
    /// `state` instead (≥ 1).
    pub chat_feed_live_buffer: u32,
    /// The gateway's self-admin level: what the `lmgw__*` tools may do, for
    /// every caller, a paired device's own level capped by it.
    pub self_admin: crate::AdminLevel,
    pub sampling_alias: String,
    pub responses_max_tool_calls: u32,
    pub responses_timeout_seconds: u64,
    pub responses_store: bool,
    pub responses_retention_hours: i64,
    pub responses_max_chains: i64,
    /// Room reserved for one extraction reply.
    pub docs_ingest_reply_tokens: u32,
    /// Texts per embedding call during ingest and re-embed.
    pub docs_embed_batch: u32,
    /// Politeness pause between two fetches to the same host, ms.
    pub docs_fetch_delay_ms: u64,
    /// Alias the rerank stage calls; empty = the aux router's single enabled
    /// rerank model, and the search trace names the reason when there is none.
    pub docs_rerank_model: String,
    /// The stage defaults a request that overrides nothing starts from.
    pub docs_search: DocsSearchDefaults,
    pub update_check_enabled: bool,
    pub has_update_token: bool,
    pub has_hf_token: bool,
    /// Where container builds keep their git mirrors, per-run worktrees and
    /// logs, as configured. `None` = the default, which
    /// `builds_dir_effective` spells out.
    pub builds_dir: Option<String>,
    /// The directory builds actually use: `builds_dir`, else
    /// `<data_dir>/builds` (a dev instance: `~/.cache/lmgw-dev/builds`).
    pub builds_dir_effective: String,
    /// Why builds would refuse to run in `builds_dir_effective` (it is on
    /// tmpfs, i.e. RAM); `None` when they would not.
    pub builds_dir_warning: Option<String>,
    /// Forge API tokens by host. Values are always the
    /// `<set>` placeholder — a token never round-trips.
    pub forge_tokens: std::collections::BTreeMap<String, String>,
    /// How often the build update check runs, in hours. `0` = off.
    pub build_update_check_hours: u32,
    /// GPU admission control.
    pub vram: VramSettingsDto,
    /// The manual GPU hold — orthogonal to `vram`
    /// above: a switch on the resolve/start paths, not a capacity policy.
    pub hold: HoldSettingsDto,
    /// Podman container name prefix for the per-model container runtime:
    /// `<container_prefix>-<class>-
    /// <slug>-<hash6>`.
    pub container_prefix: String,
    /// The DNS suffix a service agent's UI is served under,
    /// default `localhost`: `http://<id>.<agent_origin_suffix>:<bind port>/`.
    pub agent_origin_suffix: String,
    /// Why the **stored** suffix shadows the gateway, when it does. It is validated on write, but
    /// `bind_addr`, this machine's host
    /// name and its search domains are the other side of that rule and move
    /// without it: this is the same sentence the boot log carries, so a
    /// gateway that started shadowing says so where the setting is read rather
    /// than only where it was typed. `None` on a gateway that shadows nothing.
    pub agent_origin_suffix_warning: Option<String>,
    /// The stock image a manifest's `script` step runs in, default
    /// `docker.io/library/node:24-alpine`.
    pub agent_script_image: String,
    pub router: RouterSettings,
    pub aux_router: AuxRouterSettings,
    pub audio: AudioSettings,
    /// The stable-diffusion.cpp class.
    pub image: ImageSettings,
    /// `GET /v1/realtime`, spoken conversations.
    pub realtime: crate::realtime::RealtimeSettings,
    /// The device MCP host link's limits (client-apps design §5.1).
    pub mcp: crate::mcp_host::HostSettings,
    /// The device listener and the bounds of its trust (Settings → Network
    /// & access → Devices, device link design §9.1).
    pub devices: crate::device_link::DevicesSettings,
    /// The main listener's TLS (Settings → Network & access → TLS,
    /// headless server design §4).
    pub tls: crate::TlsSettings,
    /// The TLS listener's state and its certificate (D8).
    pub tls_status: crate::TlsStatus,
    /// The one public origin (D9); empty = derived from the TLS listener,
    /// else from `bind_addr`.
    pub public_url: String,
    /// The base URL people and other machines are handed now: `public_url`,
    /// else the TLS listener's, else the plain listener's.
    pub public_base_url: String,
    /// Proxy mode's trusted peers (§4.5), addresses and CIDR networks as
    /// stored (`127.0.0.1/32`); empty = off.
    pub trusted_proxies: Vec<String>,
    /// Proxy mode as it runs: the first peers, its warnings, the refusals.
    pub proxy_status: crate::ProxyStatus,
    /// "Agent pages are unreachable from other machines" (D27): set while
    /// other machines reach this dashboard and the agent origin suffix is
    /// `localhost`.
    pub agent_origin_remote_warning: Option<String>,
    /// Accounts (Settings → Network & access → Accounts, headless server
    /// design §5): `accounts.session_days`, and the switch's state with
    /// the counts it names.
    pub accounts: AccountsSettingsDto,
    pub accounts_status: crate::AccountsStatus,
    pub api_keys: Vec<ApiKeyRow>,
    pub data_dir: String,
    pub version: String,
    /// Where this lmgw runs (headless server design D2).
    pub deployment: Deployment,
    /// A dev instance (`LMGW_DEV`, a debug build of the tray app, the
    /// headless runner): Settings → About says so beside the deployment.
    pub dev: bool,
    /// The settings this server's container sets from its environment
    /// (§2.2), shown read-only; empty on the desktop.
    pub pinned: Vec<PinnedSetting>,
    /// The quit's length against the unit's stop timeout (D20), in
    /// container mode only; Settings → About shows it.
    pub stop_budget: Option<StopBudget>,
    /// A newer lmgw than this server runs (§6.3, ruling 13): in container
    /// mode, from the background check while `update_check_enabled` is on,
    /// or from an explicit `update_check`; Settings → About shows it.
    pub update_notice: Option<UpdateNotice>,
    /// The database copies container starts made before they migrated
    /// (ruling 14, §6.4), newest first; empty on the desktop, which makes
    /// none. Settings → About lists them with their sizes.
    pub migration_copies: Vec<MigrationCopy>,
    /// What of the backups folder cannot be read, in words (the folder, or
    /// an entry in it): the copies it hides are missing from
    /// `migration_copies`. `None` when everything was read.
    pub migration_copies_error: Option<String>,
    /// This machine's CPUs, read once (a derived fact, never settable): the
    /// thread count an audio row switched to the CPU runs with when it names
    /// none.
    pub host_cpu: HostCpu,
    /// What VRAM admission's headroom is now and where it comes from.
    pub headroom_now: HeadroomNow,
}

/// This machine's CPUs (reported as `host_cpu`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct HostCpu {
    /// Physical cores, or the logical count when the topology is unreadable
    /// (`source`).
    pub physical_cores: u32,
    /// Online logical CPUs, SMT siblings included.
    pub logical_cpus: u32,
    /// `topology` (counted from the kernel's CPU topology) | `logical` (the
    /// topology could not be read, so the logical count stands in).
    pub source: String,
}

/// The GPU hold settings. `active` is
/// reported here but never settable through `SettingsFullPatch` — it is
/// toggled only through the `hold_set` op, because engaging it has the side
/// effect of stopping containers.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct HoldSettingsDto {
    pub active: bool,
}

/// The GPU admission (VRAM) settings.
// Mirror of `config::VramSettings`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct VramSettingsDto {
    pub enabled: bool,
    /// How the headroom is set: learned from this machine (`auto`, the
    /// default) or `headroom_mb` as written (`fixed`).
    pub headroom_mode: HeadroomMode,
    /// The headroom's floor in MiB, kept free for other programs on each
    /// graphics card: in `auto` mode no more than the most they ever held on
    /// that card, with the learned room on top; in `fixed` mode as written
    /// (`headroom_now`).
    pub headroom_mb: u64,
    /// What is kept free for other programs on a card, by the card's id,
    /// where the owner declared it (Settings → GPU, device-ledger design
    /// §9.1): `always` an amount, or `nothing`. A card not listed is
    /// `automatic`, as `headroom_mode` says.
    pub keep_free: std::collections::BTreeMap<crate::DeviceId, KeepFree>,
    /// `0` = the device's real total, as the driver reports it (NVML on
    /// NVIDIA, amdgpu sysfs on AMD).
    pub budget_mb: u64,
    /// `0` = wait indefinitely.
    pub queue_timeout_seconds: u64,
    pub load_timeout_seconds: u64,
    pub unload_timeout_seconds: u64,
    /// Fall back when VRAM outside lmgw's control is short. Absent reads as on, like the server's
    /// own default.
    #[serde(default = "default_fallback_on_external")]
    pub fallback_on_external: bool,
}

fn default_fallback_on_external() -> bool {
    true
}

/// How VRAM admission's headroom is set (per-model containers §4, "Headroom").
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum HeadroomMode {
    /// Per graphics card, from what other programs did there: a floor
    /// (`headroom_mb`, no more than the most they ever held on the card)
    /// always kept free, and on top the learned room — the most they held
    /// there in the last 7 days less what they hold now — which lmgw gives
    /// up last, only when nothing else fits.
    #[default]
    Auto,
    /// `headroom_mb` as written, on every card.
    Fixed,
}

/// What VRAM admission keeps free for other programs on one graphics card,
/// as the owner declared it (Settings → GPU; device-ledger design §9.1,
/// WP13).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct KeepFree {
    pub mode: KeepFreeMode,
    /// With `always`: the amount kept free, in MiB, at least 1. Not read
    /// otherwise.
    pub mb: u64,
}

/// How a card's room for other programs is set ([`KeepFree`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum KeepFreeMode {
    /// As `headroom_mode` says: in `auto` the floor and the learned room, in
    /// `fixed` `headroom_mb`.
    #[default]
    Automatic,
    /// `mb` always, without exception: a model that would need it waits,
    /// goes on another card or falls back.
    Always,
    /// Nothing: the card is lmgw's. No floor and no learned room; a model
    /// still starting keeps its margin.
    Nothing,
}

/// What VRAM admission keeps free now and why (`GET /api/settings-full`'s
/// `headroom_now`, `lmgw__settings`' `vram.headroom`).
///
/// The headroom is kept per card (device-ledger design §9.1): a floor that
/// is never given up, and the learned room on top, which is given up last.
/// The top-level figures are the cards' sums; on a machine of one card they
/// are that card's.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct HeadroomNow {
    pub mode: HeadroomMode,
    /// What is kept free for other programs now, in bytes, every card's
    /// together: the floors and the learned room.
    pub bytes: u64,
    /// Of `bytes`, what is always kept free: each card's floor, its fixed
    /// value or its declared amount.
    pub floor_bytes: u64,
    /// Of `bytes`, the learned room: given up last, when nothing else fits.
    pub room_bytes: u64,
    /// What other programs hold at rest, in bytes: the lowest reading of the
    /// window, each card's together. A model is judged too large for a card
    /// against the card less this, the floor and its margin, never against
    /// the learned room.
    pub at_rest_bytes: Option<u64>,
    /// Hours of the window with readings — on several cards, of the card
    /// watched least.
    pub hours_seen: u64,
    /// The window, in days.
    pub window_days: u64,
    /// How often other programs' use is read, in seconds.
    pub sample_seconds: u64,
    /// The margin a model gets on top while it starts or is not measured
    /// yet, per class, with its source. It rides in every mode.
    pub margins: Vec<HeadroomMargin>,
    /// The whole of it in one sentence, as Settings shows it.
    pub sentence: String,
    /// Each card's part, in the driver's order: empty while no card is
    /// known (no device read and no reading yet).
    pub cards: Vec<HeadroomCard>,
    /// What a llama.cpp model is charged on each card for the engine itself
    /// (device-ledger design §4.2, ruling 17), in one sentence: each card by
    /// name and index with its figure, learned or the stated default.
    /// Empty while no card is known.
    pub engine_sentence: String,
}

/// One card's headroom (device-ledger design §9.1): what is kept free there
/// for other programs, and what it rests on.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct HeadroomCard {
    /// The card's stable id, which `headroom_forget`'s `card` and
    /// `vram.keep_free` take. Not a label: the card is shown by its name and
    /// index.
    pub id: crate::DeviceId,
    pub index: u32,
    /// The driver's name for the card; empty for a card with readings that
    /// no device read has listed yet.
    pub name: String,
    /// What the owner declared for this card (`vram.keep_free`):
    /// `automatic` where nothing is.
    pub keep: KeepFree,
    /// What is kept free here for other programs, in bytes: `floor_bytes`
    /// and `room_bytes`.
    pub bytes: u64,
    /// Always kept free here: the floor, the fixed value or the declared
    /// amount.
    pub floor_bytes: u64,
    /// The learned room here, given up last: the most other programs held
    /// here in the window less what they hold now. 0 outside `auto`.
    pub room_bytes: u64,
    /// The most other programs held here in the window, in bytes; `None`
    /// without readings here.
    pub most_bytes: Option<u64>,
    /// When they held `most_bytes` (the first hour they did), in local time.
    pub most_at: Option<String>,
    /// What they hold now: the newest reading, else at rest.
    pub now_bytes: Option<u64>,
    /// What other programs hold here at rest, in bytes.
    pub at_rest_bytes: Option<u64>,
    /// Hours of the window with readings here.
    pub hours_seen: u64,
    /// This card's part in one sentence, as Settings shows it beside the
    /// card's name.
    pub sentence: String,
    /// An amount to declare for this card, from what was seen here; `None`
    /// where nothing suggests one.
    pub suggest: Option<KeepFreeSuggestion>,
    /// What a llama.cpp model is charged on this card for the engine itself
    /// (device-ledger design §4.2), in bytes: the largest of the card's last
    /// five readings, once it has one.
    pub engine_bytes: u64,
    /// When the newest of those readings was taken on this card, in local
    /// time; `None` while the figure is the backend's stated default.
    pub engine_learned_at: Option<String>,
}

/// An amount Settings suggests keeping free on a card always
/// ([`HeadroomCard::suggest`]).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct KeepFreeSuggestion {
    /// The amount, in MiB: the card's floor and the most other programs
    /// used here beyond what they hold now, rounded up — "always" replaces
    /// the floor, so the amount carries it.
    pub mb: u64,
    /// The separate times in the window they used more than they hold now
    /// and the floor together.
    pub times: u64,
    /// The suggestion as Settings asks it.
    pub sentence: String,
}

/// `headroom_forget`'s arguments (device-ledger design ruling 10).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct HeadroomForgetArgs {
    /// The card whose readings are forgotten, by its id (`HeadroomCard.id`);
    /// absent: every card's.
    pub card: Option<crate::DeviceId>,
}

/// One class's margin for a model still starting or not measured yet.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct HeadroomMargin {
    /// `chat`, `aux`, `image` or `audio`.
    pub class: String,
    /// The margin in bytes (audio: at least this; as much as its estimate
    /// where that is more).
    pub bytes: u64,
    /// Where the figure comes from.
    pub source: String,
}

/// The chat/aux *class* settings.
/// `container_name`/`listen_port`/`models_max`/
/// `auto_start` left with router mode: names are derived, ports are dynamic,
/// and auto-start is the per-model `warm_start` flag.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct RouterSettings {
    /// Class default; a model's own `image` overrides it.
    pub image: String,
    pub models_dir: String,
    /// Class default; a model's own `extra_run_args` overrides it.
    pub extra_run_args: Vec<String>,
    pub public_prefix: String,
    /// Per-request ceiling for the class, in seconds: how long lmgw waits for
    /// an answer to start, and how long a streamed answer may then go
    /// without an event before lmgw ends it with an error. **0 = the maximum
    /// possible** — no deadline of lmgw's own. One per class since the four
    /// stopped sharing a single 600 s constant.
    pub request_timeout_seconds: u64,
}

/// The aux class settings: the chat/aux class fields, flat beside the prefix
/// of the decision rows (decision-models design §3.10). Dereferences to the
/// class fields.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct AuxRouterSettings {
    #[serde(flatten)]
    pub base: RouterSettings,
    /// Namespace of the decision rows (`decide` → `decide/<model id>`);
    /// embedders and rerankers are under `public_prefix`. Empty = bare ids.
    pub decision_prefix: String,
}

impl std::ops::Deref for AuxRouterSettings {
    type Target = RouterSettings;
    fn deref(&self) -> &RouterSettings {
        &self.base
    }
}

impl std::ops::DerefMut for AuxRouterSettings {
    fn deref_mut(&mut self) -> &mut RouterSettings {
        &mut self.base
    }
}

/// The audio class settings: the same fields as the chat/aux class settings,
/// plus the engine fields that flow into every audio model's own
/// `server.json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct AudioSettings {
    pub image: String,
    pub models_dir: String,
    pub backend: String,
    pub device: i64,
    pub threads: i64,
    pub lazy_load: bool,
    /// How long a request waits for a model that is already running before it
    /// fails with `503 server_busy`, in ms. **0 = wait forever.**
    pub busy_timeout_ms: i64,
    /// Unload the resident model after this long without a load or run,
    /// freeing its VRAM while the container stays up. **0 = never.**
    pub idle_unload_ms: i64,
    /// Free memory (host and GPU) a model load must leave behind, in MiB.
    /// **0 = no guard.**
    pub min_free_memory_mb: i64,
    /// Largest request body audiocpp_server buffers, in MiB. **0 = leave the
    /// key out**, so the engine's own 2 GiB default applies.
    pub max_request_body_mb: i64,
    /// Shared voice library as the container sees it (`/models/voices` by
    /// default — the Audio lab's own clips). Empty = no library.
    pub voice_dir: String,
    pub extra_run_args: Vec<String>,
    pub public_prefix: String,
    /// Per-request ceiling for the class, in seconds. 0 = the maximum possible — no deadline of
    /// lmgw's own.
    pub request_timeout_seconds: u64,
    /// The speech-to-text model that writes voice-library clip transcripts
    /// (its configured fallback answers as for any request). Empty = none:
    /// nothing is transcribed automatically.
    pub voice_transcribe_alias: String,
    /// What an audio catalog download takes: `pinned` (the commit the spec
    /// pins, `main` where it pins none — the default) or `latest` (`main`).
    pub catalog_revision: String,
}

/// The image class settings: the same fields as the chat/aux class settings
/// and no engine ones. sd-server has no config file, so everything
/// per-process is a flag in some row's `args`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ImageSettings {
    pub image: String,
    pub models_dir: String,
    pub extra_run_args: Vec<String>,
    pub public_prefix: String,
    /// Per-request ceiling for the class, in seconds. 0 = the maximum possible — no deadline of
    /// lmgw's own.
    pub request_timeout_seconds: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct AccountsSettingsDto {
    /// The desktop's switch (written only by `accounts_switch`).
    pub enabled: bool,
    /// A session's lifetime in days.
    pub session_days: u32,
    /// How many days the audit log keeps an entry; 0 keeps every entry.
    pub audit_days: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ApiKeyRow {
    pub id: i64,
    pub name: String,
    pub enabled: bool,
}

/// A write to the gateway's settings through the tool plane's patch:
/// `POST /api/op/settings_set` (and `lmgw__settings_set`). A patch that names
/// no setting, or one the checks refuse, is an error answer instead.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct SettingsSaved {
    /// Always `true`; a refusal is an error answer instead.
    pub ok: bool,
    /// The settings the call wrote, in the order the op applies them, by the
    /// patch's field names (`retention_days`, `jobs_retention_days`, …); a
    /// section's field is named under it (`realtime.asr_alias`).
    pub changed: Vec<String>,
    /// What was done, for a person to read; it says so when the rest of the
    /// configuration could not be reloaded after the save.
    pub message: String,
}

/// Engaging or releasing the GPU hold: `POST /api/op/hold_set` (and
/// `lmgw__hold_set`). The hold already being in the state asked for is not an
/// error: the answer reports the state and what is still working.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct HoldSet {
    /// Always `true`; a refusal is an error answer instead.
    pub ok: bool,
    /// Whether the hold is on now. A held model answers with its own
    /// fallback, where one is set.
    pub active: bool,
    /// The containers this call stopped, as `class/model` (empty when it
    /// stopped none, and when the hold was released or already as asked).
    pub stopped: Vec<String>,
    /// The containers left running because they are still working, as
    /// `class/model`; the next reaper tick stops them. When the hold was
    /// already as asked this is the registry's own view of what is working.
    pub draining: Vec<String>,
    /// The containers whose stop failed, as `class/model: reason`; they still
    /// hold GPU memory.
    pub failed: Vec<String>,
    /// The containers on the CPU, left running: they use no VRAM.
    pub kept_on_cpu: Vec<String>,
    /// The id of the benchmark run that engaging the hold aborted. Absent
    /// when no run was aborted: none was running, the hold was released, or it
    /// was already as asked.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(transform = crate::openapi_ext::non_null))]
    pub benchmark_aborted: Option<i64>,
    /// What was done, for a person to read: the failures are in the sentence
    /// as well as in `failed`.
    pub message: String,
}
