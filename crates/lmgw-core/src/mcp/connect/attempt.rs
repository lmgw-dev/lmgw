//! Who owns a connect in flight, and what ends it (§9).
//!
//! A connect runs on a task of its own, and the conn entry it claimed holds
//! that task ([`McpConn::connect`](super::super::McpConn)): a stop, a
//! restart, a delete and the [`shutdown`](McpManager::shutdown) abort it.
//! The aborted task drops the connect, and the connect takes what it started
//! with it: a bare stdio server's child process (the transport's drop kills
//! it; the command also kills on drop, and its death signal follows lmgw's,
//! [`crate::child::spawner`]), an isolated one's container (its drop removes
//! it). A bare stdio handshake has no bound (`npx` installs its package
//! inside the process it starts), so nothing else would ever end one that
//! hangs.
//!
//! A connect that panics ends `Error` with the panic's message, not
//! `Connecting` for good. Connects begin only while the gateway serves
//! ([`Phase`]): [`AppState::init`](crate::state::AppState) reloads the
//! snapshot before anything serves, and the boot's own reconcile
//! (`server::spawn_background_tasks`) is the first that connects.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

use crate::config::McpServer;
use crate::mcp::{container, McpManager, McpStatus};
use crate::runtime::lifecycle::SHUTDOWN_TIMEOUT;
use crate::state::AppState;

/// Whether a connect may begin, the manager's
/// [`phase`](McpManager::open).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(in crate::mcp) enum Phase {
    /// The gateway does not serve yet: nothing connects.
    Booting = 0,
    /// Connects begin.
    Serving = 1,
    /// Shut down: nothing connects again.
    Closed = 2,
}

/// The connect that holds a conn entry: its task, and when it began.
#[derive(Debug, Clone, Copy)]
pub(in crate::mcp) struct Attempt {
    pub(in crate::mcp) task: tokio::task::Id,
    pub(in crate::mcp) since: Instant,
}

/// Abort a connect's task, if there is one, and wait for it to be gone: the
/// connect it ran is dropped by then, and with it what it started.
pub(in crate::mcp) async fn abort(task: Option<tokio::task::JoinHandle<()>>) {
    if let Some(task) = task {
        task.abort();
        let _ = task.await;
    }
}

/// The task of one connect: [`McpManager::finish_start`] under claim
/// `claim`, and a panic in it settled as the server's `Error`.
pub(super) async fn run(app: Arc<AppState>, server: McpServer, claim: u64) {
    use futures::FutureExt;
    let (id, name) = (server.id, server.name.clone());
    let held = AtomicU64::new(claim);
    let ran = std::panic::AssertUnwindSafe(app.mcp.finish_start(server, &held))
        .catch_unwind()
        .await;
    if let Err(panic) = ran {
        let why = panic
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| panic.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "no message".into());
        tracing::error!("mcp: the connect of '{name}' panicked: {why}");
        app.mcp
            .fail_claim(
                id,
                held.load(Ordering::SeqCst),
                format!("the connect stopped on an internal error (a panic: {why})"),
            )
            .await;
    }
}

impl McpManager {
    /// Let connects begin: the gateway serves. Called once by the boot's
    /// reconcile, and by a test's gateway; a manager shut down stays shut.
    pub fn open(&self) {
        let _ = self.phase.compare_exchange(
            Phase::Booting as u8,
            Phase::Serving as u8,
            Ordering::SeqCst,
            Ordering::SeqCst,
        );
    }

    /// Whether a connect may begin now.
    pub(in crate::mcp) fn may_connect(&self) -> bool {
        self.phase.load(Ordering::SeqCst) == Phase::Serving as u8
    }

    /// lmgw is quitting: no connect begins any more, every connect in flight
    /// is aborted (its child process or container goes with it), and every
    /// session is closed, the child with it and the container removed at
    /// once, with no grace: a server that ignored its stdin closing gets
    /// none at the quit ([`container::quit`]). Run by
    /// `runtime::lifecycle::shutdown`, after the server returned and while
    /// the runtime still runs the kills, beside the model containers' stop
    /// and within the same bound ([`SHUTDOWN_TIMEOUT`]): what is still open
    /// when it passes is named in the log and let go of (a bare child is
    /// killed with its group as it drops, a container is removed by a
    /// `podman rm` of its own, and the next boot's sweep collects any left).
    pub async fn shutdown(&self) {
        self.shutdown_within(SHUTDOWN_TIMEOUT).await;
    }

