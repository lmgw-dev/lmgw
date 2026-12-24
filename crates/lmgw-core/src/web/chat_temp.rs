//! Temporary chats (chat-complete design §7): threads that are **never
//! written to the database**. They live here, in the gateway process, until
//! they are discarded, kept (written to the DB as an ordinary thread), or
//! lmgw exits.
//!
//! Threads, messages and attachments all take their ids from one counter
//! going down, so an id's sign says where it lives and every
//! `/chat/api/threads/{id}/…` and `/chat/api/attachments/{id}` route
//! dispatches on it ([`super::chat_repo::ChatRepo::of`]). One counter per
//! gateway rather than a `static`, for the reason [`AppState`]'s other
//! in-memory desks give: two gateways in one test process must not see each
//! other's threads.
//!
//! The counter starts at minus the gateway's start time in microseconds
//! ([`Inner::starting_at`]), never at −1: a page or a device that still
//! holds the id of a temporary chat from before a restart must never reach
//! the one the next run hands the same id to (keep it, write into it, throw
//! it away). Each run's ids lie below every id an earlier run gave out as
//! long as it gave out fewer than one per microsecond it ran, and they stay
//! within the 2^53 a JSON number holds exactly.
//!
//! The semantics mirror the DB's ([`crate::store`]'s chat functions)
//! operation for operation, so the handlers cannot tell the two apart:
//! messages keep the order they were written in (a `Vec`, since the ids run
//! backwards) and the tree the store keeps ([`tree`]), a write bumps the
//! thread's `updated_at`, deleting a message takes what follows it and the
//! attachments with it, and a draft binds to a message in the order the send
//! listed it.
//!
//! [`AppState`]: crate::state::AppState

mod approvals;
mod tree;
mod voice;

use lmgw_api_types::chat_media::SOURCE_UPLOAD;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Mutex, MutexGuard};

use crate::store::{
    self, ChatAttachmentFull, ChatAttachmentMeta, ChatContext, ChatMessageRow, ChatMessageUpdate,
    ChatReply, ChatThread, ContinueSave, DeleteAttachmentOutcome, KeptAttachment, MessageVoice,
    MessagesDeleted, NewAttachment, SeedWrite, SendMessageOutcome, SetModeOutcome,
};

/// Every temporary thread of this gateway. `state.chat_temp`.
pub struct TempChats {
    inner: Mutex<Inner>,
}

impl Default for TempChats {
    fn default() -> Self {
        let micros = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| i64::try_from(d.as_micros()).unwrap_or(i64::MAX))
            .unwrap_or(0);
        Self {
            inner: Mutex::new(Inner::starting_at(micros)),
        }
    }
}

#[derive(Default)]
struct Inner {
    /// The id handed out last; the next one is one below it. Minus the
    /// gateway's start time in microseconds before the first (module doc).
    last_id: i64,
    threads: BTreeMap<i64, TempThread>,
    /// Threads being kept right now: out of `threads` while their DB insert
    /// runs, so a second Keep is refused rather than storing them twice
    /// (review R1 finding 8).
    keeping: HashSet<i64>,
}

/// What [`TempChats::take_for_keep`] found.
pub(crate) enum TakeForKeep {
    /// The thread, now out of the map until [`TempChats::keep_done`] or
    /// [`TempChats::keep_failed`].
    Taken(Box<TempThread>),
    /// Another Keep of it is running.
    Busy,
    NotFound,
}

impl Inner {
    /// The desk of a gateway started `micros` microseconds after the Unix
    /// epoch: its first id is one below minus that.
    fn starting_at(micros: i64) -> Self {
        Self {
            last_id: -micros.max(0),
            ..Self::default()
        }
    }

    fn next_id(&mut self) -> i64 {
        self.last_id -= 1;
        self.last_id
    }
}

/// One temporary thread, whole.
#[derive(Debug, Clone)]
pub(crate) struct TempThread {
    pub thread: ChatThread,
    /// In the order they were written: the tree's nodes (`tree`), not the
    /// conversation as it reads ([`TempThread::line`]).
    pub messages: Vec<ChatMessageRow>,
    /// Drafts and sent ones, in upload order.
    pub attachments: Vec<TempAttachment>,
}

impl TempThread {
    fn touch(&mut self) {
        self.thread.updated_at = now();
    }
}

/// A temporary thread's attachment: the DB row's columns.
#[derive(Debug, Clone)]
pub(crate) struct TempAttachment {
    pub id: i64,
    pub message_id: Option<i64>,
    pub kind: String,
    pub name: String,
    pub mime: String,
    pub size: i64,
    pub data: Vec<u8>,
    pub ord: i64,
    pub created_at: String,
    pub extracted: Option<String>,
    pub meta: serde_json::Value,
    pub mode: Option<String>,
    /// `upload`, `tool` or `action` (chat-media-tools design §6.3).
    pub source: String,
    /// The tool call that made a `tool` file, the card action (`act-<boot>-<n>`)
    /// that made an `action` file.
    pub call_id: Option<String>,
    /// Rendered PDF pages, by 1-based page number.
    pub pages: HashMap<u32, Vec<u8>>,
}

impl TempAttachment {
    fn meta(&self, thread_id: i64) -> ChatAttachmentMeta {
        ChatAttachmentMeta {
            id: self.id,
            thread_id,
            message_id: self.message_id,
            kind: self.kind.clone(),
            name: self.name.clone(),
            mime: self.mime.clone(),
            size: self.size,
            mode: self.mode.clone(),
            extracted_tokens: store::attachment_tokens(&self.meta),
            meta: self.meta.clone(),
            blockers: None,
            hints: None,
            source: self.source.clone(),
            call_id: self.call_id.clone(),
        }
    }

