//! JSON + SSE admin plane (`/api/*`) for the Leptos UI (crates/lmgw-ui).
//!
//! Design (docs/design/ui-rebuild/plan.md, core-notes.md §12):
//! - Mutations wrap `crate::ops` 1:1 — validation, secret redaction and
//!   `reload_snapshot()` all live there; this layer only translates HTTP.
//! - Mounted like the rest of the dashboard plane: every route here needs
//!   [`Cap::Admin`](crate::principal::Cap::Admin) — an enabled owner key, in
//!   the session cookie or as a bearer (principals §3.2) — except
//!   `GET /api/version`, which a page may read before it has a session. The
//!   trust boundary is the principal, not `bind_addr`. `self_admin` is
//!   untouched by that: it stays the switch for the *agent-facing* tool
//!   plane, never for the human at the dashboard.
//! - Errors: every non-2xx body is an `ApiError`. `ops` returns bare
//!   `String` errors with no status semantics, so they map to 400 wholesale;
//!   unknown routes are 404.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::sse::{Event as SseFrame, KeepAlive, Sse};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use axum::Router;
use futures::stream::{self, Stream, StreamExt};
use lmgw_api_types as dto;
use serde::Deserialize;
use serde_json::Value;

use crate::detached::detached;
use crate::principal::Refusal;
use crate::state::SharedState;
use crate::telemetry::Event;

use super::audio;

mod held;
mod models_full;
use models_full::models_full;
mod responses_ops;

pub fn routes(state: &SharedState) -> Router<SharedState> {
    use crate::principal::Cap;
    use crate::server::require;

    Router::new()
        // The one read a page may do before it has a session (principals
        // §3.2): the footer prints the version, and so does the login view.
        // Registered in its own router so the `Admin` layer below cannot
        // reach it.
        .merge(
            Router::new()
                .route("/api/version", get(version))
                .route_layer(require(state, Cap::Public)),
        )
        .merge(admin_routes().route_layer(require(state, Cap::Admin)))
}

/// Everything on this plane that needs [`Cap::Admin`], which is everything
/// else: `/api/*` reads, the op dispatcher, the SSE feed.
fn admin_routes() -> Router<SharedState> {
    Router::new()
        // This document, generated (api-docs design §4.11) rather than
        // hand-maintained: `Admin`, so its `/v1/openapi.json` sibling below in
        // `server::build_router` can carry only the inference plane.
        // Compressed: the only route that is (`openapi/serve.rs`).
        .route(
            "/api/openapi.json",
            get(crate::openapi::admin_json).layer(tower_http::compression::CompressionLayer::new()),
        )
        .route("/api/status", get(status))
        .route("/api/connect", get(connect))
        .route("/api/logs", get(logs))
        .route("/api/events", get(events))
        .route("/api/models/full", get(models_full))
        .route("/api/local-model", get(local_model))
        .route("/api/local-model-check", get(local_model_check))
        .route("/api/gguf-files", get(gguf_files))
        .route("/api/model-inspect", get(model_inspect))
        .route("/api/local-model-plan", get(local_model_plan))
        .route("/api/ladder-rung-plan", get(ladder_rung_plan))
        .route("/api/llama-flags", get(llama_flags))
        .route("/api/upstreams", get(upstreams))
        .route("/api/wiring", get(wiring))
        .route("/api/mcp-servers", get(mcp_servers))
        .route("/api/mcp-servers/{id}/tools", get(mcp_server_tools))
        .route("/api/tools", get(tools))
        .route("/api/upstream-models", get(upstream_models))
        .route("/api/hf/repo", get(hf_repo))
        .route("/api/hf/downloads", get(hf_downloads))
        .route("/api/jobs", get(jobs))
        .route("/api/vram", get(vram))
        .route("/api/audio/catalog", get(audio_catalog))
        .route(
            "/api/settings-full",
            get(super::api_settings::settings_full),
        )
        .route("/api/responses", get(responses_index))
        .route("/api/responses/chain", get(responses_chain))
        // Usage analytics, cost & policy (usage-analytics design §5) — one
        // query surface, so a chart cannot invent its own arithmetic.
        .route("/api/usage/series", get(super::api_usage::series))
        .route("/api/usage/top", get(super::api_usage::top))
        .route("/api/usage/heat", get(super::api_usage::heat))
        .route("/api/usage/errors", get(super::api_usage::errors))
        .route("/api/usage/local", get(super::api_usage::local))
        .route("/api/usage/keys", get(super::api_usage::keys))
        .route("/api/usage/prices", get(super::api_usage::prices))
        .route("/api/usage/export.csv", get(super::api_usage::export_csv))
        .route("/api/op/{name}", post(op))
}

/// `Err(String)` from `ops` → 400 with a structured body. Shared with the
/// per-domain modules of this plane (`api_settings`, `api_agents`) so every
/// `/api` failure has one shape.
pub(super) fn ops_result(res: Result<Value, String>) -> Response {
    match res {
        Ok(v) => Json(v).into_response(),
        Err(message) => (
            StatusCode::BAD_REQUEST,
            Json(dto::ApiError {
                // A dev instance's models-dir refusal keeps its own code
                // through the string-typed ops it is raised in (a download, a
                // retry, a delete, a recipe or catalog install).
                code: crate::config::dev_models_dir_code(&message)
                    .unwrap_or("op_failed")
                    .into(),
                message,
                ..Default::default()
            }),
        )
            .into_response(),
    }
}

/// [`ops_result`] for an op that answers with a [`crate::principal::Refusal`]
/// of its own: the status and code it carries, so a task that panicked stays
/// the 500 `internal` it is and is not turned into a 400 `op_failed`.
pub(super) fn refused<T: serde::Serialize, E: Into<crate::principal::Refusal>>(
    r: Result<T, E>,
) -> Response {
    match r.map_err(Into::into).and_then(|v| {
        serde_json::to_value(v).map_err(|e| format!("Serializing the answer: {e}").into())
    }) {
        Ok(v) => Json(v).into_response(),
        Err(refusal) => refusal.into_response(),
    }
}

async fn version() -> Json<dto::VersionInfo> {
    Json(dto::VersionInfo {
        version: env!("CARGO_PKG_VERSION").into(),
    })
}

async fn status(State(st): State<SharedState>) -> Response {
    ops_result(crate::ops::backends::to_json(crate::ops::status(&st).await))
}

/// `GET /api/vram` — the GPU ledger and the admission queue (quickdoc §9b),
/// freshly measured, and the starts waiting for their engine image's
/// download (machine-check design §5). The same object the `vram` SSE frame
/// carries, so a page can fetch once and then follow the stream.
async fn vram(State(st): State<SharedState>) -> Response {
    Json(st.vram.view(&st).await).into_response()
}

async fn connect(State(st): State<SharedState>) -> Json<dto::ConnectInfo> {
    let snap = st.snapshot();
    let bases = crate::net::connect_bases(
        &snap.settings,
        snap.serving_tls.as_ref(),
        st.deployment().is_container(),
    )
    .into_iter()
    .map(|r| dto::BaseUrl {
        url: r.url,
        label: r.label,
    })
    .collect();
    let models = snap
        .exposed_models()
        .into_iter()
        .map(|m| dto::ConnectModel {
            name: m.name,
            source: m.source.to_string(),
        })
        .collect();
    let catalog_prefixes = snap
        .upstreams
        .values()
        .filter(|u| u.enabled && u.expose_all)
        .map(|u| {
            if u.expose_prefix.is_empty() {
                u.name.clone()
            } else {
                u.expose_prefix.clone()
            }
        })
        .collect();
    let device_port = snap
        .settings
        .devices
        .effective_port(&snap.settings.bind_addr)
        .ok();
    let device_urls = crate::devices::proposed_for_device(&snap.settings)
        .unwrap_or_default()
        .into_iter()
        .map(|p| dto::DeviceUrl {
            url: p.url,
            interface: p.interface,
            wireguard: p.wireguard,
        })
        .collect();
    Json(dto::ConnectInfo {
        bases,
        auth_enabled: snap.settings.auth_enabled,
        models,
        catalog_prefixes,
        device_port,
        device_urls,
    })
}

#[derive(Deserialize, schemars::JsonSchema)]
pub(crate) struct LogsQuery {
    limit: Option<i64>,
    /// `1`, `true`, `yes` or `on` (any case) lists errors only.
    // Deserialized as a string, not `Option<bool>`: serde's bool rejects
    // anything but `true`/`false`, so a hand-typed (or older) `?errors_only=1`
    // answered **400 Failed to deserialize query string** — a link that looks
    // right and returns nothing. See `truthy`.
    errors_only: Option<String>,
    alias: Option<String>,
    upstream: Option<String>,
    before_id: Option<i64>,
    /// Identity, not name: a key filter has to survive a rename.
    key_id: Option<i64>,
    /// One refusal or error kind — what the Usage page's errors chart links a
    /// segment to. Without it the link would silently return the unfiltered
    /// head, which looks like an answer.
    error_kind: Option<String>,
    class: Option<String>,
    /// Substring matches (case-insensitive) for what a Traffic filter box
    /// types; `alias`/`upstream` stay exact, which is what a link carries.
    alias_q: Option<String>,
    upstream_q: Option<String>,
}

