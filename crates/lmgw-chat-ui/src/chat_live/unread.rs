//! A conversation's reply the reader has not seen yet: the list marks a
//! conversation whose reply streams (a pulsing dot) and one whose reply
//! ended while another conversation was open (a still dot) until it is
//! opened. The dot says how the reply ended: a whole reply, one that failed
//! or broke off, one that was stopped. The set is kept in localStorage
//! (`lmgw.ui.chat.unread`, a JSON object of id → how it ended), so a reload
//! keeps it; every change reads it fresh first, and another tab's change is
//! followed (the `storage` event), so a dot cleared in one tab is cleared in
//! all. An id leaves it when its conversation opens, when this page deletes
//! it, and when the list no longer has it.
//!
//! Only the page's own turns are known: the dashboard's change events do not
//! say that another client's turn runs, so another client's reply is not
//! marked yet, and neither is a reply that ended while no Chat page was open
//! (the page follows its turn's end while it is mounted).

use std::collections::{BTreeMap, BTreeSet};

use leptos::prelude::*;
use lmgw_api_types::chat_threads::TurnEnd;
use serde::{Deserialize, Serialize};

use crate::chat::Msg;

/// The stored set's key (the kit's preferences prefix, `lmgw.ui.`).
const KEY: &str = "lmgw.ui.chat.unread";

/// How a reply not seen yet ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Seen {
    /// The model's answer (also one cut at its output limit).
    Reply,
    /// It failed, or broke off part way: the conversation says why.
    Failed,
    /// It was stopped before it ended.
    Stopped,
}

/// The page's unread set and its streaming conversation. `Copy`; provided
/// by the page's follower ([`track`]) for the list's rows.
#[derive(Clone, Copy)]
pub(crate) struct Unread {
    ids: RwSignal<BTreeMap<i64, Seen>>,
    streaming: RwSignal<Option<i64>>,
}

/// The ids in the stored text; anything else is no id.
fn parse(text: &str) -> BTreeMap<i64, Seen> {
    serde_json::from_str(text).unwrap_or_default()
}

fn text_of(ids: &BTreeMap<i64, Seen>) -> String {
    serde_json::to_string(ids).unwrap_or_else(|_| "{}".into())
}

fn storage() -> Option<web_sys::Storage> {
    window().local_storage().ok().flatten()
}

/// The set as stored now (empty when storage cannot be read).
fn stored() -> BTreeMap<i64, Seen> {
    storage()
        .and_then(|s| s.get_item(KEY).ok().flatten())
        .map(|t| parse(&t))
        .unwrap_or_default()
}

/// How the turn whose reply is `m` ended, once it has.
fn ended(m: &Msg) -> Seen {
    let failed = m.error.try_with_untracked(Option::is_some).unwrap_or(false)
        || m.gpu_setup
            .try_with_untracked(Option::is_some)
            .unwrap_or(false);
    match m.end.try_get_untracked().flatten() {
        Some(TurnEnd::Failed | TurnEnd::Cut) => Seen::Failed,
        Some(TurnEnd::Stopped) => Seen::Stopped,
        _ if failed => Seen::Failed,
        _ if m.superseded.try_get_untracked().unwrap_or(false) => Seen::Stopped,
        _ => Seen::Reply,
    }
}

impl Unread {
    /// Conversation `id`'s reply streams now (tracked).
    pub(crate) fn streams(self, id: i64) -> bool {
        self.streaming.get() == Some(id)
    }

    /// How conversation `id`'s reply not seen yet ended, if it has one
    /// (tracked).
    pub(crate) fn has(self, id: i64) -> Option<Seen> {
        self.ids.with(|s| s.get(&id).copied())
    }

    /// Change the set as stored now (another tab may have changed it), and
    /// show what it holds then.
    fn change(self, f: impl FnOnce(&mut BTreeMap<i64, Seen>) -> bool) {
        let mut ids = stored();
        if f(&mut ids) {
            if let Some(s) = storage() {
                let _ = s.set_item(KEY, &text_of(&ids));
            }
        }
        self.ids.try_set(ids);
    }

    pub(crate) fn mark(self, id: i64, how: Seen) {
        self.change(|s| s.insert(id, how) != Some(how));
    }

    pub(crate) fn forget(self, id: i64) {
        self.change(|s| s.remove(&id).is_some());
    }

    /// Only the conversations in `listed` keep a dot.
    fn keep_only(self, listed: &BTreeSet<i64>) {
        self.change(|s| {
            let before = s.len();
            s.retain(|id, _| listed.contains(id));
            s.len() != before
        });
    }
}

/// Follow the page's own turn (`streaming`), the open conversation and the
/// listed ones for the page's lifetime, and hand the set to the list. Call
/// in the page's body, before its view. `listed` is the active list as its
/// last good read answered it (`None` while it has not, or while the
/// archived view is shown).
pub(crate) fn track(
    streaming: RwSignal<Option<i64>>,
    open: Memo<Option<i64>>,
    listed: Memo<Option<BTreeSet<i64>>>,
) {
    let unread = Unread {
        ids: RwSignal::new(stored()),
        streaming,
    };
    // Another tab changed it.
    let other_tab = window_event_listener(leptos::ev::storage, move |ev| {
        if ev.key().is_none_or(|k| k == KEY) {
            unread.ids.try_set(stored());
        }
    });
    on_cleanup(move || other_tab.remove());
    // The streaming reply's message, read while it streams: how it ended is
    // in it once the turn is over.
    let flight = crate::chat_inflight::use_in_flight();
    let reply = StoredValue::new(None::<(i64, Msg)>);
    // A turn that ended while its conversation was not the open one.
    Effect::new(move |prev: Option<Option<i64>>| {
        let now = streaming.get();
        if let Some(id) = now {
            if let Some(live) = flight
                .live
                .try_get_value()
                .flatten()
                .filter(|(t, _)| *t == id)
            {
                reply.set_value(Some(live));
            }
        }
        if let Some(Some(was)) = prev {
            if now != Some(was) && open.get_untracked() != Some(was) {
                let how = reply
                    .with_value(|r| r.as_ref().filter(|(t, _)| *t == was).map(|(_, m)| ended(m)))
                    .unwrap_or(Seen::Reply);
                unread.mark(was, how);
            }
        }
        now
    });
    Effect::new(move |_| {
        if let Some(id) = open.get() {
            unread.forget(id);
        }
    });
    Effect::new(move |_| {
        listed.with(|l| {
            if let Some(l) = l {
                unread.keep_only(l);
            }
        });
    });
    provide_context(unread);
}

/// The page's set, where a page follows its turns.
pub(crate) fn use_unread() -> Option<Unread> {
    use_context::<Unread>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stored_set_is_ids_with_how_their_reply_ended_and_nothing_else() {
        assert_eq!(
            parse(r#"{"3":"reply","1":"failed","7":"stopped"}"#),
            BTreeMap::from([(1, Seen::Failed), (3, Seen::Reply), (7, Seen::Stopped)])
        );
        assert!(parse("").is_empty());
        assert!(parse("[3, 1]").is_empty());
        assert!(parse(r#"{"a":"reply"}"#).is_empty());
        assert_eq!(
            text_of(&BTreeMap::from([(2, Seen::Reply), (-4, Seen::Failed)])),
            r#"{"-4":"failed","2":"reply"}"#
        );
    }
}
