//! A session that ends under a page the host keeps on screen: the host asks
//! for the sign-in over it ([`sign_in_in_place`]), so a refusal for the
//! missing session says that instead of the gateway's words (which point at
//! the login link), and once the host signs in again ([`session_resumed`])
//! what those refusals left on screen goes: their toasts, and a save pill's
//! "Not saved: …" about them, so the pending save can simply be pressed again.
//!
//! A host that swaps its page for a sign-in card sets nothing here: its
//! refusals keep the gateway's words, and nothing is cleared.

use std::cell::{Cell, RefCell};

use leptos::prelude::*;

thread_local! {
    /// The words a `401 session_required` carries in this host, when it
    /// asks for the sign-in in place.
    static WORDS: Cell<Option<&'static str>> = const { Cell::new(None) };
    /// From a `401 session_required` until [`session_resumed`].
    static ENDED: RefCell<Option<ArcRwSignal<bool>>> = const { RefCell::new(None) };
}

fn ended() -> ArcRwSignal<bool> {
    ENDED.with(|e| {
        e.borrow_mut()
            .get_or_insert_with(|| ArcRwSignal::new(false))
            .clone()
    })
}

/// This host asks for the sign-in over the page it keeps: a refusal for a
/// missing session reads `words` ("The session ended. Sign in again, then
/// try again"). Once, at boot.
pub fn sign_in_in_place(words: &'static str) {
    WORDS.with(|w| w.set(Some(words)));
}

/// The words a refusal for a missing session carries here, if the host set
/// them.
pub(crate) fn words() -> Option<&'static str> {
    WORDS.with(Cell::get)
}

/// A refusal said the session is gone.
pub(crate) fn mark_ended() {
    let e = ended();
    if !e.get_untracked() {
        e.set(true);
    }
}

/// The host signed in again: what the refusals for the missing session left
/// on screen goes ([`stale`]).
pub fn session_resumed() {
    let e = ended();
    if e.get_untracked() {
        e.set(false);
    }
}

/// Tracked: whether a refusal said the session is gone since the last
/// [`session_resumed`].
pub(crate) fn is_ended() -> bool {
    ended().get()
}

/// Whether `message` is a refusal for a missing session that a sign-in has
/// answered since (tracked): it is shown no more. Always `false` in a host
/// that set no words.
pub fn stale(message: &str) -> bool {
    words().is_some_and(|w| message.contains(w)) && !is_ended()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_refusal_goes_stale_once_signed_in_again() {
        // No words set: nothing is ever stale.
        mark_ended();
        session_resumed();
        assert!(!stale("Not saved: anything"));

        sign_in_in_place("The session ended. Sign in again, then try again");
        let said = "Not saved: The session ended. Sign in again, then try again";
        mark_ended();
        assert!(!stale(said), "shown while the session is gone");
        session_resumed();
        assert!(stale(said), "gone once signed in again");
        assert!(!stale("Not saved: A name is needed"), "other errors stay");
        // The next refusal shows again.
        mark_ended();
        assert!(!stale(said));
    }
}
