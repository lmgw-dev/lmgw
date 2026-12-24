//! The writes that change which messages a thread's line shows other than
//! at its end (chat-complete design §3): a message deleted with what
//! follows it (or, the gateway's own, alone), and another answer chosen. Each works on the tree as it
//! is in its own write transaction, and records in the feed what it moved
//! (`message.deleted`, `message.updated`, `message.line`).

use super::super::chat_tree::{
    self,
    delete::{Following, Take},
    LineBefore,
};
use super::super::{begin_write, feed, DbResult, Decider};
use super::touch_thread;
use sqlx::SqlitePool;

/// What [`delete_chat_message`] deleted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MessagesDeleted {
    /// What went, the message first: the message alone, or with
    /// everything under it.
    pub ids: Vec<i64>,
    /// The answer that became the chosen one in the deleted message's place
    /// (it was chosen, and had a sibling).
    pub chosen: Option<i64>,
}

/// Delete message `id` of `thread_id` and everything under it — what
/// follows it in the conversation, the answers to it, the ones kept aside
/// too, and what follows them (the owner's rule, chat-complete design §3).
/// Attachments go with them (the `message_id` foreign key cascades,
/// migration 0038). When the message was the chosen one among its parent's
/// answers, the one written just before it becomes chosen, else the one
/// after (`chat_tree::heir`), and the line follows that one with what
/// followed it. `None` when no such message is in this thread. With
/// `expect` (how many messages under it the user was told go), a message
/// that has another number under it now is not deleted: `Some(Err(_))`
/// names the number, and nothing is written. `by`: who deleted, in the
/// feed's `message.deleted`, the heir's `message.updated` and the
/// `message.line` when the line moved.
pub async fn delete_chat_message(
    pool: &SqlitePool,
    thread_id: i64,
    id: i64,
    expect: Option<u32>,
    by: feed::By<'_>,
) -> DbResult<Option<Result<MessagesDeleted, Following>>> {
    delete_messages(pool, thread_id, id, Take::Following { expect }, by).await
}

/// Delete message `id` alone (`chat_tree::delete`): what hung under it
/// hangs on its parent instead, in the same write (the feed hears
/// `message.updated` for those). Not a user's delete: the gateway's own for
/// a spoken reply nobody heard, so a task result that entered after it
/// stays. `Some(Err(_))`, and nothing written, when the message is one of
/// several answers with messages under it, or has no parent and several
/// answers: they could not stay without it.
pub(crate) async fn delete_one_chat_message(
    pool: &SqlitePool,
    thread_id: i64,
    id: i64,
    by: feed::By<'_>,
) -> DbResult<Option<Result<MessagesDeleted, Following>>> {
    delete_messages(pool, thread_id, id, Take::Alone, by).await
}

async fn delete_messages(
    pool: &SqlitePool,
    thread_id: i64,
    id: i64,
    take: Take,
    by: feed::By<'_>,
) -> DbResult<Option<Result<MessagesDeleted, Following>>> {
    let mut tx = begin_write(pool).await?;
    let nodes = chat_tree::nodes_in(&mut tx, thread_id).await?;
    let plan = match chat_tree::delete::plan(&nodes, id, take) {
        None => return Ok(None),
        Some(Err(following)) => return Ok(Some(Err(following))),
        Some(Ok(plan)) => plan,
    };
    let before = LineBefore::of(&nodes);
    // Its children first take its place: the delete below never takes
    // them along, and the tree never names a parent that is gone.
    for m in &plan.moved {
        sqlx::query("UPDATE chat_messages SET parent_id = ?3 WHERE id = ?1 AND thread_id = ?2")
            .bind(m)
            .bind(thread_id)
            .bind(plan.parent)
            .execute(&mut *tx)
            .await?;
    }
    let list = serde_json::to_string(&plan.gone).unwrap_or_else(|_| "[]".into());
    let gone: Vec<i64> = sqlx::query_scalar(
        "DELETE FROM chat_messages
         WHERE thread_id = ?1 AND id IN (SELECT value FROM json_each(?2)) RETURNING id",
    )
    .bind(thread_id)
    .bind(&list)
    .fetch_all(&mut *tx)
    .await?;
    feed::record_deleted(&mut tx, thread_id, &gone, by).await?;
    feed::record_messages(
        &mut tx,
        feed::kind::MESSAGE_UPDATED,
        thread_id,
        &plan.moved,
        by,
    )
    .await?;
    if let Some(h) = plan.heir {
        sqlx::query("UPDATE chat_messages SET chosen = 1 WHERE id = ?1")
            .bind(h)
            .execute(&mut *tx)
            .await?;
        feed::record_updated(&mut tx, thread_id, h, by).await?;
    }
    feed::record_line_moved(&mut tx, thread_id, &before, (&[], &gone), by).await?;
    touch_thread(&mut tx, thread_id).await?;
    tx.commit().await?;
    Ok(Some(Ok(MessagesDeleted {
        ids: plan.gone,
        chosen: plan.heir,
    })))
}

