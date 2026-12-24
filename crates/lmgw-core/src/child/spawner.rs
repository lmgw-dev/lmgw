//! A child that dies with lmgw: its death signal ([`die_with_parent`]) and
//! the thread it is forked from ([`Spawner`]).
//!
//! Linux delivers `PR_SET_PDEATHSIG` when the *thread* that forked a child
//! ends, not when its process does: a child spawned on a tokio worker that
//! later retires (a `block_in_place`, a blocking-pool thread past its idle
//! time) would be killed with it, long before lmgw exits. So such a child is
//! forked only on a thread of a [`Spawner`], which lives as long as its
//! owner: the native launcher owns one, and when the launcher is dropped,
//! the thread's queue closes, the thread ends, and the kernel kills what it
//! started; a bare stdio MCP server is forked on [`Spawner::lasting`]'s,
//! which lives as long as the process. On Windows the native launcher uses
//! its thread for the same order of events; the job object is what ties the
//! children's lifetime there.

use std::sync::{mpsc, OnceLock};

use tokio::sync::oneshot;

type Job = Box<dyn FnOnce() + Send>;

pub(crate) struct Spawner {
    queue: mpsc::Sender<Job>,
}

impl Spawner {
    pub(crate) fn new() -> std::io::Result<Self> {
        Self::named("lmgw-engine-spawner")
    }

    fn named(name: &str) -> std::io::Result<Self> {
        let (queue, jobs) = mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                // A job that panics ends only itself: the thread lives on,
                // and with it every child it forked (module doc). The
                // job's caller sees its answer dropped.
                for job in jobs {
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
                }
            })?;
        Ok(Self { queue })
    }

    /// The spawner whose thread lives as long as the process: a child forked
    /// on it with [`die_with_parent`] dies when lmgw does, however it ends.
    pub(crate) fn lasting() -> std::io::Result<&'static Self> {
        static LASTING: OnceLock<Spawner> = OnceLock::new();
        if let Some(s) = LASTING.get() {
            return Ok(s);
        }
        let made = Self::named("lmgw-child-spawner")?;
        // A second thread made by a caller that raced this one ends at once:
        // its queue goes with the `Spawner` the `set` refuses.
        let _ = LASTING.set(made);
        Ok(LASTING.get().expect("set just now"))
    }

    /// `f` on the spawner thread, inside the caller's tokio runtime (whose
    /// process driver then reaps what `f` spawns): its answer.
    pub(crate) async fn run<T: Send + 'static>(
        &self,
        f: impl FnOnce() -> T + Send + 'static,
    ) -> std::io::Result<T> {
        let runtime = tokio::runtime::Handle::current();
        let (reply, answer) = oneshot::channel();
        let job: Job = Box::new(move || {
            let _entered = runtime.enter();
            let _ = reply.send(f());
        });
        self.queue
            .send(job)
            .map_err(|_| std::io::Error::other("the spawner thread has ended"))?;
        answer
            .await
            .map_err(|_| std::io::Error::other("the spawn stopped on an internal error (a panic)"))
    }

    /// `cmd.spawn()` on the spawner thread ([`run`](Self::run)), handing the
    /// command back with the answer so a refused spawn can be tried again.
    pub(crate) async fn spawn_keeping(
        &self,
        mut cmd: tokio::process::Command,
    ) -> (
        tokio::process::Command,
        std::io::Result<tokio::process::Child>,
    ) {
        match self
            .run(move || {
                let spawned = cmd.spawn();
                (cmd, spawned)
            })
            .await
        {
            Ok(back) => back,
            Err(e) => (tokio::process::Command::new(""), Err(e)),
        }
    }
}

/// On Linux, `PR_SET_PDEATHSIG(SIGKILL)` for the child `cmd` starts, checked
/// against a parent that died before the call took effect: the child is
/// killed when the thread that forked it ends ([`Spawner`]). Elsewhere the
/// command is left as it is.
pub(crate) fn die_with_parent(cmd: &mut std::process::Command) -> &mut std::process::Command {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        let parent = std::process::id();
        // SAFETY: runs in the forked child before the exec, where only
        // async-signal-safe work is allowed: two raw system calls and a
        // comparison, no allocation, no lock.
        unsafe {
            cmd.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                // lmgw died between the fork and the prctl: the signal will
                // never come, so the child must not start (ESRCH: its parent
                // is gone; an error from a raw code, which allocates nothing).
                if libc::getppid() as u32 != parent {
                    return Err(std::io::Error::from_raw_os_error(libc::ESRCH));
                }
                Ok(())
            });
        }
    }
    cmd
}
