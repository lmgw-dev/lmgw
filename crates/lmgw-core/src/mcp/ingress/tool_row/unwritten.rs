//! The row of a tool call whose future is dropped before it wrote its own
//! (MCP gateway design §9, §10): a `/v1/responses` or `/mcp` request whose
//! client hung up, a run its cancel stopped. The call waited for its
//! server to connect, or the server was running it, and nothing after that
//! await ever ran: no row, as if the call never happened.
//!
//! [`Unwritten`] is opened as the call begins and disarmed right before
//! the executor writes the call's row. Dropped still armed, it writes the
//! row from a task of its own, as a request whose client went away does
//! (`proxy/unanswered.rs`): `499` `client_disconnected`, or `canceled` with
//! status 200 when the run's cancel dropped it (`agent::call_stop`, the
//! status a stopped model call's row has), saying how far the call got
//! ([`Stage`]). A call run under a [`RowWatch`](super::RowWatch) is left to
//! its watcher, which writes the row of a call it drops (realtime).

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use std::time::Instant;

use crate::proxy::{RequestCtx, CLIENT_CLOSED_STATUS, CLIENT_DISCONNECTED};
use crate::state::SharedState;

/// How far a tool call got, for the row of one dropped there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Stage {
    /// Not sent, and not waiting for a connect.
    Before = 0,
    /// Waiting for its server to connect ([`crate::mcp::McpManager`]'s
    /// `start_one`).
    Connecting = 1,
    /// Sent to its server.
    Sent = 2,
}

tokio::task_local! {
    /// The stage of the call an [`Unwritten`] watches, inside its scope.
    static STAGE: Arc<AtomicU8>;
}

/// The call running now got to `stage` (outside an [`Unwritten`]'s scope,
/// nobody asks).
pub(crate) fn reached(stage: Stage) {
    let _ = STAGE.try_with(|s| s.store(stage as u8, Ordering::SeqCst));
}

/// One tool call's row, until its executor writes it (module doc).
pub(crate) struct Unwritten {
    armed: Option<Pending>,
    stage: Arc<AtomicU8>,
}

struct Pending {
    state: SharedState,
    ctx: RequestCtx,
    ingress_proto: &'static str,
    tool: String,
    server: Option<String>,
    started: Instant,
    cancel: Option<crate::agent::CallCancel>,
}

impl Unwritten {
    /// For the call of `tool` on `server` (its name, when known) that
    /// began at `started`.
    pub(crate) fn open(
        state: &SharedState,
        ctx: &RequestCtx,
        ingress_proto: &'static str,
        (tool, server): (&str, Option<String>),
        started: Instant,
    ) -> Self {
        let armed = (!super::watched()).then(|| Pending {
            state: state.clone(),
            ctx: ctx.clone(),
            ingress_proto,
            tool: tool.to_string(),
            server,
            started,
            cancel: crate::agent::CallCancel::current(),
        });
        Self {
            armed,
            stage: Arc::new(AtomicU8::new(Stage::Before as u8)),
        }
    }

    /// `call`, its stage watched ([`reached`]).
    pub(crate) fn scope<F: std::future::Future>(
        &self,
        call: F,
    ) -> impl std::future::Future<Output = F::Output> {
        STAGE.scope(self.stage.clone(), call)
    }

    /// The executor writes the call's row now.
    pub(crate) fn disarm(&mut self) {
        self.armed = None;
    }
}

impl Drop for Unwritten {
    fn drop(&mut self) {
        let Some(p) = self.armed.take() else {
            return;
        };
        // Outside a runtime (teardown) there is no database write to make.
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let stopped = p
            .cancel
            .as_ref()
            .is_some_and(crate::agent::CallCancel::dropped);
        let note = note(
            self.stage.load(Ordering::SeqCst),
            p.server.as_deref(),
            stopped,
        );
        rt.spawn(async move {
            let ending = match stopped {
                true => (200, Some("canceled".to_string()), Some(note)),
                false => (
                    i64::from(CLIENT_CLOSED_STATUS),
                    Some(CLIENT_DISCONNECTED.to_string()),
                    Some(note),
                ),
            };
            super::write(
                &p.state,
                &p.ctx,
                p.ingress_proto,
                (&p.tool, p.server),
                p.started,
                ending,
            )
            .await;
        });
    }
}

/// What the row of a call dropped at `stage` says.
fn note(stage: u8, server: Option<&str>, stopped: bool) -> String {
    let who = match stopped {
        true => "its run was stopped",
        false => "its client went away",
    };
    let server = match server {
        Some(name) => format!("MCP server '{name}'"),
        None => "its MCP server".to_string(),
    };
    match stage {
        s if s == Stage::Connecting as u8 => {
            format!("{who} while {server} was still connecting, so the call was not sent")
        }
        s if s == Stage::Sent as u8 => {
            format!("{who} while {server} ran the call: its answer was not read")
        }
        _ => format!("{who} before the call was sent to {server}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_note_says_how_far_the_call_got_and_who_ended_it() {
        assert_eq!(
            note(Stage::Connecting as u8, Some("files"), false),
            "its client went away while MCP server 'files' was still connecting, so the call \
             was not sent"
        );
        assert_eq!(
            note(Stage::Sent as u8, Some("files"), true),
            "its run was stopped while MCP server 'files' ran the call: its answer was not read"
        );
        assert_eq!(
            note(Stage::Before as u8, None, false),
            "its client went away before the call was sent to its MCP server"
        );
    }
}
