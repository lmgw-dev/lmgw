//! Waiting on a ready container's end, for the registry's exit watch
//! (`registry/exit_watch.rs`).
//!
//! On Linux: a pidfd on the container's main process (`State.Pid`: under
//! rootless Podman the host PID of the engine itself, which ends exactly
//! when the container does), awaited through tokio's reactor. No process,
//! no poll, no wake-up until it ends; then one `podman inspect` says how
//! (the exit code, the out-of-memory flag). Nothing outlives lmgw: the
//! descriptor goes with its process. Measured 2026-11-25 (podman 6.2.0, one
//! idle ready container, 30 s): `podman wait --interval 1s`, the way this
//! waited before, was a process of 20 threads at 52 MiB resident that
//! switched context about 2 100 times (some 70 a second, 1 CPU tick); the
//! pidfd costs the gateway nothing measurable (its own count with one ready
//! container is that with none, see the commit that brought it).
//!
//! Where no pidfd can be had (not Linux, where Podman runs the containers
//! in a VM whose PIDs mean nothing here; a kernel without `pidfd_open`), it
//! is `podman wait --interval 1s` as before: it polls, and a crash of lmgw
//! leaves it running until its container ends.

#[cfg(target_os = "linux")]
use serde::Deserialize;

use super::{is_no_such_container, Podman};
use crate::runtime::launcher::Ended;

/// How often `podman wait` looks at the container while it waits, where
/// it is the way to wait: it polls (module doc for what that costs).
const WAIT_INTERVAL: &str = "1s";

/// How many times the pid of a container that still runs is looked up
/// again when it changed under the look (it ended between the inspect and
/// the open, or Podman restarted it) before the wait gives up and says so;
/// the registry arms it again.
#[cfg(target_os = "linux")]
const PID_LOOKS: usize = 3;

/// After its process ended, how long Podman may take to record it, at
/// most: looked at every [`SETTLE_STEP`] for [`SETTLE_LOOKS`] times
/// (measured: the exit code is in the first inspect, about 0.1 s after the
/// end, as state `stopped` and then `exited`).
#[cfg(target_os = "linux")]
const SETTLE_LOOKS: usize = 20;
#[cfg(target_os = "linux")]
const SETTLE_STEP: std::time::Duration = std::time::Duration::from_millis(100);

#[cfg(target_os = "linux")]
#[derive(Debug, Deserialize)]
struct InspectRow {
    #[serde(default, rename = "State")]
    state: Option<InspectState>,
}

#[cfg(target_os = "linux")]
#[derive(Debug, Deserialize)]
struct InspectState {
    #[serde(default, rename = "Running")]
    running: bool,
    /// `podman pause`: not running, but its process lives on (with its
    /// PID) until it is unpaused.
    #[serde(default, rename = "Paused")]
    paused: bool,
    #[serde(default, rename = "Pid")]
    pid: i64,
    #[serde(default, rename = "ExitCode")]
    exit_code: i64,
    #[serde(default, rename = "OOMKilled")]
    oom_killed: bool,
}

#[cfg(target_os = "linux")]
/// What one `podman inspect` says of the container.
#[derive(Debug, PartialEq)]
enum Seen {
    /// It runs, on this host PID.
    Running(i32),
    /// It has ended, and how.
    Ended(Ended),
    /// Podman gave no clear answer, and what it said.
    Unclear(String),
}

impl Podman {
    /// Wait until container `name` has ended, and say how: its exit code
    /// read as [`how_it_ended`] does, its removal, else why the wait could
    /// not wait (the registry asks again before it believes an end).
    pub(super) async fn until_ended(&self, name: &str) -> Ended {
        #[cfg(target_os = "linux")]
        if let Some(ended) = self.until_ended_by_pidfd(name).await {
            return ended;
        }
        self.until_ended_by_wait(name).await
    }

