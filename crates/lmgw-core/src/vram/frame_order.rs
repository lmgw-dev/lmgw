//! The order of the live stream's `vram` frames ([`super::broadcast`]).
//!
//! Each broadcast builds its view in a task of its own, and a view awaits a
//! driver read, so two broadcasts spawned close together can finish in the
//! other order: the older view would then stand until the next frame. Each
//! takes a number when it is spawned, and a view goes out only when no view
//! of a later number went out before it; the check and the send are one
//! step under a lock, so two views never pass each other between them. A
//! dropped view is older than one already sent, which was read after it was
//! asked for.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

#[derive(Default)]
pub(crate) struct FrameOrder {
    /// The last number handed out.
    next: AtomicU64,
    /// The number of the last view sent. Held while a view is sent.
    sent: Mutex<u64>,
}

impl FrameOrder {
    /// A broadcast's number, taken when it is spawned.
    pub(crate) fn ticket(&self) -> u64 {
        self.next.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Run `send` for the view of `ticket` unless a later one went out
    /// already; whether it ran.
    pub(crate) fn send_if_newest(&self, ticket: u64, send: impl FnOnce()) -> bool {
        let mut sent = self.sent.lock().unwrap_or_else(|e| e.into_inner());
        if *sent > ticket {
            return false;
        }
        *sent = ticket;
        send();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::FrameOrder;

    /// Views that finish in the order they were asked for all go out; one
    /// that finishes after a later one was sent does not.
    #[test]
    fn an_older_view_after_a_newer_one_is_dropped() {
        let o = FrameOrder::default();
        let (a, b, c) = (o.ticket(), o.ticket(), o.ticket());
        assert!(a < b && b < c);
        assert!(o.send_if_newest(a, || {}));
        assert!(o.send_if_newest(c, || {}));
        let mut ran = false;
        assert!(!o.send_if_newest(b, || ran = true));
        assert!(!ran, "the older view is not sent");
        let d = o.ticket();
        assert!(o.send_if_newest(d, || {}));
    }
}
