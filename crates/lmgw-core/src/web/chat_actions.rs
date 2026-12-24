//! Thread-scoped actions that change what a conversation is, rather than add
//! to it (chat-complete design §3, §7): **Keep** a temporary chat, and the
//! message actions.
//!
//! Every route here takes the thread in its path and dispatches on the id's
//! sign ([`ChatRepo::of`]), so a temporary thread gets the same actions an
//! ordinary one does.

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;

use super::chat::err_json;
use super::chat_caller::Caller;
use super::chat_extract::{ChatJson, ChatOptJson, ChatPath};
use super::chat_knowledge;
use super::chat_repo::{ChatRepo, KeepOutcome};
use super::chat_steer::Change;
use super::chat_turn::{self, TurnMode};
use super::chat_voice::ReadAloud;
use super::chat_wire;
use crate::state::SharedState;
use crate::store::{self, ChatMessageRow, ChatMessageUpdate, ChatThread, MessageVoice};
use lmgw_api_types::chat_threads::{
    FollowingChanged, Message, MessageDelete, MessageDeleted, MessageEdit, ReplyEdited, ThreadKept,
};
use lmgw_api_types::chat_turn::TurnRequest;

/// `POST /chat/api/threads/{id}/persist` — **Keep** a temporary chat: it is
/// written to the DB as an ordinary thread (messages, attachments, settings)
/// and leaves memory. Answers `{id, thread}` with the new, positive id. A
/// stored thread is refused (`409 not_temporary`), and so is a Keep while
/// another Keep of the same thread runs (`409 keep_in_progress` — it is
/// stored once), and so is a Keep while a realtime session is bound to it
/// (`409 voice_session_active`, chat-voice design §8.1); an unknown
/// temporary one is a 404 — and so, for a device, is a stored thread it
/// cannot reach (client-apps design L3).
pub async fn persist_thread(
    State(state): State<SharedState>,
    caller: Caller,
    ChatPath(id): ChatPath<i64>,
) -> Response {
    let repo = ChatRepo::of(id);
    if caller.is_device() && !matches!(repo.thread_as(&state, &caller, id).await, Ok(Some(_))) {
        return thread_not_found();
    }
    if !repo.is_temp() {
        return err_json(
            StatusCode::CONFLICT,
            "not_temporary",
            "this chat is already saved",
        );
    }
    let new_id = match ChatRepo::keep(&state, id, &caller).await {
        Ok(KeepOutcome::Kept(new_id)) => new_id,
        Ok(KeepOutcome::Busy) => {
            return err_json(
                StatusCode::CONFLICT,
                "keep_in_progress",
                "this chat is being kept right now",
            )
        }
        Ok(KeepOutcome::VoiceActive) => {
            return err_json(
                StatusCode::CONFLICT,
                "voice_session_active",
                "this chat is in voice mode; leave voice mode to keep it",
            )
        }
        Ok(KeepOutcome::NotFound) => {
            return err_json(StatusCode::NOT_FOUND, "not_found", "Conversation not found")
        }
        Err(e) => return err_json(StatusCode::INTERNAL_SERVER_ERROR, "internal", e.to_string()),
    };
    match ChatRepo::Db.thread(&state, new_id).await {
        Ok(Some(t)) => {
            let kept = ThreadKept {
                id: new_id,
                thread: chat_wire::thread(&state, &t).await,
            };
            Json(chat_wire::wire(&kept)).into_response()
        }
        _ => err_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "the kept thread vanished immediately after being written",
        ),
    }
}

// ---------------------------------------------------------------------------
// Message actions (design §3)
// ---------------------------------------------------------------------------
//
// The conversation is a tree (`store::chat_tree`) read as its chosen line: a
// regenerate adds one more answer to a message and keeps the earlier ones
// (`chat::variants` switches between them); a delete or a resend cuts, and
// whatever it cuts is deleted, with its attachments. The thread's *current*
// settings answer — a regenerate after switching models is how a reply is
// retried on another one.

