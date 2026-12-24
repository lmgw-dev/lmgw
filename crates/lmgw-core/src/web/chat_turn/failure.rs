//! What a failed turn says beyond its sentence: the code the Chat words it
//! by and the facts that wording needs (`chat_frames::TurnErrorFacts`), for
//! its `error` frame and its stored `failed` row. The Chat plane's own codes
//! where the gateway's say less: `model_start_failed` for a local model
//! that did not start for the turn (the gateway's `upstream` 502, which
//! `/v1` keeps), `upstream_unreachable` for a provider that was not reached
//! at all (the gateway's `unreachable`, `transport` and `timeout`). Every
//! other code is the gateway's own.

use lmgw_api_types::chat_frames::{ModelRowRef, TurnErrorFacts};

use crate::error::GatewayError;
use crate::state::SharedState;

use super::Turn;

/// A failure's code and facts; both `None` for a frame said elsewhere.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Said {
    pub code: Option<String>,
    pub facts: Option<TurnErrorFacts>,
}

/// The code and facts of turn `turn`'s failure `e`.
pub(super) async fn said(state: &SharedState, turn: &Turn, e: &GatewayError) -> Said {
    let facts = TurnErrorFacts {
        model: turn.model().to_string(),
        ..Default::default()
    };
    let (code, facts) = match e {
        GatewayError::ContextExceeded {
            prompt_tokens,
            limit,
            ..
        } => (
            "context_length_exceeded",
            Some(TurnErrorFacts {
                prompt_tokens: Some(*prompt_tokens),
                limit: Some(*limit),
                last_message_tokens: last_message_tokens(state, turn).await,
                ..facts
            }),
        ),
        GatewayError::ContextExceededAsWorded { .. } => (
            "context_length_exceeded",
            Some(TurnErrorFacts {
                last_message_tokens: last_message_tokens(state, turn).await,
                ..facts
            }),
        ),
        GatewayError::GpuHold { .. } => ("gpu_hold", Some(facts)),
        GatewayError::Unreachable(_) | GatewayError::Transport(_) | GatewayError::Timeout => {
            ("upstream_unreachable", Some(facts))
        }
        GatewayError::Upstream {
            status: 502,
            provider_type: None,
            ..
        } => match failed_start(state, turn.model()) {
            Some((row, line)) => (
                "model_start_failed",
                Some(TurnErrorFacts {
                    row: Some(row),
                    reason: Some(line),
                    ..facts
                }),
            ),
            None => (e.kind(), None),
        },
        _ => (e.kind(), None),
    };
    Said {
        code: Some(code.to_string()),
        facts,
    }
}

/// The local chat row behind `alias` whose last start failed, and the line
/// of that start that names why. A start's failure is kept until the row's
/// next good start (`ops::FailedStarts`), so a kept one means the row is not
/// running, and the 502 a turn on it got is its start's. `alias` is the
/// row's public name, or a candidate alias whose candidates include it.
fn failed_start(state: &SharedState, alias: &str) -> Option<(ModelRowRef, String)> {
    let snap = state.snapshot();
    let candidates = snap.candidate_aliases.get(alias).map(|c| &c.candidates);
    let rows: Vec<_> = snap
        .local_models
        .iter()
        .filter(|m| {
            snap.local_public_name(&m.model_id) == alias
                || candidates.is_some_and(|c| c.contains(&m.model_id))
        })
        .collect();
    let failed = state.failed_starts.list();
    rows.into_iter().find_map(|m| {
        failed
            .iter()
            .find(|f| f.class == "chat" && f.model_id == m.model_id)
            .map(|f| {
                (
                    ModelRowRef {
                        class: "chat".into(),
                        id: m.id,
                    },
                    f.line.clone(),
                )
            })
    })
}

/// The turn's last user message alone, counted on the turn's model the way
/// `/v1/count_tokens` counts it; `None` when there is none or it cannot be
/// counted without loading the model (a cold local route is not started for
/// this).
async fn last_message_tokens(state: &SharedState, turn: &Turn) -> Option<u64> {
    let messages = turn.repo.messages(state, turn.thread_id).await.ok()?;
    let text = messages
        .iter()
        .rev()
        .find(|m| m.role == "user")
        .map(|m| m.content.clone())
        .filter(|t| !t.trim().is_empty())?;
    let counted = crate::proxy::count_texts_if(
        state,
        crate::ingress::ClientProto::Chat,
        &turn.caller().ctx(),
        turn.model(),
        &[text.as_str()],
        crate::proxy::IfCold::Skip,
    )
    .await;
    match counted {
        Ok((Some(counts), _)) => counts.first().map(|c| c.tokens),
        _ => None,
    }
}
