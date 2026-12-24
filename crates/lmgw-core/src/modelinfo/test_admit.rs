//! How a load test is admitted: like a real request, except that it never
//! waits for memory lmgw cannot free.
//!
//! A client's request queues behind `vram.queue_timeout_seconds` while other
//! programs hold the card (device-ledger design §4.7: a request with no
//! fallback waits, in case they let go). A test is somebody asking for an
//! answer now, as an operator start is, which refuses at once ("Not enough
//! GPU memory to start it"). So it takes the verdict §4.7 gives a caller
//! with a fallback: where even every model of lmgw's gone would not leave
//! room beside what other programs hold, it is refused with the numbers.
//! Contention between lmgw's own models still queues, as for any request.

use super::test_failed::Failure;
use crate::config::Route;
use crate::state::SharedState;
use crate::vram::{Admission, ExternalFallback, LocalHold};

/// The code a refused test carries when the card is short of memory outside
/// lmgw's control.
pub(super) const OUTSIDE_SHORTFALL: &str = "vram_outside_shortfall";

/// `Ok(None)`: nothing local to start, as [`crate::vram::admit`].
pub(super) async fn admit(
    state: &SharedState,
    route: &Route,
    model_id: &str,
    started: std::time::Instant,
) -> Result<Option<LocalHold>, Failure> {
    let failed = |detail: String, code: &str| Failure {
        detail,
        code: Some(code.to_string()),
        latency_ms: started.elapsed().as_millis() as u64,
    };
    match crate::vram::admit_or_external(state, route, model_id, Some(ExternalFallback::usable()))
        .await
    {
        Ok(Admission::Admitted(hold)) => Ok(hold),
        Ok(Admission::External(short)) => Err(failed(
            format!(
                "Not enough GPU memory to start it — {}; waiting would not help, so it is \
                 not queued",
                short.describe()
            ),
            OUTSIDE_SHORTFALL,
        )),
        Err(e) => Err(failed(e.to_string(), e.kind())),
    }
}