/// The spellings a query-string boolean is allowed to arrive in.
fn truthy(v: &str) -> bool {
    matches!(
        v.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

/// Same row shape as the `request` SSE frame ([`dto::RequestRow`]), so the
/// live feed and pagination share one type. Goes to `store` directly rather
/// than `ops::logs`, which answers a subset of the columns.
async fn logs(State(st): State<SharedState>, Query(q): Query<LogsQuery>) -> Response {
    let filter = crate::store::LogFilter {
        alias: q.alias.filter(|s| !s.is_empty()),
        upstream_name: q.upstream.filter(|s| !s.is_empty()),
        errors_only: q.errors_only.as_deref().is_some_and(truthy),
        limit: q.limit.unwrap_or(50),
        before_id: q.before_id,
        key_id: q.key_id,
        error_kind: q.error_kind.filter(|s| !s.is_empty()),
        class: q.class.filter(|s| !s.is_empty()),
        alias_q: q.alias_q.filter(|s| !s.trim().is_empty()),
        upstream_q: q.upstream_q.filter(|s| !s.trim().is_empty()),
    };
    let currency = st.snapshot().settings.currency.clone();
    match crate::store::query_logs(&st.db, &filter).await {
        Ok(rows) => {
            let logs = rows
                .into_iter()
                .map(|r| {
                    // The rollup's own rule, read before the row's fields
                    // move into the frame (billable units §8.4).
                    let in_remainder = r.in_unpriced_remainder();
                    dto::RequestRow {
                        log_id: r.id,
                        ts: r.ts,
                        client_key: r.client_key,
                        ingress_proto: r.ingress_proto,
                        requested_alias: r.requested_alias,
                        upstream_name: r.upstream_name,
                        upstream_model: r.upstream_model,
                        egress_proto: r.egress_proto,
                        status: r.status as u16,
                        ttfb_ms: r.ttfb_ms,
                        total_ms: r.total_ms,
                        prompt_tokens: r.prompt_tokens,
                        completion_tokens: r.completion_tokens,
                        cached_in_tokens: r.cached_in_tokens,
                        cache_write_tokens: r.cache_write_tokens,
                        streamed: r.streamed,
                        error_kind: r.error_kind,
                        error_msg: r.error_msg,
                        mcp_tool: r.mcp_tool,
                        cost_micro: r.cost_micro,
                        class: r.class.unwrap_or_default(),
                        key_id: r.key_id,
                        max_tokens_clamped: r.max_tokens_clamped,
                        fallback_reason: r.fallback_reason,
                        rung: r.rung,
                        degraded: r.degraded,
                        audio_in_ms: r.audio_in_ms,
                        chars_in: r.chars_in,
                        images_out: r.images_out,
                        service_tier: r.service_tier,
                        price_note: r.price_note,
                        pricing: Some(dto::RowPricing {
                            currency: currency.clone(),
                            source: r.price_source,
                            in_remainder,
                            price_in: r.price_in,
                            price_out: r.price_out,
                            cost_in_micro: r.cost_in_micro,
                            cost_out_micro: r.cost_out_micro,
                            cost_units_micro: r.cost_units_micro,
                            price_per_audio_minute: r.price_per_audio_minute,
                            price_per_mchar: r.price_per_mchar,
                            price_per_image: r.price_per_image,
                            price_per_request: r.price_per_request,
                        }),
                        chat_thread_id: r.chat_thread_id,
                    }
                })
                .collect();
            Json(dto::LogsResponse { logs }).into_response()
        }
        Err(e) => ops_result(Err(e.to_string())),
    }
}

// ---------------------------------------------------------------------------
// Models domain
// ---------------------------------------------------------------------------

#[derive(Deserialize, schemars::JsonSchema)]
pub(crate) struct LocalModelQuery {
    id: Option<i64>,
    model_id: Option<String>,
    /// `chat` | `aux` | `image` | `audio`; absent looks in chat first, then aux, image and audio.
    target: Option<String>,
}

async fn local_model(State(st): State<SharedState>, Query(q): Query<LocalModelQuery>) -> Response {
    ops_result(crate::ops::backends::to_json(
        crate::ops::local_model_get(&st, q.id, q.model_id.as_deref(), q.target.as_deref()).await,
    ))
}

#[derive(Deserialize, schemars::JsonSchema)]
pub(crate) struct ModelIdQuery {
    model_id: Option<String>,
    target: Option<String>,
}

async fn local_model_check(
    State(st): State<SharedState>,
    Query(q): Query<ModelIdQuery>,
) -> Response {
    ops_result(crate::ops::backends::to_json(
        crate::ops::local_model_check(&st, q.model_id.as_deref(), q.target.as_deref()).await,
    ))
}

#[derive(Deserialize, schemars::JsonSchema)]
pub(crate) struct SearchQuery {
    search: Option<String>,
    /// `chat` (default) | `aux` | `audio` — which class's models dir to list.
    target: Option<String>,
}

async fn gguf_files(State(st): State<SharedState>, Query(q): Query<SearchQuery>) -> Response {
    ops_result(crate::modelinfo::gguf_files(&st, q.search.as_deref(), q.target.as_deref()).await)
}

#[derive(Deserialize, schemars::JsonSchema)]
pub(crate) struct FlagsQuery {
    search: Option<String>,
    /// A configured model id (any class) or an image reference; absent reads
    /// the chat class image (the flag vocabulary is per image).
    model: Option<String>,
}

async fn llama_flags(State(st): State<SharedState>, Query(q): Query<FlagsQuery>) -> Response {
    ops_result(crate::ops::backends::to_json(
        crate::ops::llama_flags(&st, q.search.as_deref(), q.model.as_deref()).await,
    ))
}

#[derive(Deserialize, schemars::JsonSchema)]
pub(crate) struct InspectQuery {
    path: String,
    /// `chat` (default) | `aux` — which class's models dir `path` is under.
    target: Option<String>,
}

async fn model_inspect(State(st): State<SharedState>, Query(q): Query<InspectQuery>) -> Response {
    ops_result(crate::ops::backends::to_json(
        crate::modelinfo::model_inspect(&st, &q.path, q.target.as_deref()).await,
    ))
}

/// `GET /api/local-model-plan`: a file on disk by `path`, or a file on
/// Hugging Face by `repo` and `file`, planned from its header before any
/// download (find-a-model design §9.3). One of the two forms.
#[derive(Deserialize, schemars::JsonSchema)]
pub(crate) struct PlanQuery {
    /// The weights GGUF relative to the target's models dir.
    path: Option<String>,
    /// A Hugging Face repo (`owner/name`), with `file`: the plan reads the
    /// file's header from the hub (1 to 16 MiB) before anything is downloaded.
    repo: Option<String>,
    /// The weights file's path in `repo`.
    file: Option<String>,
    /// `chat` (default) | `aux` | `image` — which class's models dir `path`
    /// is under; for `repo` + `file`, the class to plan for, else the
    /// header's.
    target: Option<String>,
}

async fn local_model_plan(State(st): State<SharedState>, Query(q): Query<PlanQuery>) -> Response {
    ops_result(
        crate::modelinfo::local_model_plan_of(
            &st,
            q.path.as_deref(),
            q.repo.as_deref(),
            q.file.as_deref(),
            q.target.as_deref(),
        )
        .await,
    )
}

/// The editor's ladder table: every rung shares cache types, projector and
/// drafter with the base row, so these mirror `LlamaParams`' own field names
/// rather than nesting a whole row.
#[derive(Deserialize, schemars::JsonSchema)]
pub(crate) struct RungPlanQuery {
    gguf_path: String,
    ctx_size: i64,
    cache_type_k: Option<String>,
    cache_type_v: Option<String>,
    mmproj_path: Option<String>,
    draft_gguf_path: Option<String>,
    n_gpu_layers: Option<i64>,
    /// The base row's `n_cpu_moe` and `moe_cache_mib`: the experts every
    /// rung keeps in host memory, and their cache on the card.
    n_cpu_moe: Option<i64>,
    moe_cache_mib: Option<i64>,
}

async fn ladder_rung_plan(
    State(st): State<SharedState>,
    Query(q): Query<RungPlanQuery>,
) -> Response {
    ops_result(crate::ops::backends::to_json(
        crate::ops::ladder_rung_plan(
            &st,
            crate::ops::RungPlanInput {
                gguf_path: &q.gguf_path,
                ctx_size: q.ctx_size,
                cache_type_k: q.cache_type_k.as_deref(),
                cache_type_v: q.cache_type_v.as_deref(),
                mmproj_path: q.mmproj_path.as_deref(),
                draft_gguf_path: q.draft_gguf_path.as_deref(),
                n_gpu_layers: q.n_gpu_layers,
                n_cpu_moe: q.n_cpu_moe,
                moe_cache_mib: q.moe_cache_mib,
            },
        )
        .await,
    ))
}

#[derive(Deserialize, schemars::JsonSchema)]
pub(crate) struct HfRepoQuery {
    repo: String,
    search: Option<String>,
    /// Which class's file kinds and role vocabulary to list; `chat` when the
    /// caller says nothing, which is every client written before the image
    /// class existed.
    target: Option<String>,
    /// `true`: mark every `weights` file with its fit on this computer's
    /// graphics card and name the recommended one (find-a-model design
    /// §3.3). It reads file headers from Hugging Face, 1 to 16 MiB each: one
    /// file's, then only the files near the card's edge and those that could
    /// be the recommended one; the answer's `header_bytes_read` says how
    /// much. `unless_metered`: the same, except that on a metered
    /// connection nothing is read and every mark is by size (`metered` says
    /// why; D123). The chat and aux classes only. Default `false`: no marks,
    /// no header read.
    fit: Option<dto::RepoFit>,
}

async fn hf_repo(State(st): State<SharedState>, Query(q): Query<HfRepoQuery>) -> Response {
    ops_result(crate::ops::backends::to_json(
        crate::ops::hf_repo(
            &st,
            &q.repo,
            q.search.as_deref(),
            q.target.as_deref().unwrap_or("chat"),
            q.fit.unwrap_or_default(),
        )
        .await,
    ))
}

/// Filters for `/api/hf/downloads`; none given means every row.
#[derive(Deserialize, Default, schemars::JsonSchema)]
#[serde(default)]
pub(crate) struct DownloadsQuery {
    /// Comma-separated download row ids, e.g. `1,2,3`; only these rows.
    ids: Option<String>,
    /// `true`: only rows that are not finished (queued, downloading or failed).
    active: Option<bool>,
}

async fn hf_downloads(State(st): State<SharedState>, Query(q): Query<DownloadsQuery>) -> Response {
    let ids = match q.ids.as_deref().map(parse_ids).transpose() {
        Ok(ids) => ids,
        Err(e) => return ops_result(Err(e)),
    };
    ops_result(crate::ops::backends::to_json(
        crate::ops::hf_downloads(&st, ids.as_deref(), q.active.unwrap_or(false)).await,
    ))
}

/// `1,2,3` as ids; an empty string is no ids (not "no filter"), a bad element
/// is refused.
fn parse_ids(s: &str) -> Result<Vec<i64>, String> {
    s.split(',')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(|p| {
            p.parse::<i64>()
                .map_err(|_| format!("The id '{p}' is not an integer"))
        })
        .collect()
}

/// Poll half of the jobs feed; the SSE `jobs` frame on `/api/events` is
/// the push half. `limit` is a request parameter with no default ceiling — the
/// table is bounded by the visible retention settings, not by a second cap
/// hidden in a handler.
#[derive(Deserialize, Default, schemars::JsonSchema)]
#[serde(default)]
pub(crate) struct JobsQuery {
    kind: Option<String>,
    active: Option<bool>,
    limit: Option<i64>,
}

async fn jobs(State(st): State<SharedState>, Query(q): Query<JobsQuery>) -> Response {
    ops_result(crate::ops::backends::to_json(
        crate::ops::jobs_list(
            &st,
            q.kind.as_deref(),
            q.active.unwrap_or(false),
            q.limit.unwrap_or(0),
        )
        .await,
    ))
}

/// audio.cpp's spec catalog, from the cached snapshot only — an absent
/// `fetched_at` means "never fetched here", and the refresh op is the only
/// thing that goes to the network (the old page's rule: a page load never
/// waits on GitHub).
async fn audio_catalog(State(st): State<SharedState>) -> Json<dto::AudioCatalog> {
    Json(audio::catalog(&st).await)
}

async fn upstreams(State(st): State<SharedState>) -> Response {
    match crate::ops::upstreams(&st).await {
        Ok(list) => Json(list).into_response(),
        Err(e) => ops_result(Err(e)),
    }
}

/// The signal path per model, composed once server-side (`web::wiring`) and
/// shared verbatim with the old page — the client does no joining.
async fn wiring(State(st): State<SharedState>) -> Json<dto::WiringView> {
    Json(super::wiring::compose(&st).await)
}

async fn mcp_servers(State(st): State<SharedState>) -> Response {
    ops_result(crate::ops::backends::to_json(
        crate::ops::mcp_servers(&st).await,
    ))
}

/// One server's exposed tools — what a Chat thread's MCP picker offers.
async fn mcp_server_tools(State(st): State<SharedState>, Path(id): Path<i64>) -> Response {
    ops_result(crate::ops::backends::to_json(
        crate::ops::mcp_server_tools(&st, id).await,
    ))
}

/// `GET /api/tools` — the whole northbound tool surface: the built-in toolsets
/// and every registered server's tools, each with its source and why it is or
/// is not offered. The inventory behind the MCP page's per-tool switches, and
/// the list the Chat picker reads to offer the built-in toolsets.
async fn tools(State(st): State<SharedState>) -> Response {
    ops_result(crate::ops::backends::to_json(crate::ops::tools(&st).await))
}

#[derive(Deserialize, schemars::JsonSchema)]
pub(crate) struct IdQuery {
    id: i64,
}

/// Live model catalog of one upstream (cached ~TTL server-side). Needs a
/// round-trip to the upstream, so it is its own endpoint rather than part of
/// the upstreams list.
async fn upstream_models(State(st): State<SharedState>, Query(q): Query<IdQuery>) -> Response {
    let snap = st.snapshot();
    let Some(u) = snap.upstreams.get(&q.id) else {
        return ops_result(Err(format!("No upstream with id {}", q.id)));
    };
    match crate::catalog::upstream_models(&st, u).await {
        Ok(models) => Json(dto::UpstreamModelsResponse {
            models: models.iter().map(|m| m.id.clone()).collect(),
            entries: models.into_iter().map(upstream_model_entry).collect(),
            modalities_refused: st.catalog.modalities_refused(u.id),
        })
        .into_response(),
        Err(e) => ops_result(Err(e)),
    }
}

/// The catalog facts the dashboard's catalog table shows, as parsed — no
/// field is filled in that the upstream did not publish.
fn upstream_model_entry(m: crate::catalog::ModelInfo) -> dto::UpstreamModelEntry {
    let (price_prompt, price_completion) = match m.pricing {
        Some(p) => (Some(p.prompt), Some(p.completion)),
        None => (None, None),
    };
    dto::UpstreamModelEntry {
        id: m.id,
        context_length: m.context_length,
        max_output_tokens: m.max_output_tokens,
        price_prompt,
        price_completion,
        created: m.created,
        input_modalities: m.input_modalities,
        task: m.task,
        tools: m.tools,
        reasoning_enabled: m.reasoning.as_ref().and_then(|r| r.enabled),
        reasoning: m.reasoning.map(|r| r.kind),
    }
}

// ---------------------------------------------------------------------------
// Stored /v1/responses conversations
// ---------------------------------------------------------------------------

async fn responses_index(State(st): State<SharedState>) -> Response {
    let chains = crate::store::list_response_chains(&st.db, 200)
        .await
        .unwrap_or_default();
    let (total_responses, total_chains) = crate::store::count_responses(&st.db)
        .await
        .unwrap_or((0, 0));
    let s = st.snapshot().settings.clone();
    ops_result(crate::ops::backends::to_json(Ok(dto::ResponsesIndex {
        chains: chains.iter().map(dto::ChainRow::from).collect(),
        total_chains,
        total_responses,
        store_enabled: s.responses_store,
        retention_hours: s.responses_retention_hours,
        max_chains: s.responses_max_chains,
        rules: super::responses::describe_rules(
            s.responses_retention_hours,
            s.responses_max_chains,
        ),
        capped: total_chains > 200,
    })))
}

#[derive(Deserialize, schemars::JsonSchema)]
pub(crate) struct ChainQuery {
    id: String,
}

async fn responses_chain(State(st): State<SharedState>, Query(q): Query<ChainQuery>) -> Response {
    let rows = crate::store::list_chain_responses(&st.db, &q.id)
        .await
        .unwrap_or_default();
    if rows.is_empty() {
        return ops_result(Err("No such conversation".into()));
    }
    ops_result(crate::ops::backends::to_json(Ok(dto::ChainDetail {
        chain_id: q.id,
        responses: rows.iter().map(dto::ResponseItem::from).collect(),
    })))
}

// ---------------------------------------------------------------------------
// Mutations — one dispatcher over the ops plane
// ---------------------------------------------------------------------------

type Args = serde_json::Map<String, Value>;

fn arg_str<'a>(args: &'a Args, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str)
}

