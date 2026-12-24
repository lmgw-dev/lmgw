//! A container that ends while its entry says `ready`: it crashed, the
//! kernel killed it for memory, or somebody ran `podman kill` on it. Without
//! a watch the entry stayed `ready`, its uptime counting, until a request
//! found the endpoint dead.
//!
//! Each `ready` container gets one task that waits on the launcher for its
//! process to end ([`Launcher::wait_ended`]: a pidfd on the container's
//! process under Podman on Linux, `launcher/podman/ended.rs`; a native
//! child's exit), no poll loop of lmgw's own. A wait that ends while the
//! container still runs (its answer changed under the look, a restart of
//! its own) is armed again, after a pause that grows while it keeps doing
//! so ([`rearm_pause`]). So is one where Podman could not be asked at all
//! (a failed `podman inspect`: "database is locked", an update under way):
//! lmgw cannot tell, so it stops nothing and reports nothing, warns once
//! (the second time in a row) and keeps asking, at least once a minute, for
//! as long as Podman does not answer; a container that did die meanwhile is
//! found by the next request, as without a watch. When it ends and the
//! entry is still that container and still `ready`, its end is confirmed
//! with [`Launcher::exited`] (it has exited) or [`Launcher::exists`] (there
//! is no such container), the hook the state installs
//! ([`Registry::set_on_exited`]) keeps the sentence for the Models page, and
//! the entry is stopped as any stop does it (the ledger charges it no more;
//! its going is a `runtime` frame at once, `changes.rs`). Nothing is started
//! again: the next request
//! starts it, as it starts any stopped model.
//!
//! **What is not a death.** lmgw marks an entry `stopping` before it stops
//! its container (Stop, the hold, an idle unload, Apply, shutdown), and a
//! climb starts its new rung on a new generation; a removal drops the
//! entry. A watch that wakes to any of those finds no `ready` entry of its
//! own and ends without a word. A start that fails never became `ready`, so
//! it is never watched: that is the failed-start path's.
//!
//! Off until [`Registry::watch_exits`] turns it on: the state does for the
//! gateway's own registry, and a test that wants it does so itself.
//!
//! [`Launcher::wait_ended`]: crate::runtime::launcher::Launcher::wait_ended
//! [`Launcher::exited`]: crate::runtime::launcher::Launcher::exited
//! [`Launcher::exists`]: crate::runtime::launcher::Launcher::exists

use std::sync::atomic::Ordering;
use std::sync::Arc;

use tokio::sync::watch;

use super::owned::Down;
use super::*;
use crate::runtime::launcher::{last_error_line, Ended, Presence, LOG_TAIL};
use crate::runtime::Class;

/// [`Registry::set_on_exited`]'s hook: the class, the model id and the
/// sentence ("stopped by itself: …").
pub type OnExited = Box<dyn Fn(Class, &str, &str) + Send + Sync>;

impl Registry {
    /// Watch every container that becomes `ready` from now on (module doc).
    pub fn watch_exits(&self) {
        self.exit_watch.store(true, Ordering::SeqCst);
    }

    /// What a container that stopped by itself tells the rest of lmgw. Set
    /// once; a later call is ignored.
    pub fn set_on_exited(&self, hook: OnExited) {
        let _ = self.on_exited.set(hook);
    }

    /// Watch the `ready` entry whose container is `name`, of `generation`
    /// where the caller started it (a start, a climb) and of whichever
    /// generation holds it where it did not (an adoption), if exits are
    /// watched and there is one.
    pub(super) fn watch_exit_of(self: &Arc<Self>, name: &str, generation: Option<u64>) {
        if !self.exit_watch.load(Ordering::SeqCst) {
            return;
        }
        let found = self.map().iter().find_map(|(k, e)| {
            (e.container_name == name
                && e.state == RuntimeState::Ready
                && generation.is_none_or(|g| g == e.generation))
            .then(|| (k.clone(), e.generation))
        });
        let Some((key, generation)) = found else {
            return;
        };
        let reg = Arc::clone(self);
        let name = name.to_string();
        tokio::spawn(async move { reg.watch(key, generation, name).await });
    }

    /// Is `key`'s entry still container `name` of `generation` and
    /// `ready` (a climb may be draining it)?
    fn still_ready(&self, key: &Key, generation: u64, name: &str) -> bool {
        self.map()
            .get(key)
            .is_some_and(|e| is_this_ready_one(e, generation, name))
    }

