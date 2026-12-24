//! The lazy-list contract (§9) — connect what is not `Ready` yet, wait a
//! bounded budget for it — for **every** enabled server
//! ([`McpManager::list_tools`]) or only the ones a caller named
//! ([`McpManager::list_tools_of`]).
//!
//! The targeted form is what a run's resolve takes (realtime-server-tools
//! design §1.2, both routes): a request that attaches one label connects that
//! one server, and a built-in label connects none. Idle reaping makes "not
//! ready" the normal state, so the aggregate form would otherwise wake every
//! server on the box, and wait up to [`LAZY_LIST_BUDGET`] for them, on each
//! request that carries an `mcp` tool.
//!
//! Either way the answer is the aggregate of everything `Ready`: exposed names
//! depend on every enabled server's tools (a collision prefixes both sides,
//! [`super::names`]), and it is the same map `call` routes on.

use crate::config::{McpServer, Snapshot};

use super::{Aggregate, McpManager, McpStatus, LAZY_LIST_BUDGET};

impl McpManager {
    /// [`list_tools`](Self::list_tools) for the servers `ids` names only:
    /// those of them not `Ready` get a connect attempt within the same
    /// budget, and no other server is touched. An empty `ids` connects
    /// nothing and returns what is already listed.
    pub async fn list_tools_of(&self, snap: &Snapshot, ids: &[i64]) -> Aggregate {
        if !ids.is_empty() {
            self.connect_lazily(snap, |s| ids.contains(&s.id)).await;
        }
        self.aggregate(snap).await
    }

    /// Begin a connect for every enabled, listable, not-yet-`Ready` server
    /// `wanted` admits, and wait for each within [`LAZY_LIST_BUDGET`] of its
    /// connect's start.
    ///
    /// Measured from the start of the connect, not from this list: a server
    /// still connecting from an earlier start (the boot's reconcile, a save,
    /// a list before this one) is waited for only for what is left of its
    /// budget, and one whose handshake outlasted it (a bare stdio server
    /// that hangs, an `npx` install) not at all. It contributes nothing yet,
    /// as a server that is down does, and its tools are listed once it is
    /// `Ready` (its connect fires `tools/list_changed`). Before, every list
    /// waited the whole budget again for such a server, so each Chat turn
    /// with tools paid it until the gateway restarted.
    pub(super) async fn connect_lazily(
        &self,
        snap: &Snapshot,
        wanted: impl Fn(&McpServer) -> bool,
    ) {
        let dev = self.dev_urls(snap).await;
        // Which enabled servers aren't Ready yet? Those are the lazy-connect set.
        let to_connect: Vec<&McpServer> = {
            let conns = self.conns.read().await;
            snap.mcp_servers
                .values()
                .filter(|s| s.enabled)
                // A device row connects when its device does, never on a
                // list: an offline one is answered at once (§5.3).
                .filter(|s| !s.is_device())
                .filter(|s| wanted(s))
                .filter(|s| self.listable_now(s, &dev))
                .filter(|s| {
                    conns
                        .get(&s.id)
                        .map(|c| c.status != McpStatus::Ready)
                        .unwrap_or(true)
                })
                .collect()
        };

        // Each connect runs on a task its entry owns ([`Self::begin_start`]),
        // so the wait below only *waits*: a cold `podman pull` that outlasts
        // the budget completes in the background and the server is `Ready`
        // by the client's **next** `tools/list` (awaiting the connect inside
        // a `timeout` would cancel it on expiry, and the pull with it). The
        // atomic `Connecting` claim keeps a concurrent list or tick from
        // spawning a duplicate `podman run`; a server in its backoff after
        // an `Error` is not begun, and not waited for.
        let mut attempts = Vec::new();
        for s in to_connect {
            if let Some(attempt) = self.begin_start(s).await {
                attempts.push((s.id, attempt));
            }
        }
        futures::future::join_all(attempts.into_iter().map(|(id, attempt)| {
            let deadline = tokio::time::Instant::from_std(attempt.since + LAZY_LIST_BUDGET);
            self.until_settled(id, attempt, deadline)
        }))
        .await;
    }
}