/// `POST /api/op/{name}` with the op's arguments as a JSON object (no body at
/// all is `{}`, [`super::op_body`]) — the same
/// vocabulary as the `lmgw__*` tool plane, minus the `self_admin` gate (this
/// is the human dashboard). Long-running ops (`local_model_test`, `container
/// apply/restart`) run inline; the UI shows their pending state.
async fn op(
    State(st): State<SharedState>,
    Path(name): Path<String>,
    ctx: Option<axum::Extension<crate::proxy::RequestCtx>>,
    conn: super::session::ConnInfo,
    headers: axum::http::HeaderMap,
    super::op_body::OpBody(args): super::op_body::OpBody,
) -> Response {
    let ctx = ctx.map(|axum::Extension(c)| c).unwrap_or_default();
    use super::op_names;
    use crate::ops::patch_from_args;
    // The op plane's vocabulary, made explicit (api-docs design §4.7): a name
    // not in one of the four lists is unreachable, whatever the arms below —
    // or the two sibling dispatchers' — might otherwise have answered. Checked
    // first so the doc's coverage claim ("`/api/op/{name}` answers only the
    // names in `web::op_names`") is also what the gate does.
    if let Some(refusal) = op_names::refuse_unlisted(&name) {
        return ops_result(Err(refusal));
    }
    // The agent catalog's ops (agent-catalog §5) live next to the reads they
    // share their shaping with; everything else is dispatched here.
    if op_names::AGENT_OPS.contains(&name.as_str()) {
        // Two of them answer with a code of their own — a manifest write that
        // would take a DNS label it cannot have, or the gateway's own address
        // (origins §4.1). The rest render as the flat `op_failed` `ops_result`
        // produces, which is what `Refusal`'s `From<String>` is.
        return match Box::pin(super::api_agents::op(&st, &name, args)).await {
            Ok(v) => Json(v).into_response(),
            Err(refusal) => refusal.into_response(),
        };
    }
    // The credential ops (principals §3.12), next to the key list they write
    // through, the way the agent catalog's ops are. Dispatched here rather
    // than in the table below because they answer with their own status and
    // code: an owner row's refusals are `refuse_owner`, not `ops_result`'s
    // flat `400 op_failed` for a malformed argument.
    if op_names::KEY_OPS.contains(&name.as_str()) {
        return match Box::pin(super::api_settings::key_op(
            &st,
            &ctx.principal,
            &name,
            args,
        ))
        .await
        {
            Ok(v) => Json(v).into_response(),
            Err(refusal) => refusal.into_response(),
        };
    }
    // The account ops (headless server design §5.6): their own codes, and
    // `accounts_switch` answers with a cookie.
    if op_names::ACCOUNT_OPS.contains(&name.as_str()) {
        return Box::pin(super::accounts::account_op(
            &st,
            &ctx,
            &conn,
            &headers,
            &name,
            Value::Object(args),
        ))
        .await;
    }
    // The dashboard's settings save, for the same reason: `agent_origin_suffix`
    // has a refusal of its own (`origin_suffix_shadows_gateway`, origins §4.1),
    // so has a dev instance's `container_prefix` (`dev_production_prefix`) and
    // a setting the server's container pins (`setting_pinned`, headless server
    // design §2.2, which `settings_set` below answers with too), and
    // everything else it answers is still the flat `op_failed`.
    if name == "settings_set_full" {
        return match patch_from_args(Some(args)) {
            Ok(p) => match Box::pin(super::api_settings::settings_set_full(&st, p)).await {
                Ok(v) => Json(v).into_response(),
                Err(refusal) => refusal.into_response(),
            },
            Err(e) => ops_result(Err(e)),
        };
    }
    // Split over four functions, each awaited in turn and not nested, so only
    // one of their poll frames is on the stack at a time (a debug build gives
    // every arm its own slot: together about three quarters of a megabyte).
    let args = match Box::pin(op_table_a(st.clone(), name.clone(), args)).await {
        Ok(done) => return done,
        Err(args) => args,
    };
    let args = match Box::pin(op_table_a2(st.clone(), name.clone(), args)).await {
        Ok(done) => return done,
        Err(args) => args,
    };
    let args = match Box::pin(op_table_b(st.clone(), name.clone(), args)).await {
        Ok(done) => return done,
        Err(args) => args,
    };
    Box::pin(op_table_c(st, name, args)).await
}