    /// An upload (not a tool's file).
    fn is_upload(&self) -> bool {
        self.source == SOURCE_UPLOAD
    }

    /// A draft: an upload no message carries yet. A tool's file waiting for
    /// its reply is not one (chat-media-tools design §6.3).
    fn is_draft(&self) -> bool {
        self.message_id.is_none() && self.is_upload()
    }

    fn full(&self, thread_id: i64, with_data: bool) -> ChatAttachmentFull {
        ChatAttachmentFull {
            id: self.id,
            thread_id,
            message_id: self.message_id,
            kind: self.kind.clone(),
            name: self.name.clone(),
            mime: self.mime.clone(),
            data: if with_data {
                self.data.clone()
            } else {
                Vec::new()
            },
            extracted: self.extracted.clone(),
            meta: self.meta.clone(),
            mode: self.mode.clone(),
            source: self.source.clone(),
            call_id: self.call_id.clone(),
        }
    }

    /// For Keep: the row as the DB insert takes it. `None` for a tool's or
    /// an action's file no message took yet: it belongs to a turn or an
    /// action that Keep stopped (its picture is not kept, as the turn's
    /// reply is not), and a stored thread never holds such a row
    /// (chat-media-tools design §6.3).
    pub fn kept(&self) -> Option<KeptAttachment> {
        if self.message_id.is_none() && !self.is_upload() {
            return None;
        }
        Some(KeptAttachment {
            id: self.id,
            message_id: self.message_id,
            kind: self.kind.clone(),
            name: self.name.clone(),
            mime: self.mime.clone(),
            size: self.size,
            ord: self.ord,
            data: self.data.clone(),
            created_at: self.created_at.clone(),
            extracted: self.extracted.clone(),
            meta: self.meta.clone(),
            mode: self.mode.clone(),
            source: self.source.clone(),
            call_id: self.call_id.clone(),
            pages: self.pages.iter().map(|(p, b)| (*p, b.clone())).collect(),
        })
    }
}

