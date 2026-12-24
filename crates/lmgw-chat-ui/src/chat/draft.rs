//! The composer's text is the open conversation's draft: each conversation
//! keeps its own, across switches and reloads. It is kept in this browser's
//! `localStorage` (the host's page: the dashboard's origin, the sidebar's
//! extension), one key per conversation, `lmgw.chat.draft.<id>`; an empty
//! draft is no key. It is saved a moment after the text last changed, at
//! once when another conversation opens and when the page goes, and its key
//! goes when the draft is sent and when the conversation is deleted. A save
//! writes only what this page changed: a box that still holds what it
//! loaded leaves the key alone, so another tab's newer draft of the same
//! conversation is not overwritten by an untouched copy.
//!
//! - **A temporary conversation's draft is not kept** (the conversation is
//!   thrown away when it is left). Keep makes it a stored conversation
//!   under a new id: the composer's text goes with it ([`How::Carry`]).
//! - **Text no conversation holds** (a draft whose conversation was deleted
//!   elsewhere, `chat_sync::gone`) never goes into another conversation:
//!   when one opens, the text is parked under one key of its own,
//!   `lmgw.chat.draft.new`, and the next New chat starts with it
//!   ([`How::Made`]).
//! - **A new conversation not stored yet** (`pending`) keeps its draft
//!   under that same key: left unsent, its text waits for the next New
//!   chat; kept by its first Send, the text goes with it. A stored
//!   conversation that opens while text waits there says so (a switch from
//!   the new one, and the page's first open after another page).
//!
//! - **The key a conversation's draft goes under is decided as it opens**,
//!   and holds until another opens: a new conversation's first Send takes
//!   its pending mark away before the stored conversation opens, and its
//!   text still leaves through the parked key.
//! - **A browser that refuses to store a draft** (its storage full) keeps
//!   it in memory while the page is open; the page says so once.
//!
//! The rules are on plain values ([`Book`] over a [`Shelf`]); [`Drafts`]
//! is the page's handle on them.

use std::time::Duration;

use leptos::prelude::*;

const PREFIX: &str = "lmgw.chat.draft.";

/// The key of text that waits for the next New chat.
pub(super) const PARKED: &str = "lmgw.chat.draft.new";

/// The parked text the page last said waits ([`PARKED_NOTE`]): it says so
/// once per text, not at every open of the Chat while the text waits.
const PARKED_SAID: &str = "lmgw.chat.draft.new.said";

/// What the page says when it parked text for the next New chat.
pub(super) const PARKED_NOTE: &str =
    "Your unsent text waits for the next new conversation: it is not in this one";

/// What the page says, once, when the browser refused to store a draft.
pub(super) const NOT_STORED_NOTE: &str =
    "This draft could not be saved in the browser: it is kept while this page is open";

/// How long the text rests before it is saved.
const REST: Duration = Duration::from_millis(400);

/// Where drafts are kept: the browser's `localStorage`, or a map in tests.
pub(super) trait Shelf {
    fn get(&self, key: &str) -> Option<String>;
    /// Whether it was stored (a full `localStorage` refuses).
    fn set(&self, key: &str, text: &str) -> bool;
    fn remove(&self, key: &str);
}

/// This browser's `localStorage`.
struct Local;

fn storage() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok().flatten()
}

impl Shelf for Local {
    fn get(&self, key: &str) -> Option<String> {
        storage()?.get_item(key).ok().flatten()
    }
    fn set(&self, key: &str, text: &str) -> bool {
        storage().is_some_and(|s| s.set_item(key, text).is_ok())
    }
    fn remove(&self, key: &str) {
        if let Some(s) = storage() {
            let _ = s.remove_item(key);
        }
    }
}

/// The key conversation `tid`'s draft is kept under: a stored one's (a
/// temporary conversation's id is negative, and it keeps none).
pub(super) fn key_of(tid: i64) -> Option<String> {
    (tid > 0).then(|| format!("{PREFIX}{tid}"))
}

/// Conversation `tid` is gone: its draft goes with it.
pub(super) fn forget(tid: i64) {
    if let Some(k) = key_of(tid) {
        Local.remove(&k);
    }
}

