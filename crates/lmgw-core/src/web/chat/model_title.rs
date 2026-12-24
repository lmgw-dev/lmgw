//! A conversation's own model writes its title after the first reply.
//!
//! When the first reply of a stored conversation ended as the model's whole
//! answer, its title is still the one derived from the first message
//! (`title_source = 'derived'`), and no fallback answered the reply, one more
//! request goes to **the route that answered it** and to no other: the same
//! upstream and model, never the alias resolved again. [`PROMPT`] is its
//! system message, the first message and the first reply follow whole, and
//! [`PROMPT`] again is the user's turn, so a template that would continue a
//! trailing reply answers the question instead. Reasoning is off (each
//! egress's own off; llama-server's `chat_template_kwargs.enable_thinking`).
//!
//! Where that route leads decides whether the request is made at all:
//! - a cloud upstream: only with the setting `chat_titles_from_cloud` on;
//! - a local model lmgw runs: only while it is loaded and ready, the GPU hold
//!   and a benchmark's lease off. It joins the running container as
//!   background traffic and never starts, queues for, restarts or climbs a
//!   model; with no policy on its claim, a model that cannot take it is
//!   the request's failure, never a fallback's answer;
//! - an upstream that is no longer enabled, or a local model that is not
//!   loaded: nothing is asked.
//!
//! The request's row is `ingress_proto = "chat-title"`
//! ([`crate::telemetry::CHAT_TITLE_PROTO`]), charged and priced like any call
//! of the Chat's. Its answer, cleaned ([`super::title::cleaned_model_title`]),
//! becomes the title (`title_source = 'model'`) unless the conversation was
//! renamed meanwhile; the list and the head see it through the thread's
//! `thread.updated` record. A conversation that asked for nothing, or whose
//! request failed (a prompt longer than the model reads included: nothing is
//! cut to fit), keeps its first line, and no later reply asks again: the log
//! says why. Nothing is asked for a temporary conversation, an Admin Chat or
//! an agent's thread.

use std::time::Duration;

use lmgw_api_types::chat_threads::TurnEnd;

use crate::config::{Route, UpstreamKind};
use crate::gate::FallbackReason;
use crate::ir::{ChatRequest, Message, Params, ReasoningControl, Role};
use crate::runtime::registry::{Origin, RuntimeState};
use crate::state::SharedState;
use crate::store;

use super::super::chat_turn::Turn;

/// What the title request asks, as its system message and its last turn.
pub(super) const PROMPT: &str =
    "Write a title for this conversation in at most six words. Answer with the title only.";

/// The title request's output limit, in tokens: room for a title of six
/// words in any language and script, with its own end. An answer cut at it
/// is not used (the log says so), never cut down further.
pub(in crate::web) const TITLE_MAX_TOKENS: u32 = 64;

/// How the reply the title follows was answered.
pub(in crate::web) struct Answered {
    /// The saved reply's row id.
    pub reply_id: i64,
    /// How it ended; `None` is the model's whole answer.
    pub end: Option<TurnEnd>,
    /// The route the reply's last model call went out on, pointed where it
    /// was sent; `None` when no call went out.
    pub route: Option<Route>,
    /// Why a fallback answered in the thread's model's place; `None` when
    /// none did.
    pub fallback: Option<FallbackReason>,
}

/// After `turn`'s reply was saved: ask its model for the thread's title, in
/// a task of its own, when this is the reply that earns one.
pub(in crate::web) fn after_reply(state: &SharedState, turn: &Turn, answered: Answered) {
    if turn.thread_id <= 0
        || answered.reply_id <= 0
        || answered.end.is_some()
        || turn.is_continue()
        || turn.is_resume()
    {
        return;
    }
    let (state, thread_id, alias, key) = (
        state.clone(),
        turn.thread_id,
        turn.model().to_string(),
        turn.key(),
    );
    tokio::spawn(async move {
        if let Err(why) = title(&state, thread_id, &alias, key, answered).await {
            tracing::info!(thread = thread_id, "chat: no title from its model: {why}");
        }
    });
}

