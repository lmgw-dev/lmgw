//! Whether a failed read is one the host already says, so the Chat need not:
//! while lmgw is not answering, the dashboard shows one strip that says so
//! and that it is retrying, and hands the Chat that state (`ChatHost::down`).
//! A read that got no answer then is part of that outage, and the Chat's own
//! words for it would say the same thing again. A failure lmgw answered (a
//! refusal, a body that does not read) is the Chat's to say, outage or not;
//! and a host without such a state (the sidebar) has the Chat say every
//! failure.
//!
//! The thread list's own error line and the search's follow the same state
//! (`chat::list`, `chat_search`).

use leptos::prelude::*;
use lmgw_ui_kit::http::Error;

/// The host's "lmgw is not answering", when it has one.
#[derive(Clone, Copy, Default)]
pub(crate) struct HostDown(Option<Signal<bool>>);

impl HostDown {
    /// The host's, as the page reads it while it is set up.
    pub(crate) fn of_host() -> Self {
        Self(use_context::<crate::host::ChatHost>().and_then(|h| h.down))
    }

    /// The host says lmgw is not answering, now (untracked; `false` once the
    /// page is gone or for a host without the state).
    pub(crate) fn now(self) -> bool {
        self.0.and_then(|d| d.try_get_untracked()).unwrap_or(false)
    }

    /// The same, tracked.
    pub(crate) fn get(self) -> bool {
        self.0.and_then(|d| d.try_get()).unwrap_or(false)
    }
}

/// `e` is a read that got no answer while the host says lmgw is not
/// answering (module doc).
pub(crate) fn said_by_host(e: &Error, down: HostDown) -> bool {
    matches!(e, Error::Transport(_)) && down.now()
}
