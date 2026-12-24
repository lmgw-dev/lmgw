//! Message actions (chat-complete §3): Copy, Edit, Delete, Regenerate and
//! Continue, under every message.
//!
//! The page shows the conversation's chosen line. A delete and an edit and
//! resend delete what they cut, server-side and here. A regenerate deletes
//! nothing: the server keeps the earlier answer, with what followed it, as
//! an earlier version, and the page shows the line as it reads with the new
//! answer. The transcript is cut only once the server has accepted the
//! action (its first stream frame), so a refusal leaves everything as it
//! was.

use std::rc::Rc;

use leptos::prelude::*;
use leptos::task::spawn_local;
use lmgw_api_types::chat::ContinueState;
use lmgw_api_types::chat_threads::ReplyEdited;
use serde_json::{json, Value};

use super::chat::{
    composer_if_lost, fit_text, in_owner, new_msg, scroll_down, DeleteDone, Msg, MsgRow,
    ThreadDetail,
};
use super::chat_approvals::{self, Verdicts};
use super::chat_knowledge::KbDraftChips;
use super::chat_reply::answer_note;
use super::chat_turn::{run_turn, Turn, TurnEnv};
use lmgw_api_types::chat_threads::TurnEnd;
use lmgw_ui_kit::http::{Body, Request};
use lmgw_ui_kit::widgets::{focus_later, use_toasts, Ico, Icon};

// ---------------------------------------------------------------------------
// Pure helpers over the message list
// ---------------------------------------------------------------------------

/// Cut the list the way the server cuts for an edit and resend of the user
/// message at `idx`: everything after it goes but the late task results
/// (`is_result`), which stay after it in their order.
pub(super) fn cut_for_resend<T>(v: &mut Vec<T>, idx: usize, is_result: impl Fn(&T) -> bool) {
    let mut i = 0;
    v.retain(|m| {
        let keep = i <= idx || is_result(m);
        i += 1;
        keep
    });
}

/// Cut the list to the line the server reads while a regenerate of the
/// message at `idx` streams its new answer (pushed after it): before a
/// reply, which steps aside with what follows it; for a user message (or a
/// task result), after the run of messages that follow it before any answer
/// (`is_answer`), since the new answer hangs beside that run's answer and
/// the model reads the whole run (`chat_tree::answer_point`). Two quick
/// sends left `U U R`: a regenerate of the first `U` keeps both.
pub(super) fn cut_for_regenerate<T>(v: &mut Vec<T>, idx: usize, is_answer: impl Fn(&T) -> bool) {
    let Some(m) = v.get(idx) else {
        return;
    };
    let end = if is_answer(m) {
        idx
    } else {
        v[idx..]
            .iter()
            .position(&is_answer)
            .map_or(v.len(), |k| idx + k)
    };
    v.truncate(end);
}

/// "1 message" / "4 messages".
fn messages(n: usize) -> String {
    lmgw_ui_kit::fmt::count_of(n, "messages")
}

/// The note under a user message being edited: what Save & send deletes
/// (`deletes`, everything under it but late task results, `hidden` of them
/// earlier answers kept aside that are not shown) and how many of those
/// results stay after it (`stays`); `None` when nothing goes.
pub(super) fn resend_text(deletes: usize, stays: usize, hidden: usize) -> Option<String> {
    if deletes == 0 {
        return None;
    }
    let unseen = match hidden {
        0 => String::new(),
        h => format!(", {}", super::chat::not_shown(h)),
    };
    Some(match stays {
        0 => format!(
            "Saving deletes everything after it ({}{unseen}).",
            messages(deletes)
        ),
        1 => format!(
            "Saving deletes {} after it{unseen}. The task result stays.",
            messages(deletes)
        ),
        k => format!(
            "Saving deletes {} after it{unseen}. The {k} task results stay.",
            messages(deletes)
        ),
    })
}

/// Regenerate's tooltip on a user message (`is_user`) or a reply, `heard`
/// when the model heard the turn as audio (it answers from the transcript
/// again): it says what happens to the answer it replaces.
pub(super) fn regenerate_tip(is_user: bool, heard: bool) -> &'static str {
    match (is_user, heard) {
        (true, false) => {
            "Answer this message again — the earlier answer and what follows it are kept as an \
             earlier version"
        }
        (true, true) => {
            "Answer this message again from its transcript (the audio is not kept) — the earlier \
             answer and what follows it are kept as an earlier version"
        }
        (false, false) => {
            "Answer again — this answer and what follows it are kept as an earlier version"
        }
        (false, true) => {
            "Answer again from the transcript (the audio is not kept) — this answer and what \
             follows it are kept as an earlier version"
        }
    }
}

// ---------------------------------------------------------------------------
// Orchestration
// ---------------------------------------------------------------------------

/// What the page hands the message actions besides the callbacks.
#[derive(Clone, Copy)]
pub(super) struct ActionEnv {
    pub turn: TurnEnv,
    pub owner: StoredValue<WeakOwner>,
    pub next_key: StoredValue<u64>,
    /// Re-read the thread list (an action bumps the thread's `updated_at`).
    pub refresh: Callback<()>,
    /// Messages made from stored rows under the page's owner, and the
    /// transcript loaded afresh from them.
    pub make: Callback<Vec<MsgRow>, Vec<Msg>>,
    pub load: Callback<Vec<MsgRow>>,
}

