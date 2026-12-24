//! A start that failed on the graphics card (machine-check design §2.5,
//! §2.6, WP5): what on the computer this row uses is a problem is asked of
//! the machine check ([`crate::machine::after_failed_start`]: the last
//! check while the machine is as it read it, else the card and its driver
//! read again, the full check after it in the background), and when
//! something is, that is the start's answer — [`GatewayError::GpuSetup`], a
//! 503 with the check's plain sentence, which the gate hands on to a
//! configured fallback (`gate::machine_setup`). Otherwise the start's own
//! error, as before.
//!
//! Every place a start's failure comes back through admission maps it here:
//! a request's admission (`queue.rs`, a dead container's restart included),
//! a join of a start in flight and a guest's start (`background.rs`), and
//! the starts nobody waits on (the operator's start, boot's and realtime's
//! warm starts) so the check and the tray see it too.

use crate::error::GatewayError;
use crate::runtime::descriptor::ModelRuntime;
use crate::runtime::registry::RuntimeError;
use crate::runtime::Class;
use crate::state::SharedState;

use super::queue::upstream_error;

/// `e`, the failed start of `runtime`'s container, as admission answers it:
/// [`GatewayError::GpuSetup`] when the machine check names a cause this
/// row's start meets ([`crate::machine::after_failed_start`]), else the
/// start's own error (`upstream_error`). The start's own words — the
/// registry's message and the container's last log lines, Podman's text
/// included — go after the plain sentence, in "(its start said: …)".
///
/// Every caller sits on a request's admission (a turn's included), so the
/// read is boxed here: its poll frame is not added to theirs.
/// Keep a failed start for the Models page until the row's next start
/// succeeds: the start's own error, which names its container. A waiter's
/// copy of it names none, and the start it waited on was kept already. The
/// registry calls it (through the hook `state.rs` installs) before it
/// removes the entry, so the `runtime` frame of the entry's going, which the
/// Models page reads its list again on, comes after it; a requester's
/// [`start_error`] calls it again.
pub(crate) fn record_failed_start(
    state: &SharedState,
    class: Class,
    model_id: &str,
    e: &RuntimeError,
) {
    if matches!(e, RuntimeError::Start { container_name, .. } if !container_name.is_empty()) {
        state.failed_starts.record(class, model_id, e);
        // A start came after the end it kept: this one is the news now.
        state.stopped_by_itself.clear(class, model_id);
    }
}

pub(crate) async fn start_error(
    state: &SharedState,
    runtime: &ModelRuntime,
    e: RuntimeError,
) -> GatewayError {
    // The registry kept it already, before the entry went (its failed-start
    // hook, `state.rs`); kept again here, which changes nothing then.
    record_failed_start(state, runtime.class, &runtime.model_id, &e);
    match Box::pin(crate::machine::after_failed_start(state, runtime, &e)).await {
        Some(blamed) => GatewayError::GpuSetup {
            model: runtime.model_id.clone(),
            problem: blamed.words(),
            detail: format!(" (its start said: {e})"),
        },
        None => upstream_error(e),
    }
}
