//! Chat: a persisted "test the models" playground. The conversation, composer,
//! model picker and live generation stats are the SPA's Chat page; this module
//! is its server (`/chat/api/*`): a small JSON API over [`store`] plus a
//! streaming `send` endpoint that dispatches the chat **in-process** through
//! the gateway's own egress adapter + [`proxy::drive_upstream`] — no internal
//! HTTP hop, no gateway key, and the model resolves through
//! [`Snapshot::resolve`] exactly like an API client. Telemetry is recorded
//! (ingress proto `chat`), so chat turns appear in Logs.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use lmgw_api_types::chat::{Ack, ThreadList};
use lmgw_api_types::chat_frames as frames;
use lmgw_api_types::chat_threads::{
    ArchiveRequest, PinRequest, ThreadCreate, ThreadDetail, TitleRequest,
};
use lmgw_api_types::chat_turn::SendRequest;
use lmgw_api_types::ApiError;
use serde::Deserialize;
use serde_json::Value;

use super::agentchat::ADMIN_KIND;
use super::chat_caller::Caller;
use super::chat_extract::{ChatJson, ChatPath, ChatQuery};
use super::chat_folders::retention::PurgeDays;
use super::chat_repo::ChatRepo;
use super::chat_turn::{self, Reply, Turn, TurnMode, NOT_SAVED};
use super::chat_wire;
use super::{chat_attach_gate, chat_attach_ingest, chat_attach_retry, chat_knowledge};
use crate::config::{Route, UpstreamKind};
use crate::egress::Egress;
use crate::error::GatewayError;
use crate::ir::{ChatRequest, Params, StreamDelta, Usage};
use crate::proxy::{self, drive_upstream};
use crate::state::SharedState;
use crate::store::{self, ChatThread};

pub(super) mod model_title;
mod rows;
mod settings;
mod stopped;
/// A new thread's title from its first message.
mod title;
/// The answers to one message kept side by side: choosing among them, and
/// what a regenerate answers.
pub(super) mod variants;
pub(super) use title::derive_title;

pub use rows::{thread_rows, RowsQuery};
pub use settings::update_thread;
pub(super) use settings::{
    apply_settings_patch, restore_flag, same_thread, Attaching, SettingsReq,
};

// ---------------------------------------------------------------------------
// Thread JSON API
// ---------------------------------------------------------------------------

// `archived`: any non-empty, non-`"0"` value switches to the archived-only
// list (chat-archive-pin-attachments design §1); `all` returns both (review
// finding 1: the Agent Runs tab needs an agent's archived threads too).
#[derive(Deserialize, Default, schemars::JsonSchema)]
pub struct ListThreadsQuery {
    /// `1` lists the archived threads instead, the most recently archived
    /// first; `all` lists active and archived threads together, in the
    /// active list's order. Absent (or `0`): the active threads.
    #[serde(default)]
    archived: String,
}

/// `GET /chat/api/threads` — active threads, pinned first then most-recently-
/// active. `GET /chat/api/threads?archived=1` — archived threads, most-
/// recently-archived first. `GET /chat/api/threads?archived=all` — both
/// together, in the active list's own order (pinned first, then
/// `updated_at DESC`). Every mode carries the same per-thread fields and
/// `archived_count` and `active_count` (the stored threads in each state,
/// temporary chats not counted), so the sidebar's toggle (and the Agent Runs tab) can
/// label itself without a second round trip. Agent- and admin-kind threads
/// are not special-cased here or in the sweep — they archive and purge like
/// any other thread. A listed thread carries its `voice` but not
/// `voice_resolved`: that is for the open thread (`GET …/threads/{id}`).
///
/// Every mode also carries `temporary`: the temporary threads (chat-complete
/// design §7), most recently active first, in their own array — they are
/// never archived or pinned, and the sidebar lists them in a group of their
/// own.
///
/// A device's list, its `archived_count` and its folders' counts carry no
/// Admin Chat thread (client-apps design L3).
pub async fn list_threads(
    State(state): State<SharedState>,
    caller: Caller,
    ChatQuery(q): ChatQuery<ListThreadsQuery>,
) -> Response {
    let mode = match q.archived.as_str() {
        "all" => store::ThreadListMode::All,
        "" | "0" => store::ThreadListMode::Active,
        _ => store::ThreadListMode::Archived,
    };
    let threads = ChatRepo::stored_threads(&state, &caller, mode)
        .await
        .unwrap_or_default();
    let archived_count = ChatRepo::archived_count(&state, &caller).await.unwrap_or(0);
    let active_count = ChatRepo::active_count(&state, &caller).await.unwrap_or(0);
    let purge = PurgeDays::load(&state).await;
    let snap = state.snapshot();
    let temporary: Vec<_> = ChatRepo::temporary_threads(&state)
        .into_iter()
        .filter(|t| caller.sees(&snap, t))
        .collect();
    let all: Vec<&_> = threads.iter().chain(temporary.iter()).collect();
    let last = chat_wire::last_messages(&state, &all).await;
    let row = |t: &_| chat_wire::thread_row(t, &purge, last.get(&t.id).copied());
    let temporary = temporary.iter().map(row).collect();
    // Folders ride along in every mode (with their thread counts), so the
    // sidebar needs one request.
    let folders = store::list_chat_folders(&state.db, caller.reach(&snap))
        .await
        .unwrap_or_default();
    Json(chat_wire::wire(&ThreadList {
        threads: threads.iter().map(row).collect(),
        archived_count,
        active_count,
        temporary,
        folders: folders.iter().map(chat_wire::folder).collect(),
    }))
    .into_response()
}

/// `POST /chat/api/threads` — create a thread, returning it. A plain chat
/// thread starts from the default system prompt and profile (Settings →
/// Chat), the prompt as its own copy; an Admin Chat thread has its built-in prompt already, and starts
/// with nothing of the thread's own to append to it. `{temporary: true}`
/// creates a temporary one, with a negative id; `{folder_id}` starts it from
/// that folder's defaults. A device asking for an Admin Chat thread is a
/// `403 forbidden` (client-apps design L3).
pub async fn create_thread(
    State(state): State<SharedState>,
    caller: Caller,
    ChatJson(req): ChatJson<ThreadCreate>,
) -> Response {
    if req.kind == ADMIN_KIND && caller.is_device() {
        return err_json(
            StatusCode::FORBIDDEN,
            "forbidden",
            format!(
                "an Admin Chat thread drives the gateway's own configuration, which {} never \
                 reaches — create a chat thread",
                caller.named()
            ),
        );
    }
    // A device's model is within its alias scope (review W3-4). In a
    // folder the check is `create_in_folder`'s, under the folder's lock:
    // the folder's defaults may name the model, which the thread then
    // takes, and a folder the device cannot see answers as one that is not
    // there, before the alias check (reviews W4-16, W5-12).
    if req.folder_id.is_none() {
        if let Err(refused) = super::chat_tool_write::check_aliases(
            &state,
            &caller,
            &[Some(req.model_alias.as_str())],
            &[],
        ) {
            return refused;
        }
    }
    let kind = if req.kind == ADMIN_KIND && !req.temporary {
        ADMIN_KIND
    } else {
        "chat"
    };
    // An Admin Chat thread takes neither the default prompt nor the default
    // profile (personality-profiles design §3.1: a profile as the prompt).
    let (prompt, profile_id) = super::chat_folders::thread_start(&state.snapshot(), kind);
    let repo = if req.temporary {
        ChatRepo::Temp
    } else {
        ChatRepo::Db
    };
    if let Some(folder_id) = req.folder_id {
        if req.temporary {
            return err_json(
                StatusCode::BAD_REQUEST,
                "bad_request",
                "a temporary chat cannot be created in a folder",
            );
        }
        return match super::chat_folders::create_in_folder(
            &state,
            folder_id,
            &req.model_alias,
            kind,
            &caller,
        )
        .await
        {
            Ok(t) => Json(thread_json(&state, &t).await).into_response(),
            Err(r) => r,
        };
    }
    match repo
        .create_thread(&state, &req.model_alias, kind, &prompt, profile_id, &caller)
        .await
    {
        Ok(t) => Json(thread_json(&state, &t).await).into_response(),
        Err(e) => err_json(StatusCode::INTERNAL_SERVER_ERROR, "internal", e.to_string()),
    }
}

