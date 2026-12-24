//! A thread's messages as a tree (migration 0122): every message names the
//! one before it in its line (`parent_id`, `None` for the thread's first),
//! and a message answered more than once has more than one child — the
//! earlier answers stay when Regenerate adds one. Exactly one child of a
//! message is `chosen`; **the chosen line** is the conversation as it is
//! read and sent: from the first message, at each step the chosen child.
//!
//! The walk here is pure, over the thread's messages in creation order
//! ([`Node`]), so a stored thread and a temporary one (`web::chat_temp`)
//! read their line the same way. The store's reads and appends call it on
//! the rows of one statement or one transaction.
//!
//! **A message outside the tree is never hidden.** A message whose parent
//! is not in the thread, or a second message without a parent, is a write
//! that did not say where it goes (every append names its parent). The walk
//! puts it, and the line under it, after the chosen line in creation order,
//! and [`warn_outside`] logs it with its id: it stays on screen, where it
//! can be read and deleted, rather than the whole conversation failing to
//! open or the message silently missing. Children of one message none (or
//! more than one) of which is chosen are read by the newest chosen one, else
//! the newest, and logged the same way.
//!
//! **Where a fork can be.** A message has more than one child only where it
//! was answered more than once: a regenerate hangs its answer beside the
//! answers to the run of messages its turn answers ([`answer_point`]), never
//! beside a user message or a task result that follows, so what the user
//! wrote never forks off the line. Whatever forks is reachable through the
//! pager all the same: [`variants`] lists every child of a message that has
//! more than one, whatever its role, and `POST …/variant` chooses any of
//! them. A delete of one message keeps that shape ([`delete`]).

use std::collections::{HashMap, HashSet};

use lmgw_api_types::chat_threads::Variants;
use sqlx::SqliteConnection;

use super::{ChatMessageRow, DbResult};

/// Where a regenerate hangs its answer, and which messages the line shows.
mod answer;
/// What a delete of one message takes, and what it leaves where.
pub mod delete;

pub use answer::{answer_point, on_line};

/// One message's place in its thread's tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Node {
    pub id: i64,
    pub parent: Option<i64>,
    pub chosen: bool,
    /// An assistant reply: the role answers given again have.
    pub reply: bool,
    /// A late MCP task result (role `tool`): what a resend's cut keeps.
    pub result: bool,
}

impl Node {
    pub fn of(m: &ChatMessageRow) -> Self {
        Self {
            id: m.id,
            parent: m.parent_id,
            chosen: m.chosen,
            reply: m.role == "assistant",
            result: m.role == "tool",
        }
    }
}

/// The nodes of `rows`, in their order.
pub fn nodes(rows: &[ChatMessageRow]) -> Vec<Node> {
    rows.iter().map(Node::of).collect()
}

/// What [`walk`] found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Walk {
    /// The chosen line, as indices into the walked nodes, first to last.
    pub line: Vec<usize>,
    /// Messages outside the tree (module doc), by id, in creation order:
    /// each heads a stretch of `line` after the tree's own line.
    pub outside: Vec<i64>,
    /// Messages whose children have no single chosen one, by id.
    pub unsettled: Vec<i64>,
}

impl Walk {
    /// The id of the line's last message.
    pub fn end(&self, nodes: &[Node]) -> Option<i64> {
        self.line.last().map(|&i| nodes[i].id)
    }
}

/// Each message's children, in creation order, and the messages that have
/// no parent in the thread (the first message among them).
struct Kids {
    of: HashMap<i64, Vec<usize>>,
    loose: Vec<usize>,
}

fn kids(nodes: &[Node]) -> Kids {
    let index: HashMap<i64, usize> = nodes.iter().enumerate().map(|(i, n)| (n.id, i)).collect();
    let mut of: HashMap<i64, Vec<usize>> = HashMap::new();
    let mut loose = Vec::new();
    for (i, n) in nodes.iter().enumerate() {
        match n.parent {
            Some(p) if p != n.id && index.contains_key(&p) => of.entry(p).or_default().push(i),
            _ => loose.push(i),
        }
    }
    Kids { of, loose }
}

/// The child the line follows among `children` (module doc): the newest
/// chosen one, else the newest; `settled` is false when not exactly one
/// is chosen.
fn pick(nodes: &[Node], children: &[usize]) -> (usize, bool) {
    if let [only] = children {
        return (*only, true);
    }
    let chosen: Vec<usize> = children
        .iter()
        .copied()
        .filter(|&i| nodes[i].chosen)
        .collect();
    let at = chosen
        .last()
        .or(children.last())
        .copied()
        .expect("pick is asked about a message with children");
    (at, chosen.len() == 1)
}