/// What [`choose_chat_message`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    /// The ids whose choice changed; empty when it already was the chosen
    /// one (or has no siblings).
    Chosen(Vec<i64>),
    /// The message it answers is not in the conversation as it reads now
    /// (another answer above it is chosen): nothing changed, as the read
    /// could not show the choice.
    NotOnLine,
}

/// Make message `id` the chosen one among its parent's children (`POST
/// /chat/api/threads/{id}/variant`): it is chosen, its siblings are not. The
/// answer that stepped aside leaves the line with what followed it, a reply
/// at its end that waited on approvals among them: its calls are declined
/// as a new message declines them (`by` deciding). `None` when no such
/// message is in this thread. The feed hears `message.updated` for the ids
/// whose choice changed and `message.line`, `by` who chose.
pub async fn choose_chat_message(
    pool: &SqlitePool,
    thread_id: i64,
    id: i64,
    by: Option<&Decider>,
) -> DbResult<Option<Choice>> {
    let mut tx = begin_write(pool).await?;
    let named = by.map(|d| d.named.as_str());
    let nodes = chat_tree::nodes_in(&mut tx, thread_id).await?;
    let Some(node) = nodes.iter().find(|n| n.id == id) else {
        return Ok(None);
    };
    // The first message (or one outside the tree) has no siblings to
    // step aside for it.
    let Some(parent) = node.parent.filter(|p| nodes.iter().any(|n| n.id == *p)) else {
        return Ok(Some(Choice::Chosen(Vec::new())));
    };
    if !chat_tree::on_line(&nodes, parent) {
        return Ok(Some(Choice::NotOnLine));
    }
    if node.chosen
        && nodes
            .iter()
            .all(|s| s.parent != Some(parent) || s.id == id || !s.chosen)
    {
        return Ok(Some(Choice::Chosen(Vec::new())));
    }
    let before = LineBefore::of(&nodes);
    let gateway = Decider::gateway();
    super::super::chat_approvals::decline_waiting(&mut tx, thread_id, by.unwrap_or(&gateway))
        .await?;
    let changed: Vec<i64> = sqlx::query_scalar(
        "UPDATE chat_messages SET chosen = (id = ?2)
         WHERE thread_id = ?1 AND parent_id = ?3 AND chosen <> (id = ?2)
         RETURNING id",
    )
    .bind(thread_id)
    .bind(id)
    .bind(parent)
    .fetch_all(&mut *tx)
    .await?;
    feed::record_messages(
        &mut tx,
        feed::kind::MESSAGE_UPDATED,
        thread_id,
        &changed,
        named,
    )
    .await?;
    feed::record_line_moved(&mut tx, thread_id, &before, (&[], &[]), named).await?;
    touch_thread(&mut tx, thread_id).await?;
    tx.commit().await?;
    Ok(Some(Choice::Chosen(changed)))
}
