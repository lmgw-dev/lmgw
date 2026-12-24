//! A new conversation is stored with its first message. New chat opens one
//! of the gateway's in-memory temporary conversations, marked pending here:
//! it is not listed, shows no temporary strip, and works as any
//! conversation does (its model, settings, profile and attachments live on
//! it). The first Send keeps it first (the temporary chat's Keep), and only
//! then sends into the stored conversation; a Keep that fails says so and
//! sends nothing. Left unsent it is thrown away as any temporary chat is,
//! and its typed text waits for the next New chat (`draft`).
//!
//! The mark lives in this tab's `sessionStorage` (`lmgw-chat-pending`), so
//! a reload in the same tab still knows a pending conversation. A mark is
//! the page's own: a page that goes (a reload, the tab closed, another site)
//! throws its pending conversations away as it goes, with a request that
//! outlives the page ([`discard_on_unload`], where the host's transport has
//! a plain URL for it: the dashboard), and marks them as left (`<id>!`).
//! The next load in that tab throws away what is marked left
//! ([`Pending::load`]: what the page could not throw away so) and opens the
//! last conversation rather than one that is gone. A mark not marked left
//! was copied from a page that still shows it (the browser's Duplicate tab
//! copies `sessionStorage`): that load leaves the conversation to the page
//! it belongs to, and opens the last conversation too.
//!
//! The gateway never hands a temporary chat's id out twice, a restart
//! included (`chat_temp` in lmgw-core), so a mark names one conversation
//! only; one the gateway no longer has (a restart, another tab that let it
//! go) answers 404, and the page takes its text into a fresh new
//! conversation (`page`). Voice mode waits for the first message: a session
//! binds the conversation, and Keep is refused while one is bound.
//!
//! The last stored conversation opened is kept too (`lmgw.ui.chat.last`):
//! the Chat opened without one named opens it again.

use leptos::prelude::*;

const KEY: &str = "lmgw-chat-pending";

/// What the page says when the open new conversation was gone from the
/// gateway and its text went into a fresh one.
pub(super) const LOST_NOTE: &str = "This new conversation was gone from lmgw (it restarted, or \
     another tab let it go): your text is in a fresh one, nothing was sent";

/// Where the last stored conversation opened is kept (kit prefs:
/// `lmgw.ui.chat.last`).
const LAST: &str = "chat.last";

fn session() -> Option<web_sys::Storage> {
    web_sys::window()?.session_storage().ok().flatten()
}

/// One stored mark: the conversation, and whether the page that held it
/// went (`<id>!`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Mark {
    pub id: i64,
    pub left: bool,
}

/// The marks as stored (`-12,-14!`).
pub(super) fn parse(v: &str) -> Vec<Mark> {
    v.split(',')
        .filter_map(|x| {
            let x = x.trim();
            let (n, left) = match x.strip_suffix('!') {
                Some(n) => (n, true),
                None => (x, false),
            };
            n.parse().ok().map(|id| Mark { id, left })
        })
        .collect()
}

/// The marks as they are stored.
pub(super) fn format(marks: &[Mark]) -> String {
    let v: Vec<String> = marks
        .iter()
        .map(|m| format!("{}{}", m.id, if m.left { "!" } else { "" }))
        .collect();
    v.join(",")
}

fn read() -> Vec<Mark> {
    session()
        .and_then(|s| s.get_item(KEY).ok().flatten())
        .map(|v| parse(&v))
        .unwrap_or_default()
}

fn write_marks(marks: &[Mark]) {
    let Some(s) = session() else { return };
    if marks.is_empty() {
        let _ = s.remove_item(KEY);
    } else {
        let _ = s.set_item(KEY, &format(marks));
    }
}

/// The page's own marks, held: `left` says they are its no longer.
fn write(ids: &[i64], left: bool) {
    let marks: Vec<Mark> = ids.iter().map(|&id| Mark { id, left }).collect();
    write_marks(&marks);
}

/// What a load does with the marks it found ([`Pending::load`]): the
/// conversation the address names opens unless a mark names it, and only
/// the marks a page left are thrown away. Plain values, for the tests.
pub(super) fn sort_marks(found: &[Mark], named: Option<i64>) -> (Option<i64>, Vec<i64>) {
    let seed = named.filter(|id| !found.iter().any(|m| m.id == *id));
    let gone = found.iter().filter(|m| m.left).map(|m| m.id).collect();
    (seed, gone)
}

