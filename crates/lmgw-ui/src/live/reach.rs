//! What a page's own `/api` reads say about the gateway, next to the stream:
//! a read the gateway did not answer at all (a transport failure, not an
//! error answer) marks the connection `Down` when the stream has gone
//! unheard too (over a tick and a second, `conn::read_failure_lowers`),
//! else it is that read's failure alone; a read it answered while the
//! stream waits to reopen reopens it now. `Up` still comes only from the
//! stream's next frame, which is also what bumps
//! [`use_reconnect`](super::use_reconnect).

use std::cell::Cell;

use super::{conn, wake};

thread_local! {
    /// The bus's connection, while the bus lives.
    static LINK: Cell<Option<conn::Link>> = const { Cell::new(None) };
}

/// Hand the bus's connection to [`note_reach`] until the bus's owner goes.
pub(super) fn install(link: conn::Link) {
    LINK.with(|l| l.set(Some(link)));
    leptos::prelude::on_cleanup(|| LINK.with(|l| l.set(None)));
}

/// Report how an `/api` read went: `answered` when the gateway answered it
/// (any status), `false` only when it did not answer at all. The http
/// layer's hook ([`provide_live_bus`](super::provide_live_bus) registers it)
/// calls it for every read; signed out, or before the bus is up, it does
/// nothing.
pub fn note_reach(answered: bool) {
    let Some(link) = LINK.with(Cell::get) else {
        return;
    };
    if crate::session::is_locked() {
        return;
    }
    if answered {
        wake::now();
    } else {
        link.read_failed();
    }
}
