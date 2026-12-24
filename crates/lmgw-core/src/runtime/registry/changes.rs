//! A model's runtime state changed: what tells the rest of lmgw at once.
//!
//! Every state an entry goes through — claimed (`starting`), `ready`,
//! `stopping`, removed (stopped, a failed start, a container that ended by
//! itself), a climb's mark — is written under the map lock, and the map lock
//! is only ever taken through [`Registry::map`]. So the one place that sees
//! every transition, of every class and from every path, is the release of
//! that lock: [`MapGuard`]'s drop reads a fingerprint of the map (each
//! entry's generation, state and whether a climb holds it), compares it with
//! the one the last release left, still under the lock, and calls the hook
//! the state installs ([`Registry::set_on_changed`]) after the lock is let go
//! when they differ. A claim, a release or any other write that leaves every
//! entry's state as it was calls nothing.
//!
//! The hook is told *that* something changed, never what: it reads the
//! registry's list itself (the state's runtime frame, `state/runtime_frame.rs`),
//! so a burst of transitions can be read once and the last state is always in
//! the read that follows it.

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::MutexGuard;

use super::state::{Entry, Key, RuntimeState};
use super::Registry;

/// [`Registry::set_on_changed`]'s hook.
pub type OnChanged = Box<dyn Fn() + Send + Sync>;

impl Registry {
    /// What a change of any model's runtime state tells the rest of lmgw
    /// (module doc). Set once; a later call is ignored.
    pub fn set_on_changed(&self, hook: OnChanged) {
        let _ = self.on_changed.set(hook);
    }
}

/// The map lock, held ([`Registry::map`]). Derefs to the map; its drop is
/// where a change of state is noticed (module doc).
pub(super) struct MapGuard<'a> {
    reg: &'a Registry,
    /// `Some` until the drop lets the lock go before it calls the hook.
    map: Option<MutexGuard<'a, HashMap<Key, Entry>>>,
}

impl<'a> MapGuard<'a> {
    pub(super) fn new(reg: &'a Registry, map: MutexGuard<'a, HashMap<Key, Entry>>) -> Self {
        Self {
            reg,
            map: Some(map),
        }
    }
}

impl std::ops::Deref for MapGuard<'_> {
    type Target = HashMap<Key, Entry>;

    fn deref(&self) -> &Self::Target {
        self.map.as_ref().expect("held until the drop")
    }
}

impl std::ops::DerefMut for MapGuard<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.map.as_mut().expect("held until the drop")
    }
}

impl Drop for MapGuard<'_> {
    fn drop(&mut self) {
        let Some(map) = self.map.take() else {
            return;
        };
        // Compared and stored under the lock, so the releases are ordered
        // with the writes: the release that leaves a new state is the one
        // that sees it differ, and the hook it calls reads the map after it.
        let now = fingerprint(&map);
        let changed = self.reg.seen.swap(now, Ordering::SeqCst) != now;
        drop(map);
        if changed {
            if let Some(hook) = self.reg.on_changed.get() {
                hook();
            }
        }
    }
}

/// What the map says of each model's runtime state, in one number: per entry
/// its generation (a new one for every claim, adoption and climb rung), its
/// state and whether a climb holds it, mixed and combined without regard to
/// order. Two different states that mixed to the same number would only
/// cost that change its frame until the status tick's.
fn fingerprint(map: &HashMap<Key, Entry>) -> u64 {
    map.values().fold(0, |acc, e| {
        let state = match e.state {
            RuntimeState::Starting => 1,
            RuntimeState::Ready => 2,
            RuntimeState::Stopping => 3,
        };
        acc ^ mix(e.generation << 3 | state << 1 | u64::from(e.climb.is_some()))
    })
}

/// SplitMix64's finalizer: spreads one entry's word over all 64 bits, so
/// the XOR of several entries does not cancel out.
fn mix(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}