/// What was open as another conversation opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Left {
    /// No conversation: text in the composer is no conversation's.
    Nothing,
    /// A conversation, by the key its draft is kept under (`None`: it keeps
    /// none).
    Open(Option<String>),
}

/// How the composer's text goes to the conversation that opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum How {
    /// It takes its own draft.
    Plain,
    /// A New chat: it starts with the parked text, if any.
    Made,
    /// The same conversation under a new id (Keep): the text stays.
    Carry,
}

/// The rules: what is written where, and what the composer shows.
#[derive(Debug, Default)]
pub(super) struct Book {
    /// The text last loaded from or written to storage for the open
    /// conversation, by its key: a save of the same text writes nothing.
    last: Option<(String, String)>,
    /// The open conversation and the key its draft goes under, decided as
    /// it opened.
    open: Option<(i64, Option<String>)>,
    /// Text the shelf refused to store, by key: kept here while the page
    /// lives, and read before the shelf.
    held: std::collections::HashMap<String, String>,
    /// The shelf refused a write; `said` once the page said so.
    refused: bool,
    said: bool,
}

/// How an open went for the composer ([`Book::open`]).
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Opened {
    /// What the composer shows now; `None`: it keeps its text.
    pub shows: Option<String>,
    /// Text no conversation holds waits for the next New chat (parked now,
    /// or found waiting as the page opened), and the page has not said so
    /// for this text yet.
    pub parked: bool,
}

impl Book {
    fn get(&self, s: &impl Shelf, key: &str) -> Option<String> {
        self.held.get(key).cloned().or_else(|| s.get(key))
    }

    fn put(&mut self, s: &impl Shelf, key: &str, text: &str) {
        if s.set(key, text) {
            self.held.remove(key);
        } else {
            self.held.insert(key.to_string(), text.to_string());
            self.refused = true;
        }
    }

    fn drop_key(&mut self, s: &impl Shelf, key: &str) {
        self.held.remove(key);
        s.remove(key);
        if key == PARKED {
            s.remove(PARKED_SAID);
        }
    }

    /// Store `text` under `key`; a blank one removes it.
    fn write(&mut self, s: &impl Shelf, key: &str, text: &str) {
        if text.trim().is_empty() {
            self.drop_key(s, key);
        } else {
            self.put(s, key, text);
        }
    }

    /// Whether the shelf refused a write and the page has not said so yet;
    /// asked, it counts as said.
    pub(super) fn tell_refusal(&mut self) -> bool {
        let tell = self.refused && !self.said;
        self.said |= tell;
        tell
    }

    /// The key conversation `tid`'s draft goes under: the one decided as it
    /// opened while it is the open one, else `now`'s.
    pub(super) fn key_for(&self, tid: i64, now: impl Fn(i64) -> Option<String>) -> Option<String> {
        match &self.open {
            Some((id, k)) if *id == tid => k.clone(),
            _ => now(tid),
        }
    }

    /// Save `text` under `key` unless it is what the key last held here.
    pub(super) fn save(&mut self, s: &impl Shelf, key: Option<&str>, text: &str) {
        let Some(key) = key else { return };
        if self
            .last
            .as_ref()
            .is_some_and(|(k, t)| k == key && t == text)
        {
            return;
        }
        self.write(s, key, text);
        self.last = Some((key.to_string(), text.to_string()));
    }

    fn load(&mut self, s: &impl Shelf, key: Option<&str>) -> String {
        let text = key.and_then(|k| self.get(s, k)).unwrap_or_default();
        self.last = key.map(|k| (k.to_string(), text.clone()));
        text
    }

    /// Text no conversation holds waits for the next New chat, after what
    /// waits already.
    fn park(&mut self, s: &impl Shelf, text: &str) {
        if text.trim().is_empty() {
            return;
        }
        let parked = self.get(s, PARKED).filter(|p| !p.trim().is_empty());
        match parked {
            Some(p) if p != text => self.put(s, PARKED, &format!("{p}\n\n{text}")),
            _ => self.put(s, PARKED, text),
        }
    }