/// The page's pending conversations. `Copy`.
#[derive(Clone, Copy)]
pub(crate) struct Pending {
    ids: RwSignal<Vec<i64>>,
}

impl Pending {
    pub(super) fn new() -> Self {
        Self {
            ids: RwSignal::new(Vec::new()),
        }
    }

    /// The page loads with `named` in its address: what it opens (`None`:
    /// the last conversation), and the conversations to throw away, the
    /// ones an earlier page in this tab left (module doc). The page starts
    /// with no marks of its own.
    pub(super) fn load(self, named: Option<i64>) -> (Option<i64>, Vec<i64>) {
        let found = read();
        write_marks(&[]);
        sort_marks(&found, named)
    }

    /// Conversation `id` waits for its first message.
    pub(super) fn mark(self, id: i64) {
        self.ids.update(|v| {
            if !v.contains(&id) {
                v.push(id);
            }
        });
        self.ids.with_untracked(|v| write(v, false));
    }

    /// Conversation `id` is kept or gone.
    pub(super) fn clear(self, id: i64) {
        if self.is(id) {
            self.ids.update(|v| v.retain(|x| *x != id));
            self.ids.with_untracked(|v| write(v, false));
        }
    }

    /// Whether `id` waits for its first message (untracked).
    pub(super) fn is(self, id: i64) -> bool {
        self.ids
            .try_with_untracked(|v| v.contains(&id))
            .unwrap_or(false)
    }

    /// The same, tracked.
    pub(super) fn has(self, id: i64) -> bool {
        self.ids.with(|v| v.contains(&id))
    }
}

/// While the page lives: when it goes (`pagehide`), its pending
/// conversations are thrown away by a `keepalive` request, which the browser
/// sends after the page is gone. The marks stay, marked left, so the next
/// load in this tab knows those ids are gone. A page the browser kept for
/// Back and shows again (`pageshow` with `persisted`) holds conversations
/// that are gone: it loads afresh, which opens the last conversation and
/// keeps the unsent text for the next new one (`draft`). A host whose
/// transport has no plain URL (a relay) throws nothing away here and leaves
/// it to the next load; shown again from Back, its page holds its marks
/// again.
pub(super) fn discard_on_unload(pending: Pending, http: lmgw_ui_kit::http::Http) {
    use wasm_bindgen::closure::Closure;
    use wasm_bindgen::JsCast;
    let Some(win) = web_sys::window() else { return };
    // Whether the last `pagehide` threw any conversation away.
    let thrown = std::rc::Rc::new(std::cell::Cell::new(false));
    let thrown_hide = thrown.clone();
    let hide = Closure::<dyn FnMut(web_sys::Event)>::new(move |_: web_sys::Event| {
        let ids = pending
            .ids
            .try_get_untracked()
            .unwrap_or_else(|| read().into_iter().map(|m| m.id).collect());
        // Whoever loads in this tab next throws away what is still there.
        write(&ids, true);
        for id in ids {
            let Some(url) = http.link(&format!("/chat/api/threads/{id}/delete")) else {
                continue;
            };
            let init = web_sys::RequestInit::new();
            init.set_method("POST");
            // Sent after the page is gone (web-sys has no stable setter).
            let _ = js_sys::Reflect::set(
                &init,
                &wasm_bindgen::JsValue::from_str("keepalive"),
                &wasm_bindgen::JsValue::TRUE,
            );
            init.set_body(&wasm_bindgen::JsValue::from_str("{}"));
            if let Ok(h) = web_sys::Headers::new() {
                let _ = h.set("content-type", "application/json");
                init.set_headers(&h);
            }
            if let Some(w) = web_sys::window() {
                let _ = w.fetch_with_str_and_init(&url, &init);
                thrown_hide.set(true);
            }
        }
    });
    let show = Closure::<dyn FnMut(web_sys::Event)>::new(move |ev: web_sys::Event| {
        // `persisted`: the page came back from the browser's Back cache.
        let back = js_sys::Reflect::get(&ev, &wasm_bindgen::JsValue::from_str("persisted"))
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if back && thrown.replace(false) {
            if let Some(w) = web_sys::window() {
                let _ = w.location().reload();
            }
        } else if back {
            // Nothing was thrown away: the marks are this page's again.
            if let Some(ids) = pending.ids.try_get_untracked() {
                write(&ids, false);
            }
        }
    });
    let _ = win.add_event_listener_with_callback("pagehide", hide.as_ref().unchecked_ref());
    let _ = win.add_event_listener_with_callback("pageshow", show.as_ref().unchecked_ref());
    let held = StoredValue::new_local(Some((hide, show)));
    on_cleanup(move || {
        if let (Some((hide, show)), Some(w)) = (
            held.try_update_value(Option::take).flatten(),
            web_sys::window(),
        ) {
            let _ =
                w.remove_event_listener_with_callback("pagehide", hide.as_ref().unchecked_ref());
            let _ =
                w.remove_event_listener_with_callback("pageshow", show.as_ref().unchecked_ref());
        }
    });
}

