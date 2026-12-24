//! An answer given to its message more than once (Regenerate keeps the
//! earlier answers, `Message.variants`): the pager in the reply's action row,
//! "‹ 2 / 3 ›", shows another of them with what followed it.
//!
//! What a reader meets:
//! - **Which answers count:** every answer the gateway keeps for the message,
//!   a failed attempt included (its block says it failed); the pager shows
//!   on a message with two or more.
//! - **A switch** asks the gateway to follow that answer (`POST
//!   …/variant`); its answer is the conversation as it reads then. The
//!   messages before the reply stay as they are, the reply takes the other
//!   answer in place, and what followed the answer it showed goes out of view
//!   while what followed the other one comes back. The reply keeps its place
//!   on screen and the focus stays on the pressed arrow; at the first or the
//!   last answer that arrow is off (`aria-disabled`, so it keeps the focus).
//!   The composer and its draft are not touched; a Send waits until the
//!   switch answered (what it sends goes under the answer shown), and the
//!   composer's line says so.
//! - **While a reply streams** in the conversation the arrows are off, their
//!   tooltip says why; a reply another window or device is writing is
//!   refused by the gateway (`409 turn_running`), and its sentence is said.
//!   A new answer that streams in has no pager yet; once it is stored it
//!   reads "‹ n / n ›".
//! - **A conversation changed elsewhere:** another window's or device's
//!   switch, regenerate or delete reaches the page as a live update, which
//!   reads the conversation again (`chat_sync`) and brings the pager to the
//!   stored numbers (`chat_rows::patch`). A switch on a message the
//!   conversation no longer shows (`409 not_on_line`: an answer above it was
//!   switched or answered again elsewhere) reads it again and says so.
//! - **Edit and resend, and Delete,** count the earlier answers under a
//!   message with the rest: their notes say how many of the messages that go
//!   are not shown (`chat_actions`, `msg_delete`).

use super::*;
use lmgw_api_types::chat_threads::Variants;
use lmgw_ui_kit::widgets::{Ico, Icon};

/// What the pager of an answer shows and where its arrows go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Pager {
    /// Which answer this is, from 1, and how many there are.
    pub index: u32,
    pub count: u32,
    /// The answer before it and the one after it, when there are.
    pub prev: Option<i64>,
    pub next: Option<i64>,
}

/// The pager of an answer with these `variants`; `None` when it is its
/// message's only answer.
pub(super) fn pager(v: &Variants) -> Option<Pager> {
    let count = v.count.max(v.ids.len() as u32);
    if count < 2 || v.index == 0 || v.index > count {
        return None;
    }
    let at = (v.index - 1) as usize;
    Some(Pager {
        index: v.index,
        count,
        prev: at.checked_sub(1).and_then(|i| v.ids.get(i).copied()),
        next: v.ids.get(at + 1).copied(),
    })
}

/// How the page takes the conversation a switch of the message at `at`
/// answered (`rows`, its ids in order, `chosen` the answer asked for).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Splice {
    /// The messages before `at` are the ones shown: the message at `at`
    /// takes the chosen answer in place, and what follows it is replaced.
    At(usize),
    /// The conversation reads otherwise in front of it (changed elsewhere
    /// meanwhile): it is loaded afresh.
    Reload,
}

/// [`Splice`] for the page's messages' stored ids (`shown`, `None` for one
/// not stored).
pub(super) fn splice(shown: &[Option<i64>], at: usize, rows: &[i64], chosen: i64) -> Splice {
    if at >= shown.len() || rows.get(at) != Some(&chosen) {
        return Splice::Reload;
    }
    let same = shown[..at]
        .iter()
        .zip(&rows[..at])
        .all(|(s, r)| *s == Some(*r));
    if same {
        Splice::At(at)
    } else {
        Splice::Reload
    }
}

/// The action the switch's toasts name.
const SWITCHING: &str = "Showing another answer";

/// What the page says after it read a conversation again because the
/// message switched is not in it any more.
pub(super) const NOT_ON_LINE_NOTE: &str =
    "The conversation changed in another window: it shows as it reads now";