/// The op table's first part ([`op`]).
async fn op_table_a(st: SharedState, name: String, args: Args) -> Result<Response, Args> {
    use crate::ops::{self, patch_from_args};
    let res = match name.as_str() {
        "upstream_set" => match patch_from_args(Some(args)) {
            Ok(p) => {
                return Ok(refused(
                    Box::pin(ops::upstream_set(&st, p, ops::RowWriter::Dashboard)).await,
                ))
            }
            Err(e) => Err(e),
        },
        "upstream_quota_clear" => match patch_from_args(Some(args)) {
            Ok(p) => ops::backends::to_json(Box::pin(ops::upstream_quota_clear(&st, p)).await),
            Err(e) => Err(e),
        },
        "model_set" => match patch_from_args(Some(args)) {
            Ok(p) => return Ok(refused(Box::pin(ops::model_set(&st, p)).await)),
            Err(e) => Err(e),
        },
        "local_model_set" => match patch_from_args(Some(args)) {
            Ok(p) => return Ok(refused(Box::pin(ops::local_model_set(&st, p)).await)),
            Err(e) => Err(e),
        },
        // The candidate-alias editor (candidate-aliases design §6): create,
        // update, delete, enable, disable and the UI-only `preview` dry run
        // all go through the one op, exactly like every other `*_set`.
        "candidate_alias_set" => match patch_from_args(Some(args)) {
            Ok(p) => return Ok(refused(Box::pin(ops::candidate_alias_set(&st, p)).await)),
            Err(e) => Err(e),
        },
        "mcp_server_set" => match patch_from_args(Some(args)) {
            Ok(p) => {
                return Ok(refused(
                    Box::pin(ops::mcp_server_set(&st, p, ops::RowWriter::Dashboard)).await,
                ))
            }
            Err(e) => Err(e),
        },
        // A pinned field is refused with `setting_pinned`, as the full save
        // refuses it (headless server design §2.2).
        "settings_set" => match patch_from_args(Some(args)) {
            Ok(p) => return Ok(refused(Box::pin(ops::settings_set(&st, p)).await)),
            Err(e) => Err(e),
        },
        "aux_model_set" => match patch_from_args(Some(args)) {
            Ok(p) => return Ok(refused(Box::pin(ops::aux_model_set(&st, p)).await)),
            Err(e) => Err(e),
        },
        // Ops-level like the image class's (`ops::audio_model_set`), so the
        // dashboard and `lmgw__audio_model_set` post the same patch at the
        // same function.
        "audio_model_set" => match patch_from_args(Some(args)) {
            Ok(p) => return Ok(refused(Box::pin(ops::audio_model_set(&st, p)).await)),
            Err(e) => Err(e),
        },
        // The image class's CRUD is ops-level rather than web-only
        // (image-generation design §8), so the dashboard and
        // `lmgw__image_model_set` post the same patch at the same function.
        "image_model_set" => match patch_from_args(Some(args)) {
            Ok(p) => return Ok(refused(Box::pin(ops::image_model_set(&st, p)).await)),
            Err(e) => Err(e),
        },
        "model_visibility" => match patch_from_args(Some(args)) {
            Ok(p) => ops::backends::to_json(Box::pin(model_visibility_set(&st, p)).await),
            Err(e) => Err(e),
        },
        _ => return Err(args),
    };
    Ok(ops_result(res))
}

/// The op table's second part, of four ([`op`]).
async fn op_table_a2(st: SharedState, name: String, args: Args) -> Result<Response, Args> {
    use crate::ops::{self, patch_from_args};
    let res = match name.as_str() {
        "alias_set" => match patch_from_args(Some(args)) {
            Ok(p) => return Ok(refused(Box::pin(alias_set(&st, p)).await)),
            Err(e) => Err(e),
        },
        "upstream_set_full" => match patch_from_args(Some(args)) {
            Ok(p) => return Ok(refused(Box::pin(upstream_set_full(&st, p)).await)),
            Err(e) => Err(e),
        },

        // The usage plane's four writes (usage-analytics §5). Three of them
        // have had working `ops` implementations since that design landed and
        // were reachable only from the tool plane, so the dashboard's Keys and
        // Prices cards posted ops that did not exist and failed on every Save.
        // The fourth, `key_set`, is dispatched above with the other four
        // credential ops.
        "price_set" => {
            // A rate that is not a number is refused by name: dropped, a
            // "3" in quotes would clear the price it was meant to set.
            let rate = |k: &str| -> Result<Option<f64>, String> {
                match args.get(k) {
                    None | Some(Value::Null) => Ok(None),
                    Some(v) => v
                        .as_f64()
                        .map(Some)
                        .ok_or_else(|| format!("{k} must be a number, got {v}")),
                }
            };
            let rates = (|| {
                Ok::<_, String>(ops::PriceRates {
                    price_in: rate("price_in")?,
                    price_out: rate("price_out")?,
                    price_cache_read: rate("price_cache_read")?,
                    price_cache_write: rate("price_cache_write")?,
                    price: rate("price")?,
                })
            })();
            let scope_kind = arg_str(&args, "scope_kind").unwrap_or("alias").to_string();
            let scope_key = arg_str(&args, "scope_key").map(str::to_string);
            let note = arg_str(&args, "note").map(str::to_string);
            // The editor also posts the row's `id`; the unit is part of a
            // row's key, so the op writes by scope and unit and ignores it.
            let unit = arg_str(&args, "unit").map(str::to_string);
            // Part of the key as well, like the unit.
            let tier = arg_str(&args, "service_tier").map(str::to_string);
            match rates {
                Ok(rates) => ops::backends::to_json(
                    Box::pin(ops::price_set(
                        &st,
                        &scope_kind,
                        scope_key.as_deref(),
                        unit.as_deref(),
                        tier.as_deref(),
                        rates,
                        note.as_deref(),
                    ))
                    .await,
                ),
                Err(e) => Err(e),
            }
        }
        // An id no price row has is a `404 not_found`, not the flat `op_failed`:
        // the op refuses with a `Refusal`, which answers for itself.
        "price_delete" => match args.get("id").and_then(Value::as_i64) {
            Some(id) => {
                return Ok(match Box::pin(ops::price_delete(&st, id)).await {
                    Ok(ack) => ops_result(ops::backends::to_json(Ok(ack))),
                    Err(refusal) => refusal.into_response(),
                })
            }
            None => Err("An id is needed".to_string()),
        },
        "prices_sync" => return Ok(refused(Box::pin(ops::prices_sync(&st)).await)),
        "tool_set" => match (
            arg_str(&args, "name"),
            args.get("enabled").and_then(Value::as_bool),
        ) {
            (Some(name), Some(enabled)) => {
                ops::backends::to_json(Box::pin(ops::tool_set(&st, name, enabled)).await)
            }
            _ => Err("Pass name and enabled".to_string()),
        },
        "update_check" => {
            ops::backends::to_json(Box::pin(super::api_settings::update_check(&st)).await)
        }
        "job_cancel" => match args.get("id").and_then(Value::as_i64) {
            Some(id) => ops::backends::to_json(Box::pin(ops::job_cancel(&st, id)).await),
            None => Err("An id is needed".to_string()),
        },
        "response_chain_delete" => {
            ops::backends::to_json(Box::pin(responses_ops::response_chain_delete(&st, &args)).await)
        }
        "responses_gc" => {
            ops::backends::to_json(Box::pin(responses_ops::responses_gc(&st, &args)).await)
        }
        "upstream_test" => ops::backends::to_json(Box::pin(upstream_test(&st, &args)).await),
        "hf_add" => {
            let repo = arg_str(&args, "repo").unwrap_or_default().to_string();
            let target = arg_str(&args, "target").unwrap_or("chat").to_string();
            let file = arg_str(&args, "file").map(str::to_string);
            let quant = arg_str(&args, "quant").map(str::to_string);
            let companions = args
                .get("companions")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            ops::backends::to_json(
                Box::pin(ops::hf_add(
                    &st,
                    &repo,
                    file.as_deref(),
                    quant.as_deref(),
                    &target,
                    companions,
                ))
                .await,
            )
        }
        _ => return Err(args),
    };
    Ok(ops_result(res))
}

