//! Where a regenerate hangs its answer (chat-complete design §3), and
//! whether a message is in the conversation as it reads now.

use std::collections::HashMap;

use super::{kids, walk, Kids, Node};

/// Where a regenerate of message `id` adds its answer: beside the answers
/// to the run of messages its turn answers. For a reply, its parent (the
/// message it answers). For a user message or a task result, the last of
/// the run of such messages that follows it alone (one child each, none an
/// answer): the user message written right after it before any answer came
/// (two quick sends, a stop before the first token), the late MCP task
/// results that entered after it (MCP Tasks design T13). The model reads
/// that whole run, as it did for the earlier answer, and the new answer
/// becomes that answer's sibling: nothing the user wrote goes aside.
///
/// `None` when `id` is not among `nodes`, or a reply has no parent in the
/// thread.
pub fn answer_point(nodes: &[Node], id: i64) -> Option<i64> {
    let index: HashMap<i64, usize> = nodes.iter().enumerate().map(|(i, n)| (n.id, i)).collect();
    let mut at = *index.get(&id)?;
    if nodes[at].reply {
        return nodes[at].parent.filter(|p| index.contains_key(p));
    }
    let Kids { of, .. } = kids(nodes);
    for _ in 0..nodes.len() {
        match of.get(&nodes[at].id).map(Vec::as_slice) {
            Some([only]) if !nodes[*only].reply => at = *only,
            _ => break,
        }
    }
    Some(nodes[at].id)
}

/// Whether message `id` is in the conversation as it reads now: on the
/// chosen line, or in a stretch outside the tree that the read shows after
/// it (module doc of the parent).
pub fn on_line(nodes: &[Node], id: i64) -> bool {
    walk(nodes).line.iter().any(|&i| nodes[i].id == id)
}