/// A [`ChatThread`] as the API answers it: its row with `voice_resolved`
/// ([`chat_wire::thread`]), written as the Chat API writes its bodies.
pub(super) async fn thread_json(state: &SharedState, t: &ChatThread) -> Value {
    chat_wire::wire(&chat_wire::thread(state, t).await)
}

/// The refusal of a stored-thread-only action (pin, archive) on a temporary
/// thread: it is discarded, not archived, and has nothing to pin until it is
/// kept.
fn temporary_refusal(what: &str) -> Response {
    err_json(
        StatusCode::CONFLICT,
        "temporary_thread",
        format!("a temporary chat cannot be {what} — Keep it first"),
    )
}

/// `GET /chat/api/threads/{id}` — thread settings + the conversation as it
/// is followed (its chosen line: `store::chat_tree`), each message carrying
/// its own `attachments` and a reply given more than once its `variants`, plus the thread's
/// `draft_attachments` (chat-archive-pin-attachments design §2). The thread
/// carries `continue: {ok, reason}` — whether its last reply can be continued
/// (chat-complete design §3).
///
/// A 404 `not_found` means the thread is not there (or not the caller's to
/// see); a read that failed is a 500 `internal`, never a 404 nor an empty
/// history: the Chat page reads the open thread again on every change
/// another writer makes, and takes a 404 for "deleted elsewhere" and the
/// rows for what is stored (`chat_sync`).
pub async fn get_thread(
    State(state): State<SharedState>,
    caller: Caller,
    ChatPath(id): ChatPath<i64>,
) -> Response {
    let repo = ChatRepo::of(id);
    let thread = match repo.thread_as(&state, &caller, id).await {
        Ok(Some(t)) => t,
        Ok(None) => return err_json(StatusCode::NOT_FOUND, "not_found", "Conversation not found"),
        Err(e) => return read_failed("the thread", e),
    };
    match detail(&state, repo, &thread).await {
        Ok(d) => Json(chat_wire::wire(&d)).into_response(),
        Err(resp) => resp,
    }
}

/// `thread` as `GET /chat/api/threads/{id}` answers it: its chosen line,
/// each reply given more than once naming the other answers (`variants`).
/// `Err` is the answer to give when a read failed.
pub(super) async fn detail(
    state: &SharedState,
    repo: ChatRepo,
    thread: &ChatThread,
) -> Result<ThreadDetail, Response> {
    let id = thread.id;
    let tree = match repo.tree(state, id).await {
        Ok(m) => m,
        Err(e) => return Err(read_failed("the thread's messages", e)),
    };
    let nodes = store::chat_tree::nodes(&tree);
    let messages = store::chat_tree::line(id, tree);
    let mut atts = match repo.attachments_meta(state, id).await {
        Ok(a) => a,
        Err(e) => return Err(read_failed("the thread's attachments", e)),
    };
    chat_attach_gate::annotate_drafts(state, thread, &mut atts).await;
    let mut by_message: HashMap<i64, Vec<&store::ChatAttachmentMeta>> = HashMap::new();
    let mut drafts: Vec<&store::ChatAttachmentMeta> = Vec::new();
    for a in &atts {
        match a.message_id {
            Some(mid) => by_message.entry(mid).or_default().push(a),
            None => drafts.push(a),
        }
    }
    let last = messages.last();
    let wire_messages: Vec<_> = messages
        .iter()
        .map(|m| {
            let own = by_message.get(&m.id).map(Vec::as_slice).unwrap_or_default();
            chat_wire::message(m, own)
        })
        .collect();
    let wire_messages = chat_wire::with_variants(wire_messages, &nodes);
    let snap = state.snapshot();
    let mut thread_v = chat_wire::thread(state, thread).await;
    thread_v.continue_state = Some(chat_turn::continue_state(&snap, thread, last));
    // Its MCP tasks still running or waiting to enter it (MCP Tasks design
    // §5.1).
    let tasks = super::chat_tasks::thread_tasks(state, id).await;
    Ok(ThreadDetail {
        thread: thread_v,
        messages: wire_messages,
        draft_attachments: drafts.iter().map(|a| chat_wire::attachment(a)).collect(),
        tasks,
    })
}

/// `POST /chat/api/threads/{id}/pin` — pinning an archived thread also
/// restores it (design §1).
pub async fn pin_thread(
    State(state): State<SharedState>,
    caller: Caller,
    ChatPath(id): ChatPath<i64>,
    ChatJson(req): ChatJson<PinRequest>,
) -> Response {
    let repo = ChatRepo::of(id);
    let held = match reach_held(&state, &caller, id).await {
        Ok(held) => held,
        Err(r) => return r,
    };
    if repo.is_temp() {
        return temporary_refusal("pinned");
    }
    if let Err(e) = repo.set_pinned(&state, id, req.pinned, &caller).await {
        return err_json(StatusCode::INTERNAL_SERVER_ERROR, "internal", e.to_string());
    }
    drop(held);
    respond_with_thread(&state, &caller, id).await
}

/// `POST /chat/api/threads/{id}/title` — rename by hand. Cosmetic like pin:
/// no steer or toolset check. The first send names only a thread still
/// called "New conversation" ([`store::UNTITLED`]), so a title set here is
/// never replaced.
pub async fn rename_thread(
    State(state): State<SharedState>,
    caller: Caller,
    ChatPath(id): ChatPath<i64>,
    ChatJson(req): ChatJson<TitleRequest>,
) -> Response {
    let repo = ChatRepo::of(id);
    let held = match reach_held(&state, &caller, id).await {
        Ok(held) => held,
        Err(r) => return r,
    };
    if repo.is_temp() {
        return temporary_refusal("renamed");
    }
    let title = req.title.trim();
    if title.is_empty() {
        return err_json(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "the title is empty after trimming",
        );
    }
    if let Err(e) = repo
        .set_title(&state, id, title, store::TitleSource::User, &caller)
        .await
    {
        return err_json(StatusCode::INTERNAL_SERVER_ERROR, "internal", e.to_string());
    }
    drop(held);
    respond_with_thread(&state, &caller, id).await
}

/// The thread's reach for `caller`, checked twice (review W6-6): first
/// without the thread's lock, so an id out of reach is the 404 of a
/// missing thread at once (the answer's timing says nothing of a thread a
/// device may not see); then again under the lock, which the caller holds
/// across its write. An attach of the self-admin toolset holds the same
/// lock, so it lands before the re-check or after the write, and a device
/// never writes a thread that left its reach between its check and its
/// write.
pub(super) async fn reach_held(
    state: &SharedState,
    caller: &Caller,
    id: i64,
) -> Result<crate::web::chat_live::HistoryWrite, Response> {
    let repo = ChatRepo::of(id);
    let missing = || err_json(StatusCode::NOT_FOUND, "not_found", "Conversation not found");
    if !matches!(repo.thread_as(state, caller, id).await, Ok(Some(_))) {
        return Err(missing());
    }
    let held = state.chat_live.hold(id).await;
    if !matches!(repo.thread_as(state, caller, id).await, Ok(Some(_))) {
        return Err(missing());
    }
    Ok(held)
}

/// `POST /chat/api/threads/{id}/archive` — `{archived: true}` archives it by
/// hand; `{archived: false}` restores it (clears `archived_at`, bumps
/// `updated_at` — design §1).
pub async fn archive_thread(
    State(state): State<SharedState>,
    caller: Caller,
    ChatPath(id): ChatPath<i64>,
    ChatJson(req): ChatJson<ArchiveRequest>,
) -> Response {
    let repo = ChatRepo::of(id);
    let held = match reach_held(&state, &caller, id).await {
        Ok(held) => held,
        Err(r) => return r,
    };
    if repo.is_temp() {
        return temporary_refusal("archived");
    }
    let res = repo.set_archived(&state, id, req.archived, &caller).await;
    if let Err(e) = res {
        return err_json(StatusCode::INTERNAL_SERVER_ERROR, "internal", e.to_string());
    }
    drop(held);
    respond_with_thread(&state, &caller, id).await
}