impl ActionEnv {
    fn alloc_key(&self) -> u64 {
        let k = self.next_key.get_value();
        self.next_key.set_value(k + 1);
        k
    }

    pub(super) fn busy(&self) -> bool {
        self.turn.streaming.get_untracked().is_some()
    }

    /// The open thread, and the position and stored id of the message `key`.
    pub(super) fn locate(&self, key: u64) -> Option<(i64, usize, i64, Msg)> {
        let tid = self.turn.current_id.get_untracked()?;
        let (idx, m) = self.turn.msgs.with_untracked(|v| {
            v.iter()
                .position(|m| m.key == key)
                .map(|i| (i, v[i].clone()))
        })?;
        match m.db_id.get_untracked() {
            Some(id) => Some((tid, idx, id, m)),
            None => {
                self.turn
                    .toasts
                    .warn("This message is not stored yet — reload the conversation");
                None
            }
        }
    }

    fn msg_url(tid: i64, mid: i64, action: &str) -> String {
        format!("/chat/api/threads/{tid}/messages/{mid}/{action}")
    }

    /// A fresh assistant bubble under the page's owner.
    pub(super) fn new_reply(&self) -> Option<Msg> {
        in_owner(self.owner, || {
            new_msg(self.alloc_key(), "assistant", String::new())
        })
    }

    /// Once a turn is over: the thread's `continue` verdict and the stored
    /// ids of bubbles that were only optimistic, read back from the server.
    /// `refresh_last` also re-reads the last message's text (a continuation
    /// that failed leaves the stored reply as it was).
    pub fn resync(&self, tid: i64, refresh_last: bool) {
        let env = *self;
        env.turn.scope.spawn(async move {
            let Ok(d) = env
                .turn
                .http
                .get::<ThreadDetail>(format!("/chat/api/threads/{tid}"))
                .await
            else {
                return;
            };
            if env.turn.current_id.get_untracked() != Some(tid) {
                return;
            }
            env.turn.current.update(|c| {
                if let Some(t) = c.as_mut().filter(|t| t.id == tid) {
                    t.cont = d.thread.cont.clone();
                }
            });
            // Only when the list is the same shape: a turn in flight (or a
            // thread reopened meanwhile) makes positions meaningless.
            if env.turn.streaming.get_untracked().is_some() {
                return;
            }
            env.turn.msgs.with_untracked(|v| {
                // A reply the server refused to store is a bubble with no row:
                // the stored rows are compared without it.
                let v: Vec<&Msg> = v.iter().filter(|m| !m.unsaved.get_untracked()).collect();
                if v.len() != d.messages.len() {
                    return;
                }
                let last = v.len().saturating_sub(1);
                let mut answering = None;
                for (i, (m, r)) in v.iter().zip(&d.messages).enumerate() {
                    if m.role != r.role {
                        return;
                    }
                    m.db_id.set(Some(r.id));
                    if m.following.get_untracked() != r.following {
                        m.following.set(r.following);
                    }
                    if m.resend_deletes.get_untracked() != r.resend_deletes {
                        m.resend_deletes.set(r.resend_deletes);
                    }
                    // A regenerate's new answer is one of several now: its
                    // pager reads "n / n".
                    if m.variants.with_untracked(|x| *x != r.variants) {
                        m.variants.set(r.variants.clone());
                    }
                    // What the server stored for knowledge wins over what the
                    // live stream showed, once there is any.
                    if r.role == "user" {
                        answering = r.context.as_ref();
                        if m.kb_refs.with_untracked(|k| *k != r.kb_refs) {
                            m.kb_refs.set(r.kb_refs.clone());
                        }
                    } else if let Some(c) = answering {
                        if m.context.with_untracked(Option::is_none) {
                            m.context.set(Some(c.clone()));
                        }
                    }
                    if refresh_last && i == last {
                        if r.role == "assistant" {
                            // A resumed turn's calls, and the decisions made
                            // on a gated reply, change its cards.
                            let fresh = in_owner(env.owner, || {
                                chat_approvals::cards_of(
                                    r.ir_messages.as_deref().unwrap_or("[]"),
                                    &r.pending_approvals,
                                )
                            });
                            if let Some(fresh) = fresh {
                                chat_approvals::merge_cards(m.tools, fresh);
                            }
                        }
                        m.content.set(r.content.clone());
                        m.reasoning.set(r.reasoning.clone());
                        m.tokens.set(match (r.prompt_tokens, r.completion_tokens) {
                            (Some(p), Some(c)) => Some((p, c)),
                            _ => None,
                        });
                    }
                    if r.role == "assistant" {
                        m.model.set(r.model.clone());
                        m.answered_by.set(r.answered_by.clone());
                        m.images_note.set(r.images_note.clone());
                        m.notices.set(r.notices.clone());
                    }
                    if m.voice.with_untracked(|v| *v != r.voice) {
                        m.voice.set(r.voice.clone());
                    }
                    if m.origin.with_untracked(|o| *o != r.origin) {
                        m.origin.set(r.origin.clone());
                    }
                }
            });
        });
    }