    /// The pidfd way (module doc); `None` where no pidfd can be opened.
    #[cfg(target_os = "linux")]
    async fn until_ended_by_pidfd(&self, name: &str) -> Option<Ended> {
        'look: for _ in 0..PID_LOOKS {
            let pid = match self.seen(name).await {
                Seen::Running(pid) => pid,
                Seen::Ended(ended) => return Some(ended),
                Seen::Unclear(why) => return Some(Ended::plain(why)),
            };
            let fd = match crate::child::group::pidfd(pid) {
                Ok(fd) => fd,
                // Gone between the look and the open: look again.
                Err(e) if e.raw_os_error() == Some(libc::ESRCH) => continue,
                Err(_) => return None,
            };
            // A pid that ended between the look and the open may be another
            // process's by now: the descriptor is the container's only when
            // Podman still names the same pid for it once it is open.
            match self.seen(name).await {
                Seen::Running(now) if now == pid => {}
                Seen::Running(_) => continue,
                Seen::Ended(ended) => return Some(ended),
                Seen::Unclear(why) => return Some(Ended::plain(why)),
            }
            // SAFETY: the `AsyncFd` takes the `OwnedFd` itself, so the
            // descriptor stays open and the same until the `AsyncFd` drops.
            let fd = unsafe {
                tokio::io::unix::AsyncFd::register_with_interest(fd, tokio::io::Interest::READABLE)
            }
            .ok()?;
            // Readable once the process has ended; it stays so.
            if let Ok(guard) = fd.readable().await {
                drop(guard);
            }
            drop(fd);
            for _ in 0..SETTLE_LOOKS {
                match self.seen(name).await {
                    Seen::Running(now) if now == pid => tokio::time::sleep(SETTLE_STEP).await,
                    // Podman started it again itself (a restart policy in
                    // the row's own run args): wait on the new process.
                    Seen::Running(_) => continue 'look,
                    Seen::Ended(ended) => return Some(ended),
                    Seen::Unclear(why) => return Some(Ended::plain(why)),
                }
            }
            return Some(Ended::plain(
                "its process ended, and Podman still says the container runs",
            ));
        }
        Some(Ended::plain(
            "its process could not be watched: it changed each time lmgw looked",
        ))
    }

    /// One `podman inspect` of `name`, read.
    #[cfg(target_os = "linux")]
    async fn seen(&self, name: &str) -> Seen {
        let out = match self.podman(&["inspect", "--format", "json", name]).await {
            Ok(out) => out,
            Err(e) => return Seen::Unclear(format!("podman inspect could not be run: {e}")),
        };
        if !out.ok() {
            if is_no_such_container(&out.stderr) {
                return Seen::Ended(Ended::outside("the container was removed"));
            }
            return Seen::Unclear(format!(
                "podman inspect failed (exit {}): {}",
                out.status,
                out.stderr.trim()
            ));
        }
        seen_in(&out.stdout)
    }

    /// The `podman wait` way (module doc).
    async fn until_ended_by_wait(&self, name: &str) -> Ended {
        match self
            .podman(&["wait", "--interval", WAIT_INTERVAL, name])
            .await
        {
            Ok(out) if out.ok() => match out.stdout.trim().parse::<i64>() {
                Ok(code) => how_it_ended(code, false),
                Err(_) => Ended::plain("the container ended"),
            },
            Ok(out) if is_no_such_container(&out.stderr) => {
                Ended::outside("the container was removed")
            }
            Ok(out) => Ended::plain(format!(
                "podman wait failed (exit {}): {}",
                out.status,
                out.stderr.trim()
            )),
            Err(e) => Ended::plain(format!("podman wait could not be run: {e}")),
        }
    }
}

#[cfg(target_os = "linux")]
/// `podman inspect --format json`'s answer, read as [`Seen`].
fn seen_in(stdout: &str) -> Seen {
    let rows: Vec<InspectRow> = match serde_json::from_str(stdout) {
        Ok(rows) => rows,
        Err(e) => return Seen::Unclear(format!("podman inspect returned unreadable JSON: {e}")),
    };
    let Some(state) = rows.into_iter().next().and_then(|r| r.state) else {
        return Seen::Unclear("podman inspect named no state".into());
    };
    match (state.running || state.paused, i32::try_from(state.pid)) {
        (true, Ok(pid)) if pid > 0 => Seen::Running(pid),
        (true, _) => Seen::Unclear("podman says the container runs, with no process".into()),
        (false, _) => Seen::Ended(how_it_ended(state.exit_code, state.oom_killed)),
    }
}