/// `datetime('now')`'s shape, so a temporary thread's timestamps read like a
/// stored one's — and stay valid when Keep writes them to the DB.
fn now() -> String {
    chrono::Utc::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

impl TempChats {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        // Nothing here panics while holding the lock; a poisoned one still
        // holds consistent maps, so carry on rather than take the Chat down.
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn with_thread<T>(&self, id: i64, f: impl FnOnce(&mut TempThread) -> T) -> Option<T> {
        self.lock().threads.get_mut(&id).map(f)
    }

    /// A new temporary thread, returned as created.
    pub fn create(&self, model_alias: &str, kind: &str, system_prompt: &str) -> ChatThread {
        let mut inner = self.lock();
        let id = inner.next_id();
        let at = now();
        let thread = ChatThread {
            id,
            title: crate::store::UNTITLED.to_string(),
            model_alias: model_alias.to_string(),
            system_prompt: system_prompt.to_string(),
            kind: kind.to_string(),
            created_at: at.clone(),
            updated_at: at,
            ..Default::default()
        };
        inner.threads.insert(
            id,
            TempThread {
                thread: thread.clone(),
                messages: Vec::new(),
                attachments: Vec::new(),
            },
        );
        thread
    }

    /// Every temporary thread, most recently active first.
    pub fn list(&self) -> Vec<ChatThread> {
        let mut out: Vec<ChatThread> = self
            .lock()
            .threads
            .values()
            .map(|t| t.thread.clone())
            .collect();
        // Newer ids are more negative: ascending id is newest first.
        out.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then(a.id.cmp(&b.id)));
        out
    }

    pub fn thread(&self, id: i64) -> Option<ChatThread> {
        self.lock().threads.get(&id).map(|t| t.thread.clone())
    }

    /// Take the whole thread out for Keep: it leaves the map (a Keep running
    /// alongside finds it busy), until Keep reports back.
    pub(crate) fn take_for_keep(&self, id: i64) -> TakeForKeep {
        let mut inner = self.lock();
        if inner.keeping.contains(&id) {
            return TakeForKeep::Busy;
        }
        match inner.threads.remove(&id) {
            Some(t) => {
                inner.keeping.insert(id);
                TakeForKeep::Taken(Box::new(t))
            }
            None => TakeForKeep::NotFound,
        }
    }

    /// Keep wrote the thread to the DB: it is gone from here for good.
    pub(crate) fn keep_done(&self, id: i64) {
        self.lock().keeping.remove(&id);
    }

    /// Keep did not write it: the thread goes back, as it was.
    pub(crate) fn keep_failed(&self, t: TempThread) {
        let mut inner = self.lock();
        inner.keeping.remove(&t.thread.id);
        inner.threads.insert(t.thread.id, t);
    }

    /// Write `t`'s settings over the thread `t.id` — every editable field,
    /// as `store::update_chat_thread_settings` does, the seed included
    /// ([`SeedWrite::Keep`] keeps the one held when the write lands); the
    /// id, the creation time and the flags a temporary thread never has
    /// stay. The voice as held and the thread's level before and after,
    /// `None` when the thread is gone — or when the writer (`admin`, a
    /// device) does not see its level (the store's backstop, review W5-2).
    pub fn update_settings(
        &self,
        t: &ChatThread,
        seed: SeedWrite,
        admin: crate::store::AdminThreads,
    ) -> Option<crate::store::SettingsWritten> {
        self.with_thread(t.id, |tt| {
            let before = tt.thread.reach_level();
            if !admin.sees(before) {
                return None;
            }
            let keep_created = std::mem::take(&mut tt.thread.created_at);
            let held_seed = tt.thread.voice.seed;
            tt.thread = ChatThread {
                created_at: keep_created,
                pinned: false,
                archived_at: None,
                ..t.clone()
            };
            if seed == SeedWrite::Keep {
                tt.thread.voice.seed = held_seed;
            }
            tt.touch();
            Some(crate::store::SettingsWritten {
                thread_id: tt.thread.id,
                voice: tt.thread.voice.clone(),
                level_before: before,
                level_after: tt.thread.reach_level(),
            })
        })
        .flatten()
    }

    /// Draw the thread's TTS seed on first use: `drawn` is held only where
    /// none is (`store::draw_chat_thread_seed`, under this store's lock).
    /// The seed in effect, `None` when the thread is gone.
    pub fn draw_seed(&self, id: i64, drawn: u32) -> Option<u32> {
        self.with_thread(id, |t| *t.thread.voice.seed.get_or_insert(drawn))
    }

    /// Set just the title — no `updated_at` bump, like the DB's.
    pub fn set_title(&self, id: i64, title: &str) {
        self.with_thread(id, |t| t.thread.title = title.to_string());
    }

    /// Profile `profile_id` was deleted (personality-profiles D16, review
    /// fix 7): every temporary thread using it goes back to none, as the
    /// delete's `ON DELETE SET NULL` takes the stored ones — with a bump of
    /// `updated_at`, so a bound session sees the change. How many it
    /// cleared. A thread out of the map for its Keep is inserted with the
    /// id only while the row exists (`store::chat_keep`).
    pub fn clear_profile(&self, profile_id: i64) -> usize {
        let mut inner = self.lock();
        let mut n = 0;
        for t in inner.threads.values_mut() {
            if t.thread.profile_id == Some(profile_id) {
                t.thread.profile_id = None;
                t.touch();
                n += 1;
            }
        }
        n
    }

    /// Discard a thread with everything in it.
    pub fn delete(&self, id: i64) -> bool {
        self.lock().threads.remove(&id).is_some()
    }

    /// The conversation as it is followed: the chosen line.
    pub fn messages(&self, thread_id: i64) -> Vec<ChatMessageRow> {
        self.with_thread(thread_id, |t| t.line())
            .unwrap_or_default()
    }

    pub fn message(&self, thread_id: i64, id: i64) -> Option<ChatMessageRow> {
        self.with_thread(thread_id, |t| {
            t.messages.iter().find(|m| m.id == id).cloned()
        })
        .flatten()
    }

    /// The last message of the chosen line.
    pub fn last_message(&self, thread_id: i64) -> Option<ChatMessageRow> {
        self.with_thread(thread_id, |t| t.line_end_mut().map(|m| m.clone()))
            .flatten()
    }

    /// Append a message; `None` when the thread is gone (discarded or kept
    /// while a reply was still streaming into it).
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub fn append_message(
        &self,
        thread_id: i64,
        role: &str,
        content: &str,
        reasoning: &str,
        prompt_tokens: Option<i64>,
        completion_tokens: Option<i64>,
        ir_messages: Option<&str>,
    ) -> Option<i64> {
        let mut inner = self.lock();
        let id = inner.next_id();
        let t = inner.threads.get_mut(&thread_id)?;
        let parent_id = t.line_end();
        t.messages.push(ChatMessageRow {
            id,
            thread_id,
            parent_id,
            chosen: true,
            role: role.to_string(),
            content: content.to_string(),
            reasoning: reasoning.to_string(),
            prompt_tokens,
            completion_tokens,
            ir_messages: ir_messages.map(str::to_string),
            created_at: now(),
            ..Default::default()
        });
        t.touch();
        Some(id)
    }

    /// Append a turn's reply where [`ChatReply::under`] puts it; `None`
    /// when the thread is gone, or the message it answers is (or is not in
    /// the conversation as it reads now). `by` declines what a regenerate's
    /// answer sets aside while it waits on approvals.
    pub fn append_reply_by(
        &self,
        thread_id: i64,
        r: &ChatReply,
        by: &crate::store::Decider,
    ) -> Option<i64> {
        let mut inner = self.lock();
        let id = inner.next_id();
        let t = inner.threads.get_mut(&thread_id)?;
        let parent_id = t.place_reply(r.under, by)?;
        t.messages.push(ChatMessageRow {
            id,
            thread_id,
            parent_id,
            chosen: true,
            role: "assistant".to_string(),
            content: r.content.clone(),
            reasoning: r.reasoning.clone(),
            reasoning_seals: r.reasoning_seals.clone(),
            prompt_tokens: r.prompt_tokens,
            completion_tokens: r.completion_tokens,
            ir_messages: r.ir_messages.clone(),
            model: r.model.clone(),
            answered_by: r.answered_by.clone(),
            images_note: r.images_note.clone(),
            notices: r.notices.clone(),
            voice: r.voice.clone(),
            pending_approvals: r.pending_approvals.clone(),
            end: r.end,
            error: r.error.clone(),
            error_code: r.error_code.clone(),
            error_facts: r.error_facts.clone(),
            created_at: now(),
            ..Default::default()
        });
        t.touch();
        Some(id)
    }

    /// Save a continue onto reply `id` while its text is still `prefix` —
    /// `store::continue_chat_reply`'s rule.
    pub fn continue_reply(
        &self,
        thread_id: i64,
        id: i64,
        prefix: &str,
        r: &ChatReply,
    ) -> ContinueSave {
        self.with_thread(thread_id, |t| {
            let Some(row) = t
                .messages
                .iter_mut()
                .find(|m| m.id == id && m.role == "assistant")
            else {
                return ContinueSave::Gone;
            };
            if row.content.trim_end() != prefix {
                return ContinueSave::Changed;
            }
            row.content = r.content.clone();
            row.reasoning = r.reasoning.clone();
            row.reasoning_seals = r.reasoning_seals.clone();
            row.prompt_tokens = r.prompt_tokens;
            row.completion_tokens = r.completion_tokens;
            row.ir_messages = r.ir_messages.clone();
            row.model = r.model.clone();
            row.answered_by = r.answered_by.clone();
            row.images_note = r.images_note.clone();
            row.notices = crate::store::merged_notices(&row.notices, &r.notices);
            row.voice = row.voice.take().map(MessageVoice::continued);
            row.end = r.end;
            row.error = r.error.clone();
            row.error_code = r.error_code.clone();
            row.error_facts = r.error_facts.clone();
            t.touch();
            ContinueSave::Saved
        })
        .unwrap_or(ContinueSave::Gone)
    }

    /// Rewrite user message `id` for a resend, all at once —
    /// `store::rewrite_chat_user_message`'s rule, a changed text dropping
    /// how it was spoken, and `origin`, when there is one, replacing where
    /// it was written. `false` when it is not a user message of this
    /// thread.
    pub fn rewrite_user_message(
        &self,
        thread_id: i64,
        id: i64,
        content: &str,
        kb_refs: &[i64],
        origin: Option<&str>,
    ) -> bool {
        self.with_thread(thread_id, |t| {
            let Some(pos) = t
                .messages
                .iter()
                .position(|m| m.id == id && m.role == "user")
            else {
                return false;
            };
            let row = &mut t.messages[pos];
            // A dictated turn whose text changed is no longer what was
            // spoken: it is a typed turn from now on (chat-voice §3).
            if row.content != content {
                row.voice = None;
            }
            // Kept unless the edit says where it was written.
            if let Some(o) = origin {
                row.origin = Some(o.to_string());
            }
            row.content = content.to_string();
            row.kb_refs = kb_refs.to_vec();
            row.context = None;
            t.cut_under(id);
            t.touch();
            true
        })
        .unwrap_or(false)
    }

    /// A user message with its drafts bound to it, all or nothing, and the
    /// knowledge bases it names for itself — the in-memory
    /// `store::append_user_message_with_kb_refs`. `None` when the thread is
    /// gone.
    #[cfg(test)]
    pub fn append_user_message(
        &self,
        thread_id: i64,
        content: &str,
        attachment_ids: &[i64],
        kb_refs: &[i64],
        voice: Option<&MessageVoice>,
    ) -> Option<SendMessageOutcome> {
        self.append_user_by(
            thread_id,
            crate::store::UserMessage {
                content,
                attachment_ids,
                kb_refs,
                voice,
                origin: None,
            },
            &crate::store::Decider::gateway(),
        )
    }

    /// [`Self::append_user_message`] written by `by`: what the last reply
    /// still waits on is declined first (as a stored thread's user message does).
    pub fn append_user_by(
        &self,
        thread_id: i64,
        crate::store::UserMessage {
            content,
            attachment_ids,
            kb_refs,
            voice,
            origin,
        }: crate::store::UserMessage<'_>,
        by: &crate::store::Decider,
    ) -> Option<SendMessageOutcome> {
        let mut inner = self.lock();
        let id = inner.next_id();
        let t = inner.threads.get_mut(&thread_id)?;
        // Checked first, bound after: one lock covers both, so there is no
        // concurrent send to lose a draft to — but a duplicate or a sent id is
        // still refused, as the DB refuses it.
        let mut seen = Vec::with_capacity(attachment_ids.len());
        for aid in attachment_ids {
            let draft = t.attachments.iter().any(|a| a.id == *aid && a.is_draft());
            if !draft || seen.contains(aid) {
                return Some(SendMessageOutcome::AttachmentNotDraft);
            }
            seen.push(*aid);
        }
        if let Some(last) = t.line_end_mut() {
            approvals::decline_on_message(last, by);
        }
        for (ord, aid) in attachment_ids.iter().enumerate() {
            if let Some(a) = t.attachments.iter_mut().find(|a| a.id == *aid) {
                a.message_id = Some(id);
                a.ord = ord as i64;
            }
        }
        let parent_id = t.line_end();
        t.messages.push(ChatMessageRow {
            id,
            thread_id,
            parent_id,
            chosen: true,
            role: "user".to_string(),
            content: content.to_string(),
            kb_refs: kb_refs.to_vec(),
            voice: voice.cloned(),
            origin: origin.map(str::to_string),
            created_at: now(),
            ..Default::default()
        });
        t.touch();
        Some(SendMessageOutcome::Sent(id))
    }

    pub fn update_message(&self, thread_id: i64, id: i64, m: &ChatMessageUpdate) -> bool {
        self.with_thread(thread_id, |t| {
            let Some(row) = t.messages.iter_mut().find(|r| r.id == id) else {
                return false;
            };
            row.content = m.content.clone();
            row.reasoning = m.reasoning.clone();
            row.reasoning_seals = m.reasoning_seals.clone();
            row.prompt_tokens = m.prompt_tokens;
            row.completion_tokens = m.completion_tokens;
            row.ir_messages = m.ir_messages.clone();
            row.voice = m.voice.clone();
            row.pending_approvals = None;
            t.touch();
            true
        })
        .unwrap_or(false)
    }

    /// Set a message's `kb_refs` and `context` together, as
    /// `store::set_chat_message_knowledge` does — not activity, so no
    /// `updated_at` bump.
    pub fn set_message_knowledge(
        &self,
        thread_id: i64,
        id: i64,
        kb_refs: &[i64],
        context: Option<&ChatContext>,
    ) -> bool {
        self.with_thread(thread_id, |t| {
            let Some(row) = t.messages.iter_mut().find(|r| r.id == id) else {
                return false;
            };
            row.kb_refs = kb_refs.to_vec();
            row.context = context.cloned();
            true
        })
        .unwrap_or(false)
    }

    /// Delete message `id` as a stored thread's delete does: with
    /// everything under it, or alone (`take`); `None` when it is not in the
    /// thread.
    pub fn delete_message(
        &self,
        thread_id: i64,
        id: i64,
        take: crate::store::chat_tree::delete::Take,
    ) -> Option<Result<MessagesDeleted, crate::store::chat_tree::delete::Following>> {
        self.with_thread(thread_id, |t| {
            let gone = t.delete(id, take)?;
            if gone.is_ok() {
                t.touch();
            }
            Some(gone)
        })
        .flatten()
    }

    /// Store an upload as a draft; `None` when the thread is gone.
    pub fn insert_attachment(&self, thread_id: i64, a: &NewAttachment) -> Option<i64> {
        let mut inner = self.lock();
        let id = inner.next_id();
        let t = inner.threads.get_mut(&thread_id)?;
        t.attachments.push(TempAttachment {
            id,
            message_id: None,
            kind: a.kind.clone(),
            name: a.name.clone(),
            mime: a.mime.clone(),
            size: a.data.len() as i64,
            data: a.data.clone(),
            ord: 0,
            created_at: now(),
            extracted: a.extracted.clone(),
            meta: a.meta.clone(),
            mode: a.mode.clone(),
            source: a.source.clone(),
            call_id: a.call_id.clone(),
            pages: HashMap::new(),
        });
        Some(id)
    }

    /// Bind the turn's tool files `ids` to its reply `message_id`, as the
    /// DB binds them in the reply's own transaction
    /// (`store::bind_tool_files`).
    pub fn bind_tool_files(&self, thread_id: i64, message_id: i64, ids: &[i64]) {
        self.with_thread(thread_id, |t| {
            for a in t.attachments.iter_mut() {
                if ids.contains(&a.id) && a.message_id.is_none() && !a.is_upload() {
                    a.message_id = Some(message_id);
                }
            }
        });
    }

    /// Bind card action file `id` to message `message_id`, as the DB binds
    /// it (`store::bind_action_file`): `false` when the message is gone.
    pub fn bind_action_file(&self, thread_id: i64, message_id: i64, id: i64) -> bool {
        self.with_thread(thread_id, |t| {
            if !t.messages.iter().any(|m| m.id == message_id) {
                return false;
            }
            match t
                .attachments
                .iter_mut()
                .find(|a| a.id == id && a.message_id.is_none() && !a.is_upload())
            {
                Some(a) => {
                    a.message_id = Some(message_id);
                    true
                }
                None => false,
            }
        })
        .unwrap_or(false)
    }

    /// Drop the tool files `ids` no reply took (`store::drop_tool_files`).
    pub fn drop_tool_files(&self, thread_id: i64, ids: &[i64]) {
        self.with_thread(thread_id, |t| {
            t.attachments
                .retain(|a| !(ids.contains(&a.id) && a.message_id.is_none() && !a.is_upload()))
        });
    }

    /// Attachments `ids` of thread `thread_id` with their bytes, whatever
    /// their source (`store::chat_attachments_by_ids`).
    pub fn attachments_by_ids(&self, thread_id: i64, ids: &[i64]) -> Vec<ChatAttachmentFull> {
        self.with_thread(thread_id, |t| {
            t.attachments
                .iter()
                .filter(|a| ids.contains(&a.id))
                .map(|a| a.full(thread_id, true))
                .collect()
        })
        .unwrap_or_default()
    }

    fn with_attachment<R>(&self, id: i64, f: impl FnOnce(&mut TempAttachment) -> R) -> Option<R> {
        let mut inner = self.lock();
        inner
            .threads
            .values_mut()
            .find_map(|t| t.attachments.iter_mut().find(|a| a.id == id))
            .map(f)
    }

    /// Store text derived after the upload, with its metadata.
    pub fn set_extracted(&self, id: i64, text: &str, meta: &serde_json::Value) {
        self.with_attachment(id, |a| {
            a.extracted = Some(text.to_string());
            a.meta = meta.clone();
        });
    }

    /// A text-class PDF's mode, under the same rules as the DB's.
    pub fn set_mode(&self, id: i64, mode: &str) -> SetModeOutcome {
        self.with_attachment(id, |a| {
            if a.message_id.is_some() || !a.is_upload() {
                SetModeOutcome::Sent
            } else if !store::is_text_pdf(&a.kind, &a.meta) {
                SetModeOutcome::NotTextPdf
            } else {
                a.mode = Some(mode.to_string());
                SetModeOutcome::Set
            }
        })
        .unwrap_or(SetModeOutcome::NotFound)
    }

    pub fn page(&self, id: i64, page: u32) -> Option<Vec<u8>> {
        self.with_attachment(id, |a| a.pages.get(&page).cloned())
            .flatten()
    }

    pub fn put_page(&self, id: i64, page: u32, png: &[u8]) {
        self.with_attachment(id, |a| {
            a.pages.insert(page, png.to_vec());
        });
    }

    /// Every attachment's metadata, each message's in the order it sent them.
    pub fn attachments_meta(&self, thread_id: i64) -> Vec<ChatAttachmentMeta> {
        self.with_thread(thread_id, |t| {
            let mut v: Vec<&TempAttachment> = t
                .attachments
                .iter()
                .filter(|a| a.message_id.is_some() || a.is_upload())
                .collect();
            v.sort_by_key(|a| a.ord);
            v.into_iter().map(|a| a.meta(thread_id)).collect()
        })
        .unwrap_or_default()
    }

    /// Each attachment's `(ord, created_at)`, by id —
    /// `store::chat_attachment_order`.
    pub fn attachment_order(&self, thread_id: i64) -> HashMap<i64, (i64, String)> {
        self.with_thread(thread_id, |t| {
            t.attachments
                .iter()
                .map(|a| (a.id, (a.ord, a.created_at.clone())))
                .collect()
        })
        .unwrap_or_default()
    }

    /// Every sent attachment with its bytes — an image's left out when
    /// `vision` already says the model cannot see it, as the DB query does.
    pub fn sent_attachments(
        &self,
        thread_id: i64,
        vision: Option<bool>,
    ) -> Vec<ChatAttachmentFull> {
        let skip_images = vision == Some(false);
        self.with_thread(thread_id, |t| {
            let mut v: Vec<&TempAttachment> = t
                .attachments
                .iter()
                .filter(|a| a.message_id.is_some() && a.is_upload())
                .collect();
            v.sort_by_key(|a| a.ord);
            v.into_iter()
                .map(|a| a.full(thread_id, !(skip_images && a.kind == "image")))
                .collect()
        })
        .unwrap_or_default()
    }

    /// The drafts among `ids`, in upload order.
    pub fn drafts_by_ids(&self, thread_id: i64, ids: &[i64]) -> Vec<ChatAttachmentMeta> {
        self.with_thread(thread_id, |t| {
            t.attachments
                .iter()
                .filter(|a| a.is_draft() && ids.contains(&a.id))
                .map(|a| a.meta(thread_id))
                .collect()
        })
        .unwrap_or_default()
    }

    /// The thread that holds attachment `id`, without its bytes.
    pub fn attachment_thread(&self, id: i64) -> Option<i64> {
        let inner = self.lock();
        inner
            .threads
            .values()
            .find(|t| t.attachments.iter().any(|a| a.id == id))
            .map(|t| t.thread.id)
    }

    /// One attachment with its bytes, from whichever thread holds it.
    pub fn attachment(&self, id: i64) -> Option<ChatAttachmentFull> {
        let inner = self.lock();
        inner.threads.values().find_map(|t| {
            t.attachments
                .iter()
                .find(|a| a.id == id)
                .map(|a| a.full(t.thread.id, true))
        })
    }

    /// Delete a draft; a sent one is refused, as the DB refuses it.
    pub fn delete_draft(&self, id: i64) -> DeleteAttachmentOutcome {
        let mut inner = self.lock();
        for t in inner.threads.values_mut() {
            if let Some(pos) = t
                .attachments
                .iter()
                .position(|a| a.id == id && (a.message_id.is_some() || a.is_upload()))
            {
                if t.attachments[pos].message_id.is_some() {
                    return DeleteAttachmentOutcome::AlreadySent;
                }
                t.attachments.remove(pos);
                return DeleteAttachmentOutcome::Deleted;
            }
        }
        DeleteAttachmentOutcome::NotFound
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::chat_tree::delete::Take;

    /// A desk started at `micros`, as a gateway started then has it.
    fn started_at(micros: i64) -> TempChats {
        TempChats {
            inner: Mutex::new(Inner::starting_at(micros)),
        }
    }

    #[test]
    fn ids_come_from_one_counter_going_down() {
        let c = started_at(1_000);
        let t = c.create("m", "chat", "");
        assert_eq!(t.id, -1_001);
        let a = c.insert_attachment(
            t.id,
            &NewAttachment::plain("text", "a.txt", "text/plain", b"x"),
        );
        assert_eq!(a, Some(-1_002));
        let m = c.append_message(t.id, "user", "hi", "", None, None, None);
        assert_eq!(m, Some(-1_003));
        assert_eq!(c.create("m", "chat", "").id, -1_004);
    }

    /// A restart: the next run's ids lie below every id the run before gave
    /// out, so a page holding an old id never reaches a new chat with it.
    #[test]
    fn a_restart_never_hands_out_an_id_again() {
        // 2026-11-26 10:00:00 UTC, and the restart 2 s later.
        let first = started_at(1_795_687_200_000_000);
        let old: Vec<i64> = (0..1_000)
            .map(|_| first.create("m", "chat", "").id)
            .collect();
        let lowest_old = *old.iter().min().unwrap();
        let second = started_at(1_795_687_202_000_000);
        let new = second.create("m", "chat", "").id;
        assert!(new < lowest_old, "{new} vs {lowest_old}");
        // The old id is no thread of the new run: keep, write and delete
        // find nothing.
        assert!(second.thread(old[0]).is_none());
        assert!(matches!(
            second.take_for_keep(old[0]),
            TakeForKeep::NotFound
        ));
        assert!(!second.delete(old[0]));
        // The ids still read exactly as JSON numbers.
        assert!(new.unsigned_abs() < 1 << 53);
        // A gateway started now counts from below its start time.
        let now = TempChats::default().create("m", "chat", "").id;
        assert!(now < -1_795_687_200_000_000, "{now}");
    }

    #[test]
    fn a_delete_takes_what_follows_and_the_attachments_of_what_went() {
        let c = TempChats::default();
        let t = c.create("m", "chat", "").id;
        let a1 = c
            .insert_attachment(t, &NewAttachment::plain("text", "1", "text/plain", b"1"))
            .unwrap();
        let u1 = match c.append_user_message(t, "one", &[a1], &[], None).unwrap() {
            SendMessageOutcome::Sent(id) => id,
            SendMessageOutcome::AttachmentNotDraft => panic!("a1 is a draft"),
        };
        let r1 = c
            .append_message(t, "assistant", "r1", "", None, None, None)
            .unwrap();
        let a2 = c
            .insert_attachment(t, &NewAttachment::plain("text", "2", "text/plain", b"2"))
            .unwrap();
        let SendMessageOutcome::Sent(u2) =
            c.append_user_message(t, "two", &[a2], &[], None).unwrap()
        else {
            panic!("a2 is a draft")
        };
        c.append_message(t, "assistant", "r2", "", None, None, None);

        // A delete takes what follows the message with it.
        assert_eq!(
            c.delete_message(t, u2, Take::Following { expect: None })
                .map(|d| d.unwrap().ids.len()),
            Some(2)
        );
        let ids: Vec<i64> = c.messages(t).iter().map(|m| m.id).collect();
        assert_eq!(ids, vec![u1, r1]);
        assert!(c.attachment(a2).is_none(), "u2's file went with it");
        assert!(c.attachment(a1).is_some());
        assert!(c.message(t, u2).is_none());

        assert_eq!(
            c.delete_message(t, u1, Take::Following { expect: Some(1) })
                .map(|d| d.unwrap().ids.len()),
            Some(2)
        );
        assert!(c.messages(t).is_empty());
        assert!(c.attachment(a1).is_none());
    }

    #[test]
    fn a_draft_binds_once_and_a_sent_one_cannot_be_deleted() {
        let c = TempChats::default();
        let t = c.create("m", "chat", "").id;
        let a = c
            .insert_attachment(t, &NewAttachment::plain("text", "f", "text/plain", b"f"))
            .unwrap();
        assert!(matches!(
            c.append_user_message(t, "x", &[a, a], &[], None),
            Some(SendMessageOutcome::AttachmentNotDraft)
        ));
        assert!(c.messages(t).is_empty(), "a refused send writes nothing");
        assert!(matches!(
            c.append_user_message(t, "x", &[a], &[], None),
            Some(SendMessageOutcome::Sent(_))
        ));
        assert!(matches!(
            c.append_user_message(t, "y", &[a], &[], None),
            Some(SendMessageOutcome::AttachmentNotDraft)
        ));
        assert!(matches!(
            c.delete_draft(a),
            DeleteAttachmentOutcome::AlreadySent
        ));
        assert!(matches!(
            c.delete_draft(-99),
            DeleteAttachmentOutcome::NotFound
        ));
    }

    #[test]
    fn keep_takes_uploads_and_bound_files_but_no_unbound_tool_or_action_file() {
        let c = TempChats::default();
        let t = c.create("m", "chat", "").id;
        let upload = c
            .insert_attachment(
                t,
                &NewAttachment::plain("image", "p.png", "image/png", b"p"),
            )
            .unwrap();
        let file = |source: &str| {
            let mut a = NewAttachment::plain("image", "x.png", "image/png", b"x");
            a.source = source.into();
            c.insert_attachment(t, &a).unwrap()
        };
        let (tool, action, bound) = (file("tool"), file("action"), file("action"));
        let Some(SendMessageOutcome::Sent(m)) = c.append_user_message(t, "x", &[upload], &[], None)
        else {
            panic!("sent");
        };
        assert!(c.bind_action_file(t, m, bound));
        let TakeForKeep::Taken(taken) = c.take_for_keep(t) else {
            panic!("taken");
        };
        let kept: Vec<i64> = taken
            .attachments
            .iter()
            .filter_map(TempAttachment::kept)
            .map(|k| k.id)
            .collect();
        assert_eq!(kept, vec![upload, bound]);
        assert!(!kept.contains(&tool) && !kept.contains(&action));
    }

    #[test]
    fn a_temporary_thread_draws_its_seed_once() {
        // WP4 review m8: the temporary store's draw, under its lock.
        let c = TempChats::default();
        let t = c.create("m", "chat", "").id;
        assert_eq!(c.draw_seed(t, 5), Some(5));
        assert_eq!(c.draw_seed(t, 6), Some(5), "the first draw stays");
        assert_eq!(c.draw_seed(-999, 1), None, "no such thread");
    }

    #[test]
    fn a_message_of_another_thread_is_not_found() {
        let c = TempChats::default();
        let t1 = c.create("m", "chat", "").id;
        let t2 = c.create("m", "chat", "").id;
        let m = c
            .append_message(t1, "user", "hi", "", None, None, None)
            .unwrap();
        assert!(c.message(t2, m).is_none());
        assert!(c
            .delete_message(t2, m, Take::Following { expect: None })
            .is_none());
        assert!(c.message(t1, m).is_some());
    }

    /// A spoken reply cut short, its heard part in `content`.
    fn spoken_reply() -> ChatReply {
        ChatReply {
            content: "heard".into(),
            voice: Some(MessageVoice {
                via: store::VIA_REALTIME.into(),
                tts: Some("tts".into()),
                unheard: Some("not heard".into()),
                timing: Some(store::VoiceTiming::default()),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    /// Temp parity with the DB (chat-voice §3): an edit keeps what the
    /// handler hands it (the reply's voice without unheard and timing), a
    /// continue clears the unheard rest and keeps the timing.
    #[test]
    fn a_spoken_reply_edits_and_continues_as_the_db_does() {
        let c = TempChats::default();
        let t = c.create("m", "chat", "").id;
        let r = c
            .append_reply_by(t, &spoken_reply(), &crate::store::Decider::gateway())
            .unwrap();
        let edited = c.message(t, r).unwrap().voice.map(MessageVoice::edited);
        assert!(c.update_message(
            t,
            r,
            &ChatMessageUpdate {
                content: "edited".into(),
                voice: edited,
                ..Default::default()
            }
        ));
        let v = c.message(t, r).unwrap().voice.unwrap();
        assert_eq!(
            (v.unheard, v.timing, v.tts.as_deref()),
            (None, None, Some("tts"))
        );

        let r = c
            .append_reply_by(t, &spoken_reply(), &crate::store::Decider::gateway())
            .unwrap();
        let saved = c.continue_reply(
            t,
            r,
            "heard",
            &ChatReply {
                content: "heard and more".into(),
                ..Default::default()
            },
        );
        assert_eq!(saved, ContinueSave::Saved);
        let v = c.message(t, r).unwrap().voice.unwrap();
        assert_eq!(v.unheard, None);
        assert!(v.timing.is_some());
    }

    #[test]
    fn a_dictated_message_rewritten_with_other_text_is_a_typed_turn() {
        let c = TempChats::default();
        let t = c.create("m", "chat", "").id;
        let dictated = MessageVoice {
            via: store::VIA_DICTATION.into(),
            ..Default::default()
        };
        let Some(SendMessageOutcome::Sent(u)) =
            c.append_user_message(t, "spoken", &[], &[], Some(&dictated))
        else {
            panic!("sent")
        };
        assert!(c.rewrite_user_message(t, u, "spoken", &[], None));
        assert!(c.message(t, u).unwrap().voice.is_some(), "unchanged text");
        assert!(c.rewrite_user_message(t, u, "typed", &[], None));
        assert_eq!(c.message(t, u).unwrap().voice, None);
    }

    /// A settings write keeps the seed held when it lands unless it names
    /// one (chat-voice §2.2).
    #[test]
    fn a_settings_write_keeps_a_seed_drawn_meanwhile() {
        let c = TempChats::default();
        let read = c.create("m", "chat", "");
        // Drawn after the handler's read.
        let mut drawn = read.clone();
        drawn.voice.seed = Some(7);
        assert!(c
            .update_settings(
                &drawn,
                SeedWrite::AsGiven,
                crate::store::AdminThreads::Shown
            )
            .is_some());
        let mut stale = read.clone();
        stale.voice.voice = Some("alba".into());
        let held = c
            .update_settings(&stale, SeedWrite::Keep, crate::store::AdminThreads::Shown)
            .unwrap()
            .voice;
        assert_eq!((held.voice.as_deref(), held.seed), (Some("alba"), Some(7)));
        assert_eq!(c.thread(read.id).unwrap().voice, held);
        let cleared = c
            .update_settings(
                &stale,
                SeedWrite::AsGiven,
                crate::store::AdminThreads::Shown,
            )
            .unwrap()
            .voice;
        assert_eq!(cleared.seed, None);
        assert!(c
            .update_settings(
                &ChatThread::default(),
                SeedWrite::Keep,
                crate::store::AdminThreads::Shown
            )
            .is_none());
    }

    /// Review W6-12 (W5-2's backstop): a writer that does not see Admin
    /// Chat — a device — writes nothing over a temporary thread that drives
    /// the self-admin plane when the write lands, whatever it read before;
    /// the owner's write goes through.
    #[test]
    fn a_hidden_writer_cannot_write_over_an_attach() {
        use crate::store::{AdminThreads, ThreadMcp};
        let c = TempChats::default();
        let read = c.create("m", "chat", "");
        // The owner attaches the toolset after the device's read.
        let mut attached = read.clone();
        attached.mcp_tools = vec![ThreadMcp {
            server_label: "lmgw".into(),
            allowed_tools: None,
            require_approval: None,
        }];
        let w = c
            .update_settings(&attached, SeedWrite::Keep, AdminThreads::Shown)
            .unwrap();
        assert_eq!((w.level_before, w.level_after), (0, 1));
        // The device's stale copy lands: refused, nothing written.
        let mut stale = read.clone();
        stale.system_prompt = "from the device".into();
        assert!(c
            .update_settings(&stale, SeedWrite::Keep, AdminThreads::Hidden)
            .is_none());
        let now = c.thread(read.id).unwrap();
        assert!(now.drives_self_admin(), "the attach stands");
        assert_ne!(now.system_prompt, "from the device");
        // The owner's own write over it lands.
        let w = c
            .update_settings(&stale, SeedWrite::Keep, AdminThreads::Shown)
            .unwrap();
        assert_eq!((w.level_before, w.level_after), (1, 0));
        // A device's write over a plain thread lands too.
        assert!(c
            .update_settings(&read, SeedWrite::Keep, AdminThreads::Hidden)
            .is_some());
    }
}