/// The updated thread, re-read after a pin/archive write — simpler than
/// hand-tracking what each mutation changed, and correct even when
/// [`store::set_chat_thread_pinned`]'s implicit restore fired underneath it.
/// Read as `caller` reads it (review W5-5): a device's thread in a folder it
/// cannot see is in no folder for it, here as everywhere.
///
/// A thread that is not there for `caller` by now — deleted, or out of a
/// device's reach since the write — is the 404 of any missing thread
/// (review W6-6), not a 500.
pub(super) async fn respond_with_thread(state: &SharedState, caller: &Caller, id: i64) -> Response {
    match ChatRepo::of(id).thread_as(state, caller, id).await {
        Ok(Some(t)) => Json(thread_json(state, &t).await).into_response(),
        Ok(None) => err_json(StatusCode::NOT_FOUND, "not_found", "Conversation not found"),
        Err(e) => err_json(StatusCode::INTERNAL_SERVER_ERROR, "internal", e.to_string()),
    }
}

/// `POST /chat/api/threads/{id}/delete`. A device's delete of a thread it
/// cannot reach — gone, or Admin Chat (client-apps design L3) — is a 404.
pub async fn delete_thread(
    State(state): State<SharedState>,
    caller: Caller,
    ChatPath(id): ChatPath<i64>,
) -> Response {
    let repo = ChatRepo::of(id);
    if !caller.is_device() {
        let _ = repo.delete_thread(&state, id, &caller).await;
        return Json(Ack::ok()).into_response();
    }
    // A device's reach, re-checked under the thread's lock it deletes
    // under (review W6-6).
    let held = match reach_held(&state, &caller, id).await {
        Ok(held) => held,
        Err(r) => return r,
    };
    let _ = repo.delete_thread_held(&state, id, &caller, held).await;
    Json(Ack::ok()).into_response()
}

// ---------------------------------------------------------------------------
// Attachments (chat-archive-pin-attachments design §2)
// ---------------------------------------------------------------------------

/// Every chat route's refusal shape: [`lmgw_api_types::ApiError`] — the same
/// flat `{code, message}` body every other `/api` route answers with (review
/// finding 2). This surface used to nest its own `{"error":{code,message}}`
/// instead, one JSON shape a client had to special-case for exactly this one
/// group of routes; every refusal below goes through this now, including the
/// ones that used to be a bare status code or a plain-text body.
pub(super) fn err_json(
    status: StatusCode,
    code: &'static str,
    message: impl Into<String>,
) -> Response {
    (
        status,
        Json(ApiError {
            code: code.to_string(),
            message: message.into(),
            ..Default::default()
        }),
    )
        .into_response()
}

/// A read of `what` that failed: a 500 `internal`, logged. Never answered as
/// "not there": a client acts on a 404 (the Chat page leaves a thread it
/// takes for deleted).
fn read_failed(what: &str, e: impl std::fmt::Display) -> Response {
    tracing::warn!("chat: reading {what} failed: {e}");
    err_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        "internal",
        format!("reading {what} failed: {e}"),
    )
}

/// The flat `body_limit` refusal (review findings 2 and 8): same code,
/// status and wording [`crate::server::body_limit_mw`] uses for `/v1`, just
/// in this surface's `ApiError` shape rather than the OpenAI/Anthropic one —
/// `/v1`'s shape is wrong for a route with no model or provider in the
/// picture.
fn body_limit_413(max_mb: u32) -> Response {
    err_json(
        StatusCode::PAYLOAD_TOO_LARGE,
        "body_limit",
        GatewayError::BodyTooLarge { max_mb }.to_string(),
    )
}

/// Read a request body under `max_body_mb`'s ceiling, in this route's own
/// `ApiError` shape.
///
/// Before this, the attachment upload route wore `body_limit_mw` like `/v1`
/// does, extracting its body as plain [`Bytes`]. That caught a *declared*
/// oversize body (a `Content-Length` over the limit) before the handler ever
/// ran, but a **chunked** body — no declared length at all — sailed past that
/// early check, and axum's own [`Bytes`] extractor tripped on the
/// `body_limit_mw`-installed [`http_body_util::Limited`] wrapper with its
/// generic plain-text "length limit exceeded" 413 instead of this API's named
/// one (review finding 8). Reading the body here, ourselves, with an explicit
/// limit is the one path that covers both cases as this route's own shape:
/// declared-oversize is still refused before a byte is read, and a chunked
/// overrun is caught by the same [`axum::body::to_bytes`] call that reads it.
pub(super) async fn read_upload_body(
    body: Body,
    headers: &HeaderMap,
    max_mb: u32,
) -> Result<Bytes, Response> {
    if max_mb == 0 {
        return axum::body::to_bytes(body, usize::MAX)
            .await
            .map_err(|e| err_json(StatusCode::BAD_REQUEST, "bad_request", e.to_string()));
    }
    let max_bytes = max_mb as u64 * 1024 * 1024;
    let declared = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    if declared.is_some_and(|n| n > max_bytes) {
        return Err(body_limit_413(max_mb));
    }
    let max = usize::try_from(max_bytes).unwrap_or(usize::MAX);
    axum::body::to_bytes(body, max).await.map_err(|e| {
        match e
            .into_inner()
            .downcast::<http_body_util::LengthLimitError>()
        {
            Ok(_) => body_limit_413(max_mb),
            Err(e) => err_json(StatusCode::BAD_REQUEST, "bad_request", e.to_string()),
        }
    })
}

/// `POST /chat/api/threads/{id}/attachments?name=FILENAME` — raw body, sniffed
/// into a kind (never trusted from `name` or a `Content-Type`), stored as a
/// draft. Body size is bounded by `max_body_mb`, read and enforced here
/// directly (see [`read_upload_body`]) rather than through the shared
/// `body_limit_mw` — that middleware's 413 is shaped for `/v1`, not for this
/// route's flat `ApiError` (review findings 2, 8).
pub async fn upload_attachment(
    State(state): State<SharedState>,
    caller: Caller,
    ChatPath(id): ChatPath<i64>,
    ChatQuery(q): ChatQuery<lmgw_api_types::chat_attachments::UploadQuery>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let repo = ChatRepo::of(id);
    let Some(thread) = repo.thread_as(&state, &caller, id).await.ok().flatten() else {
        return err_json(StatusCode::NOT_FOUND, "not_found", "Conversation not found");
    };
    let max_mb = state.snapshot().settings.max_body_mb;
    let body = match read_upload_body(body, &headers, max_mb).await {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    // Before sniffing: an empty upload is refused outright rather than
    // becoming an empty `text` attachment (review nit) — there is nothing a
    // model could do with a zero-byte "file".
    if body.is_empty() {
        return err_json(
            StatusCode::BAD_REQUEST,
            "empty_attachment",
            "the file is empty",
        );
    }
    let name = q.name.trim();
    let name = if name.is_empty() { "untitled" } else { name };
    let new = match chat_attach_ingest::ingest(&state, &caller, &thread, name, body).await {
        Ok(n) => n,
        Err((status, code, msg)) => return err_json(status, code, msg),
    };
    match repo.insert_attachment(&state, id, &new).await {
        Ok(aid) => {
            let mut meta = [new.into_meta(aid, id)];
            chat_attach_gate::annotate_drafts(&state, &thread, &mut meta).await;
            Json(chat_wire::attachment(&meta[0])).into_response()
        }
        Err(e) => err_json(StatusCode::INTERNAL_SERVER_ERROR, "internal", e.to_string()),
    }
}

/// `POST /chat/api/attachments/{id}/delete` — drafts only; 409 once sent.
pub async fn delete_attachment(
    State(state): State<SharedState>,
    caller: Caller,
    ChatPath(id): ChatPath<i64>,
) -> Response {
    if let Some(refused) = unreachable_attachment(&state, &caller, id).await {
        return refused;
    }
    match ChatRepo::of(id).delete_draft(&state, id).await {
        Ok(store::DeleteAttachmentOutcome::Deleted) => Json(Ack::ok()).into_response(),
        Ok(store::DeleteAttachmentOutcome::NotFound) => {
            err_json(StatusCode::NOT_FOUND, "not_found", "attachment not found")
        }
        Ok(store::DeleteAttachmentOutcome::AlreadySent) => err_json(
            StatusCode::CONFLICT,
            "attachment_sent",
            "this attachment was already sent with a message and can no longer be deleted",
        ),
        Err(e) => err_json(StatusCode::INTERNAL_SERVER_ERROR, "internal", e.to_string()),
    }
}

/// `GET /chat/api/attachments/{id}` — the raw bytes, whole or the one
/// `Range` a player asks (a spoken result plays from here:
/// [`super::ranged`]). `nosniff` + `sandbox` so nothing uploaded can execute
/// on the dashboard's own origin (design §2) even though it is served from
/// it.
pub async fn get_attachment(
    State(state): State<SharedState>,
    caller: Caller,
    ChatPath(id): ChatPath<i64>,
    ask: super::ranged::RangeAsk,
) -> Response {
    if let Some(refused) = unreachable_attachment(&state, &caller, id).await {
        return refused;
    }
    let att = match ChatRepo::of(id).attachment(&state, id).await {
        Ok(Some(a)) => a,
        Ok(None) => return err_json(StatusCode::NOT_FOUND, "not_found", "attachment not found"),
        Err(e) => return err_json(StatusCode::INTERNAL_SERVER_ERROR, "internal", e.to_string()),
    };
    let content_type = if att.kind == "text" {
        "text/plain; charset=utf-8".to_string()
    } else {
        att.mime.clone()
    };
    // `ranged` sends nosniff + sandbox on every answer it builds.
    super::ranged::bytes(
        &ask,
        Bytes::from(att.data),
        super::ranged::Head::typed(&content_type),
    )
}

/// The 404 an attachment route answers when `caller` may not reach the
/// attachment's thread (client-apps design L3) — as for one that is not
/// there; `None` when it may go on.
pub(super) async fn unreachable_attachment(
    state: &SharedState,
    caller: &Caller,
    id: i64,
) -> Option<Response> {
    match ChatRepo::of(id)
        .attachment_reachable(state, caller, id)
        .await
    {
        Ok(true) => None,
        Ok(false) => Some(err_json(
            StatusCode::NOT_FOUND,
            "not_found",
            "attachment not found",
        )),
        Err(e) => Some(err_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            e.to_string(),
        )),
    }
}

