//! Whether the gateway answers: the live stream's connection as a state the
//! shell and the pages read, and a counter that moves each time the stream
//! comes back after an outage.
//!
//! The stream is the app's one long-lived connection, so it is what notices
//! first that the gateway is gone (the browser drops it at once) and that it
//! is back (the next stream opens). A single slow answer to a page's read
//! does not touch it, and neither does a single read that got no answer
//! while the stream is heard from ([`read_failure_lowers`]): that is the
//! read's own failure, said where it was made.
//!
//! - [`use_connection`]: `Connecting` until the first stream opened, `Up`
//!   while one is open, `Down` from a stream error (or a read that got no
//!   answer while the stream was overdue too) until the stream is heard
//!   from again. The shell shows its strip and quiets the live figures while
//!   it is `Down`.
//! - [`use_reconnect`]: bumps on every `Down` → `Up`, and on the first
//!   opening after a sign-in that kept the page under it. A page's main read
//!   that should be fresh again after an outage tracks it:
//!
//!   ```ignore
//!   let reconnect = crate::live::use_reconnect();
//!   let rows = LocalResource::new(move || { reconnect.track(); load_rows() });
//!   ```
//!
//!   A list read whose Retry goes through the list pane's `ListNotice` is
//!   re-run by the notice itself; tracking the counter for it as well would
//!   read twice.

use leptos::prelude::*;

/// The live stream's connection, as the shell shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnState {
    /// No stream has opened yet since the page loaded or signed in.
    Connecting,
    /// A stream is open.
    Up,
    /// The stream failed and is being opened again. `figures_at` is when the
    /// last frame came (ms since the epoch): what the live figures on screen
    /// are as of; `None` when none came.
    Down { figures_at: Option<u64> },
}

impl ConnState {
    pub fn is_down(self) -> bool {
        matches!(self, Self::Down { .. })
    }
}

/// The connection's write side, for the stream loop. `Copy`; it lives as
/// long as the app, like the bus.
#[derive(Clone, Copy)]
pub(super) struct Link {
    state: RwSignal<ConnState>,
    reconnect: RwSignal<u64>,
    /// When the last frame came; not reactive, read when the state falls.
    last_frame: StoredValue<Option<u64>>,
    /// When the stream last opened or sent a frame (ms since the epoch).
    last_heard: StoredValue<Option<f64>>,
    /// The next opening is a reconnect whatever the state ([`Link::owe_reconnect`]).
    owed: StoredValue<bool>,
}

impl Link {
    pub(super) fn new() -> Self {
        Self {
            state: RwSignal::new(ConnState::Connecting),
            reconnect: RwSignal::new(0),
            last_frame: StoredValue::new(None),
            last_heard: StoredValue::new(None),
            owed: StoredValue::new(false),
        }
    }

    pub(super) fn state(self) -> ReadSignal<ConnState> {
        self.state.read_only()
    }

    pub(super) fn reconnect(self) -> ReadSignal<u64> {
        self.reconnect.read_only()
    }

    /// A frame came: the figures are as of now, and the stream is up.
    pub(super) fn frame(self) {
        self.last_frame.set_value(Some(js_sys::Date::now() as u64));
        self.up();
    }

    /// The stream opened. Coming back from `Down`, or the first opening a
    /// sign-in owes, bumps the counter.
    pub(super) fn up(self) {
        self.last_heard.set_value(Some(js_sys::Date::now()));
        let (next, bump) = on_up(self.state.get_untracked(), self.owed.get_value());
        if let Some(next) = next {
            self.state.set(next);
        }
        if bump {
            self.owed.set_value(false);
            self.reconnect.update(|n| *n += 1);
        }
    }

    /// The next opening counts as a reconnect: a sign-in kept the page
    /// under it, whose reads the missing session refused.
    pub(super) fn owe_reconnect(self) {
        self.owed.set_value(true);
    }

    /// A page's read got no answer at all: down when the stream is overdue
    /// as well ([`read_failure_lowers`]).
    pub(super) fn read_failed(self) {
        if read_failure_lowers(js_sys::Date::now(), self.last_heard.get_value()) {
            self.down();
        }
    }

    /// The stream failed.
    pub(super) fn down(self) {
        if let Some(next) = on_down(self.state.get_untracked(), self.last_frame.get_value()) {
            self.state.set(next);
        }
    }

    /// Signed out: no stream is wanted, and the pages a sign-in mounts read
    /// afresh anyway, so the next stream's opening is no reconnect (unless
    /// the sign-in kept its page and owes one, [`Link::owe_reconnect`]).
    pub(super) fn idle(self) {
        if self.state.get_untracked() != ConnState::Connecting {
            self.state.set(ConnState::Connecting);
        }
    }
}

/// The state after a stream opened or sent a frame (`None`: unchanged), and
/// whether that is a reconnect: coming back from `Down`, or `owed` (a
/// sign-in kept the page).
fn on_up(now: ConnState, owed: bool) -> (Option<ConnState>, bool) {
    match now {
        ConnState::Up => (None, owed),
        ConnState::Connecting => (Some(ConnState::Up), owed),
        ConnState::Down { .. } => (Some(ConnState::Up), true),
    }
}

