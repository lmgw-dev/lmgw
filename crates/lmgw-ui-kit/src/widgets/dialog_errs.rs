//! Which open [`super::Modal`] an error toast belongs to.
//!
//! A [`super::Toasts`] handle taken with [`super::use_toasts`] remembers the
//! reactive owner it was taken under. An open modal registers its body's
//! owner: an error raised through a handle taken in the dialog's body (or
//! anything rendered inside it) is the dialog's own, shown in it instead of
//! on the stack. With dialogs nested, the innermost open one whose body holds
//! the handle takes it.
//!
//! Nothing else is guessed: an action the dialog's own buttons run from the
//! component that renders it reports its failure through the dialog's
//! `error` signal ([`super::Modal`]'s and [`super::ConfirmDelete`]'s), and
//! any other error (a page's poll or the live bus, a handle taken outside the
//! body) stays a toast and outlives the dialog.

use std::cell::RefCell;

use leptos::prelude::*;
use leptos::reactive::owner::{Owner, WeakOwner};

/// The errors a dialog shows: `(toast id, message)`.
pub(crate) type Sink = RwSignal<Vec<(u64, String)>>;

/// An owner, held weakly in the arena.
pub(crate) type Held = StoredValue<Option<WeakOwner>, LocalStorage>;

/// An open dialog, as its errors are routed.
#[derive(Clone, Copy)]
pub(crate) struct Dialog {
    /// Its body's owner, from the body's first mount on.
    pub body: Held,
    pub sink: Sink,
}

struct Open {
    key: u64,
    dialog: Dialog,
}

thread_local! {
    static OPEN: RefCell<Vec<Open>> = const { RefCell::new(Vec::new()) };
}

/// The modal `key` is open.
pub(crate) fn opened(key: u64, dialog: Dialog) {
    OPEN.with(|o| {
        let mut o = o.borrow_mut();
        o.retain(|d| d.key != key);
        o.push(Open { key, dialog });
    });
}

/// The modal `key` closed (or went away).
pub(crate) fn closed(key: u64) {
    OPEN.with(|o| o.borrow_mut().retain(|d| d.key != key));
}

/// Is `origin` `scope` or inside it?
fn within(origin: &Owner, scope: &Held) -> bool {
    let Some(scope) = scope
        .try_with_value(|s| s.as_ref().and_then(WeakOwner::upgrade))
        .flatten()
    else {
        return false;
    };
    let mut at = Some(origin.clone());
    while let Some(owner) = at {
        if owner == scope {
            return true;
        }
        at = owner.parent();
    }
    false
}

/// Where an error raised through a handle taken under `origin` goes: the
/// innermost open dialog whose body holds it (see the module's doc).
pub(crate) fn sink_for(origin: &Owner) -> Option<Sink> {
    OPEN.with(|o| {
        let o = o.borrow();
        // The latest opened first: a later dialog is on top.
        o.iter()
            .rev()
            .find_map(|Open { dialog: d, .. }| within(origin, &d.body).then_some(d.sink))
    })
}

/// Take the errors `ids` out of every open dialog: a newer word on the same
/// action took their place.
pub(crate) fn forget(ids: &[u64]) {
    OPEN.with(|o| {
        for d in o.borrow().iter() {
            if d.dialog
                .sink
                .try_with_untracked(|e| e.iter().any(|(id, _)| ids.contains(id)))
                .unwrap_or(false)
            {
                d.dialog
                    .sink
                    .try_update(|e| e.retain(|(id, _)| !ids.contains(id)));
            }
        }
    });
}

/// Does an open dialog still show error `id`?
pub(crate) fn holds(id: u64) -> bool {
    OPEN.with(|o| {
        o.borrow().iter().any(|d| {
            d.dialog
                .sink
                .try_with_untracked(|e| e.iter().any(|(x, _)| *x == id))
                .unwrap_or(false)
        })
    })
}