fn thread_not_found() -> Response {
    err_json(StatusCode::NOT_FOUND, "not_found", "Conversation not found")
}

fn message_not_found() -> Response {
    err_json(
        StatusCode::NOT_FOUND,
        "not_found",
        "Message not found in this conversation",
    )
}

fn internal(e: impl std::fmt::Display) -> Response {
    err_json(StatusCode::INTERNAL_SERVER_ERROR, "internal", e.to_string())
}

/// The thread in the path as `caller` may reach it (client-apps design L3),
/// or the 404.
async fn reachable_thread(
    state: &SharedState,
    caller: &Caller,
    repo: ChatRepo,
    id: i64,
) -> Result<ChatThread, Response> {
    match repo.thread_as(state, caller, id).await {
        Ok(Some(t)) => Ok(t),
        Ok(None) => Err(thread_not_found()),
        Err(e) => Err(internal(e)),
    }
}

/// The thread in the path and its message `mid` — the message must belong
/// to that thread, or it is a 404 like an unknown one.
async fn thread_and_message(
    state: &SharedState,
    caller: &Caller,
    repo: ChatRepo,
    id: i64,
    mid: i64,
) -> Result<(ChatThread, ChatMessageRow), Response> {
    let thread = match repo.thread_as(state, caller, id).await {
        Ok(Some(t)) => t,
        Ok(None) => return Err(thread_not_found()),
        Err(e) => return Err(internal(e)),
    };
    match repo.message(state, id, mid).await {
        Ok(Some(m)) => Ok((thread, m)),
        Ok(None) => Err(message_not_found()),
        Err(e) => Err(internal(e)),
    }
}

/// A message as `GET /chat/api/threads/{id}` lists it: the row plus its
/// `attachments`.
async fn message_json(state: &SharedState, repo: ChatRepo, m: &ChatMessageRow) -> Message {
    let atts: Vec<_> = repo
        .attachments_meta(state, m.thread_id)
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|a| a.message_id == Some(m.id))
        .collect();
    let mut message = chat_wire::message(m, &atts.iter().collect::<Vec<_>>());
    // This answer has never listed the calls a reply waits on.
    message.pending_approvals = None;
    message
}

/// `POST /chat/api/threads/{id}/messages/{mid}/delete` — delete that message
/// and everything under it: what follows it in the conversation, and the
/// answers kept aside below it (attachments go with them). When it was the
/// chosen one of several answers, the one written before it (else after it)
/// is chosen in its place. Answers `{ok, deleted, ids, chosen?}`
/// ([`MessageDeleted`]). A body's `expect` ([`MessageDelete`]) is the number
/// of messages under it the client told the user go: when another number
/// is under it now, nothing is deleted and the answer is `409
/// following_changed` with that number ([`FollowingChanged`]).
pub async fn delete_message(
    State(state): State<SharedState>,
    caller: Caller,
    ChatPath((id, mid)): ChatPath<(i64, i64)>,
    ChatOptJson(req): ChatOptJson<MessageDelete>,
) -> Response {
    let repo = ChatRepo::of(id);
    let thread = match reachable_thread(&state, &caller, repo, id).await {
        Ok(t) => t,
        Err(resp) => return resp,
    };
    // What drives the owner's later turns in a thread with lmgw's admin
    // tools is not a read-only device's to change (L5's note, 2026-10-07).
    if let Some(refused) =
        super::chat_steer::refusal(&state, &caller, thread.reach_level(), Change::Messages(id))
            .await
    {
        return refused;
    }
    match repo
        .delete_message(&state, id, mid, req.expect, &caller)
        .await
    {
        Ok(Some(Ok(gone))) => Json(chat_wire::wire(&MessageDeleted {
            ok: true,
            deleted: gone.ids.len() as u32,
            ids: gone.ids,
            chosen: gone.chosen,
        }))
        .into_response(),
        Ok(Some(Err(now))) => following_changed(req.expect.unwrap_or(0), now.count),
        Ok(None) => message_not_found(),
        Err(e) => internal(e),
    }
}