    /// [`shutdown`](Self::shutdown) within `bound`: a test pins what happens
    /// when the bound passes with a shorter one.
    #[doc(hidden)]
    pub async fn shutdown_within(&self, bound: std::time::Duration) {
        self.phase.store(Phase::Closed as u8, Ordering::SeqCst);
        let (connects, sessions) = {
            let mut conns = self.conns.write().await;
            let mut connects = Vec::new();
            let mut sessions = Vec::new();
            for (id, c) in conns.iter_mut() {
                connects.extend(c.withdraw().map(|t| (*id, t)));
                let running = c.running.take();
                let container = c.container.take();
                if running.is_some() || container.is_some() {
                    sessions.push((*id, running, container));
                }
                c.tools.clear();
                c.status = McpStatus::Stopped;
            }
            (connects, sessions)
        };
        self.settled.send_modify(|n| *n = n.wrapping_add(1));
        if connects.is_empty() && sessions.is_empty() {
            return;
        }
        let names = self.app().map(|app| app.snapshot());
        let name = |id: i64| {
            names
                .as_ref()
                .and_then(|s| s.mcp_servers.get(&id))
                .map_or_else(|| format!("server {id}"), |s| format!("'{}'", s.name))
        };
        let open = std::sync::Mutex::new(std::collections::BTreeSet::new());
        let opened = |id: i64| {
            open.lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(name(id));
        };
        let closed = |id: i64| {
            open.lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&name(id));
        };
        connects.iter().for_each(|(id, _)| opened(*id));
        sessions.iter().for_each(|(id, ..)| opened(*id));
        tracing::info!(
            "stopping the MCP servers before exit, within {} s: {} connecting, {} connected",
            bound.as_secs(),
            connects.len(),
            sessions.len()
        );
        let work = async {
            let connects = connects.into_iter().map(|(id, t)| async move {
                abort(Some(t)).await;
                closed(id);
            });
            let sessions = sessions
                .into_iter()
                .map(|(id, running, container)| async move {
                    container::quit(running, container).await;
                    closed(id);
                });
            futures::future::join(
                futures::future::join_all(connects),
                futures::future::join_all(sessions),
            )
            .await;
        };
        if tokio::time::timeout(bound, work).await.is_err() {
            let open = open.lock().unwrap_or_else(|e| e.into_inner());
            tracing::warn!(
                "the MCP servers were still stopping after {} s: {}. lmgw exits without \
                 them: their processes are killed and their containers removed as they are \
                 let go of, and the next boot's sweep removes a container that is left",
                bound.as_secs(),
                open.iter().cloned().collect::<Vec<_>>().join(", ")
            );
        }
        self.notify_tools_changed();
    }

    /// Wait until `attempt` no longer holds server `id`'s entry (it settled,
    /// or a stop or a restart let go of it), at most until `deadline`: a
    /// connect that takes longer runs on, and the caller goes on without it
    /// (the lazy list's [`LAZY_LIST_BUDGET`](crate::mcp::LAZY_LIST_BUDGET), a
    /// call's `timeout_ms`). `true` when `attempt` still held the entry at
    /// the deadline.
    pub(in crate::mcp) async fn until_settled(
        &self,
        id: i64,
        attempt: Attempt,
        deadline: tokio::time::Instant,
    ) -> bool {
        let mut settled = self.settled.subscribe();
        loop {
            settled.borrow_and_update();
            let holds = self
                .conns
                .read()
                .await
                .get(&id)
                .and_then(|c| c.connect.as_ref())
                .is_some_and(|t| t.id() == attempt.task);
            if !holds {
                return false;
            }
            match tokio::time::timeout_at(deadline, settled.changed()).await {
                Ok(Ok(())) => {}
                // The manager went: nothing holds anything any more.
                Ok(Err(_)) => return false,
                Err(_) => return true,
            }
        }
    }

    /// Settle claim `claim` on server `id` as `Error(why)`, if it still
    /// holds the entry: a connect that panicked.
    async fn fail_claim(&self, id: i64, claim: u64, why: String) {
        {
            let mut conns = self.conns.write().await;
            if let Some(c) = conns.get_mut(&id).filter(|c| c.claim == Some(claim)) {
                // The task's own handle: dropping it detaches nothing more.
                drop(c.withdraw());
                c.running = None;
                c.container = None;
                c.tools.clear();
                c.consecutive_failures = c.consecutive_failures.saturating_add(1);
                c.last_attempt = Some(Instant::now());
                c.status = McpStatus::Error(why);
            }
        }
        self.settled.send_modify(|n| *n = n.wrapping_add(1));
    }

    /// Test-only: how many connects were claimed so far, on every server: a
    /// check that nothing started counts them.
    #[doc(hidden)]
    pub fn claims_for_tests(&self) -> u64 {
        self.claims.load(Ordering::SeqCst)
    }

    /// Test-only: begin a connect of `server` as a caller holding that row
    /// (perhaps an older one than the snapshot's) begins it.
    #[doc(hidden)]
    pub async fn begin_start_for_tests(&self, server: &McpServer) {
        let _ = self.begin_start(server).await;
    }

    /// Test-only: every later connect of server `id` panics, so a test can
    /// see how a panicking connect ends.
    #[doc(hidden)]
    pub fn panic_connects_for_tests(&self, id: i64) {
        self.panics_for_tests
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id);
    }

    /// Panic here when a test asked server `id`'s connects to
    /// ([`panic_connects_for_tests`](Self::panic_connects_for_tests)).
    pub(in crate::mcp) fn panic_if_asked(&self, id: i64) {
        let asked = self
            .panics_for_tests
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&id);
        if asked {
            panic!("a connect a test asked to panic");
        }
    }
}