    /// Delete a message with everything under it, `expect` the number of
    /// messages under it the question named (`msg_delete`): when another
    /// number is under it now, the server deletes nothing and `done` hears
    /// the new number. Deleted, the view drops every message the answer's
    /// `ids` names; when the deleted reply was the chosen one of several
    /// answers, the one the server chose in its place takes it, with what
    /// follows that one.
    pub fn delete(&self, key: u64, expect: u32, done: Callback<DeleteDone>) {
        if self.busy() {
            done.run(DeleteDone::Failed(
                "A reply is streaming: wait for it or stop it".to_string(),
            ));
            return;
        }
        let Some((tid, idx, mid, _)) = self.locate(key) else {
            done.run(DeleteDone::Failed(
                "This message is not stored yet".to_string(),
            ));
            return;
        };
        let env = *self;
        let body = json!({ "expect": expect });
        // The message before it, which takes the focus after.
        let before = env
            .turn
            .msgs
            .with_untracked(|v| idx.checked_sub(1).and_then(|i| v.get(i)).map(|m| m.key));
        // A read of the thread out now may answer with the message still
        // there (`chat_sync`).
        env.turn.own.bump();
        env.turn.scope.spawn(async move {
            match delete_answer(env, Self::msg_url(tid, mid, "delete"), &body).await {
                Err(Deleted::Changed { following, message }) => {
                    done.run(DeleteDone::Changed { following, message })
                }
                Err(Deleted::Failed(e)) => done.run(DeleteDone::Failed(e)),
                Ok(answer) => {
                    env.turn.own.bump();
                    let gone: Vec<i64> = answer["ids"]
                        .as_array()
                        .map(|ids| ids.iter().filter_map(Value::as_i64).collect())
                        .unwrap_or_default();
                    let heir = answer["chosen"].as_i64();
                    if env.turn.current_id.get_untracked() == Some(tid) {
                        match heir {
                            // Its sibling takes its place, with what follows it.
                            Some(heir) => env.take_heir(tid, key, heir).await,
                            None => env.turn.msgs.update(|v| {
                                v.retain(|m| {
                                    m.key != key
                                        && !m
                                            .db_id
                                            .get_untracked()
                                            .is_some_and(|id| gone.contains(&id))
                                })
                            }),
                        }
                    }
                    done.run(DeleteDone::Gone { before });
                    env.resync(tid, false);
                    env.refresh.run(());
                }
            }
        });
    }

    /// The deleted reply `key`'s place goes to answer `heir`: the
    /// conversation read again, spliced in at the reply.
    async fn take_heir(&self, tid: i64, key: u64, heir: i64) {
        let got = self
            .turn
            .http
            .get::<ThreadDetail>(format!("/chat/api/threads/{tid}"))
            .await;
        match got {
            Ok(d) if self.turn.current_id.get_untracked() == Some(tid) => {
                self.turn.own.bump();
                self.take_line(key, heir, d);
            }
            Ok(_) => {}
            Err(e) => self.turn.toasts.err_for("Reading the conversation", e),
        }
    }

    /// Edit an assistant reply in place — no resend. The server clears what
    /// no longer describes the text (thinking, token counts, tool record).
    pub fn edit_assistant(&self, key: u64, text: String, done: Rc<dyn Fn(bool)>) {
        if self.busy() {
            done(false);
            return;
        }
        let Some((tid, _, mid, m)) = self.locate(key) else {
            done(false);
            return;
        };
        let env = *self;
        // A read of the thread out now may answer with the old text
        // (`chat_sync`).
        env.turn.own.bump();
        env.turn.scope.spawn(async move {
            let res = env
                .turn
                .http
                .post::<ReplyEdited, _>(
                    Self::msg_url(tid, mid, "edit"),
                    &json!({ "content": text }),
                )
                .await;
            match res {
                Ok(edited) => {
                    env.turn.own.bump();
                    m.content.set(edited.message.content);
                    m.reasoning.set(String::new());
                    m.tokens.set(None);
                    m.tools.set(Vec::new());
                    env.resync(tid, false);
                    env.refresh.run(());
                    done(true);
                }
                Err(e) => {
                    env.turn.toasts.err_for("Saving the edit", e);
                    done(false);
                }
            }
        });
    }