/// `409 following_changed`: the client told the user `told` messages go
/// along, and `now` are under the message (another device wrote a turn
/// meanwhile, or deleted one). Nothing was deleted.
fn following_changed(told: u32, now: u32) -> Response {
    let follow = match now {
        1 => "1 message follows".to_string(),
        k => format!("{k} messages follow"),
    };
    (
        StatusCode::CONFLICT,
        Json(FollowingChanged {
            code: FOLLOWING_CHANGED.into(),
            message: format!(
                "The conversation changed meanwhile: {follow} this message now, not {told}. \
                 Nothing was deleted"
            ),
            field: Some("expect".into()),
            following: now,
        }),
    )
        .into_response()
}

/// [`following_changed`]'s code.
pub(crate) const FOLLOWING_CHANGED: &str = "following_changed";

/// `POST /chat/api/threads/{id}/messages/{mid}/edit` `{content}`.
///
/// - **A reply** is rewritten in place and nothing is sent: its reasoning,
///   token counts and tool record are cleared, since they no longer describe
///   the text, and so are a spoken reply's unheard rest and timing.
///   Answers `{ok, message}` (the row as the thread lists it).
/// - **A user message** is rewritten in place (its attachments stay bound),
///   everything under it is deleted (every answer it had, the ones kept
///   aside too, and what followed them), and it is answered again: the
///   answer is
///   the send's SSE stream, opening with `turn {user_message_id}`. Empty text
///   is refused unless the message carries files, as a send refuses it. Its
///   stored knowledge retrieval goes with the old text: auto mode searches
///   again for the new one (`kb_refs`, when sent, replaces its `#` picks).
///   A dictated message whose text changed becomes a typed turn: its
///   `voice` goes, since the text is no longer what was spoken
///   (chat-voice §3). Its `origin` stays unless the edit sends one
///   (chat-plane design §9.10).
///   Everything that can refuse or take time — the checks, the model's
///   capabilities, which may probe a catalog — happens before anything is
///   written, and the rewrite (text, picks, the cut) is one write, so a
///   dropped request never leaves half of it (review R1 finding 9).
pub async fn edit_message(
    State(state): State<SharedState>,
    caller: Caller,
    ChatPath((id, mid)): ChatPath<(i64, i64)>,
    ChatJson(req): ChatJson<MessageEdit>,
) -> Response {
    let repo = ChatRepo::of(id);
    let (thread, msg) = match thread_and_message(&state, &caller, repo, id, mid).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if let Some(refused) =
        super::chat_steer::refusal(&state, &caller, thread.reach_level(), Change::Messages(id))
            .await
    {
        return refused;
    }
    // An edit of a message the read does not show would change, or answer,
    // a conversation nobody sees.
    if let Err(resp) = super::chat::variants::shown(&state, repo, id, mid).await {
        return resp;
    }
    match msg.role.as_str() {
        "assistant" => {
            // A spoken reply stays spoken, but what was not heard and the
            // turn's timing no longer describe the text (chat-voice §3).
            let update = ChatMessageUpdate {
                content: req.content,
                voice: msg.voice.clone().map(MessageVoice::edited),
                ..Default::default()
            };
            match repo.update_message(&state, id, mid, &update, &caller).await {
                Ok(true) => {}
                Ok(false) => return message_not_found(),
                Err(e) => return internal(e),
            }
            match repo.message(&state, id, mid).await {
                Ok(Some(m)) => {
                    let message = message_json(&state, repo, &m).await;
                    Json(chat_wire::wire(&ReplyEdited { ok: true, message })).into_response()
                }
                Ok(None) => message_not_found(),
                Err(e) => internal(e),
            }
        }
        "user" => {
            let content = req.content.trim().to_string();
            if content.is_empty() {
                let has_files = repo
                    .attachments_meta(&state, id)
                    .await
                    .unwrap_or_default()
                    .iter()
                    .any(|a| a.message_id == Some(mid));
                if !has_files {
                    return err_json(
                        StatusCode::BAD_REQUEST,
                        "empty_message",
                        "the message is empty",
                    );
                }
            }
            // The device's reach before the bases' existence (review W3-5).
            if let Some(ids) = &req.kb_refs {
                if let Err(refused) =
                    super::chat_tool_write::check_kbs(&state, &caller, ids, &msg.kb_refs).await
                {
                    return refused;
                }
            }
            let kb_refs = match &req.kb_refs {
                Some(ids) => match chat_knowledge::check_kb_ids(&state, ids, &msg.kb_refs).await {
                    Ok(ids) => ids,
                    Err(m) => return err_json(StatusCode::BAD_REQUEST, "bad_request", m),
                },
                None => msg.kb_refs.clone(),
            };
            // Where the edit was written; none keeps the message's own.
            let origin = super::chat_origin::of_request(req.origin);
            let caps = super::chat_attach_gate::thread_caps(&state, repo, &thread).await;
            match repo
                .rewrite_user_message(
                    &state,
                    id,
                    mid,
                    &content,
                    (&kb_refs, origin.as_deref()),
                    &caller,
                )
                .await
            {
                Ok(true) => {}
                Ok(false) => return message_not_found(),
                // Out of a device's reach since the route resolved it
                // (review W4-3).
                Err(crate::error::GatewayError::NotFound(_)) => {
                    return err_json(StatusCode::NOT_FOUND, "not_found", "Conversation not found")
                }
                Err(e) => return internal(e),
            }
            answer_fresh(&state, &caller, repo, &thread, Some(mid), caps, req.speak).await
        }
        other => err_json(
            StatusCode::BAD_REQUEST,
            "bad_request",
            format!("a '{other}' message cannot be edited — only user messages and replies"),
        ),
    }
}