/// How a container that ended with exit `code` ended, for a person; `oom`
/// when podman says the out-of-memory killer ended it. 0 (an orderly exit:
/// llama-server answers SIGTERM so), 137 (128 + SIGKILL: `podman kill`, the
/// out-of-memory killer) and 143 (128 + SIGTERM where the engine does not
/// catch it) are ends from outside, named by how they ended; any other code
/// is the engine's own, and its output may say why.
pub(super) fn how_it_ended(code: i64, oom: bool) -> Ended {
    match code {
        _ if oom => Ended::outside(format!(
            "the container ran out of memory and was killed (exit code {code})"
        )),
        0 | 143 => Ended::outside(format!(
            "the container was stopped from outside lmgw (exit code {code})"
        )),
        137 => Ended::outside("the container was killed (exit code 137)"),
        code => Ended::plain(format!("the container exited with code {code}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `podman inspect --format json`'s state, shortened, as podman 6.2.0
    /// printed it (2026-11-25) for a running container, one just killed
    /// (`stopped` before it reads `exited`), one stopped from a shell and a
    /// paused one.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_inspect_says_whether_it_runs_and_how_it_ended() {
        let row = |state: &str| format!(r#"[{{"Id":"0","State":{state}}}]"#);
        assert_eq!(
            seen_in(&row(
                r#"{"Status":"running","Running":true,"Pid":2371417,"ExitCode":0,"OOMKilled":false}"#
            )),
            Seen::Running(2371417)
        );
        assert_eq!(
            seen_in(&row(
                r#"{"Status":"stopped","Running":false,"Pid":0,"ExitCode":137,"OOMKilled":false}"#
            )),
            Seen::Ended(Ended::outside("the container was killed (exit code 137)"))
        );
        assert_eq!(
            seen_in(&row(
                r#"{"Status":"exited","Running":false,"Pid":0,"ExitCode":0,"OOMKilled":false}"#
            )),
            Seen::Ended(Ended::outside(
                "the container was stopped from outside lmgw (exit code 0)"
            ))
        );
        assert_eq!(
            seen_in(&row(
                r#"{"Status":"exited","Running":false,"Pid":0,"ExitCode":139,"OOMKilled":false}"#
            )),
            Seen::Ended(Ended::plain("the container exited with code 139"))
        );
        assert_eq!(
            seen_in(&row(
                r#"{"Status":"paused","Running":false,"Paused":true,"Pid":2800962,"ExitCode":0}"#
            )),
            Seen::Running(2800962),
            "a paused container has not ended"
        );
        assert!(matches!(
            seen_in(&row(r#"{"Status":"running","Running":true,"Pid":0}"#)),
            Seen::Unclear(_)
        ));
        assert!(matches!(seen_in("not json"), Seen::Unclear(_)));
    }

    #[test]
    fn an_end_from_outside_is_named_by_how_it_ended() {
        let said = |code, oom| {
            let e = how_it_ended(code, oom);
            (e.how, e.outside)
        };
        assert_eq!(
            said(0, false),
            (
                "the container was stopped from outside lmgw (exit code 0)".into(),
                true
            )
        );
        assert_eq!(
            said(143, false),
            (
                "the container was stopped from outside lmgw (exit code 143)".into(),
                true
            )
        );
        assert_eq!(
            said(137, false),
            ("the container was killed (exit code 137)".into(), true)
        );
        assert_eq!(
            said(137, true),
            (
                "the container ran out of memory and was killed (exit code 137)".into(),
                true
            )
        );
        assert_eq!(
            said(134, false),
            ("the container exited with code 134".into(), false)
        );
    }
}
