//! Deleting a message: the one delete dialog, for the whole transcript.
//!
//! A delete takes the message with everything under it: what follows it in
//! the conversation and the earlier answers kept aside below it. The
//! question says how many go, as the gateway counted them (`following`),
//! never fewer than the messages shown after it; that number is fixed when
//! the dialog opens and sent with the delete (`expect`). When another
//! number is under the message by then (another window or device added a
//! turn), the gateway deletes nothing (`409 following_changed`): the dialog
//! says the gateway's sentence and asks again with the new number, the
//! focus back on "Keep it", so a delete never takes more than the person
//! was told. The sentence's numbers are those of one moment: the count told
//! and the messages shown after it then.
//!
//! A reply that is one of several answers to its message: the others stay,
//! and the conversation follows the one written before it (else the one
//! after it), which takes its place. After a delete the focus goes to the
//! message before it, else to the composer.

use super::variants::pager;
use super::*;
use lmgw_api_types::chat_threads::Variants;
use lmgw_ui_kit::widgets::{err_line, ConfirmDelete};

/// The open question: which message, and the number of messages under it
/// it names.
#[derive(Clone, Copy)]
pub(super) struct DeleteAsk {
    pub open: RwSignal<bool>,
    pub key: RwSignal<Option<u64>>,
    /// How many messages go along with it, as the question says.
    pub told: RwSignal<u32>,
    /// How many of them the transcript showed after it when it was told.
    shown_then: RwSignal<usize>,
    /// The message's first line.
    name: RwSignal<String>,
    pub busy: RwSignal<bool>,
    pub error: RwSignal<Option<String>>,
    /// The transcript, for the count of the messages shown after it.
    msgs: RwSignal<Vec<Msg>>,
}

/// How a delete the dialog asked for came out.
pub(crate) enum DeleteDone {
    /// Deleted: the message that was before it, if any, takes the focus.
    Gone {
        before: Option<u64>,
    },
    /// Not deleted: another number of messages is under it now; the
    /// gateway's sentence.
    Changed {
        following: u32,
        message: String,
    },
    Failed(String),
}

/// The longest first line the question quotes whole; a longer one is cut
/// there with "…".
const NAME_CHARS: usize = 60;

/// The message's first line as the question names it.
pub(super) fn delete_name(content: &str, is_user: bool) -> String {
    let line = content.lines().map(str::trim).find(|l| !l.is_empty());
    match line {
        None if is_user => "this message".to_string(),
        None => "this reply".to_string(),
        Some(l) if l.chars().count() > NAME_CHARS => {
            format!(
                "{}…",
                l.chars().take(NAME_CHARS).collect::<String>().trim_end()
            )
        }
        Some(l) => l.to_string(),
    }
}

/// What goes with the message: `told` messages under it, `shown_after` of
/// them shown after it, and, for one of several answers, which takes its
/// place.
pub(super) fn delete_consequence(
    told: usize,
    shown_after: usize,
    variants: Option<&Variants>,
) -> String {
    let mut s = String::from("It is removed from the conversation.");
    let hidden = told.saturating_sub(shown_after);
    match (told, hidden) {
        (0, _) => {}
        (1, 0) => s.push_str(" The message after it goes with it."),
        (n, 0) => s.push_str(&format!(" The {n} messages after it go with it.")),
        (n, h) => s.push_str(&format!(
            " The {n} messages under it go with it, {}.",
            not_shown(h)
        )),
    }
    if let Some(p) = variants.and_then(pager) {
        let others = p.count - 1;
        let place = if p.index > 1 {
            "the one before it"
        } else {
            "the one after it"
        };
        if others == 1 {
            s.push_str(" Its other answer stays and takes its place.");
        } else {
            s.push_str(&format!(
                " Its {others} other answers stay, and {place} takes its place."
            ));
        }
    }
    s
}

/// "2 of them not shown: earlier answers and what followed them": the
/// messages under one that the conversation does not show, kept aside with
/// the earlier answers.
pub(crate) fn not_shown(h: usize) -> String {
    if h == 1 {
        "1 of them not shown: an earlier answer".to_string()
    } else {
        format!("{h} of them not shown: earlier answers and what followed them")
    }
}

impl DeleteAsk {
    pub(super) fn new(msgs: RwSignal<Vec<Msg>>) -> Self {
        Self {
            open: RwSignal::new(false),
            key: RwSignal::new(None),
            told: RwSignal::new(0),
            shown_then: RwSignal::new(0),
            name: RwSignal::new(String::new()),
            busy: RwSignal::new(false),
            error: RwSignal::new(None),
            msgs,
        }
    }

    /// Message `key`, and how many messages are shown after it (tracked).
    fn shown(self, key: u64) -> Option<(Msg, usize)> {
        self.msgs.with(|v| {
            v.iter()
                .position(|m| m.key == key)
                .map(|i| (v[i].clone(), v.len() - i - 1))
        })
    }

    /// Ask about message `key`.
    pub(super) fn ask(self, key: u64) {
        let Some((m, shown_after)) = untrack(|| self.shown(key)) else {
            return;
        };
        let told = (m.following.get_untracked() as usize).max(shown_after);
        self.key.set(Some(key));
        self.told.set(told as u32);
        self.shown_then.set(shown_after);
        self.name.set(
            m.content
                .with_untracked(|c| delete_name(c, m.role == "user")),
        );
        self.busy.set(false);
        self.open.set(true);
    }

