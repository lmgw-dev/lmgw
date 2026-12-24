//! The live stream's `runtime` frame: every container the registry holds,
//! sent when that list changes.
//!
//! Two things send it, through the one function here
//! ([`AppState::publish_runtime`]): a change of any model's runtime state in
//! the registry (`runtime::registry::changes`, wired by
//! `AppState::wire_runtime`), at once, and the status tick
//! (`server::spawn_background_tasks`), for what changes without a
//! transition (the ages, the in-flight count, a climb's progress). Each
//! compares with the frame sent last, whichever of the two sent it, and
//! sends nothing when the list is the same.
//!
//! **Coalesced, never dropped.** A transition does not build the frame on
//! the path that made it (a start, a stop, a lock release in a destructor):
//! it asks for one read, spawned, and while that read is still to come a
//! further transition asks for nothing more. The read clears the request
//! before it reads the list, so a transition after it asks again: a burst
//! is read once, and the read after the last transition of the burst always
//! comes, with the last state of each model in it.
//!
//! **The `vram` frame follows it.** What is resident is the registry's
//! entries as the VRAM ledger counts them (a `stopping` one no more), so the
//! same read sends the scheduler's view next ([`crate::vram::broadcast`]),
//! after the `runtime` frame: a start, a stop, an idle stop, an end by itself
//! or a failed start each carries both, from whatever path made it, and the
//! Overview's VRAM card drops a stopped model when its row does. It goes out
//! even when the list matched the last frame (the status tick sent that list
//! first), since a transition happened. The tick's own frames carry none:
//! a dashboard's stream reads the view on its own 5 s tick.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use crate::runtime::registry::RuntimeView;

use super::{AppState, SharedState};

/// What [`AppState::publish_runtime`] keeps between frames.
pub(crate) struct RuntimeFrame {
    /// The list the last frame carried. Held while the list is read and
    /// sent, so two senders send in the order they read.
    last: Mutex<Vec<RuntimeView>>,
    /// A read is spawned and has not begun (module doc).
    asked: AtomicBool,
}

impl Default for RuntimeFrame {
    fn default() -> Self {
        Self {
            // The registry starts empty, and so does what a dashboard knows
            // before its first frame: an empty list is no news.
            last: Mutex::new(Vec::new()),
            asked: AtomicBool::new(false),
        }
    }
}

impl AppState {
    /// Send the registry's list as the `runtime` frame, unless it is the
    /// list the last frame carried. Called by a transition's read (with the
    /// `vram` frame after it, module doc) and by the status tick.
    pub(crate) fn publish_runtime(&self) {
        let mut last = self
            .runtime_frame
            .last
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let now = self.runtime().list();
        if now != *last {
            *last = now.clone();
            self.telemetry.runtime(now);
        }
    }

    /// A model's runtime state changed in the registry: a frame is read
    /// soon (module doc). Without a tokio runtime (one going down) there is
    /// no stream to tell.
    pub(super) fn runtime_changed(self: &SharedState) {
        let frame = &self.runtime_frame;
        if frame.asked.swap(true, Ordering::SeqCst) {
            return;
        }
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            frame.asked.store(false, Ordering::SeqCst);
            return;
        };
        let st = self.clone();
        rt.spawn(async move {
            st.runtime_frame.asked.store(false, Ordering::SeqCst);
            st.publish_runtime();
            crate::vram::broadcast(&st);
        });
    }
}
