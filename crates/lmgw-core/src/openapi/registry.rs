//! The route registry's shape (api-docs design §4.2): one [`DocRoute`] per
//! documented `(method, path)`, the enums its fields draw from, and
//! [`all_routes`], which concatenates every plane into the one list
//! `build.rs` assembles from.
//!
//! A `DocRoute` is deliberately not the route's `CAPABILITY_TABLE` row: the
//! capability is read *from* that table by `build.rs` (§4.1 "never
//! repeated"), so a `DocRoute` cannot itself say something the table
//! disagrees with.

use schemars::SchemaGenerator;
use serde_json::Value;

/// A schema-generating function: `|g| g.root_schema_for::<SomeType>()`, or a
/// hand-written `json_schema!{..}` for a shape with no Rust type of its own.
pub(crate) type SchemaFn = fn(&mut SchemaGenerator) -> schemars::Schema;

/// One documented operation on the routes plane (§4.2). Op documentation is
/// [`super::ops::table::OpDoc`], not this — the two planes share almost no
/// fields once an op's `x-lmgw-tool` merge and its `writes` default are
/// accounted for, and a struct trying to be both would need more `Option`s
/// than either does.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DocRoute {
    /// As in `CAPABILITY_TABLE`: the HTTP verb, or `*` for an `any(..)` route.
    pub method: &'static str,
    /// Exactly the `CAPABILITY_TABLE` path, `{*id}` kept — [`super::params`]
    /// is what turns that into the OpenAPI-legal `{id}` plus
    /// `x-lmgw-wildcard`.
    pub path: &'static str,
    /// A [`super::tags::TAGS`] id.
    pub tag: &'static str,
    pub summary: &'static str,
    /// `""` is allowed when `tool` supplies the prose instead (§4.7 merge).
    pub description: &'static str,
    /// A self-admin tool sharing this code path — `x-lmgw-tool`, and (when
    /// `description` is `""`) where the description comes from.
    pub tool: Option<&'static str>,
    /// The handler's `Query<T>` struct, if it has one.
    pub query: Option<SchemaFn>,
    /// Which `{name}` path params are `Path<i64>` rather than `Path<String>`
    /// in the handler — everything else is a string.
    pub path_ints: &'static [&'static str],
    pub request: Req,
    pub response: Resp,
    pub dialect: Dialect,
    /// `/v1/models` `lmgw.endpoints` groups this route belongs to (§4.11):
    /// `"openai"` | `"anthropic"` | `"other"`.
    pub endpoints: &'static [&'static str],
    /// `x-lmgw-model-task`, for the tester's `ModelPicker` (§6.6).
    pub model_task: Option<&'static str>,
    /// `x-lmgw-confirm-note`: an extra sentence the confirm click shows.
    pub confirm_note: Option<&'static str>,
    /// `None` means the method rule (§4.2); `Some` is `DocRoute`'s own
    /// override for the inference-plane POSTs that only compute an answer.
    pub writes: Option<bool>,
    /// Error statuses documented beside the dialect's `default` error: the
    /// status and the schema of its body, for a failure whose answer is not
    /// the dialect's envelope. Empty for nearly every route.
    pub errors: &'static [(u16, SchemaFn)],
    pub example: Option<fn() -> Value>,
}

/// A request body's shape (§4.2).
#[derive(Debug, Clone, Copy)]
pub(crate) enum Req {
    /// No request body (a `GET`, a `DELETE`).
    None,
    Json(SchemaFn),
    /// A JSON body the route also takes absent (an empty body reads as the
    /// type's default): `required: false`.
    OptionalJson(SchemaFn),
    Multipart(SchemaFn),
    /// A raw body of the given mime type (e.g. `POST /api/docs/import`).
    Raw(&'static str),
    /// A JSON body (object or array) that may equally arrive as
    /// newline-delimited JSON text — `application/x-ndjson`, one value per
    /// line — for a handler that reads raw bytes and decodes either
    /// (`POST /api/agents/runs/{job_id}/events`, `ledger::decode_body`).
    JsonOrNdjson(SchemaFn),
    /// `POST /mcp`, `POST /mcp/admin`: JSON-RPC 2.0, documented by hand in
    /// `v1::mcp` rather than schema-generated.
    JsonRpc,
    /// A raw body of the mime type `raw`, or the same in a
    /// `multipart/form-data` body whose parts `multipart` describes:
    /// `POST /v1/realtime/calls`, an SDP offer alone or with its `session`
    /// part (realtime calls design §2.1).
    RawOrMultipart {
        raw: &'static str,
        multipart: SchemaFn,
    },
    /// A `multipart/form-data` body whose parts `multipart` describes, or
    /// the same as JSON (`json`): `POST /v1/documents/convert`, files as
    /// parts or as base64.
    MultipartOrJson {
        multipart: SchemaFn,
        json: SchemaFn,
    },
}

/// A response body's shape (§4.2).
#[derive(Debug, Clone, Copy)]
pub(crate) enum Resp {
    Json(SchemaFn),
    /// `201 Created` with a JSON body: a route that makes something
    /// (`POST /devices/enrol`'s certificate).
    CreatedJson(SchemaFn),
    /// No DTO exists (§4.6 rule 4) — the reason shown on the page.
    Untyped(&'static str),
    /// A download or a media type with no useful schema; the content types it
    /// may answer with.
    Binary(&'static [&'static str]),
    /// A download whose body in some media type is a documented JSON
    /// format: each content type with the schema of its body, or `None`
    /// for a binary or free-text one.
    Download(&'static [(&'static str, Option<SchemaFn>)]),
    /// `text/event-stream`, `{event name: schema fn}` (`x-lmgw-sse-events`).
    Sse(&'static [(&'static str, SchemaFn)]),
    /// Both `application/json` and `text/event-stream` on the one 200 (WP4
    /// "Extra" gap): a route whose caller picks streaming with a request
    /// field (`stream`/`stream_format`) rather than a different path or verb
    /// — `POST /v1/chat/completions`, `/v1/completions`, `/v1/messages`,
    /// `/v1/responses` — so `Resp::Json` alone was documenting only the
    /// non-streaming half. `json` is the plain body's schema; `events` is the
    /// SSE side, rendered exactly like [`Resp::Sse`]'s (`x-lmgw-sse-events`),
    /// on the same response rather than a second one — OpenAPI has one
    /// response per status code, and both shapes answer the same `200`.
    JsonOrSse {
        json: SchemaFn,
        events: &'static [(&'static str, SchemaFn)],
    },
    /// A WebSocket upgrade (realtime design §12): the `101` that turns the
    /// request into a socket, with the subprotocol it selects when the client
    /// offers it, and the `426` a request without upgrade headers gets.
    /// `frames` says what travels over the socket — prose, because OpenAPI
    /// has no vocabulary for frames, and an event list typed out here would
    /// be a second copy of the protocol types to drift.
    WebSocket {
        subprotocol: &'static str,
        frames: &'static str,
    },
    /// `POST /api/session/login`'s 302.
    Redirect,
    NoContent,
    /// `200` with an empty body: `POST /v1/realtime/calls/{call_id}/hangup`
    /// (OpenAI's own answer there).
    Empty,
    /// `201 Created`: a body of the mime type `mime` (free text) and a
    /// `Location` header that `location` describes — `POST
    /// /v1/realtime/calls`, the SDP answer and the call's path.
    Created {
        mime: &'static str,
        location: &'static str,
    },
    /// This document itself (`/api/openapi.json`, `/v1/openapi.json`).
    Doc,
}

