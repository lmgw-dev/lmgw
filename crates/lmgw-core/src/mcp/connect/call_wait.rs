//! A call's wait for the connect of the server it needs (§9): a lazy
//! server's first call, a call while a save, the boot or the tick still
//! connects it.
//!
//! The wait is bounded by the server's own `timeout_ms`, the setting that
//! bounds each of its calls, counted from the wait's start. A handshake that
//! hangs (an `npx` install, a server that never answers) used to hold the
//! call for good, with no row in Logs until something ended the connect.
//! When the bound passes the call answers that the server is still
//! connecting, and for how long ([`CallError::Connecting`]); the connect runs
//! on, on its own task. A stop, a disable or a delete that lets go of the
//! connect frees the call at once, and it says which, where it said
//! "unknown tool". An edit that restarts the connect hands the wait on to
//! the new one, within the same bound.

use std::time::Duration;

use super::*;
use crate::mcp::ingress::{reached, Stage};

impl McpManager {
    /// Connect `server` for a call, or wait for the connect already in
    /// flight, within its `timeout_ms` (module doc). `Ok` once no connect
    /// holds its entry and the server is `Ready` or `Error`, or none was
    /// begun (a device row, a server in its backoff, a manager that does not
    /// connect): the caller reads which. The wait is the caller's only: a
    /// caller that goes away leaves the connect running on its task.
    pub(in crate::mcp) async fn start_one(&self, server: &McpServer) -> Result<(), CallError> {
        let bound = Duration::from_millis(server.timeout_ms);
        let deadline = tokio::time::Instant::now() + bound;
        let Some(mut attempt) = self.begin_start(server).await else {
            return Ok(());
        };
        reached(Stage::Connecting);
        loop {
            let ran_out = self.until_settled(server.id, attempt, deadline).await;
            reached(Stage::Before);
            if ran_out {
                return Err(CallError::Connecting {
                    server: server.name.clone(),
                    for_secs: attempt.since.elapsed().as_secs(),
                    timeout_ms: server.timeout_ms,
                });
            }
            let next = {
                let conns = self.conns.read().await;
                match conns.get(&server.id) {
                    Some(c) if matches!(c.status, McpStatus::Ready | McpStatus::Error(_)) => {
                        return Ok(())
                    }
                    // Restarted into a newer configuration: that connect.
                    Some(c) if c.status == McpStatus::Connecting => c.attempt(),
                    _ => None,
                }
            };
            match next {
                Some(next) => {
                    attempt = next;
                    reached(Stage::Connecting);
                }
                None => return Err(self.let_go(server)),
            }
        }
    }

    /// The answer of a call whose wait a stop, a disable or a delete ended:
    /// which one, read from the snapshot published now.
    fn let_go(&self, server: &McpServer) -> CallError {
        let row = self
            .app()
            .map(|app| app.snapshot().mcp_servers.get(&server.id).cloned());
        let what = match row {
            Some(None) => "deleted",
            Some(Some(row)) if !row.enabled => "switched off",
            _ => "stopped",
        };
        CallError::NotConnected {
            server: server.name.clone(),
            detail: format!(
                "it was {what} while the call waited for it to connect, so the call was not sent"
            ),
        }
    }
}
