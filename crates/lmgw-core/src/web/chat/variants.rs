//! The answers to one message, kept side by side (`store::chat_tree`):
//! Regenerate adds one and keeps the earlier ones, `POST …/variant` picks
//! the one the conversation follows, and a regenerate answers the
//! conversation up to its message, whichever answer is chosen there.

use std::collections::HashMap;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use lmgw_api_types::chat_threads::VariantChoice;
use lmgw_api_types::ApiError;

use super::super::chat_caller::Caller;
use super::super::chat_extract::{ChatJson, ChatPath};
use super::super::chat_repo::ChatRepo;
use super::super::chat_steer::Change;
use super::super::chat_wire;
use super::{detail, err_json};
use crate::state::SharedState;
use crate::store::chat_tree;
use crate::store::{ChatMessageRow, Choice};

/// The conversation up to message `under` — its path from the first
/// message — as a regenerate answers it (`TurnMode::Fresh`); `None` when it
/// is not in the thread (any more), or the thread's messages do not read.
pub(in crate::web) async fn answered_up_to(
    state: &SharedState,
    repo: ChatRepo,
    thread_id: i64,
    under: i64,
) -> Option<Vec<ChatMessageRow>> {
    let tree = repo.tree(state, thread_id).await.ok()?;
    let path = chat_tree::path_to(&chat_tree::nodes(&tree), under)?;
    let mut rows: HashMap<i64, ChatMessageRow> = tree.into_iter().map(|m| (m.id, m)).collect();
    Some(path.iter().filter_map(|id| rows.remove(id)).collect())
}

/// `409 not_on_line`: message `mid` is not in the conversation as it reads
/// now — an answer above it was set aside (another window or device chose
/// another one, or regenerated it) — so an action on it would act where the
/// read cannot show it. Nothing was done, and no model was called.
pub(in crate::web) fn not_on_line(mid: i64) -> Response {
    err_json(
        StatusCode::CONFLICT,
        NOT_ON_LINE,
        format!(
            "Message {mid} is not in the conversation as it reads now: another answer above it \
             is chosen. Open the conversation again, or choose that answer first"
        ),
    )
}

/// [`not_on_line`]'s code.
pub(in crate::web) const NOT_ON_LINE: &str = "not_on_line";

/// Whether message `mid` of the thread is in the conversation as it reads
/// now (`chat_tree::on_line`); `Err` is the answer to give when it is not,
/// or the tree does not read.
pub(in crate::web) async fn shown(
    state: &SharedState,
    repo: ChatRepo,
    thread_id: i64,
    mid: i64,
) -> Result<(), Response> {
    match repo.tree(state, thread_id).await {
        Ok(tree) if chat_tree::on_line(&chat_tree::nodes(&tree), mid) => Ok(()),
        Ok(_) => Err(not_on_line(mid)),
        Err(e) => Err(internal(e)),
    }
}

/// `POST /chat/api/threads/{id}/variant` `{message_id}` — the conversation
/// follows reply `message_id` from here: it becomes the chosen answer to its
/// message, the others step aside, and the answer is the thread as `GET
/// /chat/api/threads/{id}` reads it then (the chosen line, with what follows
/// that answer). Nothing is sent to a model.
///
/// Any of a message's children may be chosen (`store::chat_tree`: where a
/// fork can be). Refused: `404 not_found` for a thread the caller cannot
/// reach and for a message that is not in it; `400 invalid_input` (`field:
/// message_id`) for a message that is not a reply and has no sibling;
/// `409 not_on_line` when the message it answers is not in the conversation
/// as it reads now (an answer above it is set aside: the read could not
/// show the choice); `409 turn_running` while a reply is being
/// written in the thread (or a user message waits for its turn), so a
/// switch never throws one away — nothing changed then. A device that may
/// not change the thread's messages is refused as for a delete.
pub async fn choose_variant(
    State(state): State<SharedState>,
    caller: Caller,
    ChatPath(id): ChatPath<i64>,
    ChatJson(req): ChatJson<VariantChoice>,
) -> Response {
    let repo = ChatRepo::of(id);
    let thread = match repo.thread_as(&state, &caller, id).await {
        Ok(Some(t)) => t,
        Ok(None) => return err_json(StatusCode::NOT_FOUND, "not_found", "Conversation not found"),
        Err(e) => return internal(e),
    };
    if let Some(refused) = super::super::chat_steer::refusal(
        &state,
        &caller,
        thread.reach_level(),
        Change::Messages(id),
    )
    .await
    {
        return refused;
    }
    let mid = req.message_id;
    let nodes = match repo.tree(&state, id).await {
        Ok(tree) => chat_tree::nodes(&tree),
        Err(e) => return internal(e),
    };
    let Some(node) = nodes.iter().find(|n| n.id == mid).copied() else {
        return message_not_found();
    };
    // A message is chosen among its parent's children; one its parent has
    // alone has none to choose from, which is no refusal for a reply.
    let siblings = node
        .parent
        .is_some_and(|p| nodes.iter().any(|n| n.parent == Some(p) && n.id != mid));
    if !node.reply && !siblings {
        let role = match repo.message(&state, id, mid).await {
            Ok(Some(m)) => m.role,
            Ok(None) => return message_not_found(),
            Err(e) => return internal(e),
        };
        return (
            StatusCode::BAD_REQUEST,
            Json(ApiError {
                code: "invalid_input".into(),
                message: format!(
                    "Message {mid} is a '{role}' message with no other version beside it to \
                     choose from"
                ),
                field: Some("message_id".into()),
                ..Default::default()
            }),
        )
            .into_response();
    }
    match repo.choose(&state, id, mid, &caller).await {
        Ok(Ok(Some(Choice::Chosen(_)))) => {}
        Ok(Ok(Some(Choice::NotOnLine))) => return not_on_line(mid),
        Ok(Ok(None)) => return message_not_found(),
        Ok(Err(_busy)) => {
            return err_json(
                StatusCode::CONFLICT,
                lmgw_api_types::chat::task_code::TURN_RUNNING,
                "A reply is being written in this conversation: choose another answer once it \
                 is done",
            )
        }
        Err(e) => return internal(e),
    }
    match detail(&state, repo, &thread).await {
        Ok(d) => Json(chat_wire::wire(&d)).into_response(),
        Err(resp) => resp,
    }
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