/// The chosen line through `nodes` (creation order), and what lies outside
/// the tree (module doc).
pub fn walk(nodes: &[Node]) -> Walk {
    let Kids { of, loose } = kids(nodes);
    let mut seen = vec![false; nodes.len()];
    let mut out = Walk::default();
    for (k, &start) in loose.iter().enumerate() {
        if seen[start] {
            continue;
        }
        if k > 0 {
            out.outside.push(nodes[start].id);
        }
        let mut at = start;
        loop {
            if seen[at] {
                break;
            }
            seen[at] = true;
            out.line.push(at);
            let Some(children) = of.get(&nodes[at].id) else {
                break;
            };
            let (next, settled) = pick(nodes, children);
            if !settled {
                out.unsettled.push(nodes[at].id);
            }
            at = next;
        }
    }
    out
}

/// Log what [`walk`] found outside the tree, or unsettled, in `thread_id`.
pub fn warn_outside(thread_id: i64, w: &Walk) {
    if !w.outside.is_empty() {
        tracing::warn!(
            thread = thread_id,
            messages = ?w.outside,
            "chat: messages outside the conversation's tree (no parent in the thread); shown \
             after its line in the order they were written"
        );
    }
    if !w.unsettled.is_empty() {
        tracing::warn!(
            thread = thread_id,
            messages = ?w.unsettled,
            "chat: answers to these messages have no single chosen one; the newest chosen (else \
             the newest) is read"
        );
    }
}

/// The chosen line of `rows` (one thread's messages, creation order), the
/// outside logged as `thread_id`'s.
pub fn line(thread_id: i64, rows: Vec<ChatMessageRow>) -> Vec<ChatMessageRow> {
    let nodes = nodes(&rows);
    let w = walk(&nodes);
    warn_outside(thread_id, &w);
    let mut rows: Vec<Option<ChatMessageRow>> = rows.into_iter().map(Some).collect();
    w.line.iter().filter_map(|&i| rows[i].take()).collect()
}

/// Message `id` and every message under it, `id` first, then the rest in
/// creation order; empty when `id` is not among `nodes`.
pub fn subtree(nodes: &[Node], id: i64) -> Vec<i64> {
    let Some(root) = nodes.iter().position(|n| n.id == id) else {
        return Vec::new();
    };
    let Kids { of, .. } = kids(nodes);
    let mut keep = vec![false; nodes.len()];
    let mut stack = vec![root];
    while let Some(i) = stack.pop() {
        if keep[i] {
            continue;
        }
        keep[i] = true;
        if let Some(children) = of.get(&nodes[i].id) {
            stack.extend(children);
        }
    }
    let mut ids = vec![id];
    ids.extend(
        nodes
            .iter()
            .enumerate()
            .filter(|&(i, n)| keep[i] && n.id != id)
            .map(|(_, n)| n.id),
    );
    ids
}

/// The messages from the first to `id` along their parents, first to last:
/// the conversation `id` belongs to. `None` when `id` is not among `nodes`.
pub fn path_to(nodes: &[Node], id: i64) -> Option<Vec<i64>> {
    let index: HashMap<i64, usize> = nodes.iter().enumerate().map(|(i, n)| (n.id, i)).collect();
    let mut at = *index.get(&id)?;
    let mut path = vec![id];
    let mut seen = HashSet::from([id]);
    while let Some(p) = nodes[at].parent.filter(|p| index.contains_key(p)) {
        if !seen.insert(p) {
            break;
        }
        path.push(p);
        at = index[&p];
    }
    path.reverse();
    Some(path)
}

/// The other versions of message `nodes[i]` (module doc): its place among
/// its parent's children (1-based, creation order), their count and their
/// ids, whatever their role. `None` for a message its parent has alone, and
/// for one whose parent is not in the thread.
pub fn variants(nodes: &[Node], i: usize) -> Option<Variants> {
    let id = nodes.get(i)?.id;
    all_variants(nodes).remove(&id)
}

/// Every message of `nodes` that is one of several children of its parent,
/// by id: what [`variants`] says for it. One pass over the thread.
pub fn all_variants(nodes: &[Node]) -> HashMap<i64, Variants> {
    let Kids { of, .. } = kids(nodes);
    let mut out = HashMap::new();
    for children in of.values().filter(|c| c.len() >= 2) {
        let ids: Vec<i64> = children.iter().map(|&c| nodes[c].id).collect();
        for (k, &id) in ids.iter().enumerate() {
            out.insert(
                id,
                Variants {
                    index: k as u32 + 1,
                    count: ids.len() as u32,
                    ids: ids.clone(),
                },
            );
        }
    }
    out
}

/// What lies under one message ([`following`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Under {
    /// Every message under it: what a delete of it takes along ([`subtree`]
    /// less itself).
    pub messages: u32,
    /// The late MCP task results among them: what a resend's cut keeps.
    pub results: u32,
}