/// Run `back` whenever lmgw answers again after the page lost it: the
/// host's "not answering" ends (the dashboard's strip), or the page's own
/// feed says hello again after its stream ended (its hold is not known
/// while it is down). A restart in between took the gateway's temporary
/// chats with it: the page asks after its new conversation then.
pub(super) fn on_reconnect(back: impl Fn() + 'static) {
    let down = crate::chat_sync::outage::HostDown::of_host();
    let hold = crate::chat_live::use_chat_updates().hold;
    let back = std::rc::Rc::new(back);
    let again = back.clone();
    Effect::new(move |was: Option<bool>| {
        let now = down.get();
        if was == Some(true) && !now {
            again();
        }
        now
    });
    // (known before, then not known, then known again)
    Effect::new(move |was: Option<(bool, bool)>| {
        let known = hold.with(Option::is_some);
        let (seen, lost) = was.unwrap_or((false, false));
        if known && lost {
            back();
            return (true, false);
        }
        (seen || known, lost || (seen && !known))
    });
}

/// Conversation `id` is thrown away as the page goes: its mark goes too.
/// No signal is read (the page's may be gone already).
pub(super) fn forget(id: i64) {
    let mut marks = read();
    if marks.iter().any(|m| m.id == id) {
        marks.retain(|m| m.id != id);
        write_marks(&marks);
    }
}

/// The last stored conversation opened, if any.
pub(super) fn last_open() -> Option<i64> {
    lmgw_ui_kit::prefs::stored_number(LAST)
        .map(|n| n as i64)
        .filter(|n| *n > 0)
}

/// Stored conversation `id` opened.
pub(super) fn opened(id: i64) {
    if id > 0 {
        lmgw_ui_kit::prefs::store_number(LAST, id as f64);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_read_back_as_written() {
        let marks = vec![
            Mark {
                id: -1_795_687_200_000_001,
                left: false,
            },
            Mark { id: -9, left: true },
        ];
        assert_eq!(format(&marks), "-1795687200000001,-9!");
        assert_eq!(parse(&format(&marks)), marks);
        // An old page's bare ids, and junk, read as what they are.
        assert_eq!(
            parse("-3, x,-4"),
            vec![
                Mark {
                    id: -3,
                    left: false
                },
                Mark {
                    id: -4,
                    left: false
                }
            ]
        );
    }

    /// A reload: the page that went marked its conversation left, so the
    /// next load throws it away and does not open it.
    #[test]
    fn a_reload_throws_away_what_the_page_left() {
        let found = parse("-9!");
        assert_eq!(sort_marks(&found, Some(-9)), (None, vec![-9]));
        assert_eq!(sort_marks(&found, Some(5)), (Some(5), vec![-9]));
    }

    /// A duplicated tab: its `sessionStorage` is a copy of a page that still
    /// shows the conversation, which stays that page's: neither opened nor
    /// thrown away here.
    #[test]
    fn a_copied_mark_is_left_to_its_page() {
        let found = parse("-9");
        assert_eq!(sort_marks(&found, Some(-9)), (None, vec![]));
        assert_eq!(sort_marks(&found, None), (None, vec![]));
        assert_eq!(sort_marks(&[], Some(-4)), (Some(-4), vec![]));
    }
}