impl ActionEnv {
    /// Follow answer `to` in place of the reply `key` shows (module doc).
    pub(super) fn choose_variant(&self, key: u64, to: i64) {
        if self.busy() {
            return;
        }
        let Some((tid, _, _, _)) = self.locate(key) else {
            return;
        };
        let env = *self;
        env.turn.own.bump();
        // A Send waits until the switch answered (`page`).
        env.turn.switching.set(true);
        env.turn.scope.spawn(async move {
            let res = env
                .turn
                .http
                .post::<ThreadDetail, _>(
                    format!("/chat/api/threads/{tid}/variant"),
                    &serde_json::json!({ "message_id": to }),
                )
                .await;
            env.turn.switching.try_set(false);
            env.turn.own.bump();
            if env.turn.current_id.get_untracked() != Some(tid) {
                return;
            }
            match res {
                Ok(d) => env.take_line(key, to, d),
                Err(e) if e.code() == Some("not_on_line") => {
                    env.reread(tid);
                    env.turn.toasts.warn_for(SWITCHING, NOT_ON_LINE_NOTE);
                }
                Err(e) if e.code() == Some("turn_running") => {
                    env.turn.toasts.warn_for(SWITCHING, e.to_string())
                }
                Err(e) => env.turn.toasts.err_for(SWITCHING, e),
            }
        });
    }

    /// The conversation a switch answered: spliced in at the reply, which
    /// keeps its place on screen.
    pub(crate) fn take_line(&self, key: u64, chosen: i64, d: ThreadDetail) {
        let env = *self;
        let shown: Vec<Option<i64>> = env
            .turn
            .msgs
            .with_untracked(|v| v.iter().map(|m| m.db_id.get_untracked()).collect());
        let Some(at) = env
            .turn
            .msgs
            .with_untracked(|v| v.iter().position(|m| m.key == key))
        else {
            return;
        };
        let ids: Vec<i64> = d.messages.iter().map(|r| r.id).collect();
        env.turn.current.update(|c| {
            if let Some(t) = c.as_mut().filter(|t| t.id == d.thread.id) {
                t.cont = d.thread.cont.clone();
            }
        });
        let rows = d.messages;
        let Splice::At(at) = splice(&shown, at, &ids, chosen) else {
            env.load.run(rows);
            return;
        };
        // Where the reply stands in the pane now: it stands there after.
        let top = reply_top(key);
        unpin();
        let tail = env.make.run(rows[at + 1..].to_vec());
        env.turn.msgs.with_untracked(|v| {
            for (i, m) in v.iter().enumerate().take(at) {
                crate::chat_rows::patch(m, &rows, i, env.make);
            }
            take_answer(&v[at], &rows, at, env.make);
        });
        env.turn.msgs.update(|v| {
            v.truncate(at + 1);
            v.extend(tail);
        });
        if let Some(top) = top {
            request_animation_frame(move || keep_top(key, top));
        }
    }

    /// Read the open conversation again and show it as stored.
    fn reread(&self, tid: i64) {
        let env = *self;
        env.turn.scope.spawn(async move {
            let got = env
                .turn
                .http
                .get::<ThreadDetail>(format!("/chat/api/threads/{tid}"))
                .await;
            match got {
                Ok(d) if env.turn.current_id.get_untracked() == Some(tid) => {
                    env.turn.own.bump();
                    env.load.run(d.messages);
                }
                Ok(_) => {}
                Err(e) => env.turn.toasts.err_for("Reading the conversation", e),
            }
        });
    }
}

/// Message `m` becomes the stored answer `rows[ri]`: its id, its fields
/// ([`crate::chat_rows::patch`]) and its tool record, which is that
/// answer's own (not brought to the other answer's cards).
fn take_answer(m: &Msg, rows: &[MsgRow], ri: usize, make: Callback<Vec<MsgRow>, Vec<Msg>>) {
    m.db_id.set(Some(rows[ri].id));
    m.tools.set(Vec::new());
    crate::chat_rows::patch(m, rows, ri, make);
    m.think_start.set(None);
    m.thought_ms.set(None);
    if m.superseded.get_untracked() {
        m.superseded.set(false);
    }
    if rows[ri].error_code.as_deref() != Some(crate::chat_machine::GPU_SETUP) {
        m.gpu_setup.set(None);
    }
}

/// The reply `key`'s top edge in the viewport.
fn reply_top(key: u64) -> Option<f64> {
    reply_el(key).map(|el| el.get_bounding_client_rect().top())
}

fn reply_el(key: u64) -> Option<web_sys::Element> {
    document()
        .query_selector(&format!("#chat-scroll .msg-item[data-key=\"{key}\"]"))
        .ok()
        .flatten()
}