/// How long the stream may go unheard before a read that got no answer
/// counts as the gateway's silence too: one server tick and a second.
const READ_OVERDUE_MS: f64 = super::stall::SERVER_TICK_MS + 1_000.0;

/// Whether a page's read that got no answer at all (`now`, ms) lowers the
/// connection: only while the stream is overdue as well, not heard from for
/// [`READ_OVERDUE_MS`] (or never). A read that fails while the stream ticks
/// is that request's own failure (a handler that dropped it, a proxy's
/// reset): it says so where it was made and raises no strip; a gateway that
/// is gone drops the stream itself.
fn read_failure_lowers(now: f64, last_heard: Option<f64>) -> bool {
    last_heard.is_none_or(|h| now - h > READ_OVERDUE_MS)
}

/// The state after a stream failed (`None`: unchanged — already down, with
/// the time the outage started from).
fn on_down(now: ConnState, last_frame: Option<u64>) -> Option<ConnState> {
    (!now.is_down()).then_some(ConnState::Down {
        figures_at: last_frame,
    })
}

/// How long the stream loop waits before its `attempt`-th reopen (0-based)
/// in one outage: 1, 2, 3 s, then every 3 s. A refused connection to a
/// gateway that is gone costs next to nothing, and a restarted one is found
/// within 3 s.
pub(super) fn backoff_ms(attempt: u32) -> u64 {
    const STEPS: [u64; 3] = [1_000, 2_000, 3_000];
    STEPS
        .get(attempt as usize)
        .copied()
        .unwrap_or(STEPS[STEPS.len() - 1])
}

/// The live stream's connection, tracked. `Down` raises the shell's strip.
///
/// ```ignore
/// let conn = crate::live::use_connection();
/// let label = move || if conn.get().is_down() { "as of the outage" } else { "live" };
/// ```
pub fn use_connection() -> Signal<ConnState> {
    super::use_live().connected.into()
}

/// A counter that bumps each time the live stream opens again after an
/// outage (`Down` → `Up`); never on the first open. Track it in a page's
/// main read so the page reads again once the gateway is back:
///
/// ```ignore
/// let reconnect = crate::live::use_reconnect();
/// Effect::new(move |prev: Option<u64>| { let n = reconnect.get(); if prev.is_some() { reload() } n });
/// ```
pub fn use_reconnect() -> Signal<u64> {
    super::use_live().reconnect.into()
}

/// `ms` since the epoch as the reader's local clock time, "11:52:48".
pub fn clock(ms: u64) -> String {
    let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(ms as f64));
    format!(
        "{:02}:{:02}:{:02}",
        d.get_hours(),
        d.get_minutes(),
        d.get_seconds()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_open_is_no_reconnect() {
        assert_eq!(
            on_up(ConnState::Connecting, false),
            (Some(ConnState::Up), false)
        );
        assert_eq!(on_up(ConnState::Up, false), (None, false));
    }

    #[test]
    fn coming_back_from_down_is_a_reconnect() {
        let down = ConnState::Down {
            figures_at: Some(5),
        };
        assert_eq!(on_up(down, false), (Some(ConnState::Up), true));
    }

    #[test]
    fn the_opening_after_a_sign_in_that_kept_the_page_is_a_reconnect() {
        // The stream the gate let go may have kept the state up meanwhile.
        assert_eq!(on_up(ConnState::Up, true), (None, true));
        assert_eq!(
            on_up(ConnState::Connecting, true),
            (Some(ConnState::Up), true)
        );
    }

    #[test]
    fn a_failed_read_lowers_the_connection_only_with_the_stream_overdue() {
        // Heard 2 s ago (the stream ticks every 5 s): the read's own failure.
        assert!(!read_failure_lowers(10_000.0, Some(8_000.0)));
        // Just within a tick and a second: still the read's.
        assert!(!read_failure_lowers(16_000.0, Some(10_000.0)));
        // Unheard longer: the gateway's silence.
        assert!(read_failure_lowers(16_001.0, Some(10_000.0)));
        // No stream opened yet: nothing says the gateway answers.
        assert!(read_failure_lowers(1_000.0, None));
    }

    #[test]
    fn going_down_keeps_the_time_the_outage_started_from() {
        let first = on_down(ConnState::Up, Some(7));
        assert_eq!(
            first,
            Some(ConnState::Down {
                figures_at: Some(7)
            })
        );
        // A second failure in the same outage changes nothing.
        assert_eq!(on_down(first.unwrap(), Some(9)), None);
        // Down before any frame came: no time to name.
        assert_eq!(
            on_down(ConnState::Connecting, None),
            Some(ConnState::Down { figures_at: None })
        );
    }

    #[test]
    fn the_reopens_back_off() {
        let waits: Vec<u64> = (0..7).map(backoff_ms).collect();
        assert_eq!(waits, [1_000, 2_000, 3_000, 3_000, 3_000, 3_000, 3_000]);
    }
}
