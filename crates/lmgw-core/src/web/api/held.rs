//! The GPU hold as the dashboard says it on the paths that would start a
//! model: code `gpu_hold` and one sentence ([`crate::ops::HOLD_FOR_PEOPLE`]),
//! as the Models page's start answers it. The self-admin tools keep their
//! own text, which names the tool calls that release the hold.

use lmgw_api_types::bench_ops::{BenchPlan, BlockedReason};

use crate::bench::lease::GpuBlock;
use crate::principal::Refusal;
use crate::state::SharedState;

/// The hold's refusal for the dashboard.
pub(super) fn refusal() -> Refusal {
    Refusal {
        status: axum::http::StatusCode::BAD_REQUEST,
        field: None,
        code: "gpu_hold",
        message: crate::ops::HOLD_FOR_PEOPLE.to_string(),
    }
}

/// `Some` when the hold keeps `model_id`'s test from starting it: the row
/// `target` names (or the only one with that id) is held. A benchmark's
/// lease, a row on the CPU and an id that names nothing are left to the
/// test, which says those itself.
pub(super) fn test_held(st: &SharedState, model_id: &str, target: Option<&str>) -> Option<Refusal> {
    let snap = st.snapshot();
    let given = crate::ops::parse_class_target(target).ok()?;
    let class = crate::ops::resolve_model_class(&snap, model_id, given).ok()?;
    matches!(snap.gpu_block_for(class, model_id), Some(GpuBlock::Hold)).then(refusal)
}

/// A benchmark plan with the hold's sentence for the dashboard.
pub(super) fn plan(mut p: BenchPlan) -> BenchPlan {
    if let Some(b) = p
        .blocked
        .as_mut()
        .filter(|b| b.reason == BlockedReason::Hold)
    {
        b.message = crate::ops::HOLD_FOR_PEOPLE.to_string();
    }
    p
}