/// Scroll the pane so reply `key`'s top edge is at `top` again.
fn keep_top(key: u64, top: f64) {
    let (Some(el), Some(pane)) = (reply_el(key), document().get_element_by_id("chat-scroll"))
    else {
        return;
    };
    let moved = el.get_bounding_client_rect().top() - top;
    if moved.abs() >= 1.0 {
        pane.set_scroll_top(pane.scroll_top() + moved.round() as i32);
    }
}

/// The pager in a reply's action row: "‹ 2 / 3 ›". `off` says why the arrows
/// are off (a reply streams), `None` while they work.
#[component]
pub(crate) fn VariantPager(
    m: Msg,
    ops: MsgOps,
    #[prop(into)] off: Signal<Option<String>>,
) -> impl IntoView {
    let key = m.key;
    let variants = m.variants;
    let pager = Memo::new(move |_| variants.with(|v| v.as_ref().and_then(pager)));
    move || {
        pager.get().map(|p| {
            let arrow = move |to: Option<i64>, label: &'static str, ico: Ico| {
                let dead = move || off.with(Option::is_some) || to.is_none();
                let title = move || match off.get() {
                    Some(why) => why,
                    None if to.is_none() => match label {
                        "Previous answer" => "This is the first answer".to_string(),
                        _ => "This is the latest answer".to_string(),
                    },
                    None => label.to_string(),
                };
                view! {
                    <button
                        type="button"
                        class="msg-act msg-pager-btn"
                        aria-label=label
                        title=title
                        // Not `disabled`: the pressed arrow keeps the focus
                        // when it reaches an end.
                        aria-disabled=move || dead().then_some("true")
                        on:click=move |_| {
                            if let (false, Some(to)) = (dead(), to) {
                                ops.switch.run((key, to));
                            }
                        }
                    >
                        <Icon ico=ico/>
                    </button>
                }
            };
            view! {
                <span class="msg-pager" role="group" aria-label="Answers to this message">
                    {arrow(p.prev, "Previous answer", Ico::Back)}
                    <span class="msg-pager-n" aria-live="polite" aria-atomic="true">
                        <span class="sr-only">"Answer "</span>
                        {format!("{} / {}", p.index, p.count)}
                    </span>
                    {arrow(p.next, "Next answer", Ico::Right)}
                </span>
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(index: u32, ids: &[i64]) -> Variants {
        Variants {
            index,
            count: ids.len() as u32,
            ids: ids.to_vec(),
        }
    }

    #[test]
    fn the_pager_names_the_answer_and_its_neighbours() {
        assert_eq!(pager(&v(1, &[7])), None, "an only answer has no pager");
        assert_eq!(
            pager(&v(1, &[7, 9, 12])),
            Some(Pager {
                index: 1,
                count: 3,
                prev: None,
                next: Some(9)
            })
        );
        assert_eq!(
            pager(&v(2, &[7, 9, 12])),
            Some(Pager {
                index: 2,
                count: 3,
                prev: Some(7),
                next: Some(12)
            })
        );
        assert_eq!(
            pager(&v(3, &[7, 9, 12])),
            Some(Pager {
                index: 3,
                count: 3,
                prev: Some(9),
                next: None
            })
        );
        // Out of range: none, never a wrong number.
        assert_eq!(pager(&v(0, &[7, 9])), None);
        assert_eq!(pager(&v(3, &[7, 9])), None);
    }

    #[test]
    fn a_switch_splices_at_the_reply_when_the_messages_before_it_are_the_ones_shown() {
        let shown = [Some(1), Some(2), Some(3), Some(4)];
        // Answer 2 of message 1 shown, answer 5 chosen: 1 stays, 5 in 2's
        // place, its later turns after it.
        assert_eq!(splice(&shown, 1, &[1, 5, 6, 7], 5), Splice::At(1));
        // The last reply switched: nothing after it.
        assert_eq!(splice(&shown, 3, &[1, 2, 3, 8], 8), Splice::At(3));
        // Changed in front of it elsewhere: loaded afresh.
        assert_eq!(splice(&shown, 3, &[1, 9, 3, 8], 8), Splice::Reload);
        // The answer read is not the one asked for there.
        assert_eq!(splice(&shown, 1, &[1, 6], 5), Splice::Reload);
        // A bubble not stored in front of it.
        assert_eq!(
            splice(&[Some(1), None, Some(3)], 2, &[1, 2, 9], 9),
            Splice::Reload
        );
        assert_eq!(splice(&shown, 9, &[1, 2], 2), Splice::Reload);
    }
}