/// `POST /chat/api/threads/{id}/messages/{mid}/regenerate` — answer again,
/// as SSE. Nothing is deleted: the new answer is saved beside the earlier
/// ones to the same message, as the chosen one, and they stay, with what
/// followed them, as its `variants` (`POST …/variant` goes back).
///
/// - **On a reply**: the model answers the conversation up to the message
///   the reply answers, which has to be a user message or a late MCP task
///   result (`409 nothing_to_answer` otherwise).
/// - **On a user message**: it is answered again, with the user messages
///   and task results that follow it before any answer (the run its turn
///   answered, `store::chat_tree::answer_point`): the new answer is a
///   sibling of that run's answer, so nothing the user wrote goes aside.
///   The stream opens with `turn {user_message_id}`.
///
/// `409 not_on_line` for a message that is not in the conversation as it
/// reads now (an answer above it is set aside), before any model call.
///
/// The body is optional (`{speak}`, [`TurnRequest`]); an empty one is accepted.
pub async fn regenerate_message(
    State(state): State<SharedState>,
    caller: Caller,
    ChatPath((id, mid)): ChatPath<(i64, i64)>,
    ChatOptJson(req): ChatOptJson<TurnRequest>,
) -> Response {
    let repo = ChatRepo::of(id);
    let (thread, msg) = match thread_and_message(&state, &caller, repo, id, mid).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if let Some(refused) =
        super::chat_steer::refusal(&state, &caller, thread.reach_level(), Change::Messages(id))
            .await
    {
        return refused;
    }
    // Before the model is called: an answer saved where the read cannot
    // show it would be billed and never seen.
    let tree = match repo.tree(&state, id).await {
        Ok(t) => store::chat_tree::nodes(&t),
        Err(e) => return internal(e),
    };
    if !store::chat_tree::on_line(&tree, mid) {
        return super::chat::variants::not_on_line(mid);
    }
    match msg.role.as_str() {
        "assistant" => {
            let before = match msg.parent_id {
                Some(p) => match repo.message(&state, id, p).await {
                    Ok(m) => m,
                    Err(e) => return internal(e),
                },
                None => None,
            };
            // A late MCP task result is answered again too (MCP Tasks
            // design T13): the reply after it was a continuation.
            let Some(before) = before.filter(|m| m.role == "user" || m.is_task_result()) else {
                return err_json(
                    StatusCode::CONFLICT,
                    "nothing_to_answer",
                    "there is no user message right before this reply to answer again",
                );
            };
            let caps = super::chat_attach_gate::thread_caps(&state, repo, &thread).await;
            let to = (None, before.id);
            answer(&state, &caller, repo, &thread, to, caps, req.speak).await
        }
        "user" => {
            let Some(under) = store::chat_tree::answer_point(&tree, mid) else {
                return message_not_found();
            };
            let caps = super::chat_attach_gate::thread_caps(&state, repo, &thread).await;
            let to = (Some(mid), under);
            answer(&state, &caller, repo, &thread, to, caps, req.speak).await
        }
        other => err_json(
            StatusCode::BAD_REQUEST,
            "bad_request",
            format!("a '{other}' message cannot be regenerated — only user messages and replies"),
        ),
    }
}