/// The op table's second part ([`op`]): split so that no one poll frame holds every arm,
/// which in a debug build is more of a test thread's 2 MiB stack than the rest of the chain.
async fn op_table_b(st: SharedState, name: String, args: Args) -> Result<Response, Args> {
    use crate::ops::{self, patch_from_args};
    let res = match name.as_str() {
        // Get it (find-a-model design §6, WP5): queue, then set up
        // server-side; shared with `lmgw__model_get`.
        "model_get" => typed(args, |a| ops::model_get(&st, a)).await,
        // How a get stands, and the row it made (WP5's review round).
        "model_get_status" => typed(args, |a| ops::model_get_status(&st, a)).await,
        // The model editor's "Fit again" (D26).
        "model_fit_again" => typed(args, |a| ops::model_fit_again(&st, a)).await,
        "hf_set" => {
            let action = arg_str(&args, "action").unwrap_or_default().to_string();
            let target = arg_str(&args, "target").unwrap_or("chat").to_string();
            let id = args.get("id").and_then(Value::as_i64);
            ops::backends::to_json(Box::pin(ops::hf_set(&st, &action, id, &target)).await)
        }
        "container" => {
            let target = arg_str(&args, "target").map(str::to_string);
            let model = arg_str(&args, "model").map(str::to_string);
            let action = arg_str(&args, "action").unwrap_or_default().to_string();
            let force = args
                .get("override")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let tail = args.get("tail").and_then(Value::as_i64);
            // The dashboard's wording: the hold's own code, a failed
            // start's line that names its cause.
            return Ok(refused(
                Box::pin(ops::container_for_people(
                    &st,
                    target.as_deref(),
                    model.as_deref(),
                    &action,
                    force,
                    tail,
                ))
                .await,
            ));
        }
        // The GPU hold (gpu-hold design §6). An op, not a settings patch:
        // engaging it stops containers, which a generic settings save must not
        // start doing.
        "hold_set" => match args.get("active").and_then(Value::as_bool) {
            Some(active) => return Ok(refused(Box::pin(ops::hold_set(&st, active)).await)),
            None => Err("Pass active: true or false".into()),
        },
        // Forget auto headroom's learned growth (per-model containers §4,
        // "Headroom"), of one card or of every card (device-ledger design
        // ruling 10): Settings' confirmed buttons. The answer is what the
        // headroom is now; the audit line names the card and what was
        // dropped ([`crate::audit::Detail`]).
        "headroom_forget" => {
            let a: dto::HeadroomForgetArgs = match patch_from_args(Some(args)) {
                Ok(a) => a,
                Err(e) => return Ok(ops_result(Err(e))),
            };
            let snap = st.snapshot();
            match Box::pin(st.vram.forget_growth(&st.db, &snap, a.card.as_ref())).await {
                Ok(dropped) => {
                    let now = st.vram.headroom_now(&st.snapshot());
                    let mut resp = Json(now).into_response();
                    resp.extensions_mut().insert(crate::audit::Detail(
                        crate::vram::headroom::audit_target(a.card.as_ref(), &dropped),
                    ));
                    return Ok(resp);
                }
                Err(e) => Err(e),
            }
        }
        // The machine check (machine-check design §4.2): read-only; the
        // fix runs only from the app's own window, never from a route.
        "machine_check" => typed(args, |a| crate::machine::op(&st, a)).await,
        // Its one fix without a password (§4.2, D18, WP12): the model
        // settings for the card this computer has, through the Settings
        // page's own save.
        "machine_settings_fit" => typed(args, |a| crate::machine::settings_fit(&st, a)).await,
        // Settings › Document conversion (document-conversion design §8): what this
        // computer can convert, and "Check again". Both only read; the
        // check runs each tool's version.
        "doc_tools" => {
            ops::backends::to_json(Box::pin(crate::extract::convert::doc_tools(&st)).await)
        }
        "doc_tools_check" => {
            ops::backends::to_json(Box::pin(crate::extract::convert::doc_tools_check(&st)).await)
        }
        // "Who calls the conversion route" (§7.8): summed from the request
        // log's `convert_calls` records; it only reads.
        "doc_adapter_usage" => {
            ops::backends::to_json(crate::extract::convert::calls::adapter_usage(&st).await)
        }
        // What the conversion jobs hold on disk and still have queued; it
        // only reads.
        "doc_jobs_stored" => {
            ops::backends::to_json(Ok(crate::extract::convert::jobs::stored(&st).await))
        }
        // A model file for converting (the layout model), queued through
        // the download queue; it loads nothing and switches nothing on.
        "doc_model_add" => {
            let id = arg_str(&args, "id").unwrap_or_default();
            ops::backends::to_json(Box::pin(crate::extract::convert::doc_model_add(&st, id)).await)
        }
        "audio_catalog" => Box::pin(audio_catalog_op(&st, &args)).await,
        // Voice-library transcripts by a speech-to-text model
        // (audio-class gap 5); shared with `lmgw__voice_transcribe`.
        "voice_transcribe" => ops::backends::to_json(
            Box::pin(ops::voice_transcribe(
                &st,
                arg_str(&args, "clip"),
                arg_str(&args, "alias"),
            ))
            .await,
        ),
        // The Voices lab's round and save; shared with `lmgw__voice_generate`
        // and `lmgw__voice_sample_save`, and with the lab's own routes.
        "voice_generate" => typed(args, |a| ops::voice_generate(&st, a)).await,
        "voice_sample_save" => typed(args, |a| ops::voice_sample_save(&st, a)).await,
        // "Add from recipe" for the image class (image-generation design
        // §7.2), the audio catalog's sibling with a compiled-in source.
        // Shared with `lmgw__image_recipes` / `lmgw__image_recipe_add`.
        "image_recipes" => ops::backends::to_json(Box::pin(ops::image_recipes(&st)).await),
        "image_recipe_add" => {
            let key = arg_str(&args, "key").unwrap_or_default();
            ops::backends::to_json(
                Box::pin(ops::image_recipe_add(
                    &st,
                    key,
                    arg_str(&args, "diffusion_file"),
                ))
                .await,
            )
        }
        "image_upscaler_add" => {
            let key = arg_str(&args, "key").unwrap_or_default();
            ops::backends::to_json(Box::pin(ops::image_upscaler_add(&st, key)).await)
        }
        "local_model_test" => {
            let model_id = arg_str(&args, "model_id").unwrap_or_default().to_string();
            let target = arg_str(&args, "target").map(String::from);
            if let Some(no) = held::test_held(&st, &model_id, target.as_deref()) {
                return Ok(no.into_response());
            }
            ops::backends::to_json(
                Box::pin(crate::modelinfo::local_model_test(
                    &st,
                    &model_id,
                    target.as_deref(),
                ))
                .await,
            )
        }
        // The Backends page (container-builds §15): each op takes its §15
        // argument type and answers with its §15 response type. Cancel is
        // `job_cancel` on the run's job, above.
        "builds" => ops::backends::to_json(Box::pin(ops::backends::builds(&st)).await),
        "build_get" => typed(args, |a| ops::backends::build_get(&st, a)).await,
        "build_set" => {
            return Ok(match patch_from_args(Some(args)) {
                Ok(a) => refused(Box::pin(ops::backends::build_set(&st, a)).await),
                Err(e) => ops_result(Err(e)),
            })
        }
        "build_resolve" => typed(args, |a| ops::backends::build_resolve(&st, a)).await,
        "build_check_merge" => typed(args, |a| ops::backends::build_check_merge(&st, a)).await,
        "build_run" => {
            return Ok(match patch_from_args(Some(args)) {
                Ok(a) => refused(
                    Box::pin(ops::backends::build_run(
                        &st,
                        a,
                        lmgw_api_types::builds::BuildTrigger::Manual,
                    ))
                    .await,
                ),
                Err(e) => ops_result(Err(e)),
            })
        }
        "build_run_log" => typed(args, |a| ops::backends::build_run_log(&st, a)).await,
        _ => return Err(args),
    };
    Ok(ops_result(res))
}

/// The op table's third part ([`op`]).
async fn op_table_c(st: SharedState, name: String, args: Args) -> Response {
    use crate::ops::{self, patch_from_args};
    let res = match name.as_str() {
        "build_promote" => {
            return match patch_from_args(Some(args)) {
                Ok(a) => refused(Box::pin(ops::backends::build_promote(&st, a)).await),
                Err(e) => ops_result(Err(e)),
            }
        }
        "build_verify" => {
            return match patch_from_args(Some(args)) {
                Ok(a) => refused(Box::pin(ops::backends::build_verify(&st, a)).await),
                Err(e) => ops_result(Err(e)),
            }
        }
        "build_env" => ops::backends::to_json(Box::pin(ops::backends::build_env(&st)).await),
        "forge_refs" => typed(args, |a| ops::backends::forge_refs(&st, a)).await,
        "forge_prs" => typed(args, |a| ops::backends::forge_prs(&st, a)).await,
        "forge_pr" => typed(args, |a| ops::backends::forge_pr(&st, a)).await,
        "container_images" => typed(args, |a| ops::backends::container_images(&st, a)).await,
        "container_image_delete" => {
            typed(args, |a| ops::backends::container_image_delete(&st, a)).await
        }
        "container_image_tag" => typed(args, |a| ops::backends::container_image_tag(&st, a)).await,
        "engine_releases" => typed(args, |a| ops::backends::engine_releases(&st, a)).await,
        "engine_fallback_clear" => {
            typed(args, |a| ops::backends::engine_fallback_clear(&st, a)).await
        }
        // Update detection (container-builds §8): "Check now", and "Pull
        // update" for a registry image. Neither recreates a container.
        "build_updates_check" => typed(args, |a| ops::backends::build_updates_check(&st, a)).await,
        "container_image_pull" => {
            typed(args, |a| ops::backends::container_image_pull(&st, a)).await
        }
        "container_image_pull_status" => {
            typed(args, |a| ops::backends::container_image_pull_status(&st, a)).await
        }
        // Benchmarks (benchmark design §8.1): typed like the Backends ops.
        // Cancel is its own op (not `job_cancel`), so a caller never needs
        // the run's job id.
        "bench_plan" => {
            let st = &st;
            typed(args, move |a| async move {
                ops::bench::bench_plan(st, a).await.map(held::plan)
            })
            .await
        }
        "bench_start" => {
            if st.snapshot().settings.hold.active {
                return held::refusal().into_response();
            }
            return match patch_from_args(Some(args)) {
                Ok(a) => refused(Box::pin(ops::bench::bench_start(&st, a)).await),
                Err(e) => ops_result(Err(e)),
            };
        }
        "bench_runs" => typed(args, |a| ops::bench::bench_runs(&st, a)).await,
        "bench_run" => typed(args, |a| ops::bench::bench_run(&st, a)).await,
        "bench_cancel" => typed(args, |a| ops::bench::bench_cancel(&st, a)).await,
        "bench_run_set" => typed(args, |a| ops::bench::bench_run_set(&st, a)).await,
        "bench_delete" => typed(args, |a| ops::bench::bench_delete(&st, a)).await,
        // The Realtime settings' VRAM budget (realtime design §12): the
        // saved cascade, or the draft's when the page passes its aliases.
        "realtime_budget" => typed(args, |a| ops::realtime_budget(&st, a)).await,
        // Find a model by its name (find-a-model design §9.1): a read, its
        // headers only where size alone says nothing fits (D17); shared with
        // `lmgw__model_find`.
        "model_find" => typed(args, |a| ops::model_find(&st, a)).await,
        other => Err(format!("Unknown op '{other}'")),
    };
    ops_result(res)
}

/// One typed op: its arguments deserialized into `A` (a malformed body is the
/// usual `op_failed` with serde's sentence), its answer `T` serialized back.
async fn typed<A, T, F, Fut>(args: Args, f: F) -> Result<Value, String>
where
    A: serde::de::DeserializeOwned,
    T: serde::Serialize,
    F: FnOnce(A) -> Fut,
    Fut: std::future::Future<Output = Result<T, String>>,
{
    let a: A = crate::ops::patch_from_args(Some(args))?;
    // Boxed: `op` holds one of these per typed arm, and a debug build gives
    // each arm's inline future its own slot in the dispatcher's poll frame
    // (about a megabyte in all, on a test thread's 2 MiB); the box makes each
    // slot one pointer.
    crate::ops::backends::to_json(Box::pin(f(a)).await)
}

/// The two catalog actions of the old Audio page, as one op:
/// - `refresh` — live-fetch `model_specs/*.json` and persist the snapshot
///   (memory + kv). The only network call in this domain.
/// - `download` — queue one package's files (`family` + `package`) through the
///   shared HF download queue, target `audio`. Fire-and-forget: progress is
///   read back from `GET /api/hf/downloads`, and the audio model row stays a
///   deliberate second step (the editor, prefilled from the package).
async fn audio_catalog_op(st: &SharedState, args: &Args) -> Result<Value, String> {
    // The same function `lmgw__audio_catalog` calls; its `list` is this
    // plane's `GET /api/audio/catalog`, so the op takes the other two only.
    match arg_str(args, "action").unwrap_or_default() {
        action @ ("refresh" | "download") => crate::ops::backends::to_json(
            crate::ops::audio_catalog_act(
                st,
                action,
                arg_str(args, "family"),
                arg_str(args, "package"),
            )
            .await,
        ),
        other => Err(format!("Unknown action '{other}' (refresh, download)")),
    }
}