// ---------------------------------------------------------------------------
// Streaming send
// ---------------------------------------------------------------------------

/// `POST /chat/api/threads/{id}/send` — persist the user turn, then stream the
/// assistant reply as SSE (`turn` / `retrieval` / `delta` / `usage` / `tool` /
/// `error` / `done` events; [`chat_turn::start_turn`]). The client reads the
/// body with `fetch` + a stream reader.
pub async fn send(
    State(state): State<SharedState>,
    caller: Caller,
    ChatPath(id): ChatPath<i64>,
    ChatJson(req): ChatJson<SendRequest>,
) -> Response {
    let content = req.content.trim().to_string();
    // Dedup keeping the first occurrence: the list's order is the order the
    // model reads the files in.
    let mut attachment_ids: Vec<i64> = Vec::with_capacity(req.attachments.len());
    for id in &req.attachments {
        if !attachment_ids.contains(id) {
            attachment_ids.push(*id);
        }
    }
    if content.is_empty() && attachment_ids.is_empty() {
        return err_json(
            StatusCode::BAD_REQUEST,
            "empty_message",
            "the message is empty",
        );
    }
    // Where the client says it was written (chat-plane design §9.10).
    let origin = super::chat_origin::of_request(req.origin);
    let voice = match req.voice.map(store::MessageVoice::dictation_from_input) {
        None => None,
        Some(Ok(v)) => Some(v),
        Some(Err(msg)) => return err_json(StatusCode::BAD_REQUEST, "bad_request", msg),
    };
    let repo = ChatRepo::of(id);
    let Ok(Some(thread)) = repo.thread_as(&state, &caller, id).await else {
        return err_json(StatusCode::NOT_FOUND, "not_found", "Conversation not found");
    };
    // The device's reach first, then whether the bases exist: a device out
    // of the knowledge tools learns neither (review W3-5).
    if let Err(refused) =
        super::chat_tool_write::check_kbs(&state, &caller, &req.kb_refs, &[]).await
    {
        return refused;
    }
    let kb_refs = match chat_knowledge::check_kb_ids(&state, &req.kb_refs, &[]).await {
        Ok(ids) => ids,
        Err(msg) => return err_json(StatusCode::BAD_REQUEST, "bad_request", msg),
    };

    // Validate the draft ids up front, before anything is written: "ids must
    // be drafts of this thread, else 400" (design §2). A bad id must leave
    // the drafts exactly as they were, so the client can retry. This is a
    // best-effort pre-check for the ordinary "wrong/foreign/already-sent id"
    // case; the atomic bind below (finding 5) is what actually enforces it
    // against a concurrent send of the same drafts.
    let new_atts = if attachment_ids.is_empty() {
        Vec::new()
    } else {
        let found = repo
            .drafts_by_ids(&state, id, &attachment_ids)
            .await
            .unwrap_or_default();
        if found.len() != attachment_ids.len() {
            return err_json(
                StatusCode::BAD_REQUEST,
                "attachment_not_draft",
                "one or more attachment ids are not drafts of this thread",
            );
        }
        // The request's order, not upload order: it is the order they bind in.
        let mut found = found;
        found.sort_by_key(|a| attachment_ids.iter().position(|i| *i == a.id));
        found
    };

    // Vision only matters to a thread that has ever carried an image — the
    // brand-new ones just validated above already count.
    let caps = chat_attach_gate::thread_caps(&state, repo, &thread).await;
    let vision = caps.vision;
    // A *new* image and a model that cannot see it: refuse the whole send,
    // named, before any DB write (400 `model_no_vision`) — an image already
    // in history instead gets a placeholder when the request is actually
    // built.
    if vision == Some(false) && new_atts.iter().any(|a| a.kind == "image") {
        return err_json(
            StatusCode::BAD_REQUEST,
            "model_no_vision",
            format!(
                "'{}' does not accept images — remove the image or switch models",
                thread.model_alias
            ),
        );
    }

    // The other kinds' reasons (a PDF with no mode chosen, pages for a model
    // that cannot see them, audio nothing can hear or transcribe): the same
    // predicate the draft chips show as `blockers`.
    let mut new_atts = new_atts;
    chat_attach_retry::retry_failed(&state, &caller, &thread, &mut new_atts, caps).await;
    let stt_set = super::chat_voice::asr_alias(&state.snapshot(), &thread).is_some();
    let blocked: Vec<String> = new_atts
        .iter()
        .flat_map(|a| chat_attach_gate::blockers(a, &thread.model_alias, caps, stt_set))
        .collect();
    if !blocked.is_empty() {
        return err_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            "attachment_blocked",
            blocked.join("; "),
        );
    }

    // From before the message's write until its turn has begun, a task
    // result that ends waits for the turn's end; what waited enters before
    // the message (MCP Tasks design §3.1).
    let sent = super::chat_tasks::deliver::sent(&state, id, !repo.is_temp());

    // Persist the user turn up front so a disconnect still records what was
    // asked, and name an untitled thread from its first message — the first
    // attachment's name when there is no text (design §2). Insert + bind are
    // one transaction (review finding 5): two concurrent sends validating the
    // same drafts above must not let the loser's bind match zero rows and
    // silently mail its message with none of the files it claimed — see
    // `store::append_user_message_with_attachments`. A DB failure here is a
    // 500, never a silent "sent with no attachments".
    let user_message_id = match repo
        .append_user_message(
            &state,
            id,
            store::UserMessage {
                content: &content,
                attachment_ids: &attachment_ids,
                kb_refs: &kb_refs,
                voice: voice.as_ref(),
                origin: origin.as_deref(),
            },
            &caller,
        )
        .await
    {
        Ok(store::SendMessageOutcome::Sent(mid)) => mid,
        Ok(store::SendMessageOutcome::AttachmentNotDraft) => {
            return err_json(
                StatusCode::CONFLICT,
                "attachment_not_draft",
                "one or more attachments were no longer drafts of this thread by the time the \
                 message was saved — a concurrent send may have already used them",
            );
        }
        // Out of a device's reach since the route resolved it (review
        // W4-3): the 404 of any thread that is not there.
        Err(GatewayError::NotFound(_)) => {
            return err_json(StatusCode::NOT_FOUND, "not_found", "Conversation not found");
        }
        Err(e) => {
            return err_json(StatusCode::INTERNAL_SERVER_ERROR, "internal", e.to_string());
        }
    };
    if thread.title == store::UNTITLED || thread.title.trim().is_empty() {
        let title_source = if !content.is_empty() {
            content.clone()
        } else {
            new_atts.first().map(|a| a.name.clone()).unwrap_or_default()
        };
        let _ = repo
            .set_title(
                &state,
                id,
                &derive_title(&title_source),
                store::TitleSource::Derived,
                &caller,
            )
            .await;
    }

    // Everything from the history onward — sending into an archived thread
    // restoring it included (design §1) — is the turn.
    let mode = TurnMode::Fresh {
        user_message_id: Some(user_message_id),
        under: None,
    };
    let speak = req.speak.then(super::chat_voice::ReadAloud::default);
    let turn = chat_turn::TurnAs {
        caller: caller.clone(),
        resume: None,
        slot: None,
        sent,
    };
    chat_turn::start_turn_as(&state, &caller, turn, repo, &thread, (mode, caps), speak).await
}

