//! What a delete takes (chat-complete design §3), worked out on a thread's
//! nodes so a stored thread and a temporary one delete alike.
//!
//! - **With what follows** ([`Take::Following`], the user's delete, the
//!   owner's rule): the message and everything under it, the answers kept
//!   aside below it included; when it was the chosen one of several
//!   answers, the one written before it (else after it) becomes chosen
//!   ([`heir`]). Refused ([`Following`]) when the caller says how many
//!   messages under it it told the user go (`expect`) and that is not the
//!   number under it now.
//! - **One message** ([`Take::Alone`], the gateway's own delete of a spoken reply nobody
//!   heard): exactly that message goes. What hangs under it hangs on its
//!   parent instead, in the same write, keeping its own choice among
//!   siblings; the heir as above.
//! - **Refused** ([`Following`]) for one message when what hangs under it
//!   cannot stay in the conversation without it: it is one of several
//!   answers and has later turns (they exist only on that answer, and hung
//!   on its parent they would become answers to its message), or it has no
//!   parent in the thread and several answers (they would have nothing to
//!   answer).

use super::{heir, kids, subtree, Kids, Node};

/// A delete worked out ([`plan`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// What goes: the message first, then the rest in creation order.
    pub gone: Vec<i64>,
    /// The children that hang on [`Self::parent`] from now on (a delete of
    /// one message), in creation order.
    pub moved: Vec<i64>,
    /// The deleted message's parent, which [`Self::moved`] hang on.
    pub parent: Option<i64>,
    /// The sibling chosen in the deleted message's place.
    pub heir: Option<i64>,
}

/// What a delete takes (module doc).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Take {
    /// The message with everything under it; `expect`, when set, is how
    /// many messages under it the user was told go along.
    Following { expect: Option<u32> },
    /// The message alone.
    Alone,
}

/// A delete refused (module doc): how many messages hang under the message
/// now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Following {
    pub count: u32,
}

/// The delete of message `id` (module doc); `None` when it is not among
/// `nodes`.
pub fn plan(nodes: &[Node], id: i64, take: Take) -> Option<Result<Plan, Following>> {
    let node = *nodes.iter().find(|n| n.id == id)?;
    let Kids { of, .. } = kids(nodes);
    let parent = node.parent.filter(|p| nodes.iter().any(|n| n.id == *p));
    let siblings = parent.map_or(0, |p| of.get(&p).map_or(0, |c| c.len() - 1));
    let children: Vec<i64> = of
        .get(&id)
        .map(|c| c.iter().map(|&i| nodes[i].id).collect())
        .unwrap_or_default();
    let heir = node.chosen.then(|| heir(nodes, id)).flatten();
    if let Take::Following { expect } = take {
        let gone = subtree(nodes, id);
        let count = (gone.len() - 1) as u32;
        if expect.is_some_and(|e| e != count) {
            return Some(Err(Following { count }));
        }
        return Some(Ok(Plan {
            gone,
            moved: Vec::new(),
            parent: node.parent,
            heir,
        }));
    }
    let stranded = !children.is_empty() && siblings > 0;
    let orphaned = parent.is_none() && children.len() >= 2;
    if stranded || orphaned {
        return Some(Err(Following {
            count: (subtree(nodes, id).len() - 1) as u32,
        }));
    }
    // Its children take its place (it had no siblings): a chosen one among
    // them stays so, and a lone child is its parent's one child as it was.
    Some(Ok(Plan {
        gone: vec![id],
        moved: children,
        parent: node.parent,
        heir,
    }))
}