/// What lies under each message of `nodes`, by id. One pass over the thread.
pub fn following(nodes: &[Node]) -> HashMap<i64, Under> {
    let Kids { of, loose } = kids(nodes);
    let mut order = Vec::with_capacity(nodes.len());
    let mut seen = vec![false; nodes.len()];
    let mut stack = loose;
    while let Some(i) = stack.pop() {
        if std::mem::replace(&mut seen[i], true) {
            continue;
        }
        order.push(i);
        if let Some(c) = of.get(&nodes[i].id) {
            stack.extend(c);
        }
    }
    let mut under = vec![Under::default(); nodes.len()];
    for &i in order.iter().rev() {
        for &k in of.get(&nodes[i].id).map_or(&[][..], Vec::as_slice) {
            under[i].messages += under[k].messages + 1;
            under[i].results += under[k].results + u32::from(nodes[k].result);
        }
    }
    order.iter().map(|&i| (nodes[i].id, under[i])).collect()
}

/// The sibling that becomes chosen when chosen message `id` goes: the one
/// written just before it, else the one just after. `None` when it has
/// none.
pub fn heir(nodes: &[Node], id: i64) -> Option<i64> {
    let n = nodes.iter().find(|n| n.id == id)?;
    let siblings: Vec<i64> = nodes
        .iter()
        .filter(|s| s.parent == n.parent && n.parent.is_some())
        .map(|s| s.id)
        .collect();
    let at = siblings.iter().position(|&s| s == id)?;
    at.checked_sub(1)
        .and_then(|p| siblings.get(p))
        .or_else(|| siblings.get(at + 1))
        .copied()
}

// -- the store's half ---------------------------------------------------------

/// Thread `thread_id`'s nodes as stored, in creation order, read on `conn`
/// (a transaction's, so a write that follows sees what the walk saw).
pub(crate) async fn nodes_in(conn: &mut SqliteConnection, thread_id: i64) -> DbResult<Vec<Node>> {
    let rows: Vec<(i64, Option<i64>, i64, String)> = sqlx::query_as(
        "SELECT id, parent_id, chosen, role FROM chat_messages WHERE thread_id = ?1 ORDER BY id",
    )
    .bind(thread_id)
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, parent, chosen, role)| Node {
            id,
            parent,
            chosen: chosen != 0,
            reply: role == "assistant",
            result: role == "tool",
        })
        .collect())
}

/// The last message of thread `thread_id`'s chosen line, read on `conn`:
/// the parent a message appended now gets. `None` for an empty thread.
pub(crate) async fn line_end_in(
    conn: &mut SqliteConnection,
    thread_id: i64,
) -> DbResult<Option<i64>> {
    let nodes = nodes_in(conn, thread_id).await?;
    let w = walk(&nodes);
    warn_outside(thread_id, &w);
    Ok(w.end(&nodes))
}

/// The ids of `nodes`' chosen line (with what the read shows after it),
/// first to last.
pub fn line_ids(nodes: &[Node]) -> Vec<i64> {
    walk(nodes).line.iter().map(|&i| nodes[i].id).collect()
}

/// Thread `thread_id`'s nodes as stored now, in creation order: the tree
/// alone, without the messages' text (the feed's render of `variants` and
/// of the line).
pub async fn nodes_of(pool: &sqlx::SqlitePool, thread_id: i64) -> DbResult<Vec<Node>> {
    let mut conn = pool.acquire().await?;
    nodes_in(&mut conn, thread_id).await
}

/// A thread's line before a write that rewrites its tree, to compare the
/// line after it with ([`line_moved`]).
pub(crate) struct LineBefore(Vec<i64>);

impl LineBefore {
    /// The line of `nodes`, the tree as the write found it.
    pub(crate) fn of(nodes: &[Node]) -> Self {
        Self(line_ids(nodes))
    }
}

/// Thread `thread_id`'s line before a write, on `conn` (its transaction).
pub(crate) async fn line_before(
    conn: &mut SqliteConnection,
    thread_id: i64,
) -> DbResult<LineBefore> {
    Ok(LineBefore(line_ids(&nodes_in(conn, thread_id).await?)))
}

/// The line after the write, when it moved other than by what the write
/// added (`added`, at the line's end) or deleted (`gone`): a message of it
/// left, or one came that was there before (an answer kept aside brought
/// back, what followed a deleted answer's heir). `None` when it did not.
pub(crate) async fn line_moved(
    conn: &mut SqliteConnection,
    thread_id: i64,
    LineBefore(before): &LineBefore,
    added: &[i64],
    gone: &[i64],
) -> DbResult<Option<Vec<i64>>> {
    let after = line_ids(&nodes_in(conn, thread_id).await?);
    let set = |ids: &[i64]| ids.iter().copied().collect::<HashSet<i64>>();
    let (was, now, added, gone) = (set(before), set(&after), set(added), set(gone));
    let left = before
        .iter()
        .any(|id| !now.contains(id) && !gone.contains(id));
    let came = after
        .iter()
        .any(|id| !was.contains(id) && !added.contains(id));
    Ok((left || came).then_some(after))
}