    /// Conversation `id` opens in place of `left` (the one open until now,
    /// if any), the composer holding `text`. `now` is a conversation's key
    /// as the page would decide it now: the one that opens takes its key
    /// from it, the one left keeps the key decided as it opened.
    pub(super) fn open(
        &mut self,
        s: &impl Shelf,
        left: Option<i64>,
        id: i64,
        how: How,
        text: &str,
        now: impl Fn(i64) -> Option<String>,
    ) -> Opened {
        let to = now(id);
        let left = match left {
            Some(l) => Left::Open(self.key_for(l, &now)),
            None => Left::Nothing,
        };
        // Text left where no conversation holds it, or in a new one.
        let unheld = match &left {
            Left::Nothing => true,
            Left::Open(k) => k.as_deref() == Some(PARKED),
        };
        let parked = unheld
            && !text.trim().is_empty()
            && match how {
                How::Plain => true,
                How::Made => to.is_none(),
                How::Carry => false,
            };
        // The page's first open (back from another page, a reload) of a
        // stored conversation while text waits for the next New chat: the
        // page says where it is, as it does when it parks it.
        let waits = matches!(left, Left::Nothing)
            && how == How::Plain
            && to.as_deref() != Some(PARKED)
            && self.get(s, PARKED).is_some_and(|p| !p.trim().is_empty());
        let shows = self.switch(s, left, to.as_deref(), how, text);
        self.open = Some((id, to));
        // Said once per text: what waits now, unless that is what was said.
        let parked = (parked || waits)
            && match self.get(s, PARKED).filter(|p| !p.trim().is_empty()) {
                Some(p) if s.get(PARKED_SAID).as_deref() != Some(p.as_str()) => {
                    s.set(PARKED_SAID, &p);
                    true
                }
                _ => false,
            };
        Opened { shows, parked }
    }

    /// The conversation kept under `to` opens in place of `left`, the
    /// composer holding `text`: what the composer shows now (`None`: it
    /// keeps its text).
    pub(super) fn switch(
        &mut self,
        s: &impl Shelf,
        left: Left,
        to: Option<&str>,
        how: How,
        text: &str,
    ) -> Option<String> {
        if how == How::Carry {
            if let Left::Open(Some(k)) = &left {
                if Some(k.as_str()) != to {
                    self.drop_key(s, k);
                }
            }
            self.last = None;
            self.save(s, to, text);
            return None;
        }
        match left {
            Left::Open(k) => self.save(s, k.as_deref(), text),
            Left::Nothing => self.park(s, text),
        }
        let Some(to) = to.filter(|_| how == How::Made) else {
            return Some(self.load(s, to));
        };
        let parked = self.get(s, PARKED).unwrap_or_default();
        if to != PARKED {
            self.write(s, to, &parked);
            self.drop_key(s, PARKED);
        }
        self.last = Some((to.to_string(), parked.clone()));
        Some(parked)
    }

    /// The draft kept under `key` was sent (or its conversation deleted).
    pub(super) fn sent(&mut self, s: &impl Shelf, key: Option<&str>) {
        let Some(key) = key else { return };
        self.drop_key(s, key);
        self.last = Some((key.to_string(), String::new()));
    }
}

/// The page's draft saving: the text, read from the composer's box when it
/// is mounted, saved for the conversation open when it rests. `Copy`.
#[derive(Clone, Copy)]
pub(super) struct Drafts {
    current: Memo<Option<i64>>,
    composer: RwSignal<String>,
    ta: NodeRef<leptos::html::Textarea>,
    timer: StoredValue<Option<TimeoutHandle>>,
    book: StoredValue<Book>,
    pending: super::pending::Pending,
    toasts: StoredValue<lmgw_ui_kit::widgets::Toasts>,
}