/// Open the upstream chat stream through the gate's send. A failure is the
/// row's status and the gateway error (the upstream's own status for an
/// error answer, which the row has always said). A request the gate sends
/// elsewhere before anything was sent — a ladder climb's fallback, a
/// candidate alias's next pick — comes back as
/// [`crate::gate::Sent::Rerouted`]; an upstream response is always a
/// successful one. `prompt_sent` says whether a request is out that the
/// upstream may be working on, for a stop's row ([`stopped`]).
#[allow(clippy::too_many_arguments)]
async fn open_upstream(
    state: &SharedState,
    hold: Option<&crate::vram::LocalHold>,
    route: &Route,
    lease: &mut crate::gate::TurnLease,
    ir: &ChatRequest,
    params: &Params,
    timeout: Option<Duration>,
    egress: &'static dyn Egress,
    prompt_sent: &std::sync::atomic::AtomicBool,
    fitted: &mut proxy::reasoning_fit::Fitted,
    fallback: Option<crate::gate::FallbackReason>,
    key: proxy::KeyRef,
) -> Result<crate::gate::Sent, (u16, GatewayError)> {
    // The connect goes through the shared dead-container retry (§3.2); the
    // relay that follows is the client's stream and is not replayable. On a
    // ladder row it only starts once the count says the request fits the
    // rung that answered. A refused off is retried before that (§5.6).
    use std::sync::atomic::Ordering;
    let sent = proxy::reasoning_fit::send_chat(
        state,
        hold,
        route,
        lease,
        ir,
        params,
        true,
        None,
        timeout,
        Some(prompt_sent),
        fitted,
        proxy::reasoning_fit::RowAs::InProcess {
            key,
            ingress_proto: "chat",
            alias: &ir.model_alias,
            fallback,
        },
        Some(&proxy::reasoning_fit::Handover::in_process()),
        |r, p| {
            prompt_sent.store(true, Ordering::Relaxed);
            egress.build_chat(&state.http, &r.upstream, &r.upstream_model, ir, p, true)
        },
    )
    .await
    .map_err(|e| (e.http_status().as_u16(), e))?;
    let crate::gate::Sent::Upstream(resp) = sent else {
        return Ok(sent);
    };
    let status = resp.status();
    if !status.is_success() {
        // An error answer: the upstream took no prompt to work on.
        prompt_sent.store(false, Ordering::Relaxed);
        let answer_headers = resp.headers().clone();
        let bytes = resp.bytes().await.unwrap_or_default();
        return Err((
            status.as_u16(),
            crate::gate::attribute(
                crate::egress::chat_error(
                    egress,
                    status.as_u16(),
                    &answer_headers,
                    &bytes,
                    ir.format_ask(),
                ),
                route,
            ),
        ));
    }
    Ok(crate::gate::Sent::Upstream(resp))
}

/// The spawned worker behind a plain turn ([`chat_turn::start_turn`]):
/// resolve → dispatch → relay deltas → persist the assistant turn → record
/// telemetry. A page that stops reading (Stop, a reload) still gets its
/// partial reply saved; every wait before the stream — resolve, GPU
/// admission, the gate's count and pool, the upstream's response — and the
/// stream itself give way the moment the turn is stopped or replaced by a
/// newer one, which drops the upstream request (review R1 finding 1).
pub(super) async fn run_send(
    state: SharedState,
    turn: Turn,
    mut ir: ChatRequest,
    tx: chat_turn::Events,
) {
    let emit = |frame: chat_turn::TurnFrame| {
        let tx = tx.clone();
        async move { tx.send(frame).await.is_ok() }
    };

    // A device's turn runs as its key (client-apps design L4): the call
    // passes the key's policy first, and a refusal — its row written — ends
    // the turn with the gateway error it was.
    if let Err(e) = turn
        .caller()
        .check(
            &state,
            crate::ingress::ClientProto::Chat,
            &ir.model_alias,
            crate::telemetry::RequestClass::Chat,
        )
        .await
    {
        return turn.fail(&state, &tx, &e, None).await;
    }

    // Resolve the alias exactly like an API client would — including the GPU
    // hold's re-route to a fallback, or its refusal (gpu-hold design §2: the
    // Chat tab is interactive, somebody is waiting on it). The fallback alias
    // is not reported back to the island: this worker's SSE headers went out
    // before the resolve, so there is no `x-lmgw-fallback` to set, and the
    // dashboard reads the hold state from the titlebar's `vram` frame instead.
    // The turn's log row records it (`fallback_reason`), whichever swap it was,
    // and the saved reply its `answered_by`.
    let resolved = turn
        .or_stop(
            &tx,
            crate::gate::resolve(
                &state,
                &ir.model_alias,
                crate::gate::RouteCheck::None,
                crate::runtime::registry::Origin::Owner,
            ),
        )
        .await;
    let routed = match resolved {
        Ok(Ok(r)) => r,
        Ok(Err(f)) => {
            // The GPU hold or a benchmark refuses a local model with no
            // usable fallback here, before admission: `held` all the same.
            super::chat_voice::held_at_resolve(&tx, &ir.model_alias, &f.error).await;
            return turn.fail(&state, &tx, &f.error, None).await;
        }
        Err(why) => return turn.report_stop(why, &tx).await,
    };

    let started = Instant::now();
    state.telemetry.request_started();

    // GPU admission (§9b), the gate's last per-request stage. The Chat tab is
    // real model traffic and takes its turn like any API client would; the
    // guard lives until this worker returns, which is after the last token has
    // been relayed and persisted. A local route comes back on the port its
    // container answers on (§5).
    // Images the thread's model may see are image parts by now (`vision`
    // turned the rest into placeholders); a fallback that cannot see gets
    // them as placeholders at the send (`gate::fallback_images`). A
    // candidate alias refuses a facet it does not enable (`Routed::using`).
    let uses = crate::gate::request_facets(&ir, None);
    let admitted = match routed.using(uses) {
        Ok(routed) => {
            let admit = super::chat_voice::admit_reporting(&state, routed, &ir.model_alias, &tx);
            turn.or_stop(&tx, admit).await
        }
        Err(f) => Ok(Err(f)),
    };
    let mut opened = match admitted {
        Ok(Ok(o)) => o,
        Ok(Err(f)) => {
            let e = f.error;
            if let Some(route) = &f.route {
                record_chat_call(
                    &state,
                    turn.key(),
                    &ir.model_alias,
                    route,
                    f.headers.fallback_reason(),
                    started,
                    e.http_status().as_u16(),
                    None,
                    Usage::default(),
                    None,
                    None,
                    None,
                    Some((e.kind(), e.log_text())),
                    None,
                    Default::default(),
                    Default::default(),
                )
                .await;
            } else {
                // Nothing to key a log row to (a refusal before a route was
                // settled on — not one admission makes today, but the gate's
                // contract allows it): close the gauge opened above.
                state.telemetry.request_abandoned();
            }
            let sent =
                chat_turn::SentAs::of(chat_turn::answered_by(&state.snapshot(), &f.headers), &ir);
            return turn.fail(&state, &tx, &e, Some(sent)).await;
        }
        Err(why) => {
            // Stopped while waiting for the GPU or a cold start: the
            // admission is dropped with the wait, and no call was made.
            state.telemetry.request_abandoned();
            return turn.report_stop(why, &tx).await;
        }
    };

    // Served once — and again on whatever the gate sends the request to
    // before anything was sent: a ladder climb's fallback (ladder design §12
    // entry 8), which has no hold and cannot hand it on again, or a candidate
    // alias's next pick (candidate-aliases §12 entry 45), which excludes one
    // more candidate each time.
    while let Some(next) = relay(&state, &turn, &mut ir, opened, started, &tx, &emit).await {
        opened = next;
    }
}