    async fn watch(self: Arc<Self>, key: Key, generation: u64, name: String) {
        let mut early = 0u32;
        let ended = loop {
            let since = std::time::Instant::now();
            let Some(ended) = self.launcher.wait_ended(&name).await else {
                return;
            };
            if !self.still_ready(&key, generation, &name) {
                return;
            }
            // A death only on the launcher's word: it says the container
            // has exited, or that there is no such container. The wait can
            // end on a container that still runs (a restart of its own), or
            // on a Podman that could not be asked at all ("database is
            // locked", an update under way): neither is a death, and it is
            // waited on again.
            if self.launcher.exited(&name).await.is_some() {
                break ended;
            }
            let unasked = match self.launcher.exists(&name).await {
                Presence::Absent => break ended,
                Presence::Present => None,
                Presence::Unknown(why) => Some(why),
            };
            early = if since.elapsed() < REARM_PAUSE_MAX {
                early + 1
            } else {
                1
            };
            let pause = rearm_pause(early);
            match (early == 2, unasked) {
                (true, Some(why)) => tracing::warn!(
                    container = %name,
                    "lmgw could not learn whether the container of {} model '{}' still runs \
                     ({why}); it is left as it is, nothing is stopped or reported until Podman \
                     answers, and Podman is asked again in {pause:?}, then less often, at least \
                     once a minute",
                    key.0,
                    key.1
                ),
                (true, None) => tracing::warn!(
                    container = %name,
                    "the watch on {} model '{}' ended again while its container runs ({}); it \
                     is armed again every {pause:?} at most, and an end in between is noticed \
                     by the next request",
                    key.0,
                    key.1,
                    ended.how
                ),
                (false, Some(why)) => tracing::debug!(
                    container = %name,
                    "the wait on the container ended ({}) and Podman could not say whether it \
                     still runs ({why}); asking again in {pause:?}",
                    ended.how
                ),
                (false, None) => tracing::debug!(
                    container = %name,
                    "the wait on the container ended ({}) but it still runs; waiting again in \
                     {pause:?}",
                    ended.how
                ),
            }
            tokio::time::sleep(pause).await;
        };
        let sentence = format!("stopped by itself: {}", self.why_ended(&name, ended).await);
        if let Some((stop_timeout, phase)) = self.take_dead(&key, generation, &name, &sentence) {
            self.dead(key, name, sentence, stop_timeout, phase).await;
        }
    }

    /// Stop the entry of a container that ended by itself (already marked
    /// `stopping`), as a stop does it, and say so.
    pub(super) async fn dead(
        self: &Arc<Self>,
        key: Key,
        name: String,
        sentence: String,
        stop_timeout: std::time::Duration,
        phase: Arc<watch::Sender<Phase>>,
    ) {
        let (class, model_id) = (key.0, key.1.clone());
        tracing::warn!(
            container = %name,
            "{class} model '{model_id}' {sentence}. lmgw does not start it again by itself"
        );
        // Before the entry goes: its going is the `runtime` frame a page
        // reads the models list again on (`changes.rs`), and the sentence
        // has to be in that read.
        if let Some(hook) = self.on_exited.get() {
            hook(class, &model_id, &sentence);
        }
        let down = Down::Stop(stop_timeout);
        if let Some(problem) = self
            .spawn_stop(key, name.clone(), down, phase, Phase::Gone(None))
            .await
        {
            tracing::debug!(container = %name, "stopping the container that ended: {problem}");
        }
    }

    /// The reason a person reads. An end from outside (a kill, a stop, a
    /// removal) is named by how it ended: what the engine printed before
    /// says nothing about it. Any other end is named by the error line its
    /// output ends with ([`last_error_line`]: the last error line, and only
    /// when nothing but shutdown lines follow it, so a client's error from
    /// an hour before is never named), else by how it ended (an exit code).
    async fn why_ended(&self, name: &str, ended: Ended) -> String {
        if ended.outside {
            return ended.how;
        }
        match self.launcher.logs_tail(name, LOG_TAIL).await {
            Ok(text) => last_error_line(text.lines()).unwrap_or(ended.how),
            Err(_) => ended.how,
        }
    }

    /// Mark the entry of the container that ended `stopping`, if it is
    /// still that container and `ready`: the check and the mark are one lock
    /// hold, so a stop or start of lmgw's own that came first keeps the
    /// entry. `Some` (what [`Self::dead`] needs) when this took it.
    ///
    /// A climb that is draining the container owns the entry until it
    /// starts the new rung or gives up: the death is left on its mark
    /// instead (`ClimbMark::ended`). A climb that starts replaces the dead
    /// container anyway; one that gives up hands the entry to
    /// [`Self::dead`] where it would have put it back to serving
    /// (`ClimbTicket`'s drop).
    fn take_dead(
        &self,
        key: &Key,
        generation: u64,
        name: &str,
        sentence: &str,
    ) -> Option<(std::time::Duration, Arc<watch::Sender<Phase>>)> {
        let mut map = self.map();
        let e = map.get_mut(key)?;
        if !is_this_ready_one(e, generation, name) {
            return None;
        }
        if let Some(mark) = e.climb.as_mut() {
            tracing::debug!(
                container = %name,
                "the container ended while a climb drains it ({sentence}); the climb settles it"
            );
            mark.ended = Some(sentence.to_string());
            return None;
        }
        e.state = RuntimeState::Stopping;
        Some((e.stop_timeout, e.phase.clone()))
    }
}

/// The longest pause before a wait that ended while its container runs is
/// armed again ([`rearm_pause`]); a wait that held for longer than this
/// before it ended starts the count anew.
const REARM_PAUSE_MAX: std::time::Duration = std::time::Duration::from_secs(60);

/// The pause before the `early`-th wait in a row that ended while its
/// container runs is armed again: 1 s, doubling, at most
/// [`REARM_PAUSE_MAX`]. Rearming never stops while the entry is that
/// container: each is one `podman inspect` and a descriptor.
fn rearm_pause(early: u32) -> std::time::Duration {
    let secs = 1u64 << early.saturating_sub(1).min(6);
    std::time::Duration::from_secs(secs).min(REARM_PAUSE_MAX)
}

/// `e` is container `name` of `generation` and `ready`, a climb draining it
/// or not.
fn is_this_ready_one(e: &Entry, generation: u64, name: &str) -> bool {
    e.generation == generation && e.container_name == name && e.state == RuntimeState::Ready
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wait_that_keeps_ending_early_is_armed_again_less_often() {
        let secs: Vec<u64> = (1..=9).map(|n| rearm_pause(n).as_secs()).collect();
        assert_eq!(secs, [1, 2, 4, 8, 16, 32, 60, 60, 60]);
    }
}