    /// Edit a user message and send it again: everything after it is deleted
    /// but late task results, and the reply streams anew. `done(true)` when the server took it.
    pub fn edit_user(&self, key: u64, text: String, kb_refs: Vec<i64>, done: Rc<dyn Fn(bool)>) {
        if self.busy() {
            done(false);
            return;
        }
        let Some((tid, idx, mid, m)) = self.locate(key) else {
            done(false);
            return;
        };
        let Some(reply) = self.new_reply() else {
            done(false);
            return;
        };
        let env = *self;
        let (accept_done, refuse_done) = (done.clone(), done);
        let (accept_text, accept_reply, accept_msg) = (text.clone(), reply.clone(), m.clone());
        let accept_kb = kb_refs.clone();
        // Where the edit is written from; none keeps the message's own
        // (chat-plane design §9.10).
        let written_from = env.turn.origin.now();
        let mut body = json!({ "content": text, "kb_refs": kb_refs });
        if let Some(o) = &written_from {
            body["origin"] = json!(o);
        }
        let turn = Turn {
            tid,
            url: Self::msg_url(tid, mid, "edit"),
            body,
            target: reply,
            continuing: false,
            what: "Sending the edit",
            inline: false,
        };
        let user_db = m.db_id;
        spawn_local(async move {
            let end = run_turn(
                env.turn,
                turn,
                move |id| user_db.set(Some(id)),
                move || {
                    // Accepted: the text is replaced and the later bubbles go.
                    // A dictated message whose text changed is typed now
                    // (chat-voice §3).
                    if accept_msg.content.with_untracked(|c| *c != accept_text) {
                        accept_msg.voice.set(None);
                    }
                    accept_msg.content.set(accept_text.clone());
                    accept_msg.kb_refs.set(accept_kb.clone());
                    if let Some(o) = &written_from {
                        accept_msg.origin.set(Some(o.clone()));
                    }
                    // Runs under `spawn_local`, not the page scope: a task dropped with the page
                    // would cancel the fetch and the server would save a truncated
                    // reply. So the task outlives the page and a left page has no
                    // signals left — hence the `try_` reads and `scope.alive()`.
                    if env.turn.current_id.try_get_untracked().flatten() == Some(tid) {
                        env.turn.msgs.update(|v| {
                            cut_for_resend(v, idx, |m| m.role == "tool");
                            v.push(accept_reply.clone());
                        });
                        scroll_down(true);
                    }
                    accept_done(true);
                    // Save & send: the composer takes the keys (the
                    // message's own actions wait for the reply).
                    composer_if_lost();
                },
            )
            .await;
            if end.refused {
                refuse_done(false);
            }
            if env.turn.scope.alive() {
                env.resync(tid, false);
                env.refresh.run(());
            }
        });
    }

    /// Answer again: the new answer goes beside the answer it replaces,
    /// which the server keeps, with what followed it, as an earlier version.
    pub fn regenerate(&self, key: u64) {
        if self.busy() {
            return;
        }
        let Some((tid, idx, mid, m)) = self.locate(key) else {
            return;
        };
        let is_user = m.role == "user";
        let Some(reply) = self.new_reply() else {
            return;
        };
        let env = *self;
        let accept_reply = reply.clone();
        let turn = Turn {
            tid,
            url: Self::msg_url(tid, mid, "regenerate"),
            body: json!({}),
            target: reply,
            continuing: false,
            what: "Answering again",
            inline: false,
        };
        let user_db = m.db_id;
        // The pressed button goes with the reply it answers again.
        composer_if_lost();
        spawn_local(async move {
            run_turn(
                env.turn,
                turn,
                move |id| {
                    if is_user {
                        user_db.set(Some(id));
                    }
                },
                move || {
                    // Runs under `spawn_local`, not the page scope: a task dropped with the page
                    // would cancel the fetch and the server would save a truncated
                    // reply. So the task outlives the page and a left page has no
                    // signals left — hence the `try_` reads and `scope.alive()`.
                    if env.turn.current_id.try_get_untracked().flatten() == Some(tid) {
                        env.turn.msgs.update(|v| {
                            cut_for_regenerate(v, idx, |m| m.role == "assistant");
                            v.push(accept_reply.clone());
                        });
                        scroll_down(true);
                    }
                },
            )
            .await;
            if env.turn.scope.alive() {
                env.resync(tid, false);
                env.refresh.run(());
            }
        });
    }

    /// The model continues the last reply, in the same bubble.
    pub fn resume(&self) {
        if self.busy() {
            return;
        }
        let Some(tid) = self.turn.current_id.get_untracked() else {
            return;
        };
        let Some(target) = self
            .turn
            .msgs
            .with_untracked(|v| v.last().filter(|m| m.role == "assistant").cloned())
        else {
            return;
        };
        let env = *self;
        let content = target.content;
        let turn = Turn {
            tid,
            url: format!("/chat/api/threads/{tid}/continue"),
            body: json!({}),
            target,
            continuing: true,
            what: "Continuing",
            inline: false,
        };
        // The server prefills with the reply's trailing whitespace trimmed and
        // stores it that way; the bubble follows before the new text lands, so
        // it shows what is stored.
        content.update(|c| c.truncate(c.trim_end().len()));
        scroll_down(true);
        spawn_local(async move {
            let _ = run_turn(env.turn, turn, |_| {}, || {}).await;
            if env.turn.scope.alive() {
                // Re-read the reply either way: the stored text is the truth
                // (after a failed or refused continuation it is what it was,
                // after a good one it is the trimmed prefill plus the new
                // text).
                env.resync(tid, true);
                env.refresh.run(());
            }
        });
    }
}

/// A delete the server did not do.
enum Deleted {
    /// `409 following_changed`: another number of messages is under it now
    /// (`following`); the server's sentence says so.
    Changed {
        following: u32,
        message: String,
    },
    Failed(String),
}