/// Everything [`run_send`] does after admission, on the route `opened`
/// settled on: the gate's per-send half, the send, the relay, the persisted
/// assistant turn and its log row. Returns the next admission when the gate
/// sent the request elsewhere before anything was sent.
async fn relay<E, Fut>(
    state: &SharedState,
    turn: &Turn,
    ir: &mut ChatRequest,
    opened: crate::gate::Opened,
    started: Instant,
    tx: &chat_turn::Events,
    emit: &E,
) -> Option<crate::gate::Opened>
where
    E: Fn(chat_turn::TurnFrame) -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let crate::gate::Opened {
        route,
        hold: admission,
        headers,
    } = opened;
    let answered_by = chat_turn::answered_by(&state.snapshot(), &headers);
    // A fallback that cannot see gets the turn's PDFs as their text and its
    // other images as placeholders (`chat_turn::blind`): everything below
    // fits and sends that, and a re-route starts again from the turn's own
    // request. Raced against the stop: it may read a provider's catalog.
    let mut blind = match turn
        .or_stop(tx, turn.blind().on_route(state, &route, ir))
        .await
    {
        Ok(blind) => blind,
        Err(why) => {
            state.telemetry.request_abandoned();
            turn.report_stop(why, tx).await;
            return None;
        }
    };
    let ir: &mut ChatRequest = match blind.as_mut() {
        Some(sent) => sent,
        None => ir,
    };
    // What a refusal below says the request went out as (`TurnFrame::sent`).
    let sent_as = chat_turn::SentAs::of(answered_by.clone(), ir).on(&route);

    // Ask llama-server for per-token timings so the stats panel shows real
    // server-measured prefill/decode speeds live during generation (not client
    // estimates). Only llama.cpp understands this flag; cloud upstreams would
    // reject the unknown field, so gate it on the upstream kind — of the route
    // the gate settled on, which is the one the bytes go to. Never clobbers an
    // explicit value the alias may have set via passthrough, and is taken out
    // again should a fallback answer instead.
    let timings_key = "timings_per_token";
    let asked_timings = route.upstream.kind == UpstreamKind::LlamaServer
        && !ir.passthrough.contains_key(timings_key);
    if asked_timings {
        ir.passthrough
            .insert(timings_key.to_string(), serde_json::Value::Bool(true));
    }

    // Resolved after admission: everything below reads the *held* endpoint.
    let egress = crate::egress::for_protocol(route.upstream.protocol);
    let timeout = route.upstream.request_timeout();
    // The thread's own sampling choices, minus what this route cannot take —
    // the alias's defaults fill in around them untouched — and, for a
    // continue, the prefill this route has to take: the thread's own route
    // was checked before the turn started; this is the route the gate
    // settled on — a GPU-hold or outside-VRAM fallback, a ladder climb, a
    // candidate — refused by name rather than answered with a fresh message
    // appended to the reply being continued. A heard voice turn's audio goes
    // there only when the model that answers takes it (`spoken::may_hear`).
    // Raced against the stop: the capability check may read a provider's
    // catalog (review V9).
    let answering = chat_turn::answering(answered_by.as_deref(), &headers, &ir.model_alias);
    let fit = chat_turn::fit_route(
        state,
        (&route, admission.as_ref()),
        answering,
        ir,
        (turn.is_continue(), turn.hears()),
    );
    let fit = match turn.or_stop(tx, fit).await {
        Ok(fit) => fit,
        Err(why) => {
            // Nothing was sent: the gauge opened at admission closes.
            state.telemetry.request_abandoned();
            turn.report_stop(why, tx).await;
            return None;
        }
    };
    let fit = match fit {
        Ok(fit) => fit,
        Err(e) => {
            record_chat_call(
                state,
                turn.key(),
                &ir.model_alias,
                &route,
                headers.fallback_reason(),
                started,
                e.http_status().as_u16(),
                None,
                Usage::default(),
                None,
                None,
                None,
                Some((e.kind(), e.log_text())),
                None,
                Default::default(),
                Default::default(),
            )
            .await;
            turn.fail(state, tx, &e, Some(sent_as)).await;
            return None;
        }
    };
    let mut params = fit.params.with_defaults(&route.param_defaults);
    let mut reasoning_ignored = fit.ignored;
    // An off this cloud model cannot take as asked goes out in the form it
    // can (model-capabilities design §5.6), and says so with the rest.
    let mut fitted = proxy::reasoning_fit::fit(state, &route, &mut params).await;
    let continued = if turn.is_continue() {
        chat_turn::mark_continuation(&route, ir)
    } else {
        Vec::new()
    };

    // The gate's per-send half (a guarded row's clamp, count and pool
    // reservation, a ladder's clamp, held until the stream below has been
    // drained) and the send itself, both given up the moment the turn is
    // stopped: dropping them drops the reservation and the request.
    let prompt_sent = std::sync::atomic::AtomicBool::new(false);
    // What the turn's content lost to a model that lacks a capability, for
    // its row (`request_logs.degraded`): to the thread's own model, and to
    // the route this send takes (`chat_turn::blind`); the gate's own send
    // adds what it left out.
    let route_degraded = crate::degraded::join([turn.degraded(), turn.blind().marker()]);
    let sent = turn
        .or_stop(tx, async {
            // Flex asked for by a budgeted caller on a scope with no flex
            // price (openai egress design §13.3), on the route this send
            // takes, as for every other turn: the send's refusal.
            crate::proxy::priced_refusal(
                state,
                &turn.key(),
                "chat",
                &ir.model_alias,
                &route,
                crate::telemetry::RequestClass::Chat,
                ir.requested_service_tier().as_deref(),
            )
            .map_err(|error| crate::gate::FitRefusal {
                error,
                max_tokens_clamped: None,
                rung: None,
            })?;
            let (mut lease, gated) = crate::gate::fit_chat(
                state,
                admission.as_ref(),
                &route,
                ir,
                &mut params,
                true,
                None,
            )
            .await?;
            let opened = open_upstream(
                state,
                admission.as_ref(),
                &route,
                &mut lease,
                &gated,
                &params,
                timeout,
                egress,
                &prompt_sent,
                &mut fitted,
                headers.fallback_reason(),
                turn.key(),
            )
            .await;
            Ok::<_, crate::gate::FitRefusal>((lease, opened))
        })
        .await;
    let (lease, opened) = match sent {
        Ok(Ok(v)) => v,
        Ok(Err(f)) => {
            // The clamp (step 1) already ran even though the reservation
            // refused — this row must still carry it (review finding 7).
            record_chat_call(
                state,
                turn.key(),
                &ir.model_alias,
                &route,
                headers.fallback_reason(),
                started,
                f.error.http_status().as_u16(),
                None,
                Usage::default(),
                None,
                f.max_tokens_clamped,
                f.rung.as_ref().map(crate::gate::RungTag::log),
                Some((f.error.kind(), f.error.log_text())),
                None,
                Default::default(),
                Default::default(),
            )
            .await;
            turn.fail(state, tx, &f.error, Some(sent_as)).await;
            return None;
        }
        Err(why) => {
            if prompt_sent.into_inner() {
                // Stopped while the upstream had the request: the prompt
                // it may be working on counts, as on the stock path (on
                // the platform, counted locally as a lower bound).
                let c = proxy::unanswered_cost(&route, ir).await.by(why.row_words());
                record_chat_counted(
                    state,
                    turn.key(),
                    &ir.model_alias,
                    &route,
                    headers.fallback_reason(),
                    started,
                    200,
                    None,
                    c.usage,
                    None,
                    None,
                    None,
                    Some(("canceled", c.message)),
                    route_degraded.clone(),
                    Default::default(),
                    ir.served_tier(&route, None),
                    c.count,
                )
                .await;
            } else {
                state.telemetry.request_abandoned();
            }
            turn.report_stop(why, tx).await;
            return None;
        }
    };
    let max_tokens_clamped = lease.max_tokens_clamped();
    let rung = lease.rung_log();
    let degraded = crate::degraded::join([route_degraded.clone(), lease.degraded()]);
    fitted.report(&mut reasoning_ignored);
    let resp = match opened {
        Ok(crate::gate::Sent::Upstream(r)) => r,
        Ok(crate::gate::Sent::Rerouted(Ok(next))) => {
            drop((lease, admission, headers));
            if asked_timings {
                ir.passthrough.remove(timings_key);
            }
            for key in continued {
                ir.passthrough.remove(key);
            }
            return Some(next);
        }
        // A refusal instead (a candidate alias's deferral): this turn's row,
        // under the refusal's own headers.
        Ok(crate::gate::Sent::Rerouted(Err(f))) => {
            let e = f.error;
            let sent_as = chat_turn::SentAs {
                answered_by: chat_turn::answered_by(&state.snapshot(), &f.headers),
                ..sent_as
            };
            record_chat_call(
                state,
                turn.key(),
                &ir.model_alias,
                &route,
                f.headers.fallback_reason(),
                started,
                e.http_status().as_u16(),
                None,
                Usage::default(),
                None,
                None,
                None,
                Some((e.kind(), e.log_text())),
                None,
                Default::default(),
                Default::default(),
            )
            .await;
            turn.fail(state, tx, &e, Some(sent_as)).await;
            return None;
        }
        Err((status, e)) => {
            record_chat_call(
                state,
                turn.key(),
                &ir.model_alias,
                &route,
                headers.fallback_reason(),
                started,
                status,
                None,
                Usage::default(),
                None,
                max_tokens_clamped,
                rung,
                Some((e.kind(), e.log_text())),
                degraded.clone(),
                Default::default(),
                Default::default(),
            )
            .await;
            turn.fail(state, tx, &e, Some(sent_as)).await;
            return None;
        }
    };

    // Drain the stream: accumulate the assistant text and relay each delta as a
    // client event. Shares the normalized producer with the public proxy.
    let decoder = egress.decoder_for(&route.upstream);
    let mut assistant = String::new();
    let mut reasoning = String::new();
    // The reasoning items' seals, saved beside the trace (openai egress
    // design §7.3.2), each where its item stood in the answer's text: a seal
    // closes its item, so the text so far is the text answered before it.
    let mut reasoning_seals: Vec<crate::store::ReplySeal> = Vec::new();
    // An Anthropic thinking block came signed: the model reasoned, though
    // an omitted display streams no text of it (the off check, below).
    let mut signed = false;
    // Kept outside the stream's future, which a stop drops (`stopped`).
    // The output text too on the platform, which a row without usage is
    // counted by (openai egress design §13.4).
    let mut read =
        stopped::Read::counting(route.upstream.protocol == crate::config::Protocol::Openai);
    // The model's finish reason, when its stream said one (`chat_turn::ends`).
    let mut finish: Option<crate::ir::FinishReason> = None;
    let drained = drive_upstream(
        resp,
        decoder,
        timeout,
        started,
        &state.telemetry,
        false,
        |delta| {
            read.note(&delta, started);
            // The answer's items, recorded under the thread's key like any
            // send's (`proxy::answer_items`), as they pass: before the stop
            // that follows them reaches the page, and whether or not the
            // page's stop wins the race after them.
            if let StreamDelta::UpstreamItems(i) = &delta {
                let (st, rt, al, i) = (
                    state.clone(),
                    route.clone(),
                    ir.model_alias.clone(),
                    i.clone(),
                );
                let key = turn.key();
                return futures::future::Either::Right(futures::future::Either::Left(async move {
                    proxy::answer_items::remember_in_process(&st, &rt, &key, &al, &i).await;
                    true
                }));
            }
            let frame = match &delta {
                // The Chat shows a refusal as the reply it is.
                StreamDelta::TextDelta(t) | StreamDelta::RefusalDelta(t) => {
                    assistant.push_str(t);
                    chat_turn::TurnFrame::of("delta", &frames::TextFrame { text: t.clone() })
                }
                // Reasoning ("thinking") stream — kept separate from the answer so
                // the UI can show it in a collapsible block and a reasoning-only
                // turn (out of token budget) is still recorded, not blank.
                StreamDelta::ReasoningDelta(r) => {
                    reasoning.push_str(r);
                    chat_turn::TurnFrame::of("reasoning", &frames::TextFrame { text: r.clone() })
                }
                StreamDelta::ToolCallStart { index, id, name } => chat_turn::TurnFrame::of(
                    "tool",
                    &frames::ToolFrame::Start(frames::ToolStartFrame {
                        index: *index,
                        id: Some(id.clone()),
                        name: name.clone(),
                    }),
                ),
                StreamDelta::ToolCallArgsDelta { index, fragment } => chat_turn::TurnFrame::of(
                    "tool",
                    &frames::ToolFrame::Args(frames::ToolArgsFrame {
                        index: *index,
                        fragment: fragment.clone(),
                    }),
                ),
                StreamDelta::Usage(u) => chat_turn::TurnFrame::of(
                    "usage",
                    &frames::UsageFrame {
                        prompt_tokens: u.prompt_tokens,
                        completion_tokens: u.completion_tokens,
                    },
                ),
                StreamDelta::Stop(r) => {
                    finish = Some(r.clone());
                    chat_turn::TurnFrame::of(
                        "stop",
                        &frames::StopFrame {
                            reason: r.to_openai().to_string(),
                        },
                    )
                }
                // Server-measured prefill/decode timings (llama.cpp). Live per token
                // when `timings_per_token` is on, so the panel updates as it streams.
                StreamDelta::Timings(t) => {
                    chat_turn::TurnFrame::of("stats", &chat_wire::timings(t))
                }
                StreamDelta::Error(msg) => chat_turn::TurnFrame::of(
                    "error",
                    &frames::ErrorFrame {
                        message: msg.clone(),
                        ..Default::default()
                    },
                ),
                // The row's (Logs shows it) and the send's record (above),
                // not the thread's: no frame.
                // The OpenAI-encrypted reasoning is for the next turn's
                // replay, not the page: kept, no frame.
                StreamDelta::ReasoningSeal(seal) => {
                    let placed = crate::store::ReplySeal::new(assistant.len(), seal.clone());
                    reasoning_seals.push(placed);
                    return futures::future::Either::Right(futures::future::Either::Right(
                        std::future::ready(true),
                    ));
                }
                // Anthropic's compaction answers a Messages request's
                // `context_management` or `compaction`, which no Chat turn
                // carries. An Anthropic thinking signature is not kept for
                // the next turn's replay yet: the Chat's plain turn stores
                // its trace as text, which the Anthropic egress drops
                // unsigned. The block it signed is reasoning all the same,
                // an omitted display's empty one too (`signed`). Nor is a
                // verbatim Anthropic block kept yet (the plain turn's record
                // has no column for one), and the page shows none; nor a
                // text block's citations yet.
                StreamDelta::ReasoningSignature { .. } => {
                    signed = true;
                    return futures::future::Either::Right(futures::future::Either::Right(
                        std::future::ready(true),
                    ));
                }
                StreamDelta::AnthropicBlock(_)
                | StreamDelta::TextBlockEnd { .. }
                | StreamDelta::ServiceTier(_)
                | StreamDelta::UpstreamItems(_)
                | StreamDelta::ContextManagement(_)
                | StreamDelta::Compaction(_)
                | StreamDelta::UsageIterations(_) => {
                    return futures::future::Either::Right(futures::future::Either::Right(
                        std::future::ready(true),
                    ))
                }
            };
            futures::future::Either::Left(emit(frame))
        },
    );
    // Raced against the stop, not only noticed at the next delta: a long
    // prefill emits nothing, and the GPU should not finish it for nobody.
    let (outcome, stopped) = match turn.or_stop(tx, drained).await {
        Ok(o) => (o, None),
        Err(why) => (read.stopped(), Some(why)),
    };
    // The upstream has ended (`drive_upstream` consumed and dropped the
    // response): this send no longer occupies the pool — at once when it ran
    // to its end, once llama-server lets go of the slot otherwise (the
    // dashboard tab closed mid-answer, a stall, an upstream error).
    lease.end(outcome.completed);
    // The send is over, and so is its GPU claim: nothing below needs the
    // model. A heard voice turn's save waits for its user row, which waits
    // for its transcript — an ASR call that may need the very VRAM this
    // claim pins (voice-audio-input design §3.4; the tool loop lets go of
    // its claim at the same point).
    drop(admission);

    // How the reply ended, when it was not the whole answer: kept with it
    // and said in `done`.
    // A reader gone after the model's finish leaves the whole answer.
    let (end, end_error) = chat_turn::ends::of(
        (outcome.aborted || stopped.is_some()) && finish.is_none(),
        outcome
            .error
            .as_ref()
            .map(|(kind, m)| chat_turn::ends::stream_error(kind, m))
            .as_deref(),
        !assistant.is_empty() || !reasoning.is_empty(),
        finish.as_ref(),
    );
    // Persist the assistant reply (even if partial / the client went away):
    // a new row, or the continued one grown by it — unless the thread moved
    // on meanwhile.
    let saved = turn
        .persist(
            state,
            Reply {
                text: &assistant,
                reasoning: &reasoning,
                reasoning_seals,
                prompt_tokens: outcome.usage.prompt_tokens.map(|v| v as i64),
                completion_tokens: outcome.usage.completion_tokens.map(|v| v as i64),
                ir_messages: None,
                answered_by: answered_by.clone(),
                stopped: outcome.aborted,
                failed: outcome.error.is_some(),
                // A plain turn calls no tool, so none waits, and none made
                // a file.
                pending: None,
                tool_files: Vec::new(),
                end,
                error: end_error.clone(),
                error_code: None,
                error_facts: None,
            },
        )
        .await;
    model_title::after_reply(
        state,
        turn,
        model_title::Answered {
            reply_id: saved.id,
            end,
            route: Some(route.clone()),
            fallback: headers.fallback_reason(),
        },
    );

    let status = if outcome.error.is_some() { 502 } else { 200 };
    // A stop (the turn's, or a reader gone) is the stock path's `canceled`
    // row with what the call cost so far (`stopped`); on the platform, an
    // answer without usage (a stop, a failure mid-stream) is counted
    // locally as the budgets' lower bound, as an in-process turn's is.
    let relayed = read.take_relayed();
    let (row_usage, row_error, local_count) = if stopped::is_stop(&outcome) {
        let c = proxy::stopped_cost(
            &route,
            outcome.usage,
            outcome.timings.as_ref(),
            ir,
            read.produced,
            relayed,
        )
        .await;
        let c = match stopped {
            Some(why) => c.by(why.row_words()),
            None => c,
        };
        (c.usage, Some(("canceled", c.message)), c.count)
    } else {
        let count = match outcome.usage.reported() {
            true => None,
            false => crate::egress::openai::count_chat(&route, ir, relayed).await,
        };
        (
            outcome.usage,
            outcome.error.as_ref().map(|(k, m)| (k.as_str(), m.clone())),
            count,
        )
    };
    record_chat_counted(
        state,
        turn.key(),
        &ir.model_alias,
        &route,
        headers.fallback_reason(),
        started,
        status,
        outcome.ttfb_ms,
        row_usage,
        outcome.timings,
        max_tokens_clamped,
        rung,
        row_error,
        degraded,
        // The stream began: answered, a stop or a failure mid-stream
        // included (billable-units §4.5).
        crate::pricing::Quantities::answered(),
        ir.served_tier(&route, outcome.service_tier.clone()),
        local_count,
    )
    .await;

    // A caller that raised its own stop still reads: it gets `done`, which
    // names the partial reply just saved.
    if let Some(why) = stopped.filter(|w| *w != chat_turn::Stopped::Interrupted) {
        turn.report_stop(why, tx).await;
        return None;
    }
    // A stream that broke before it said anything saved a reply row marked
    // failed (`chat_turn::ends`), which `done` names; when even that was not
    // saved, `done {aborted}` alone, as for an upstream that refused
    // outright.
    if outcome.error.is_some() && assistant.is_empty() && reasoning.is_empty() {
        let mut done = frames::DoneFrame::aborted();
        if saved.saved() {
            done.saved = Some(frames::DoneSaved {
                message_id: saved.id,
                saved: true,
                model: turn.model().to_string(),
                answered_by,
                end,
                error: end_error,
                ..Default::default()
            });
        }
        let _ = emit(chat_turn::TurnFrame::of("done", &done)).await;
        return None;
    }
    // A model that reasoned although off was asked — a local template that
    // cannot stop, a cloud model at its lowest level — keeps its reasoning
    // with the reply, and the turn says so (model-capabilities design §5.6).
    fitted.observe(&route, !reasoning.is_empty() || signed);
    fitted.report(&mut reasoning_ignored);
    let reasoning_note = fitted.note(answered_by.as_deref().unwrap_or(turn.model()));
    let total_ms = started.elapsed().as_millis() as i64;
    if saved.refused {
        let not_saved = frames::ErrorFrame {
            message: NOT_SAVED.into(),
            code: Some("not_saved".into()),
            ..Default::default()
        };
        let _ = emit(chat_turn::TurnFrame::of("error", &not_saved)).await;
    }
    let done = frames::DoneFrame {
        aborted: outcome.aborted,
        saved: Some(frames::DoneSaved {
            message_id: saved.id,
            // False: nothing of this reply is stored (its bubble is not a
            // row, and no action on it can work).
            saved: saved.saved(),
            // What answered: the thread's model, and the alias that took
            // its place (a fallback, a candidate's pick), when one did.
            model: turn.model().to_string(),
            answered_by,
            prompt_tokens: outcome.usage.prompt_tokens,
            completion_tokens: outcome.usage.completion_tokens,
            ttfb_ms: outcome.ttfb_ms,
            total_ms,
            // Authoritative final timings (llama.cpp); null for cloud upstreams.
            timings: outcome.timings.as_ref().map(chat_wire::timings),
            // The thread's reasoning and sampling overrides this route did
            // not send.
            reasoning_ignored: reasoning_ignored.iter().map(|s| s.to_string()).collect(),
            // The model reasoned although off was asked, in a sentence.
            reasoning_note,
            // A fallback that cannot see answered, and got the images as
            // placeholders: who, in a sentence (`gate::fallback_images`).
            // Only when it did, so every other turn's frame is what it was.
            images_note: turn.blind().note(),
            pending_approvals: None,
            end: end.filter(|_| saved.saved()),
            error: end_error.filter(|_| saved.saved()),
        }),
    };
    let _ = emit(chat_turn::TurnFrame::of("done", &done)).await;
    None
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Log a chat turn so it shows up in the Logs tab alongside API traffic.
/// Mirrors the proxy's request log with ingress proto `chat`, charged to
/// `key`: the turn's caller (`Turn::key`) — a device's key, or nobody
/// (`internal:chat`) for the owner.
#[allow(clippy::too_many_arguments)]
async fn record_chat_call(
    state: &SharedState,
    key: proxy::KeyRef,
    model: &str,
    route: &Route,
    fallback: Option<crate::gate::FallbackReason>,
    started: Instant,
    status: u16,
    ttfb_ms: Option<i64>,
    usage: Usage,
    timings: Option<crate::ir::Timings>,
    max_tokens_clamped: Option<u32>,
    rung: Option<i64>,
    error: Option<(&str, String)>,
    degraded: Option<String>,
    quantities: crate::pricing::Quantities,
    service_tier: crate::pricing::ServedTier,
) {
    record_chat_counted(
        state,
        key,
        model,
        route,
        fallback,
        started,
        status,
        ttfb_ms,
        usage,
        timings,
        max_tokens_clamped,
        rung,
        error,
        degraded,
        quantities,
        service_tier,
        None,
    )
    .await;
}