/// Which dialect a route speaks (§4.2, `x-lmgw-dialect`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Dialect {
    OpenAi,
    Anthropic,
    LlamaCpp,
    JsonRpc,
    Dashboard,
    /// The Audio lab's own routes: the dashboard's dialect, but a failure is
    /// `{"error": "...", "code"?}` ([`lmgw_api_types::audio_lab::LabError`]).
    Lab,
    /// docling-serve's routes (document-conversion design §7.4): a failure is
    /// `{"detail": …}` ([`lmgw_api_types::documents::docling::DoclingError`]).
    DoclingServe,
}

impl Dialect {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpenAi => lmgw_api_types::openapi_ext::dialect::OPENAI,
            Self::Anthropic => lmgw_api_types::openapi_ext::dialect::ANTHROPIC,
            Self::LlamaCpp => lmgw_api_types::openapi_ext::dialect::LLAMACPP,
            Self::JsonRpc => lmgw_api_types::openapi_ext::dialect::JSONRPC,
            Self::Dashboard => lmgw_api_types::openapi_ext::dialect::DASHBOARD,
            Self::Lab => lmgw_api_types::openapi_ext::dialect::LAB,
            Self::DoclingServe => lmgw_api_types::openapi_ext::dialect::DOCLING,
        }
    }

    /// The `default` response's error envelope (§4.3, §4.8) — the schema
    /// component name `schemas::error_ref` resolves to.
    pub fn error_schema_name(self) -> &'static str {
        match self {
            Self::OpenAi => "OpenAiError",
            Self::Anthropic => "AnthropicError",
            Self::LlamaCpp => "LlamaCppError",
            Self::JsonRpc => "JsonRpcError",
            Self::Dashboard => "ApiError",
            Self::Lab => "LabError",
            Self::DoclingServe => "DoclingError",
        }
    }
}

/// A tag's group (§4.3) — `tags.rs`'s [`super::tags::TagDef::group`], and
/// `x-lmgw-group`'s value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Group {
    Inference,
    /// The gateway itself: its version and API description.
    Gateway,
    DashboardApi,
    /// The Chat API a paired device uses.
    DeviceApi,
    Ops,
    AgentRuntime,
}

impl Group {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Inference => "Inference",
            Self::Gateway => "Gateway",
            Self::DashboardApi => "Dashboard API",
            Self::DeviceApi => "Device API",
            Self::Ops => "Ops",
            Self::AgentRuntime => "Agent runtime",
        }
    }
}

/// Every plane's routes, concatenated in plane-declaration order.
pub(crate) fn all_routes() -> Vec<DocRoute> {
    let mut routes = Vec::new();
    routes.extend(super::planes::inference::routes());
    routes.extend(super::planes::dashboard::routes());
    routes.extend(super::planes::usage::routes());
    routes.extend(super::planes::docs::routes());
    routes.extend(super::planes::knowledge::routes());
    routes.extend(super::planes::agents::routes());
    routes.extend(super::planes::audio_lab::routes());
    routes.extend(super::planes::image_lab::routes());
    routes.extend(super::planes::documents_lab::routes());
    routes.extend(super::planes::video_lab::routes());
    routes.extend(super::planes::decision_lab::routes());
    routes.extend(super::planes::voice_lab::routes());
    routes.extend(super::planes::labs_store::routes());
    routes.extend(super::planes::session::routes());
    routes.extend(super::planes::chat::routes());
    routes.extend(super::planes::devices::routes());
    routes.extend(super::planes::transfers::routes());
    routes
}