    /// What the question says goes with it (tracked): the number it told,
    /// and of those the ones the transcript did not show when it was told.
    fn consequence(self) -> String {
        let Some((m, _)) = self.key.get().and_then(|k| self.shown(k)) else {
            return String::new();
        };
        let told = self.told.get() as usize;
        let shown = self.shown_then.get();
        m.variants
            .with(|v| delete_consequence(told, shown, v.as_ref()))
    }

    /// The delete's answer.
    pub(super) fn done(self, d: DeleteDone) {
        self.busy.set(false);
        match d {
            DeleteDone::Gone { before } => {
                self.open.set(false);
                self.key.set(None);
                focus_before(before);
            }
            DeleteDone::Changed { following, message } => {
                let shown = self
                    .key
                    .get_untracked()
                    .and_then(|k| untrack(|| self.shown(k)))
                    .map_or(0, |(_, n)| n);
                self.told.set(following);
                self.shown_then.set(shown.min(following as usize));
                self.error.set(Some(message));
                // Asked again: the safe answer has the focus, as at the open.
                request_animation_frame(focus_keep);
            }
            DeleteDone::Failed(e) => self.error.set(Some(err_line("Deleting the message", e))),
        }
    }
}

/// The open delete question's "Keep it" takes the focus.
fn focus_keep() {
    let Ok(open) = document().query_selector_all("dialog[open]") else {
        return;
    };
    let keep = (0..open.length())
        .filter_map(|i| open.item(i))
        .filter_map(|n| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(n).ok())
        .find(|d| d.query_selector(".confirm-q").ok().flatten().is_some())
        .and_then(|d| d.query_selector("[data-autofocus]").ok().flatten())
        .and_then(|e| wasm_bindgen::JsCast::dyn_into::<web_sys::HtmlElement>(e).ok());
    if let Some(el) = keep {
        lmgw_ui_kit::widgets::focus_el(&el);
    }
}

/// After a delete: the message before it takes the focus (its Edit button,
/// else its first action), else the composer.
fn focus_before(before: Option<u64>) {
    request_animation_frame(move || {
        let el = before.and_then(|k| {
            let at = format!("#chat-scroll .msg-item[data-key=\"{k}\"]");
            let find = |sel: String| document().query_selector(&sel).ok().flatten();
            find(format!("{at} .msg-act[aria-label=\"Edit\"]"))
                .or_else(|| find(format!("{at} .msg-act")))
        });
        match el.and_then(|e| wasm_bindgen::JsCast::dyn_into::<web_sys::HtmlElement>(e).ok()) {
            Some(el) => lmgw_ui_kit::widgets::focus_el(&el),
            None => focus_composer(),
        }
    });
}

/// The dialog, once for the page: Delete under a message opens it.
#[component]
pub(super) fn MsgDeleteDialog(ask: DeleteAsk, actions: ActionEnv) -> impl IntoView {
    let confirm = Callback::new(move |()| {
        let Some(key) = ask.key.get_untracked() else {
            return;
        };
        ask.busy.set(true);
        actions.delete(
            key,
            ask.told.get_untracked(),
            Callback::new(move |d| ask.done(d)),
        );
    });
    view! {
        <ConfirmDelete
            open=ask.open
            kind="message"
            name=Signal::derive(move || ask.name.get())
            consequence=Signal::derive(move || ask.consequence())
            busy=Signal::derive(move || ask.busy.get())
            error=ask.error
            on_confirm=confirm
        />
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_question_names_the_first_line() {
        assert_eq!(delete_name("\n  Hello there\nmore", true), "Hello there");
        assert_eq!(delete_name("", true), "this message");
        assert_eq!(delete_name("  \n", false), "this reply");
        let long = "x".repeat(80);
        assert_eq!(delete_name(&long, false), format!("{}…", "x".repeat(60)));
    }

    #[test]
    fn the_consequence_says_how_many_go_and_what_takes_its_place() {
        assert_eq!(
            delete_consequence(0, 0, None),
            "It is removed from the conversation."
        );
        assert_eq!(
            delete_consequence(1, 1, None),
            "It is removed from the conversation. The message after it goes with it."
        );
        assert_eq!(
            delete_consequence(4, 4, None),
            "It is removed from the conversation. The 4 messages after it go with it."
        );
        assert_eq!(
            delete_consequence(5, 3, None),
            "It is removed from the conversation. The 5 messages under it go with it, 2 of \
             them not shown: earlier answers and what followed them."
        );
        let two = Variants {
            index: 2,
            count: 2,
            ids: vec![3, 8],
        };
        assert_eq!(
            delete_consequence(0, 0, Some(&two)),
            "It is removed from the conversation. Its other answer stays and takes its place."
        );
        let first_of_three = Variants {
            index: 1,
            count: 3,
            ids: vec![3, 8, 9],
        };
        assert_eq!(
            delete_consequence(2, 2, Some(&first_of_three)),
            "It is removed from the conversation. The 2 messages after it go with it. Its 2 \
             other answers stay, and the one after it takes its place."
        );
        let last_of_three = Variants {
            index: 3,
            ..first_of_three
        };
        assert!(delete_consequence(0, 0, Some(&last_of_three))
            .ends_with("Its 2 other answers stay, and the one before it takes its place."));
    }
}