/// [`record_chat_call`], with lmgw's own count of an answer whose usage
/// never came (openai egress design §13.4): the budgets' lower bound, never
/// the row's tokens.
#[allow(clippy::too_many_arguments)]
async fn record_chat_counted(
    state: &SharedState,
    key: proxy::KeyRef,
    model: &str,
    route: &Route,
    fallback: Option<crate::gate::FallbackReason>,
    started: Instant,
    status: u16,
    ttfb_ms: Option<i64>,
    usage: Usage,
    timings: Option<crate::ir::Timings>,
    max_tokens_clamped: Option<u32>,
    rung: Option<i64>,
    error: Option<(&str, String)>,
    degraded: Option<String>,
    quantities: crate::pricing::Quantities,
    service_tier: crate::pricing::ServedTier,
    local_count: Option<crate::pricing::LocalCount>,
) {
    // The chat *stream* itself can't yet share `proxy::sample_once` (that helper
    // is non-streaming; chat is SSE) — but its **log row** routes through the
    // shared in-process recorder so chat/workflows/sampling write one identical
    // row shape (§8 "one path instead of three copies"). TODO(one-path, §8):
    // unify the streaming call path too if/when sample_once grows a stream mode.
    proxy::record_in_process_counted(
        proxy::InProcessLog {
            key,
            ingress_proto: "chat",
            alias: model,
            route,
            started,
            streamed: true,
            class: crate::telemetry::RequestClass::Chat,
            timings,
            max_tokens_clamped,
            fallback,
            rung,
            degraded,
            quantities,
            service_tier,
        },
        status,
        ttfb_ms,
        usage,
        error,
        local_count,
        state,
    )
    .await;
}
