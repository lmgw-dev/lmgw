//! A temporary thread's messages as a tree (`store::chat_tree`), kept as a
//! stored thread keeps them: every message names its parent, a message
//! answered again has more than one child, one of them chosen, and the
//! thread reads as its chosen line. The `Vec` is in creation order, which
//! is what the walk reads (the ids run backwards).

use super::{TempChats, TempThread};
use crate::store::chat_tree::{self, delete::Following, Node};
use crate::store::{ChatMessageRow, Choice, Decider, MessagesDeleted};

impl TempThread {
    pub(super) fn nodes(&self) -> Vec<Node> {
        chat_tree::nodes(&self.messages)
    }

    /// The last message of the chosen line: a new message's parent.
    pub(super) fn line_end(&self) -> Option<i64> {
        let nodes = self.nodes();
        let w = chat_tree::walk(&nodes);
        chat_tree::warn_outside(self.thread.id, &w);
        w.end(&nodes)
    }

    /// The chosen line, first to last.
    pub(super) fn line(&self) -> Vec<ChatMessageRow> {
        chat_tree::line(self.thread.id, self.messages.clone())
    }

    /// The row the chosen line ends with.
    pub(super) fn line_end_mut(&mut self) -> Option<&mut ChatMessageRow> {
        let end = self.line_end()?;
        self.messages.iter_mut().find(|m| m.id == end)
    }

    /// Where a reply goes: under `under` as one more answer to it, which
    /// becomes the chosen one, while that message is in the conversation as
    /// it reads now (`None` otherwise, and when it is not in the thread);
    /// the reply waiting on approvals at the line's end, which leaves it,
    /// declined as `by` moving on. Or at the end of the line.
    pub(super) fn place_reply(&mut self, under: Option<i64>, by: &Decider) -> Option<Option<i64>> {
        let Some(p) = under else {
            return Some(self.line_end());
        };
        if !chat_tree::on_line(&self.nodes(), p) {
            return None;
        }
        if let Some(last) = self.line_end_mut() {
            super::approvals::decline_on_message(last, by);
        }
        for m in self.messages.iter_mut().filter(|m| m.parent_id == Some(p)) {
            m.chosen = false;
        }
        Some(Some(p))
    }

    /// Drop messages `gone`, and their attachments.
    fn drop_messages(&mut self, gone: &[i64]) {
        self.messages.retain(|m| !gone.contains(&m.id));
        self.attachments
            .retain(|a| !a.message_id.is_some_and(|m| gone.contains(&m)));
    }

    /// Everything under message `id` goes, as `store`'s resend cut takes it
    /// (a temporary thread holds no task results, so nothing stays); how
    /// many went.
    pub(super) fn cut_under(&mut self, id: i64) -> u64 {
        let gone: Vec<i64> = chat_tree::subtree(&self.nodes(), id)
            .into_iter()
            .skip(1)
            .collect();
        self.drop_messages(&gone);
        gone.len() as u64
    }

    /// `store::delete_chat_message` ([`chat_tree::delete::Take::Following`]) and
    /// `store::delete_one_chat_message`, on the same plan
    /// (`chat_tree::delete`).
    pub(super) fn delete(
        &mut self,
        id: i64,
        take: chat_tree::delete::Take,
    ) -> Option<Result<MessagesDeleted, Following>> {
        let plan = match chat_tree::delete::plan(&self.nodes(), id, take)? {
            Ok(plan) => plan,
            Err(refused) => return Some(Err(refused)),
        };
        for m in self
            .messages
            .iter_mut()
            .filter(|m| plan.moved.contains(&m.id))
        {
            m.parent_id = plan.parent;
        }
        self.drop_messages(&plan.gone);
        if let Some(h) = plan.heir {
            if let Some(m) = self.messages.iter_mut().find(|m| m.id == h) {
                m.chosen = true;
            }
        }
        Some(Ok(MessagesDeleted {
            ids: plan.gone,
            chosen: plan.heir,
        }))
    }

    /// `store::choose_chat_message`: `id` chosen, its siblings not, the
    /// reply waiting at the line's end declined as `by` moving on;
    /// `None` when `id` is not in the thread.
    pub(super) fn choose(&mut self, id: i64, by: &Decider) -> Option<Choice> {
        let nodes = self.nodes();
        let node = nodes.iter().find(|n| n.id == id)?;
        let Some(parent) = node.parent.filter(|p| nodes.iter().any(|n| n.id == *p)) else {
            return Some(Choice::Chosen(Vec::new()));
        };
        if !chat_tree::on_line(&nodes, parent) {
            return Some(Choice::NotOnLine);
        }
        let already = self
            .messages
            .iter()
            .filter(|m| m.parent_id == Some(parent))
            .all(|m| m.chosen == (m.id == id));
        if already {
            return Some(Choice::Chosen(Vec::new()));
        }
        if let Some(last) = self.line_end_mut() {
            super::approvals::decline_on_message(last, by);
        }
        let mut changed = Vec::new();
        for m in self
            .messages
            .iter_mut()
            .filter(|m| m.parent_id == Some(parent))
        {
            let now = m.id == id;
            if m.chosen != now {
                m.chosen = now;
                changed.push(m.id);
            }
        }
        Some(Choice::Chosen(changed))
    }
}

impl TempChats {
    /// Every message of thread `thread_id`, the answers kept aside
    /// included, in creation order.
    pub fn tree(&self, thread_id: i64) -> Vec<ChatMessageRow> {
        self.with_thread(thread_id, |t| t.messages.clone())
            .unwrap_or_default()
    }

    /// [`TempThread::choose`] in thread `thread_id`.
    pub fn choose(&self, thread_id: i64, id: i64, by: &Decider) -> Option<Choice> {
        self.with_thread(thread_id, |t| {
            let choice = t.choose(id, by)?;
            if matches!(&choice, Choice::Chosen(c) if !c.is_empty()) {
                t.touch();
            }
            Some(choice)
        })
        .flatten()
    }
}