impl Drafts {
    /// Saving for the page: whenever the composer's text changes, the open
    /// conversation's draft is saved once it rests; when the page goes or
    /// the browser leaves it, at once.
    pub(super) fn install(
        current: Memo<Option<i64>>,
        composer: RwSignal<String>,
        ta: NodeRef<leptos::html::Textarea>,
        pending: super::pending::Pending,
    ) -> Self {
        let d = Self {
            current,
            composer,
            ta,
            timer: StoredValue::new(None),
            book: StoredValue::new(Book::default()),
            pending,
            toasts: StoredValue::new(lmgw_ui_kit::widgets::use_toasts()),
        };
        Effect::new(move |prev: Option<()>| {
            composer.track();
            if prev.is_some() {
                d.schedule();
            }
        });
        let leaving = window_event_listener_untyped("pagehide", move |_| d.flush());
        on_cleanup(move || {
            leaving.remove();
            d.flush();
        });
        d
    }

    /// The key conversation `tid`'s draft would go under now: a new
    /// conversation's is the parked text's.
    fn key_now(self, tid: i64) -> Option<String> {
        if tid < 0 && self.pending.is(tid) {
            Some(PARKED.to_string())
        } else {
            key_of(tid)
        }
    }

    /// The key conversation `tid`'s draft goes under ([`Book::key_for`]).
    fn key(self, tid: i64) -> Option<String> {
        self.book
            .try_with_value(|b| b.key_for(tid, |t| self.key_now(t)))
            .flatten()
    }

    /// The text as it is now: the box's own, else the signal's.
    fn text(self) -> Option<String> {
        match self.ta.try_get_untracked().flatten() {
            Some(el) => Some(el.value()),
            None => self.composer.try_get_untracked(),
        }
    }

    fn cancel(self) {
        if let Some(h) = self.timer.try_get_value().flatten() {
            h.clear();
            self.timer.try_set_value(None);
        }
    }

    fn schedule(self) {
        self.cancel();
        if let Ok(h) = set_timeout_with_handle(move || self.flush(), REST) {
            self.timer.try_set_value(Some(h));
        }
    }

    /// The browser refused a write: said once for the page's life.
    fn tell_refusal(self) {
        if self
            .book
            .try_update_value(Book::tell_refusal)
            .unwrap_or(false)
        {
            if let Some(t) = self.toasts.try_get_value() {
                t.warn_for("Keeping the draft", NOT_STORED_NOTE);
            }
        }
    }

    /// Save the open conversation's draft now.
    pub(super) fn flush(self) {
        self.cancel();
        let Some(Some(tid)) = self.current.try_get_untracked() else {
            return;
        };
        let Some(text) = self.text() else { return };
        let key = self.key(tid);
        self.book
            .try_update_value(|b| b.save(&Local, key.as_deref(), &text));
        self.tell_refusal();
    }

    /// Conversation `id` opens in place of `left` (the one that was open,
    /// if any): `left` keeps what the composer holds, and the composer
    /// shows what [`Book::switch`] says. Whether text no conversation held
    /// was parked for the next New chat (the page says so).
    pub(super) fn switch(self, left: Option<i64>, id: i64, how: How) -> bool {
        self.cancel();
        let text = self.text().unwrap_or_default();
        let opened = self
            .book
            .try_update_value(|b| b.open(&Local, left, id, how, &text, |t| self.key_now(t)));
        self.tell_refusal();
        let Some(Opened { shows, parked }) = opened else {
            return false;
        };
        if let Some(t) = shows {
            self.composer.set(t);
        }
        parked
    }

