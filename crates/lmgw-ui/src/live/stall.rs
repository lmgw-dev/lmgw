//! A stream that is open but says nothing: a gateway that hangs (its process
//! stopped, its sockets still open) or a connection that died without a word
//! (a laptop that slept, a network change) keeps the `EventSource` OPEN for
//! good. The gateway sends a frame at least every [`SERVER_TICK_MS`], so an
//! open stream that has been silent for [`SILENCE_MS`] is treated as dropped.
//!
//! Only a page that is awake is judged: a hidden tab's timers are throttled
//! and a frozen one runs none, so the frames that came meanwhile may still be
//! queued behind the check. A check while hidden, or one that comes late,
//! starts the silence afresh instead.

/// How often the gateway sends a frame on every stream however idle: the
/// `vram` tick of `/api/events` (lmgw-core `web/api.rs`).
pub(super) const SERVER_TICK_MS: f64 = 5_000.0;

/// An open stream silent this long is dropped: three of the server's ticks,
/// so one slow tick (the ledger read under load) does not raise the strip.
pub(super) const SILENCE_MS: f64 = 3.0 * SERVER_TICK_MS;

/// How often the stream loop looks at its stream.
pub(super) const CHECK_MS: u64 = 1_000;

/// A check this much later than its interval means the page was asleep.
const LATE_MS: f64 = 2.0 * CHECK_MS as f64;

/// When the stream last said something, and when it was last looked at.
pub(super) struct Silence {
    heard: f64,
    checked: f64,
}

impl Silence {
    pub(super) fn new(now: f64) -> Self {
        Self {
            heard: now,
            checked: now,
        }
    }

    /// The stream opened or a frame came.
    pub(super) fn heard(&mut self, now: f64) {
        self.heard = now;
    }

    /// The once-a-second look at an open stream: whether it has been silent
    /// too long. `hidden`: the page is not shown.
    pub(super) fn stalled(&mut self, now: f64, hidden: bool) -> bool {
        let late = now - self.checked > LATE_MS;
        self.checked = now;
        if hidden || late {
            self.heard = now;
            return false;
        }
        now - self.heard > SILENCE_MS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks once a second from `from` to `to` (ms), answering the first
    /// one that finds the stream stalled.
    fn first_stall(s: &mut Silence, from: f64, to: f64, hidden: bool) -> Option<f64> {
        let mut t = from;
        while t <= to {
            if s.stalled(t, hidden) {
                return Some(t);
            }
            t += 1_000.0;
        }
        None
    }

    #[test]
    fn a_ticking_stream_is_never_stalled() {
        let mut s = Silence::new(0.0);
        for t in (1..=120).map(|n| n as f64 * 1_000.0) {
            if t % SERVER_TICK_MS == 0.0 {
                s.heard(t);
            }
            assert!(!s.stalled(t, false), "stalled at {t}");
        }
    }

    #[test]
    fn a_silent_stream_stalls_after_three_ticks() {
        let mut s = Silence::new(0.0);
        assert_eq!(
            first_stall(&mut s, 1_000.0, 60_000.0, false),
            Some(16_000.0)
        );
    }

    #[test]
    fn a_hidden_page_is_not_judged() {
        let mut s = Silence::new(0.0);
        assert_eq!(first_stall(&mut s, 1_000.0, 120_000.0, true), None);
        // Shown again: the silence counts from the last hidden check.
        assert_eq!(
            first_stall(&mut s, 121_000.0, 200_000.0, false),
            Some(136_000.0)
        );
    }

    #[test]
    fn the_first_check_after_a_sleep_starts_afresh() {
        let mut s = Silence::new(0.0);
        assert!(!s.stalled(1_000.0, false));
        // The tab was frozen for a minute: its first check does not judge.
        assert!(!s.stalled(61_000.0, false));
        s.heard(61_500.0);
        assert_eq!(
            first_stall(&mut s, 62_000.0, 120_000.0, false),
            Some(77_000.0)
        );
    }
}