/// `upstream_test { id }`: connect to one configured upstream now.
async fn upstream_test(st: &SharedState, args: &Args) -> Result<dto::UpstreamTested, String> {
    let id = args
        .get("id")
        .and_then(Value::as_i64)
        .ok_or("An id is needed")?;
    let u = crate::store::get_upstream(&st.db, id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("No upstream with id {id}"))?;
    super::admin::test_upstream(st, &u)
        .await
        .map_err(|e| format!("The connection test failed: {e}"))?;
    Ok(dto::UpstreamTested {
        ok: true,
        note: crate::config::openai_host_note(u.protocol, &u.base_url),
    })
}

/// Upstream create/update including `extra_headers`, which the self-admin
/// `upstream_set` tool omits. For secrets, an empty api_key keeps
/// the stored one, and a header value of "<set>" round-trips to the stored
/// value for that header name.
#[derive(Deserialize, Default, schemars::JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct UpstreamFullPatch {
    action: String,
    id: Option<i64>,
    name: Option<String>,
    /// The API the upstream speaks. `openai`: the OpenAI platform (api.openai.com)
    /// only. `openai_compatible`: every other OpenAI-shaped provider (OpenRouter,
    /// vLLM, an external audio.cpp server…). `anthropic`: Anthropic's API.
    /// `gemini`: Google's Gemini API. `llama_cpp`: llama.cpp's own server.
    protocol: Option<String>,
    /// What the upstream is, tied to its protocol: `openai` is `generic` only;
    /// `openai_compatible` is `generic` or `audio_cpp` (an external audio.cpp
    /// server); `llama_cpp` is `llama_server` only; `anthropic` is `generic` or
    /// `llama_server`; `gemini` is `generic`. A pairing outside this is refused.
    kind: Option<String>,
    base_url: Option<String>,
    api_key: Option<String>,
    /// (name, value) pairs, replacing the stored set. A secret as a whole:
    /// these are typically the provider's own auth headers.
    #[schemars(transform = lmgw_api_types::openapi_ext::secret)]
    extra_headers: Option<Vec<(String, String)>>,
    timeout_ms: Option<u64>,
    enabled: Option<bool>,
    expose_all: Option<bool>,
    expose_prefix: Option<String>,
    /// Forward `/v1/responses` natively instead of lmgw's own loop. Applies to
    /// `openai_compatible` upstreams only; on any other protocol it is refused
    /// when turned on and switched off when the row leaves `openai_compatible`.
    supports_responses: Option<bool>,
    /// Ask the catalog for every output modality
    /// (`GET …/models?output_modalities=all`). On unless turned off; only an
    /// `openai_compatible` row of kind `generic` sends it.
    catalog_all_modalities: Option<bool>,
}

async fn upstream_set_full(
    st: &SharedState,
    p: UpstreamFullPatch,
) -> Result<dto::RowSaved, Refusal> {
    use crate::ops::{sent_kind, sent_protocol, settle, UpstreamShape};
    use crate::store;
    // Protocol and kind as sent — `sd_cpp` refused by name like the tool
    // plane's — settled against the row (llama.cpp egress design §5), with
    // the host note, for the address the write stores, goes in the answer's
    // own `note` (openai egress design §4.3).
    let settled = |cur: UpstreamShape| {
        settle(
            sent_protocol(p.protocol.as_deref()).map_err(|m| Refusal::invalid("protocol", m))?,
            sent_kind(p.kind.as_deref()).map_err(|m| Refusal::invalid("kind", m))?,
            p.supports_responses,
            cur,
        )
    };
    // From the snapshot the checks read to the commit (§14.2).
    let routing = st.routing_write().await;
    match p.action.as_str() {
        "create" => {
            let name = p
                .name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .ok_or_else(|| Refusal::invalid("name", crate::ops::needed("a name")))?;
            let base_url = p
                .base_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .ok_or_else(|| Refusal::invalid("base_url", crate::ops::needed("a base URL")))?;
            crate::ops::web_address("Base URL", &base_url)
                .map_err(|m| Refusal::invalid("base_url", m))?;
            crate::ops::upstream_name_taken(&st.snapshot(), &name, None)
                .map_err(|m| Refusal::taken("name", m))?;
            let settled = settled(UpstreamShape::NEW_ROW)?;
            let new = store::NewUpstream {
                name: name.clone(),
                protocol: settled.shape.protocol,
                kind: settled.shape.kind,
                base_url,
                api_key: p.api_key.clone().filter(|k| !k.is_empty()),
                extra_headers: p.extra_headers.clone().unwrap_or_default(),
                timeout_ms: p.timeout_ms.unwrap_or(120_000),
                enabled: p.enabled.unwrap_or(true),
                expose_all: p.expose_all.unwrap_or(false),
                expose_prefix: p
                    .expose_prefix
                    .clone()
                    .unwrap_or_default()
                    .trim_matches('/')
                    .to_string(),
                supports_responses: settled.shape.supports_responses,
                catalog_all_modalities: p.catalog_all_modalities.unwrap_or(true),
            };
            // An `expose_all` upstream answers the names under its prefix,
            // which a dangling fallback may hold: a dry run (§14.2).
            let mut tx = store::begin_write(&st.db)
                .await
                .map_err(|e| e.to_string())?;
            let dry = store::insert_upstream_in(&mut tx, &new)
                .await
                .map_err(|e| e.to_string())?;
            crate::ops::fallback::dry_run(
                st,
                &st.snapshot(),
                tx,
                &[crate::ops::fallback::Touch::Upstream(dry)],
                None,
            )
            .await?;
            // The write and everything after it are a task of their own
            // (*changed 2026-10-23*, see [`crate::detached::detached`]): a
            // dropped request would leave the snapshot without the new upstream and its catalog and facts caches unflushed.
            let task_st = st.clone();
            detached("creating the upstream", async move {
                let st = &task_st;
                let id = store::insert_upstream(&st.db, &new)
                    .await
                    .map_err(|e| e.to_string())?;
                // Published first, then the caches flushed, then MCP reconciled:
                // the reconcile can take seconds, and a request meanwhile must not
                // read the replaced upstream's catalog or facts.
                st.publish_snapshot().await.map_err(|e| e.to_string())?;
                st.catalog.invalidate(id).await;
                st.llama_facts.invalidate(id);
                drop(routing);
                st.mcp.reconcile().await;
                Ok(
                    dto::RowSaved::new(id, settled.message(format!("Upstream '{name}' created")))
                        .with_note(crate::config::openai_host_note(
                            settled.shape.protocol,
                            &new.base_url,
                        )),
                )
            })
            .await
            .map_err(|r| r.message)?
        }
        "update" => {
            let id = p.id.ok_or("An id is needed")?;
            let cur = store::get_upstream(&st.db, id)
                .await
                .map_err(|e| e.to_string())?
                .ok_or_else(|| format!("No upstream with id {id}"))?;
            // A stored address is checked only when a new one is sent, so a
            // row saved before the check stays editable.
            let base_url = match p.base_url.as_deref().map(str::trim) {
                Some(u) if !u.is_empty() => {
                    if u != cur.base_url {
                        crate::ops::web_address("Base URL", u)
                            .map_err(|m| Refusal::invalid("base_url", m))?;
                    }
                    u.to_string()
                }
                // An emptied field is not "leave as is": the form sends what
                // it shows.
                Some(_) => {
                    return Err(Refusal::invalid(
                        "base_url",
                        crate::ops::needed("a base URL"),
                    ))
                }
                None => cur.base_url.clone(),
            };
            // A name the form sent emptied is refused, as the create refuses
            // it, rather than read as "keep".
            if p.name.as_deref().is_some_and(|n| n.trim().is_empty()) {
                return Err(Refusal::invalid("name", "A name is needed"));
            }
            if let Some(n) = p.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
                crate::ops::upstream_name_taken(&st.snapshot(), n, Some(id))
                    .map_err(|m| Refusal::taken("name", m))?;
            }
            let settled = settled(UpstreamShape::of(&cur))?;
            let new_key = p.api_key.clone().filter(|k| !k.is_empty());
            let update_key = new_key.is_some();
            let headers = match p.extra_headers.clone() {
                None => cur.extra_headers.clone(),
                Some(hs) => hs
                    .into_iter()
                    .map(|(k, v)| {
                        if v == "<set>" {
                            let stored = cur
                                .extra_headers
                                .iter()
                                .find(|(ck, _)| *ck == k)
                                .map(|(_, cv)| cv.clone())
                                .unwrap_or_default();
                            (k, stored)
                        } else {
                            (k, v)
                        }
                    })
                    .collect(),
            };
            let upd = store::NewUpstream {
                name: p
                    .name
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(cur.name),
                protocol: settled.shape.protocol,
                kind: settled.shape.kind,
                base_url,
                api_key: new_key,
                extra_headers: headers,
                timeout_ms: p.timeout_ms.unwrap_or(cur.timeout_ms),
                enabled: p.enabled.unwrap_or(cur.enabled),
                expose_all: p.expose_all.unwrap_or(cur.expose_all),
                expose_prefix: p
                    .expose_prefix
                    .clone()
                    .map(|s| s.trim_matches('/').to_string())
                    .unwrap_or(cur.expose_prefix),
                supports_responses: settled.shape.supports_responses,
                // Unsent keeps what the row has: the snapshot names the rows
                // where it is off.
                catalog_all_modalities: p
                    .catalog_all_modalities
                    .unwrap_or(!st.snapshot().catalog_bare.contains(&id)),
            };
            let snap = st.snapshot();
            // A new prefix renames every passthrough id of this upstream:
            // the fallbacks naming one follow it (decision 27).
            let rewrites =
                crate::ops::fallback::upstream_prefix_rewrites(st, &snap, id, &upd.expose_prefix)
                    .await;
            // What a prefix, an enable or an `expose_all` change does to the
            // fallbacks naming this upstream's models, in a dry run (§14.2).
            let mut tx = store::begin_write(&st.db)
                .await
                .map_err(|e| e.to_string())?;
            store::update_upstream_in(&mut tx, id, &upd, update_key)
                .await
                .map_err(|e| e.to_string())?;
            store::rewrite_fallbacks_in(&mut tx, &rewrites.rows)
                .await
                .map_err(|e| e.to_string())?;
            crate::ops::fallback::dry_run(
                st,
                &snap,
                tx,
                &[crate::ops::fallback::Touch::Upstream(id)],
                None,
            )
            .await?;
            // The write and everything after it are a task of their own
            // (*changed 2026-10-23*, see [`crate::detached::detached`]): a
            // dropped request would leave the snapshot serving the old row and its catalog and facts caches unflushed.
            let task_st = st.clone();
            detached("updating the upstream", async move {
                let st = &task_st;
                let mut tx = store::begin_write(&st.db)
                    .await
                    .map_err(|e| e.to_string())?;
                store::update_upstream_in(&mut tx, id, &upd, update_key)
                    .await
                    .map_err(|e| e.to_string())?;
                store::rewrite_fallbacks_in(&mut tx, &rewrites.rows)
                    .await
                    .map_err(|e| e.to_string())?;
                tx.commit().await.map_err(|e| e.to_string())?;
                // Published first, then the caches flushed, then MCP reconciled:
                // the reconcile can take seconds, and a request meanwhile must not
                // read the replaced upstream's catalog or facts.
                st.publish_snapshot().await.map_err(|e| e.to_string())?;
                st.catalog.invalidate(id).await;
                st.llama_facts.invalidate(id);
                drop(routing);
                // The key may have changed (openai egress design §14.6).
                st.upstream_quota.clear(id, &upd.name, "its row was edited");
                st.mcp.reconcile().await;
                Ok(dto::RowSaved::new(
                    id,
                    settled.message(format!("Upstream '{}' updated", upd.name)),
                )
                .with_note(crate::config::openai_host_note(
                    settled.shape.protocol,
                    &upd.base_url,
                ))
                .with_fallback_notes(rewrites.notes))
            })
            .await
            .map_err(|r| r.message)?
        }
        other => Err(format!("Unknown action '{other}' (create, update)").into()),
    }
}