/// A fresh turn over the thread as it now stands, with the `caps` read
/// before it was rewritten; `speak` reads it aloud as it streams.
async fn answer_fresh(
    state: &SharedState,
    caller: &Caller,
    repo: ChatRepo,
    thread: &ChatThread,
    user_message_id: Option<i64>,
    caps: super::chat_attach_gate::Caps,
    speak: bool,
) -> Response {
    let mode = TurnMode::Fresh {
        user_message_id,
        under: None,
    };
    let speak = speak.then(ReadAloud::default);
    chat_turn::start_turn(state, caller, repo, thread, mode, caps, speak).await
}

/// A regenerate's turn: one more answer under message `under`, the
/// conversation up to it as its history (`TurnMode::Fresh`); the stream
/// opens with `turn {user_message_id}` when that is set.
async fn answer(
    state: &SharedState,
    caller: &Caller,
    repo: ChatRepo,
    thread: &ChatThread,
    (user_message_id, under): (Option<i64>, i64),
    caps: super::chat_attach_gate::Caps,
    speak: bool,
) -> Response {
    let mode = TurnMode::Fresh {
        user_message_id,
        under: Some(under),
    };
    let speak = speak.then(ReadAloud::default);
    chat_turn::start_turn(state, caller, repo, thread, mode, caps, speak).await
}

/// `POST /chat/api/threads/{id}/continue` — the model continues the
/// thread's last reply (assistant prefill), as SSE: the `delta`s are the
/// continuation only, `done.message_id` is the continued row, and the row's
/// text and reasoning grow by what came (its token counts become this
/// call's). Refused with `409 continue_unavailable` and the reason the
/// thread JSON's `continue` gives when that says no; a route the send is
/// re-routed to that cannot take a prefill is refused in the stream. The
/// body is optional (`{speak}`, [`TurnRequest`]): with `speak`, the
/// continuation is read aloud as it streams.
pub async fn continue_reply(
    State(state): State<SharedState>,
    caller: Caller,
    ChatPath(id): ChatPath<i64>,
    ChatOptJson(req): ChatOptJson<TurnRequest>,
) -> Response {
    let repo = ChatRepo::of(id);
    let thread = match reachable_thread(&state, &caller, repo, id).await {
        Ok(t) => t,
        Err(resp) => return resp,
    };
    let last = match repo.last_message(&state, id).await {
        Ok(m) => m,
        Err(e) => return internal(e),
    };
    let verdict = chat_turn::continue_state(&state.snapshot(), &thread, last.as_ref());
    let Some(last) = last.filter(|_| verdict.ok) else {
        return err_json(
            StatusCode::CONFLICT,
            "continue_unavailable",
            verdict.reason.unwrap_or_default(),
        );
    };
    let caps = super::chat_attach_gate::thread_caps(&state, repo, &thread).await;
    let mode = TurnMode::Continue {
        message_id: last.id,
    };
    // Read from the clause the stored reply broke off in (§6.4).
    let speak = req.speak.then(|| ReadAloud::continuing(&last.content));
    chat_turn::start_turn(&state, &caller, repo, &thread, mode, caps, speak).await
}
