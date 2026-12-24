//! Input a page holds outside any guarded draft (a lab's typed prompt, a
//! picked file): registered with [`use_unsaved_input`], it keeps the page
//! mounted under a "Sign in again", as a draft with changes does.

use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};

use leptos::prelude::*;

static NEXT: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static HELD: RefCell<Vec<(u64, Signal<bool>)>> = const { RefCell::new(Vec::new()) };
}

/// Tell the session that this page holds input while `holds` is true,
/// until the calling component unmounts. A sign-in over the page then keeps
/// it (its reads run again) rather than mounting the routes anew, which
/// would drop what was typed. A form whose changes the leave guard watches
/// needs nothing more; this is for input no guard counts.
///
/// ```ignore
/// crate::session::use_unsaved_input(Signal::derive(move || !prompt.with(String::is_empty)));
/// ```
pub fn use_unsaved_input(holds: impl Into<Signal<bool>>) {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let holds = holds.into();
    HELD.with(|h| h.borrow_mut().push((id, holds)));
    on_cleanup(move || {
        HELD.with(|h| h.borrow_mut().retain(|(i, _)| *i != id));
    });
}

/// Whether a mounted page says it holds input now (untracked).
pub(super) fn any_held() -> bool {
    HELD.with(|h| {
        h.borrow()
            .iter()
            .any(|(_, s)| s.try_get_untracked().unwrap_or(false))
    })
}