/// Alias create/update including param overrides, which the self-admin
/// `model_set` tool does not carry (its schema stays scalar-only). Overrides
/// are replaced wholesale — the form always sends the complete set.
#[derive(Deserialize, Default, schemars::JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct AliasFullPatch {
    action: String,
    id: Option<i64>,
    alias: Option<String>,
    upstream_id: Option<i64>,
    upstream_model: Option<String>,
    enabled: Option<bool>,
    overrides: Option<serde_json::Value>,
    /// An alias's capabilities override: the derived `/v1/models` capability
    /// facts it replaces or extends. An empty *string* clears a stored
    /// override; an absent field (or `null`) leaves the stored value as is.
    // Design: model-capabilities §7; the value is handed verbatim to
    // `ops::parse_capabilities_override`. A JSON `null` is indistinguishable
    // from an absent field once serde has parsed it (both deserialise to
    // `None`), so — like `chat_template_kwargs` on the local model form — the
    // form sends an empty string to clear, never `null`.
    capabilities_override: Option<serde_json::Value>,
    /// The alias's one fallback (openai egress design §14.2), checked as
    /// `model_set` checks it; `clear: "fallback"` removes it.
    fallback: Option<String>,
    /// Field names to reset: `fallback`.
    clear: Option<String>,
}

async fn alias_set(st: &SharedState, p: AliasFullPatch) -> Result<dto::RowSaved, Refusal> {
    use crate::store;
    let overrides: crate::ir::Params = match &p.overrides {
        Some(v) => serde_json::from_value(v.clone()).map_err(|e| {
            Refusal::invalid("overrides", format!("The overrides do not read: {e}"))
        })?,
        None => Default::default(),
    };
    // `crate::ops::parse_capabilities_override` accepts an object or a JSON
    // string containing one and shape-checks it; an empty string / `null`
    // clears (design §7).
    let capabilities_override_patch = match &p.capabilities_override {
        Some(v) => Some(
            crate::ops::parse_capabilities_override(v)
                .map_err(|m| Refusal::invalid("capabilities_override", m))?,
        ),
        None => None,
    };
    let upstream_ok = |id: i64| async move {
        store::get_upstream(&st.db, id)
            .await
            .map_err(|e| Refusal::from(e.to_string()))?
            .map(|_| id)
            .ok_or_else(|| Refusal::invalid("upstream_id", format!("No upstream with id {id}")))
    };
    for name in crate::ops::clear_names(p.clear.as_deref()) {
        if name != "fallback" {
            return Err(format!("The field '{name}' cannot be cleared").into());
        }
    }
    // From the snapshot the checks read to the commit (§14.2).
    let routing = st.routing_write().await;
    let snap = st.snapshot();
    match p.action.as_str() {
        "create" => {
            let alias = p
                .alias
                .clone()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| Refusal::invalid("alias", crate::ops::needed("an alias")))?;
            crate::ops::alias_name_taken(&snap, &alias, None)
                .map_err(|m| Refusal::taken("alias", m))?;
            let upstream_id = upstream_ok(p.upstream_id.ok_or_else(|| {
                Refusal::invalid("upstream_id", crate::ops::needed("an upstream"))
            })?)
            .await?;
            let upstream_model_id = p.upstream_model.clone().unwrap_or_default();
            let capabilities_override = capabilities_override_patch.flatten();
            let save = crate::ops::fallback::settle_alias(
                st,
                &snap,
                None,
                &alias,
                upstream_id,
                &upstream_model_id,
                &overrides,
                capabilities_override.as_ref(),
                p.clear.as_deref(),
                &p.fallback,
            )
            .await
            .map_err(|m| Refusal::invalid("fallback", m))?;
            let new = store::NewAlias {
                alias: alias.clone(),
                upstream_id,
                upstream_model_id,
                param_overrides: overrides,
                enabled: p.enabled.unwrap_or(true),
                capabilities_override,
                fallback: save.fallback,
            };
            let notes = save.notes;
            // A fallback that holds the new name reaches this alias from now
            // on: a dry run (§14.2, `fallback::referrers`).
            let mut tx = store::begin_write(&st.db)
                .await
                .map_err(|e| e.to_string())?;
            let dry = store::insert_alias_in(&mut tx, &new)
                .await
                .map_err(|e| e.to_string())?;
            let own = (store::FallbackTable::Models, dry);
            crate::ops::fallback::dry_run(
                st,
                &snap,
                tx,
                &[crate::ops::fallback::Touch::Row(own.0, dry)],
                Some(own),
            )
            .await?;
            // The write and everything after it are a task of their own
            // (*changed 2026-10-23*, see [`crate::detached::detached`]): a
            // dropped request would leave the snapshot without the new alias.
            let task_st = st.clone();
            detached("creating the alias", async move {
                let st = &task_st;
                let id = store::insert_alias(&st.db, &new)
                    .await
                    .map_err(|e| e.to_string())?;
                st.reload_snapshot_releasing(routing)
                    .await
                    .map_err(|e| e.to_string())?;
                let mut notes = notes;
                if let Some(f) = &new.fallback {
                    notes.extend(crate::ops::fallback::facet_notes(st, &alias, f).await);
                }
                Ok(dto::RowSaved::new(id, format!("Alias '{alias}' created"))
                    .with_fallback_notes(notes))
            })
            .await
            .map_err(|r| r.message)?
        }
        "update" => {
            let id = p.id.ok_or("An id is needed")?;
            let all = store::list_aliases(&st.db)
                .await
                .map_err(|e| e.to_string())?;
            let cur = all
                .into_iter()
                .find(|a| a.id == id)
                .ok_or_else(|| format!("No alias with id {id}"))?;
            let upstream_id = match p.upstream_id {
                Some(uid) => upstream_ok(uid).await?,
                None => cur.upstream_id,
            };
            let name = p
                .alias
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| cur.alias.clone());
            if name != cur.alias {
                crate::ops::alias_name_taken(&snap, &name, Some(cur.id))
                    .map_err(|m| Refusal::taken("alias", m))?;
            }
            let upstream_model_id = p
                .upstream_model
                .clone()
                .unwrap_or_else(|| cur.upstream_model_id.clone());
            let param_overrides = if p.overrides.is_some() {
                overrides
            } else {
                cur.param_overrides.clone()
            };
            let capabilities_override = match capabilities_override_patch {
                Some(v) => v,
                None => cur.capabilities_override.clone(),
            };
            let save = crate::ops::fallback::settle_alias(
                st,
                &snap,
                Some(&cur),
                &name,
                upstream_id,
                &upstream_model_id,
                &param_overrides,
                capabilities_override.as_ref(),
                p.clear.as_deref(),
                &p.fallback,
            )
            .await
            .map_err(|m| Refusal::invalid("fallback", m))?;
            let upd = store::NewAlias {
                alias: name,
                upstream_id,
                upstream_model_id,
                param_overrides,
                enabled: p.enabled.unwrap_or(cur.enabled),
                capabilities_override,
                fallback: save.fallback,
            };
            let (notes, rewrites, changed) = (save.notes, save.rewrites, save.changed);
            // What a rename, a retarget or an enable change does to the
            // fallbacks naming this alias's name, in a dry run (§14.2).
            let mut tx = store::begin_write(&st.db)
                .await
                .map_err(|e| e.to_string())?;
            store::update_alias_in(&mut tx, id, &upd)
                .await
                .map_err(|e| e.to_string())?;
            store::rewrite_fallbacks_in(&mut tx, &rewrites.rows)
                .await
                .map_err(|e| e.to_string())?;
            let own = (store::FallbackTable::Models, id);
            crate::ops::fallback::dry_run(
                st,
                &snap,
                tx,
                &[crate::ops::fallback::Touch::Row(own.0, id)],
                save.checked.then_some(own),
            )
            .await?;
            // The write and everything after it are a task of their own
            // (*changed 2026-10-23*, see [`crate::detached::detached`]): a
            // dropped request would leave the snapshot serving the old alias.
            let task_st = st.clone();
            detached("updating the alias", async move {
                let st = &task_st;
                let mut tx = store::begin_write(&st.db)
                    .await
                    .map_err(|e| e.to_string())?;
                store::update_alias_in(&mut tx, id, &upd)
                    .await
                    .map_err(|e| e.to_string())?;
                store::rewrite_fallbacks_in(&mut tx, &rewrites.rows)
                    .await
                    .map_err(|e| e.to_string())?;
                tx.commit().await.map_err(|e| e.to_string())?;
                st.reload_snapshot_releasing(routing)
                    .await
                    .map_err(|e| e.to_string())?;
                let mut notes = notes;
                if let (Some(f), true) = (&upd.fallback, changed) {
                    notes.extend(crate::ops::fallback::facet_notes(st, &upd.alias, f).await);
                }
                Ok(
                    dto::RowSaved::new(id, format!("Alias '{}' updated", upd.alias))
                        .with_fallback_notes(notes),
                )
            })
            .await
            .map_err(|r| r.message)?
        }
        other => Err(format!("Unknown action '{other}' (create, update)").into()),
    }
}