/// POST a message delete and read its answer: the JSON of a delete done, or
/// why it was not done.
async fn delete_answer(env: ActionEnv, url: String, body: &Value) -> Result<Value, Deleted> {
    let req = Request::post(url).body(Body::json(body).map_err(Deleted::Failed)?);
    let resp = env
        .turn
        .http
        .send(req)
        .await
        .map_err(|e| Deleted::Failed(e.to_string()))?;
    if resp.ok() {
        let text = resp.text().await.map_err(Deleted::Failed)?;
        return serde_json::from_str(&text).map_err(|e| Deleted::Failed(e.to_string()));
    }
    if resp.status != 409 {
        return Err(Deleted::Failed(resp.refusal().await.to_string()));
    }
    let text = resp.text().await.unwrap_or_default();
    let refused: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    match refused["following"].as_u64() {
        Some(n) if refused["code"] == "following_changed" => Err(Deleted::Changed {
            following: n as u32,
            message: refused["message"].as_str().unwrap_or_default().to_string(),
        }),
        _ => Err(Deleted::Failed(
            lmgw_ui_kit::http::parse_error_body(409, &text).message,
        )),
    }
}

// ---------------------------------------------------------------------------
// The action row and the in-place editor
// ---------------------------------------------------------------------------

/// A request to save an edited message: the text, and how to tell the editor
/// whether the server took it (`true` closes it, `false` keeps it open).
pub(super) struct EditReq {
    pub key: u64,
    pub text: String,
    /// A user message's own knowledge bases, as the editor left them.
    pub kb_refs: Vec<i64>,
    pub done: Rc<dyn Fn(bool)>,
}

/// What a message row needs to offer its actions.
#[derive(Clone, Copy)]
pub(super) struct MsgOps {
    pub msgs: RwSignal<Vec<Msg>>,
    /// Any reply is streaming — every action waits.
    pub busy: Signal<bool>,
    pub cont: Signal<Option<ContinueState>>,
    pub regenerate: Callback<u64>,
    pub edit: Callback<EditReq>,
    pub resume: Callback<()>,
    /// Ask whether to delete the message (`msg_delete`'s one dialog).
    pub delete: Callback<u64>,
    /// Show another answer (`variants`): the reply's key and the answer's id.
    pub switch: Callback<(u64, i64)>,
    /// A new conversation on the open one's model (a failed turn's way out
    /// when the conversation no longer fits its model).
    pub new_conversation: Callback<()>,
    /// Verdicts for the calls a reply waits on (`chat_approvals`).
    pub decide: Callback<Verdicts>,
    /// The model the open thread's header shows: a reply's meta line names
    /// its model only when it is another one.
    pub thread_model: Signal<String>,
    /// That model's context, for a reply that ran out of room (`msg_end`).
    pub ctx_max: Signal<Option<i64>>,
    /// Whether the stats row shows the latest reply's timings; its token
    /// count opens and folds them while the row shows (`has_stats`).
    pub timings: RwSignal<bool>,
    pub has_stats: Signal<bool>,
}

/// Where the choice to show the latest reply's timings is kept
/// (`lmgw.ui.chat.stats.open`).
pub(super) const TIMINGS_PREF: &str = "chat.stats.open";