/// `Ok` also when nothing was asked because this reply earns no title.
async fn title(
    state: &SharedState,
    thread_id: i64,
    alias: &str,
    key: crate::proxy::KeyRef,
    answered: Answered,
) -> Result<(), String> {
    let Some(thread) = store::get_chat_thread(&state.db, thread_id)
        .await
        .map_err(|e| e.to_string())?
    else {
        return Ok(());
    };
    if thread.title_source != store::TitleSource::Derived.as_str()
        || thread.kind == "admin"
        || thread.agent_id.is_some()
    {
        return Ok(());
    }
    let snap = state.snapshot();
    if let Some(reason) = answered.fallback {
        return Err(format!(
            "a fallback answered its first reply ({})",
            reason.as_str()
        ));
    }
    let Some(route) = answered.route else {
        return Ok(());
    };
    let local = route.upstream.kind == UpstreamKind::LlamaServer;
    if !local && !snap.settings.chat_titles_from_cloud {
        return Ok(());
    }
    let messages = store::list_chat_messages(&state.db, thread_id)
        .await
        .map_err(|e| e.to_string())?;
    let first_whole = messages
        .iter()
        .find(|m| m.role == "assistant" && m.end.is_none());
    let (Some(reply), Some(first)) = (first_whole, messages.iter().find(|m| m.role == "user"))
    else {
        return Ok(());
    };
    if reply.id != answered.reply_id {
        return Ok(());
    }
    let Some((route, hold)) = joined(state, route, alias).await? else {
        return Ok(());
    };
    let ir = request(alias, &first.content, &reply.content);
    // The gateway's own bound on an in-process model call, a visible
    // setting (Settings › Network & access).
    let deadline = Duration::from_secs(snap.settings.responses_timeout_seconds.max(1));
    let done = crate::proxy::sample_once_noting(
        state,
        hold.as_ref(),
        &route,
        None,
        &ir,
        crate::telemetry::CHAT_TITLE_PROTO,
        key,
        deadline,
        None,
        None,
    )
    .await
    .map_err(|e| format!("the title request failed: {e}"))?;
    if done.finish_reason == crate::ir::FinishReason::Length {
        return Err(format!(
            "the answer reached the title request's limit of {TITLE_MAX_TOKENS} tokens and is \
             not used"
        ));
    }
    let text = Message {
        role: Role::Assistant,
        content: done.content,
    }
    .joined_text();
    let Some(title) = super::title::cleaned_model_title(&text) else {
        return Err("the model answered no title".into());
    };
    if store::set_model_title(&state.db, thread_id, &title, None)
        .await
        .map_err(|e| e.to_string())?
    {
        state.chat_feed.wake();
    }
    Ok(())
}

/// `route` ready for the title request, with the claim a local model's
/// container needs: `Ok(None)` when nothing may be asked of it now, `Err`
/// saying why when that is worth a log line.
///
/// A cloud upstream, or an external llama-server, is asked while its row is
/// still enabled. A local model is joined only when it is ready: the claim
/// is a guest's that never brings the model back ([`crate::vram::Restart::No`]),
/// which also never climbs its ladder, and it carries no admission policy,
/// so nothing re-routes the request.
async fn joined(
    state: &SharedState,
    mut route: Route,
    alias: &str,
) -> Result<Option<(Route, Option<crate::vram::LocalHold>)>, String> {
    let snap = state.snapshot();
    let local = route.upstream.kind == UpstreamKind::LlamaServer;
    if local && snap.settings.hold.active {
        return Err("not asked while the GPU hold is on".into());
    }
    let Some(target) = crate::vram::classify(&route) else {
        let enabled = snap
            .upstreams
            .get(&route.upstream.id)
            .is_some_and(|u| u.enabled);
        if !enabled {
            return Err(format!(
                "the upstream '{}' that answered is no longer enabled",
                route.upstream.name
            ));
        }
        return Ok(Some((route, None)));
    };
    if let Some(block) = snap.gpu_block_for(target.class, &target.model_id) {
        return Err(format!(
            "not asked while '{}' is paused ({})",
            target.model_id,
            block.fallback_reason().as_str()
        ));
    }
    let ready = state.runtime().list().iter().any(|e| {
        e.class == target.class && e.model_id == target.model_id && e.state == RuntimeState::Ready
    });
    if !ready {
        return Err(format!(
            "'{}' is no longer loaded, and a title never loads it",
            target.model_id
        ));
    }
    match crate::vram::join(
        state,
        &route,
        alias,
        Origin::Background,
        crate::vram::Restart::No,
    )
    .await
    {
        Ok(Some(hold)) => {
            hold.point(&mut route);
            Ok(Some((route, Some(hold))))
        }
        Ok(None) => Err(format!(
            "'{}' could not be joined as it runs now",
            target.model_id
        )),
        Err(e) => Err(format!("'{}' could not be joined: {e}", target.model_id)),
    }
}

/// The title request for the conversation that began with `first` and was
/// answered `reply`.
fn request(alias: &str, first: &str, reply: &str) -> ChatRequest {
    ChatRequest {
        model_alias: alias.to_string(),
        messages: vec![
            Message::text(Role::System, PROMPT),
            Message::text(Role::User, first),
            Message::text(Role::Assistant, reply),
            Message::text(Role::User, PROMPT),
        ],
        params: Params {
            max_tokens: Some(TITLE_MAX_TOKENS),
            reasoning: Some(ReasoningControl {
                enabled: Some(false),
                ..Default::default()
            }),
            ..Default::default()
        },
        tools: Vec::new(),
        tool_choice: None,
        stream: false,
        passthrough: Default::default(),
        response_format: None,
        llama_kwargs_enabled: None,
        anthropic_beta: Vec::new(),
        context_management: None,
        compaction: None,
        thinking_display: None,
        cache_control: None,
    }
}
