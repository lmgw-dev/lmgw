//! A bare stdio server and everything it starts, stopped together (§9).
//!
//! A server command is often a launcher: `npx` runs `sh -c`, which runs
//! `node`; a wrapper script backgrounds a helper. rmcp kills the process it
//! spawned, and only that one, so a delete, a disable, an edit or the quit
//! left the server's own process running, reparented to the session's init,
//! whenever it did not end on its stdin closing (a timer, an open socket) or
//! its handshake hung. So the bare child leads a process group of its own
//! ([`OwnGroup`], `child::group::own_group`), and every way rmcp ends it
//! ends the group:
//! - a kill (rmcp's on a dropped transport, or after its grace on a close)
//!   is `SIGKILL` to the group;
//! - when the leader ends by itself (a server that exits on its stdin
//!   closing), what is left of its group is killed before the leader is
//!   reaped: seen through a pidfd, which does not reap, so the group's id
//!   is still the leader's and cannot reach another process (as
//!   `child::group::end_group` does for a tool);
//! - dropped with the leader not reaped (a runtime shutting down, where the
//!   task rmcp spawns to kill it never runs), the group is killed in place.
//!
//! The leader also keeps its death signal (`child::spawner`), so it dies
//! with lmgw however lmgw ends. What it started itself does not yet when
//! lmgw is killed outright (`SIGKILL`, a crash): the signal reaches only the
//! direct child, and nothing is left to signal the group. A subreaper or a
//! small helper per server that watches lmgw's pidfd and kills the group
//! would close that; neither is built yet. The next boot does not find
//! them either (they carry no label).

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::process::ExitStatus;

use process_wrap::tokio::{ChildWrapper, CommandWrap, CommandWrapper};

/// `cmd`, to be spawned as the leader of a process group of its own, which
/// ends with it (module doc).
pub(super) fn leading(cmd: tokio::process::Command) -> CommandWrap {
    let mut wrap = CommandWrap::from(cmd);
    wrap.wrap(OwnGroup);
    wrap
}

/// Spawn the command as the leader of a process group of its own, and end
/// the group with it (module doc).
#[derive(Debug)]
struct OwnGroup;

impl CommandWrapper for OwnGroup {
    fn pre_spawn(
        &mut self,
        command: &mut tokio::process::Command,
        _core: &CommandWrap,
    ) -> io::Result<()> {
        crate::child::group::own_group(command);
        Ok(())
    }

    fn wrap_child(
        &mut self,
        inner: Box<dyn ChildWrapper>,
        _core: &CommandWrap,
    ) -> io::Result<Box<dyn ChildWrapper>> {
        let pgid = inner.id().and_then(|p| libc::pid_t::try_from(p).ok());
        Ok(Box::new(GroupChild {
            inner,
            group: Group { pgid },
        }))
    }
}

/// The group's leader, and its group. The order of the fields matters:
/// fields drop in the order they are declared, and the group has to be
/// killed while its leader is not reaped yet (`Group`'s doc), so `group`
/// stands before `inner`, whose drop lets the runtime reap the leader.
#[derive(Debug)]
struct GroupChild {
    group: Group,
    inner: Box<dyn ChildWrapper>,
}

/// The id of a group whose leader is not reaped yet: until it is, no other
/// process can hold that id, so a signal to it reaches only the server's
/// own. `None` once the leader is reaped. Killed when dropped.
#[derive(Debug)]
struct Group {
    pgid: Option<libc::pid_t>,
}

impl Group {
    /// `SIGKILL` to every process of the group, while its id is the
    /// leader's.
    fn kill(&self) {
        if let Some(pgid) = self.pgid {
            // SAFETY: a plain system call on the group of a child spawned
            // with `process_group(0)` whose leader is not reaped (type doc);
            // ESRCH once the group is empty is the state asked for.
            unsafe {
                libc::kill(-pgid, libc::SIGKILL);
            }
        }
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        self.kill();
    }
}

impl GroupChild {
    /// Whether the leader has ended, without reaping it (Linux; elsewhere
    /// it reads as running, and only a kill ends the group).
    fn leader_ended(&self) -> bool {
        #[cfg(target_os = "linux")]
        if let Some(id) = self.group.pgid.and_then(|p| libc::id_t::try_from(p).ok()) {
            // SAFETY: `waitid` with `WNOWAIT` fills `info` and leaves the
            // child waitable; `info` is zeroed, so `si_pid` reads 0 when the
            // child has not ended.
            return unsafe {
                let mut info: libc::siginfo_t = std::mem::zeroed();
                libc::waitid(
                    libc::P_PID,
                    id,
                    &mut info,
                    libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
                ) == 0
                    && info.si_pid() != 0
            };
        }
        false
    }
}

/// Until process `pid`, not reaped, has ended (Linux: its pidfd turns
/// readable): `true` then. `false` at once where no pidfd can be had: the
/// leader is then waited for alone, and only a kill ends its group.
async fn leader_end(pid: libc::pid_t) -> bool {
    #[cfg(target_os = "linux")]
    if let Ok(fd) = crate::child::group::pidfd(pid) {
        // SAFETY: the `AsyncFd` takes the `OwnedFd` itself, so the
        // descriptor stays open and the same until the `AsyncFd` drops.
        if let Ok(fd) = unsafe {
            tokio::io::unix::AsyncFd::register_with_interest(fd, tokio::io::Interest::READABLE)
        } {
            return fd.readable().await.is_ok();
        }
    }
    let _ = pid;
    false
}

impl ChildWrapper for GroupChild {
    fn inner(&self) -> &dyn ChildWrapper {
        self.inner.inner()
    }

    fn inner_mut(&mut self) -> &mut dyn ChildWrapper {
        self.inner.inner_mut()
    }

    fn into_inner(self: Box<Self>) -> Box<dyn ChildWrapper> {
        let GroupChild { inner, mut group } = *self;
        group.pgid = None;
        inner.into_inner()
    }

    fn start_kill(&mut self) -> io::Result<()> {
        if self.group.pgid.is_none() {
            return self.inner.start_kill();
        }
        self.group.kill();
        Ok(())
    }

    fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        if self.leader_ended() {
            self.group.kill();
        }
        let status = self.inner.try_wait()?;
        if status.is_some() {
            self.group.pgid = None;
        }
        Ok(status)
    }

    fn wait(&mut self) -> Pin<Box<dyn Future<Output = io::Result<ExitStatus>> + Send + '_>> {
        Box::pin(async move {
            if let Some(pid) = self.group.pgid {
                if leader_end(pid).await {
                    self.group.kill();
                }
            }
            let status = self.inner.wait().await?;
            self.group.pgid = None;
            Ok(status)
        })
    }
}