/// The row under a message: shown on hover or focus (always on a narrow
/// pane), never while its own reply streams. `edit_btn` is its Edit
/// button, where the focus goes back when the editor closes.
#[component]
pub(super) fn MsgActions(
    m: Msg,
    ops: MsgOps,
    editing: RwSignal<bool>,
    edit_btn: NodeRef<leptos::html::Button>,
) -> impl IntoView {
    let toasts = use_toasts();
    let key = m.key;
    let is_user = m.role == "user";
    // A late MCP task result (`chat_tasks`): the server's words, not a
    // turn — it is copied or deleted, never edited, answered again or read
    // aloud.
    let is_result = m.role == "tool";
    let content = m.content;
    let db_id = m.db_id;
    let own_streaming = m.streaming;
    let unsaved = m.unsaved;
    let m_voice = m.voice;
    let (tokens, model, answered_by) = (m.tokens, m.model, m.answered_by);
    let end = m.end;
    // When it was written, as a tooltip: the stored time, else (a live
    // message not stored yet) when it showed here.
    let created_at = m.created_at;
    let shown_at = js_sys::Date::now() / 1000.0;
    let when = move || match created_at.get() {
        Some(at) => lmgw_ui_kit::fmt::log_time(&at).when,
        None => lmgw_ui_kit::fmt::local_datetime(shown_at),
    };
    // A turn that failed before any answer has no text to copy, edit, read
    // aloud or continue: it is answered again or deleted (`msg_end`), and
    // it is never sent back to the model.
    let failed = Memo::new(move |_| end.get() == Some(TurnEnd::Failed));
    let stopped = Memo::new(move |_| end.get() == Some(TurnEnd::Stopped));
    let off = Signal::derive(move || ops.busy.get() || db_id.get().is_none() || editing.get());
    let off_title = move |what: &'static str| {
        move || {
            if ops.busy.get() {
                "A reply is streaming: wait for it or stop it".to_string()
            } else if db_id.get().is_none() {
                "Not stored yet: reload the conversation".to_string()
            } else {
                what.to_string()
            }
        }
    };
    let is_last = Memo::new(move |_| ops.msgs.with(|v| v.last().is_some_and(|l| l.key == key)));
    // The latest reply's token count opens its timings in the stats row.
    let opens_timings = Memo::new(move |_| {
        ops.has_stats.get()
            && ops.msgs.with(|v| {
                v.iter()
                    .rev()
                    .find(|m| m.role == "assistant")
                    .is_some_and(|m| m.key == key)
            })
    });
    let can_continue = Memo::new(move |_| {
        !is_user
            && !is_result
            && !failed.get()
            && is_last.get()
            && ops.cont.with(|c| c.as_ref().is_some_and(|c| c.ok))
    });

    view! {
        <Show when=move || !own_streaming.get()>
            <div
                class="msg-actions"
                role="toolbar"
                aria-label="Message actions"
                title=move || is_user.then(when)
            >
                <Show when=move || !failed.get()>
                <button
                    type="button"
                    class="msg-act"
                    title="Copy the message (markdown source)"
                    aria-label="Copy"
                    on:click=move |_| {
                        lmgw_ui_kit::widgets::copy_secret(
                            &content.get_untracked(),
                            toasts,
                            "Message copied".to_string(),
                        )
                    }
                >
                    <Icon ico=Ico::Copy/>
                </button>
                </Show>
                // A reply that was never stored has no row to edit, answer again,
                // continue or delete: Copy is all it has.
                <Show when=move || !unsaved.get()>
                // Read aloud waits until a text-to-speech model resolves.
                {(!is_user && !is_result).then(|| {
                    let speaks = super::chat_voice::speech_resolves("tts");
                    view! {
                        <Show when=move || !failed.get() && speaks.get()>
                            <super::chat_voice::SpeakerButton key=key db_id=db_id editing=editing/>
                        </Show>
                    }
                })}
                <Show when=move || !is_result && !failed.get()>
                <button
                    type="button"
                    node_ref=edit_btn
                    class="msg-act"
                    title=off_title(
                        if is_user {
                            "Edit and send again — deletes the messages after it"
                        } else {
                            "Edit this reply in place"
                        },
                    )
                    aria-label="Edit"
                    disabled=move || off.get()
                    on:click=move |_| editing.set(true)
                >
                    <Icon ico=Ico::Edit/>
                </button>
                </Show>
                // On a reply and on a user message: the model answers it
                // again, and the server keeps the answer it replaces, with
                // what followed it, as an earlier version. Nothing is lost,
                // so it asks nothing first. A failed turn's block has its
                // one "Answer again" (`msg_end`).
                {(!is_result).then(|| {
                    // A voice turn the model heard as audio is answered
                    // again from its transcript (voice-audio-input §3.4).
                    let heard = move || m_voice.with(|v| v.as_ref().is_some_and(|v| v.heard_as_audio()));
                    let tip = move || off_title(regenerate_tip(is_user, heard()))();
                    view! {
                        <Show when=move || !failed.get()>
                        <button
                            type="button"
                            class="msg-act"
                            title=tip
                            aria-label="Regenerate"
                            disabled=move || off.get()
                            on:click=move |_| ops.regenerate.run(key)
                        >
                            <Icon ico=Ico::Refresh/>
                        </button>
                        </Show>
                    }
                })}
                <Show when=move || can_continue.get()>
                    <button
                        type="button"
                        class="msg-act"
                        title=off_title("Let the model carry on from where this reply ends")
                        aria-label="Continue"
                        disabled=move || off.get()
                        on:click=move |_| ops.resume.run(())
                    >
                        <Icon ico=Ico::Continue/>
                    </button>
                </Show>
                // The one delete dialog asks first (`msg_delete`).
                <button
                    type="button"
                    class="msg-act"
                    title=off_title("Delete this message and what follows it")
                    aria-label="Delete"
                    aria-haspopup="dialog"
                    disabled=move || off.get()
                    on:click=move |_| ops.delete.run(key)
                >
                    <Icon ico=Ico::Trash/>
                </button>
                </Show>
                // One of several answers to its message: the pager between
                // them (`variants`).
                {(!is_result).then(|| {
                    let pager_off = Signal::derive(move || {
                        ops.busy
                            .get()
                            .then(|| "A reply is streaming: wait for it or stop it".to_string())
                    });
                    view! { <super::chat::VariantPager m=m.clone() ops=ops off=pager_off/> }
                })}
                // A reply's tokens, "Stopped" when it was stopped, and, when it
                // is not the thread's own, its model: one dim text at the
                // row's right end.
                {(!is_user && !is_result).then(|| view! {
                    <span class="msg-meta dim" title=when>
                        {move || stopped.get().then_some("Stopped")}
                        {move || {
                            tokens.get().map(|(p, c)| {
                                let sep = if stopped.get() { " · " } else { "" };
                                let words = format!(
                                    "{} → {} tokens",
                                    lmgw_ui_kit::fmt::grouped(p.max(0) as u64),
                                    lmgw_ui_kit::fmt::grouped(c.max(0) as u64)
                                );
                                if opens_timings.get() {
                                    let open = ops.timings;
                                    view! {
                                        {sep}
                                        <button
                                            type="button"
                                            class="msg-tokens"
                                            aria-expanded=move || open.get().to_string()
                                            aria-controls="chat-timings"
                                            title=move || {
                                                if open.get() {
                                                    "Hide the reply's timings"
                                                } else {
                                                    "Show the reply's timings"
                                                }
                                            }
                                            on:click=move |_| {
                                                open.update(|o| *o = !*o);
                                            }
                                        >
                                            {words}
                                        </button>
                                    }
                                        .into_any()
                                } else {
                                    format!("{sep}{words}").into_any()
                                }
                            })
                        }}
                        {move || {
                            let note = answer_note(
                                model.get().as_deref(),
                                answered_by.get().as_deref(),
                                &ops.thread_model.get(),
                            );
                            let sep = (tokens.get().is_some() || stopped.get()) && note.is_some();
                            note.map(|l| view! {
                                {sep.then_some(" · ")}
                                <span class="msg-answered-by">{l}</span>
                            })
                        }}
                    </span>
                })}
            </div>
        </Show>
    }
}