    /// Conversation `tid`'s draft was sent (or the conversation deleted).
    pub(super) fn sent(self, tid: i64) {
        self.cancel();
        let key = self.key(tid);
        self.book
            .try_update_value(|b| b.sent(&Local, key.as_deref()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    /// A shelf; `full` refuses every write, as a full `localStorage` does.
    #[derive(Default)]
    struct Map(RefCell<BTreeMap<String, String>>, std::cell::Cell<bool>);

    impl Shelf for Map {
        fn get(&self, key: &str) -> Option<String> {
            self.0.borrow().get(key).cloned()
        }
        fn set(&self, key: &str, text: &str) -> bool {
            if self.1.get() {
                return false;
            }
            self.0.borrow_mut().insert(key.into(), text.into());
            true
        }
        fn remove(&self, key: &str) {
            self.0.borrow_mut().remove(key);
        }
    }

    fn k(tid: i64) -> Option<String> {
        key_of(tid)
    }

    /// A draft whose conversation was deleted elsewhere: opening another
    /// conversation shows that one's own draft, never the rescued text, and
    /// the rescued text waits for the next New chat.
    #[test]
    fn rescued_text_never_goes_into_the_conversation_that_opens() {
        let s = Map::default();
        s.set("lmgw.chat.draft.77", "B own draft");
        let mut b = Book::default();
        let shows = b.switch(
            &s,
            Left::Nothing,
            k(77).as_deref(),
            How::Plain,
            "secret meant for D",
        );
        assert_eq!(shows.as_deref(), Some("B own draft"));
        assert_eq!(s.get("lmgw.chat.draft.77").as_deref(), Some("B own draft"));
        assert_eq!(s.get(PARKED).as_deref(), Some("secret meant for D"));
        // The next New chat starts with it, and the key goes.
        let shows = b.switch(
            &s,
            Left::Open(k(77)),
            k(80).as_deref(),
            How::Made,
            "B own draft",
        );
        assert_eq!(shows.as_deref(), Some("secret meant for D"));
        assert_eq!(s.get(PARKED), None);
        assert_eq!(
            s.get("lmgw.chat.draft.80").as_deref(),
            Some("secret meant for D")
        );
    }

    #[test]
    fn parked_text_adds_to_what_waits_already() {
        let s = Map::default();
        let mut b = Book::default();
        b.switch(&s, Left::Nothing, k(1).as_deref(), How::Plain, "one");
        b.switch(&s, Left::Nothing, k(1).as_deref(), How::Plain, "two");
        assert_eq!(s.get(PARKED).as_deref(), Some("one\n\ntwo"));
        b.switch(&s, Left::Nothing, k(1).as_deref(), How::Plain, "  ");
        assert_eq!(s.get(PARKED).as_deref(), Some("one\n\ntwo"));
    }

    /// Keep: the temporary chat's unsent text stays in the composer and is
    /// the kept conversation's draft.
    #[test]
    fn keep_carries_the_text_to_the_kept_conversation() {
        let s = Map::default();
        let mut b = Book::default();
        let shows = b.switch(
            &s,
            Left::Open(k(-4)),
            k(91).as_deref(),
            How::Carry,
            "unsent text before Keep",
        );
        assert_eq!(shows, None);
        assert_eq!(
            s.get("lmgw.chat.draft.91").as_deref(),
            Some("unsent text before Keep")
        );
        // Leaving a temporary chat for another conversation drops its text.
        let shows = b.switch(&s, Left::Open(k(-5)), k(91).as_deref(), How::Plain, "x");
        assert_eq!(shows.as_deref(), Some("unsent text before Keep"));
    }

    /// Two tabs on one conversation: the tab that did not change the draft
    /// writes nothing when it moves on, so the other tab's draft stays.
    #[test]
    fn an_untouched_box_never_overwrites_the_stored_draft() {
        let s = Map::default();
        let mut tab2 = Book::default();
        assert_eq!(
            tab2.switch(&s, Left::Nothing, k(78).as_deref(), How::Plain, "")
                .as_deref(),
            Some("")
        );
        // Tab one types and saves.
        let mut tab1 = Book::default();
        tab1.save(&s, k(78).as_deref(), "typed in tab one");
        // Tab two leaves, its box as it loaded it.
        tab2.switch(&s, Left::Open(k(78)), k(79).as_deref(), How::Plain, "");
        tab2.save(&s, k(79).as_deref(), "");
        assert_eq!(
            s.get("lmgw.chat.draft.78").as_deref(),
            Some("typed in tab one")
        );
        // A box the page changed is written, blank or not.
        let mut b = Book::default();
        b.switch(&s, Left::Nothing, k(78).as_deref(), How::Plain, "");
        b.save(&s, k(78).as_deref(), "");
        assert_eq!(s.get("lmgw.chat.draft.78"), None);
    }

    #[test]
    fn a_sent_draft_goes_and_stays_gone() {
        let s = Map::default();
        let mut b = Book::default();
        b.save(&s, k(5).as_deref(), "hello");
        b.sent(&s, k(5).as_deref());
        assert_eq!(s.get("lmgw.chat.draft.5"), None);
        b.save(&s, k(5).as_deref(), "");
        assert_eq!(s.get("lmgw.chat.draft.5"), None);
    }

    #[test]
    fn a_temporary_conversation_keeps_no_draft_and_takes_no_parked_text() {
        let s = Map::default();
        s.set(PARKED, "waits");
        let mut b = Book::default();
        let shows = b.switch(&s, Left::Open(k(3)), k(-2).as_deref(), How::Made, "");
        assert_eq!(shows.as_deref(), Some(""));
        assert_eq!(s.get(PARKED).as_deref(), Some("waits"));
        b.save(&s, k(-2).as_deref(), "typed");
        assert_eq!(s.get(PARKED).as_deref(), Some("waits"));
    }

    /// A new conversation not stored yet keeps its text under the parked
    /// key: left unsent it waits for the next New chat, kept by its first
    /// Send it goes with the stored conversation.
    #[test]
    fn a_new_conversations_text_waits_and_goes_with_its_keep() {
        let s = Map::default();
        let mut b = Book::default();
        let p = Some(PARKED.to_string());
        let shows = b.switch(
            &s,
            Left::Open(p.clone()),
            k(5).as_deref(),
            How::Plain,
            "typed in new",
        );
        assert_eq!(shows.as_deref(), Some(""));
        assert_eq!(s.get(PARKED).as_deref(), Some("typed in new"));
        let shows = b.switch(&s, Left::Open(k(5)), Some(PARKED), How::Made, "");
        assert_eq!(shows.as_deref(), Some("typed in new"));
        assert_eq!(s.get(PARKED).as_deref(), Some("typed in new"));
        let shows = b.switch(
            &s,
            Left::Open(p),
            k(9).as_deref(),
            How::Carry,
            "typed in new",
        );
        assert_eq!(shows, None);
        assert_eq!(s.get(PARKED), None);
        assert_eq!(s.get("lmgw.chat.draft.9").as_deref(), Some("typed in new"));
    }

    /// The page's pending marks, as `Drafts::key_now` reads them.
    struct Marks(RefCell<Vec<i64>>);

    impl Marks {
        fn now(&self) -> impl Fn(i64) -> Option<String> + '_ {
            move |t| {
                if self.0.borrow().contains(&t) {
                    Some(PARKED.to_string())
                } else {
                    key_of(t)
                }
            }
        }
        fn clear(&self, t: i64) {
            self.0.borrow_mut().retain(|x| *x != t);
        }
    }

    /// The first Send of a new conversation, in the page's order: New
    /// conversation marks -4 and opens it, the text rests (saved under the
    /// parked key), the Keep answers and takes the mark away, then the kept
    /// conversation 79 opens carrying the text, and the Send clears it. The
    /// parked key is empty after, and the next New conversation starts
    /// empty.
    #[test]
    fn a_first_send_takes_its_text_out_of_the_parked_key() {
        let s = Map::default();
        let marks = Marks(RefCell::new(vec![-4]));
        let mut b = Book::default();
        b.open(&s, Some(77), -4, How::Made, "", marks.now());
        let key = b.key_for(-4, marks.now());
        b.save(&s, key.as_deref(), "alpha first message");
        assert_eq!(s.get(PARKED).as_deref(), Some("alpha first message"));
        // `keep_first`: the mark goes before the kept conversation opens.
        marks.clear(-4);
        let o = b.open(
            &s,
            Some(-4),
            79,
            How::Carry,
            "alpha first message",
            marks.now(),
        );
        assert_eq!(
            o,
            Opened {
                shows: None,
                parked: false
            }
        );
        assert_eq!(s.get(PARKED), None);
        // The Send that follows.
        let key = b.key_for(79, marks.now());
        b.sent(&s, key.as_deref());
        assert_eq!(s.get("lmgw.chat.draft.79"), None);
        // The next New conversation.
        marks.0.borrow_mut().push(-5);
        let o = b.open(&s, Some(79), -5, How::Made, "", marks.now());
        assert_eq!(o.shows.as_deref(), Some(""));
    }

    /// Text typed into a new conversation, another one opened before the
    /// text rested: `show` takes the left one's mark away before the
    /// switch; the text is parked all the same, and the page says so.
    #[test]
    fn a_quick_switch_from_a_new_conversation_parks_its_text() {
        let s = Map::default();
        s.set("lmgw.chat.draft.77", "B own draft");
        let marks = Marks(RefCell::new(vec![-4]));
        let mut b = Book::default();
        b.open(&s, Some(77), -4, How::Made, "B own draft", marks.now());
        // `show`: `pending.clear(left)`, then the switch.
        marks.clear(-4);
        let o = b.open(
            &s,
            Some(-4),
            77,
            How::Plain,
            "gamma typed then switched",
            marks.now(),
        );
        assert_eq!(
            o,
            Opened {
                shows: Some("B own draft".into()),
                parked: true
            }
        );
        assert_eq!(s.get(PARKED).as_deref(), Some("gamma typed then switched"));
        // The next New conversation starts with it.
        marks.0.borrow_mut().push(-6);
        let o = b.open(&s, Some(77), -6, How::Made, "B own draft", marks.now());
        assert_eq!(o.shows.as_deref(), Some("gamma typed then switched"));
    }

    /// Text left in a new conversation waits under the parked key when the
    /// page goes (another page opened): back on the Chat, the stored
    /// conversation that opens says where the text is; a New chat that opens
    /// takes it, and with nothing waiting nothing is said.
    #[test]
    fn coming_back_to_a_stored_conversation_says_text_waits() {
        let s = Map::default();
        s.set(PARKED, "left in new");
        let marks = Marks(RefCell::new(vec![]));
        let mut b = Book::default();
        let o = b.open(&s, None, 77, How::Plain, "", marks.now());
        assert_eq!(
            o,
            Opened {
                shows: Some(String::new()),
                parked: true
            }
        );
        assert_eq!(s.get(PARKED).as_deref(), Some("left in new"));
        // Back once more with the same text waiting: said already.
        let mut b = Book::default();
        assert!(!b.open(&s, None, 77, How::Plain, "", marks.now()).parked);
        let mut b = Book::default();
        marks.0.borrow_mut().push(-3);
        let o = b.open(&s, None, -3, How::Made, "", marks.now());
        assert_eq!(o.shows.as_deref(), Some("left in new"));
        assert!(!o.parked);
        // Sent from the New chat: the same text parked again is said again.
        b.sent(&s, Some(PARKED));
        s.set(PARKED, "left in new");
        let mut b = Book::default();
        assert!(b.open(&s, None, 77, How::Plain, "", marks.now()).parked);
        s.remove(PARKED);
        let mut b = Book::default();
        assert!(!b.open(&s, None, 77, How::Plain, "", marks.now()).parked);
    }

    /// A full browser storage: the draft is kept in memory for the page's
    /// life, comes back on a switch back, and the refusal is said once.
    #[test]
    fn a_refused_write_keeps_the_draft_in_memory_and_is_said_once() {
        let s = Map::default();
        s.1.set(true);
        let marks = Marks(RefCell::new(vec![]));
        let mut b = Book::default();
        b.open(&s, None, 82, How::Plain, "", marks.now());
        b.save(&s, k(82).as_deref(), "typed in 82");
        assert_eq!(s.get("lmgw.chat.draft.82"), None);
        assert!(b.tell_refusal());
        let o = b.open(&s, Some(82), 83, How::Plain, "typed in 82", marks.now());
        assert_eq!(o.shows.as_deref(), Some(""));
        let o = b.open(&s, Some(83), 82, How::Plain, "", marks.now());
        assert_eq!(o.shows.as_deref(), Some("typed in 82"));
        assert!(!b.tell_refusal(), "said once");
        // Stored once the browser takes it again: memory lets go.
        s.1.set(false);
        b.save(&s, k(82).as_deref(), "typed in 82, more");
        assert_eq!(
            s.get("lmgw.chat.draft.82").as_deref(),
            Some("typed in 82, more")
        );
        assert!(b.held.is_empty());
    }
}