/// Hide/unhide one model of an `expose_all` upstream's live catalog from
/// `/v1/models` and the client-facing model list. The model itself
/// is never configured here — it is whatever the upstream's catalog reports —
/// so there is no `id`, only the `(upstream_id, model_id)` pair that names one
/// entry of a live catalog.
#[derive(Deserialize, Default, schemars::JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct ModelVisibilityPatch {
    action: String,
    upstream_id: Option<i64>,
    model_id: Option<String>,
    /// Several entries of the same catalog at once ("hide the 17 shown"):
    /// one transaction and one snapshot reload instead of 17 of each.
    /// Combines with `model_id`.
    model_ids: Option<Vec<String>>,
}

async fn model_visibility_set(
    st: &SharedState,
    p: ModelVisibilityPatch,
) -> Result<dto::ModelVisibilitySaved, String> {
    use crate::store;
    let upstream_id = p.upstream_id.ok_or("Pass upstream_id")?;
    let mut ids: Vec<String> = Vec::new();
    for id in p
        .model_id
        .into_iter()
        .chain(p.model_ids.into_iter().flatten())
    {
        let id = id.trim().to_string();
        if !id.is_empty() && !ids.contains(&id) {
            ids.push(id);
        }
    }
    if ids.is_empty() {
        return Err("Pass model_id or model_ids".into());
    }
    let hide = match p.action.as_str() {
        "hide" => true,
        "unhide" => false,
        other => return Err(format!("Unknown action '{other}' (hide, unhide)")),
    };
    let task_st = st.clone();
    // The write and the reload are a task of their own (*changed 2026-10-23*,
    // see [`crate::detached::detached`]): a dropped request would leave the
    // snapshot serving the old model list.
    detached("changing the model list", async move {
        let st = &task_st;
        store::set_passthrough_hidden(&st.db, upstream_id, &ids, hide)
            .await
            .map_err(|e| e.to_string())?;
        st.reload_snapshot().await.map_err(|e| e.to_string())?;
        let what = match ids.as_slice() {
            [one] => format!("'{one}'"),
            many => format!("{} models", many.len()),
        };
        let message = if hide {
            format!("{what} hidden from the client-facing model list")
        } else {
            format!("{what} restored to the client-facing model list")
        };
        Ok(dto::ModelVisibilitySaved::new(message, ids.len()))
    })
    .await
    .map_err(|r| r.message)?
}

/// How often a `stats` frame is refreshed *while a request is in flight*, so
/// the titlebar's live tok/s readout moves at a readable pace. At idle nothing
/// is sent at all — this app sits open all day, and a quiet gateway must mean a
/// quiet stream.
const RATE_TICK: std::time::Duration = std::time::Duration::from_millis(500);

/// The dashboard's live event stream. Frames:
/// - `stats` — `StatsView`; sent on connect, after every finished request, and
///   (while `active_requests > 0`) every [`RATE_TICK`] so `tok_s` stays live.
/// - `request` — `RequestSummary`; one per finished request/tool call.
/// - `runtime` — every per-model container lmgw believes is up (§3.2); on
///   connect and whenever the registry changes.
/// - `mcp` — full `McpStatusView` list; on connect and on any MCP status
///   change.
/// - `vram` — the GPU ledger + admission queue (§9b); on connect, whenever a
///   request starts or stops waiting for memory, and on the same 5 s tick
///   (free memory moves without lmgw doing anything).
/// - `keys` — `KeysChanged`; a device's connection opened or closed, or a
///   key was created, changed, disabled, rotated or deleted (client-apps
///   design §1.6).
/// - `chat` — `ChatChanged`; the threads, folders and messages every
///   writer changed (a device, an owner key, this window or another, the
///   sweep), so the Chat page reads them again. One with `resync` on
///   connect; a burst is one frame, 200 ms after its first change
///   (`chat_feed::dashboard`).
async fn events(
    State(st): State<SharedState>,
    served: Option<axum::Extension<crate::server::ServedAt>>,
    ctx: Option<axum::Extension<crate::proxy::RequestCtx>>,
) -> Sse<impl Stream<Item = Result<SseFrame, String>>> {
    fn frame<T: serde::Serialize>(event: &str, data: &T) -> Result<SseFrame, String> {
        Ok(SseFrame::default()
            .event(event)
            .data(serde_json::to_string(data).unwrap_or_default()))
    }

    async fn vram_frame(st: &SharedState) -> Result<SseFrame, String> {
        frame("vram", &st.vram.view(st).await)
    }

    let rx = st.telemetry.subscribe();
    // Before the first frame: the `chat` resync below covers what changed
    // until now, and every change after it is a frame of its own.
    let chat = super::chat_feed::dashboard::Changes::open(&st).await;

    let first_stats = st.telemetry.stats();
    let initial = stream::iter(vec![
        frame("stats", &first_stats),
        frame("jobs", &st.jobs.live()),
        // The runtime frame goes out on a change of state and, compared with
        // the last one sent, on the status tick (`state/runtime_frame.rs`), so
        // a dashboard opened onto a steady-state gateway would otherwise see
        // no `runtime` frame until something started or stopped.
        frame("runtime", &st.runtime().list()),
        // What a page read before this stream (re)connected may be stale.
        frame("chat", &dto::ChatChanged::resync()),
    ])
    .chain(stream::once({
        let st = st.clone();
        async move { vram_frame(&st).await }
    }))
    // MCP statuses are published on change too, and the sidebar's error badge
    // reads this frame: a server that went into error before the dashboard
    // opened would otherwise stay unflagged until its next transition.
    .chain(stream::once({
        let st = st.clone();
        async move { frame("mcp", &st.mcp.status_views(&st.snapshot()).await) }
    }))
    // The Backends badge (container-builds §8) changes on a schedule of its
    // own, so a dashboard opened between two checks needs the current count
    // up front, like the MCP error badge above.
    .chain(stream::once({
        let st = st.clone();
        async move { frame("updates", &crate::backends::updates::summary(&st).await) }
    }))
    // The machine check's summary once a check finished (machine-check
    // design D183): a page that read the check before this stream
    // (re)connected compares it.
    .chain(stream::iter(
        st.machine.summary().map(|s| frame("machine", &s)),
    ));

    let live = {
        let st = st.clone();
        stream::unfold(rx, |mut rx| async move {
            let ev = rx.recv().await;
            Some((ev, rx))
        })
        .flat_map(move |ev| {
            let st = st.clone();
            stream::once(async move {
                match ev {
                    Ok(Event::Request(summary)) => vec![
                        frame("request", &summary),
                        frame("stats", &st.telemetry.stats()),
                    ],
                    Ok(Event::Mcp(views)) => vec![frame("mcp", &views)],
                    Ok(Event::Jobs(views)) => vec![frame("jobs", &views)],
                    Ok(Event::Vram(view)) => vec![frame("vram", &view)],
                    Ok(Event::Runtime(views)) => vec![frame("runtime", &views)],
                    Ok(Event::Updates(summary)) => vec![frame("updates", &summary)],
                    Ok(Event::Keys(changed)) => vec![frame("keys", &changed)],
                    Ok(Event::Machine(summary)) => vec![frame("machine", &summary)],
                    // Lagged: the frames missed are not replayed, but a
                    // `keys` frame may be among them, and the Keys page polls
                    // nothing — so it is told to refetch (review W3-19). The
                    // machine check's summary changes rarely and is polled by
                    // nothing either, so it is sent as it is now. The other
                    // frames carry whole views and catch up on their next
                    // change or tick.
                    Err(_) => std::iter::once(frame(
                        "keys",
                        &lmgw_api_types::KeysChanged {
                            key_id: 0,
                            what: "resync".into(),
                        },
                    ))
                    .chain(st.machine.summary().map(|s| frame("machine", &s)))
                    .collect(),
                }
            })
            .flat_map(stream::iter)
        })
    };

    // Free VRAM moves without lmgw doing anything, so the ledger is polled
    // rather than waited on.
    let tick = {
        let st = st.clone();
        stream::unfold(
            tokio::time::interval(std::time::Duration::from_secs(5)),
            |mut i| async move {
                i.tick().await;
                Some(((), i))
            },
        )
        .flat_map(move |_| {
            let st = st.clone();
            stream::once(async move { vram_frame(&st).await })
        })
    };

    // Live token rate. `Event::Request` only fires when a request *finishes*,
    // so a stream in progress would otherwise never refresh `tok_s`; this polls
    // the (purely in-memory, no DB) counters instead. It emits only while
    // something is actually in flight, and only when the numbers changed, so an
    // idle dashboard sees nothing but SSE keep-alives and a stalled request
    // doesn't republish the same frame twice a second.
    let rate = {
        let st = st.clone();
        stream::unfold(
            (tokio::time::interval(RATE_TICK), first_stats),
            move |(mut ticker, last)| {
                let st = st.clone();
                async move {
                    loop {
                        ticker.tick().await;
                        let now = st.telemetry.stats();
                        if now.active_requests > 0 && now != last {
                            // `now` becomes the next comparison baseline.
                            return Some((frame("stats", &now), (ticker, now)));
                        }
                    }
                }
            },
        )
    };

    let chat = super::chat_feed::dashboard::frames(chat).map(|c| frame("chat", &c));

    let stream = initial.chain(stream::select(
        live,
        stream::select(tick, stream::select(rate, chat)),
    ));
    // Ends when the server stops: the page reconnects to the next one.
    let at = served.map(|axum::Extension(at)| at);
    let stream = crate::server::until_stopped(&st.stops, at, stream, None);
    // Ends with its credential (headless server design §5.2): a sign-out,
    // a session ended from the Accounts card, a disabled account, a rotated
    // or deleted key. A last `revoked` frame says why; the page signs in
    // again.
    let watch = ctx.and_then(|axum::Extension(ctx)| crate::devices::watch(&st, &ctx));
    let stream = crate::devices::until_revoked(stream, watch, |r| {
        Some(frame(
            "revoked",
            &lmgw_api_types::StreamRevoked { message: r.message },
        ))
    });
    Sse::new(stream).keep_alive(KeepAlive::default())
}