/// The message opened for editing in place: a textarea with Save and Cancel,
/// as tall as its text up to a cap (chat.css), then scrolling. Ctrl+Enter
/// saves, Esc cancels; closed, the focus goes back to the message's Edit
/// button (`edit_btn`), or after Save & send to the composer.
#[component]
pub(super) fn MsgEditor(
    m: Msg,
    ops: MsgOps,
    editing: RwSignal<bool>,
    edit_btn: NodeRef<leptos::html::Button>,
) -> impl IntoView {
    let key = m.key;
    let is_user = m.role == "user";
    let draft = RwSignal::new(m.content.get_untracked());
    let kbs = RwSignal::new(m.kb_refs.get_untracked());
    let saving = RwSignal::new(false);
    let ta: NodeRef<leptos::html::Textarea> = NodeRef::new();
    Effect::new(move |_| {
        if let Some(el) = ta.get() {
            let _ = el.focus();
            // Once it is laid out: measured before, its text has no height.
            request_animation_frame(move || {
                if let Some(el) = ta.try_get_untracked().flatten() {
                    fit_text(&el);
                }
            });
        }
    });
    let close = move || {
        editing.set(false);
        focus_later(edit_btn);
    };
    // What Save & send deletes and what stays: the server's count of what
    // lies under the message (the answers kept aside too), never less than
    // the messages shown after it. Late task results stay after it.
    let shown_after = Memo::new(move |_| {
        ops.msgs.with(|v| {
            let at = v
                .iter()
                .position(|x| x.key == key)
                .map_or(v.len(), |i| i + 1);
            let results = v[at..].iter().filter(|x| x.role == "tool").count();
            (v.len() - at - results, results)
        })
    });
    let (following, resend_deletes) = (m.following, m.resend_deletes);
    let note = Memo::new(move |_| {
        let (shown, shown_results) = shown_after.get();
        let deletes = resend_deletes.get();
        let results = following.get().saturating_sub(deletes) as usize;
        let deletes = (deletes as usize).max(shown);
        resend_text(deletes, results.max(shown_results), deletes - shown)
    });
    let tools = m.tools;
    let reasoning = m.reasoning;
    let unchanged =
        move || draft.with(|d| *d == m.content.get()) && kbs.with(|k| *k == m.kb_refs.get());
    let can_save = move || {
        !saving.get()
            && !ops.busy.get()
            && !unchanged()
            && (!is_user
                || !draft.with(|d| d.trim().is_empty())
                || !m.attachments.with(Vec::is_empty))
    };
    let save = move || {
        if !can_save() {
            return;
        }
        saving.set(true);
        let done: Rc<dyn Fn(bool)> = Rc::new(move |ok| {
            saving.try_set(false);
            if ok {
                editing.try_set(false);
                // A reply saved in place: back to its Edit button. A user
                // message's Save & send hands the keys to the composer.
                if !is_user {
                    focus_later(edit_btn);
                }
            }
        });
        ops.edit.run(EditReq {
            key,
            text: draft.get_untracked(),
            kb_refs: if is_user {
                kbs.get_untracked()
            } else {
                Vec::new()
            },
            done,
        });
    };
    view! {
        <div class="msg-editor">
            <textarea
                class="input ta msg-edit-ta"
                node_ref=ta
                aria-label="Edit message"
                prop:value=move || draft.get()
                on:input=move |ev| {
                    draft.set(event_target_value(&ev));
                    fit_text(&event_target(&ev));
                }
                on:keydown=move |ev| {
                    // An input method's Enter ends its composition, nothing more.
                    if ev.is_composing() || ev.key_code() == 229 {
                        return;
                    }
                    if ev.key() == "Escape" {
                        ev.stop_propagation();
                        close();
                    } else if ev.key() == "Enter" && (ev.ctrl_key() || ev.meta_key()) {
                        ev.prevent_default();
                        save();
                    }
                }
            ></textarea>
            <Show when=move || is_user && !kbs.with(Vec::is_empty)>
                <KbDraftChips chips=kbs/>
            </Show>
            <Show when=move || is_user && note.with(Option::is_some)>
                <div class="dim mini-note msg-edit-note">{move || note.get()}</div>
            </Show>
            <Show when=move || !is_user && !tools.with(Vec::is_empty)>
                <div class="dim mini-note msg-edit-note">
                    "This reply ran tools: saving drops its tool record from the history."
                </div>
            </Show>
            <Show when=move || !is_user && !reasoning.with(String::is_empty)>
                <div class="dim mini-note msg-edit-note">
                    "Saving clears this reply's thinking and token counts."
                </div>
            </Show>
            <div class="msg-edit-btns">
                <button type="button" class="btn ghost sm" on:click=move |_| close()>
                    "Cancel"
                </button>
                <button
                    type="button"
                    class="btn primary sm"
                    disabled=move || !can_save()
                    title="Ctrl+Enter"
                    on:click=move |_| save()
                >
                    {if is_user { "Save & send" } else { "Save" }}
                </button>
            </div>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_regenerate_shows_the_line_its_answer_will_be_on() {
        let answer = |m: &&str| m.starts_with('a');
        let mut v = vec!["u1", "a1", "u2", "a2"];
        cut_for_regenerate(&mut v, 1, answer);
        assert_eq!(v, ["u1"]);
        let mut v = vec!["u1", "a1", "u2", "a2"];
        cut_for_regenerate(&mut v, 2, answer);
        assert_eq!(v, ["u1", "a1", "u2"]);
        // the last reply: nothing after it
        let mut v = vec!["u1", "a1"];
        cut_for_regenerate(&mut v, 1, answer);
        assert_eq!(v, ["u1"]);
        // two quick sends: the second user message stays on the line, and
        // so does a task result that entered before the answer
        let mut v = vec!["u1", "u2", "a1", "u3", "a2"];
        cut_for_regenerate(&mut v, 0, answer);
        assert_eq!(v, ["u1", "u2"]);
        let mut v = vec!["u1", "t1", "u2", "a1"];
        cut_for_regenerate(&mut v, 1, answer);
        assert_eq!(v, ["u1", "t1", "u2"]);
        // a user message no answer followed yet
        let mut v = vec!["u1", "a1", "u2", "u3"];
        cut_for_regenerate(&mut v, 2, answer);
        assert_eq!(v, ["u1", "a1", "u2", "u3"]);
        let mut v = vec!["u1"];
        cut_for_regenerate(&mut v, 3, answer);
        assert_eq!(v, ["u1"], "out of range: nothing changes");
    }

    #[test]
    fn regenerate_says_the_earlier_answer_is_kept() {
        for user in [true, false] {
            for heard in [true, false] {
                let tip = regenerate_tip(user, heard);
                assert!(tip.ends_with("are kept as an earlier version"), "{tip}");
                assert!(!tip.contains("delete") && !tip.contains("discard"), "{tip}");
                assert_eq!(tip.contains("transcript"), heard, "{tip}");
            }
        }
    }

    #[test]
    fn a_resend_keeps_the_task_results_after_its_message() {
        let mut v = vec!["u1", "a1", "u2", "t1", "a2", "u3", "t2"];
        cut_for_resend(&mut v, 2, |m| m.starts_with('t'));
        assert_eq!(v, ["u1", "a1", "u2", "t1", "t2"]);
        let mut v = vec!["u1"];
        cut_for_resend(&mut v, 0, |m| m.starts_with('t'));
        assert_eq!(v, ["u1"]);
    }

    #[test]
    fn the_resend_note_names_what_goes_and_what_stays() {
        assert_eq!(resend_text(0, 0, 0), None);
        assert_eq!(resend_text(0, 2, 0), None, "nothing goes: no note");
        assert_eq!(
            resend_text(1, 0, 0).as_deref(),
            Some("Saving deletes everything after it (1 message).")
        );
        assert_eq!(
            resend_text(4, 0, 0).as_deref(),
            Some("Saving deletes everything after it (4 messages).")
        );
        assert_eq!(
            resend_text(3, 1, 0).as_deref(),
            Some("Saving deletes 3 messages after it. The task result stays.")
        );
        assert_eq!(
            resend_text(1, 2, 0).as_deref(),
            Some("Saving deletes 1 message after it. The 2 task results stay.")
        );
        // Earlier answers kept aside under it go too, and are counted.
        assert_eq!(
            resend_text(5, 0, 2).as_deref(),
            Some(
                "Saving deletes everything after it (5 messages, 2 of them not shown: earlier \
                 answers and what followed them)."
            )
        );
        assert_eq!(
            resend_text(3, 1, 1).as_deref(),
            Some(
                "Saving deletes 3 messages after it, 1 of them not shown: an earlier answer. The \
                 task result stays."
            )
        );
    }

    #[test]
    fn the_continue_verdict_reads_the_thread_json() {
        let c: ContinueState =
            serde_json::from_value(json!({"ok": false, "reason": "no prefill"})).unwrap();
        assert_eq!((c.ok, c.reason.as_deref()), (false, Some("no prefill")));
        let c: ContinueState = serde_json::from_value(json!({"ok": true, "reason": null})).unwrap();
        assert!(c.ok && c.reason.is_none());
    }
}
