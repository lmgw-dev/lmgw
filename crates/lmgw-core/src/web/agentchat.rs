//! **Tool-enabled chat** (§21 stages 2–3) — the Chat-tab send that runs a tool
//! loop instead of a 1:1 upstream stream.
//!
//! Two flavors share it, because they differ only in which tools are attached:
//!
//! * **Admin Chat** — a thread with `kind = "admin"`, holding the built-in
//!   `lmgw__*` tools, so the owner can drive the gateway from the dashboard.
//! * **Any thread with MCP servers attached** — the registered southbound
//!   servers a thread names in `mcp_tools`, resolved through the same
//!   [`crate::mcp::exec::resolve`] the Responses API calls, so a thread and an
//!   API client see one tool surface rather than two that drift.
//!
//! A thread can be both. Everything else about either is an ordinary chat
//! thread: same sidebar, same model picker, same persistence, same Logs rows.
//!
//! **Approvals** (client-apps design §6). A thread's tools may wait for an
//! approval (`ThreadMcp::require_approval`): the loop stops on a gated call
//! with its siblings, the reply is saved with them ([`gated`]), and a
//! decision resumes the turn (`web::chat_approvals`), which settles the
//! decided calls before its first model call.
//!
//! ## Why this exists rather than "point an agent at /mcp"
//!
//! It is the same tools, reached without opening a door. The self-admin plane
//! now lives on [`/mcp/admin`](crate::mcp::ingress) behind its own token
//! precisely so that a coding agent holding a gateway key *cannot* reconfigure
//! lmgw by accident. Admin Chat is the other half of that trade: the owner,
//! sitting at the dashboard, gets the capability in-process — no token, no
//! network hop, nothing exposed — while everything reaching in from outside
//! still has to be let in deliberately.
//!
//! **It is not a privilege escalation.** The `self_admin` Setting is the
//! capability gate and it applies here too: at `read_only` (the default) this
//! chat can inspect the gateway and nothing more, and the mutating tools are
//! not even listed. The page says so, rather than failing mysteriously.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use lmgw_api_types::chat_frames as frames;
use lmgw_api_types::mcp_apps::{ToolReadyFrame, ToolResultFrame};

use super::chat_caller::Caller;
use super::chat_knowledge::KbTools;
use super::chat_turn::{self, Events, Reply, Stopped, Turn, TurnFrame, NOT_SAVED};
use crate::agent::claim::media::MediaClaim;
use crate::agent::claim::{CallOn, LoopClaim};
use crate::agent::{
    self, Budget, Cancel, DeltaSink, EventSink, LoopEvent, ResolvedTool, RunConfig, StopReason,
    ToolExecutor, TurnRunner,
};
use crate::config::Route;
use crate::erased::Erased;
use crate::error::GatewayError;
use crate::ingress::responses::McpToolSpec;
use crate::ingress::ClientProto;
use crate::ir::{flatten_tool_result, ChatRequest, Completion, ContentPart, Message, Role, Usage};
use crate::mcp::exec::{
    self as mcp_exec, self_admin_tools, DocsExecutor, KbExecutor, McpExecutor, MediaExecutor,
    SelfAdminExecutor, SplitExecutor, KB_LABEL, SELF_ADMIN_LABEL,
};
use crate::mcp::scope::ScopedExecutor;
use crate::proxy::{self, PerRoute, StopSignal};
use crate::state::SharedState;
use crate::store::ThreadMcp;
use crate::telemetry::{ADMIN_PROTO, CHAT_TOOL_PROTO};

mod gated;
mod heard;
pub(super) mod refused;
mod trim;
mod unheard;

/// `chat_threads.kind` for an Admin Chat thread.
pub const ADMIN_KIND: &str = "admin";

/// Who a `docs__request` filed from a Chat thread is attributed to. `/mcp`
/// takes this from the client's `initialize`; a thread has to name itself, or
/// the owner's own request queue would read as anonymous.
const DOCS_CLIENT: &str = "dashboard chat";

/// What a thread brings to the loop: the self-admin plane, the MCP servers it
/// attaches, its knowledge bases in tool mode, or any mix. Built by
/// [`super::chat_turn::start_turn`] from the stored thread, so this module
/// never re-reads the row it was handed.
pub struct ToolPlan {
    /// `kind == "admin"`: attach the `lmgw__*` tools, subject to the
    /// `self_admin` mode gate.
    pub admin: bool,
    /// Registered MCP servers this thread attaches (`chat_threads.mcp_tools`).
    pub mcp: Vec<ThreadMcp>,
    /// Tool mode's knowledge bases (chat-complete design §9.3): the `kb__*`
    /// tools, reaching exactly these bases.
    pub kb: Option<KbTools>,
    /// The owner's approval floor for this thread (its own, and its
    /// folder's): every entry's tools run under the strictest rule set for
    /// the server it names (client-apps design §6.6).
    pub floor: crate::mcp::exec::ApprovalFloor,
    /// The media tools' default models of the thread and its folder, laid
    /// over Settings → Chat's (chat-media-tools design §3.8).
    pub media: crate::mcp::media::MediaLayers,
}

impl ToolPlan {
    /// Nothing to attach — the caller should take the plain 1:1 path instead.
    pub fn is_empty(&self) -> bool {
        !self.admin && self.mcp.is_empty() && self.kb.is_none()
    }
}

/// The preconfigured system prompt. A thread's own system prompt, if set, is
/// appended rather than replacing this — the point of the flavor is that the
/// tools are explained, and a user tweaking the persona should not silently
/// lose that.
pub fn system_prompt(extra: &str) -> String {
    let mut s = String::from(BASE_PROMPT);
    if !extra.trim().is_empty() {
        s.push_str("\n\n");
        s.push_str(extra.trim());
    }
    s
}

const BASE_PROMPT: &str = "\
You are the administrator's assistant for lmgw, a self-hosted LLM API gateway \
running on this machine. You are talking to its owner through the gateway's own \
dashboard.

You have tools named `lmgw__*` that inspect and configure this gateway. Use \
them rather than guessing or asking the user to read values out to you — \
`lmgw__status` is the right first call for almost any question about how things \
are, and `lmgw__models`, `lmgw__upstreams`, `lmgw__mcp_servers`, `lmgw__logs` \
and `lmgw__settings` cover the rest.

Some of the tools change configuration. They are only offered when the owner \
has set self-admin to 'full'; if a call is refused for that reason, say so \
plainly and point at Settings rather than trying to work around it. Before a \
change that would restart a container, evict a loaded model, or rewrite an \
upstream, say what you are about to do and why.

Report what the tools actually returned. If something is unavailable or a tool \
fails, say that instead of filling the gap with a plausible answer.";

/// Wall-clock ceiling for one Admin Chat turn.
///
/// Shares the `/v1/responses` Setting rather than inventing a second one: it
/// bounds the same thing (a tool loop, not a single generation), it is visible
/// and editable on the Settings page, and having two knobs for one behavior is
/// how they drift apart.
fn budget(state: &SharedState) -> Budget {
    let s = &state.snapshot().settings;
    Budget {
        max_tool_calls: s.responses_max_tool_calls,
        wall_clock: Duration::from_secs(s.responses_timeout_seconds.max(1)),
    }
}

/// Drives one model turn, logged as `ingress_proto = "admin"` for an Admin Chat
/// thread and `"chat"` for any other — a thread that merely attached a search
/// server is still ordinary chat traffic, and Logs should say so.
struct ChatRunner {
    state: SharedState,
    /// Who the turn runs as (client-apps design L4): each model call of the
    /// loop passes a device's key's policy first, and every row is charged
    /// to it.
    caller: Caller,
    route: Route,
    /// Why `route` is a fallback, when it is — every turn's row says so.
    fallback: Option<crate::gate::FallbackReason>,
    proto: &'static str,
    /// GPU admission for the whole loop (§9b) — see
    /// [`crate::vram::LocalHold`] for why a tool loop holds one guard
    /// rather than one per turn — let go while a heard turn's tools wait
    /// for its user row ([`heard`]), and before an image or audio tool call
    /// that lands on the GPU (`agent::claim::media`).
    claim: std::sync::Arc<LoopClaim>,
    /// The thread's stored pictures, back as pictures for each model call
    /// (chat-media-tools design §6.4): a tool call of this turn left its
    /// picture in the loop's request as a ref.
    media: super::chat_media::Hydrator,
    /// The turn continues the thread's last reply: the loop's first request
    /// ends with it, and says so ([`chat_turn::mark_continuation`]).
    continuing: bool,
    /// Every model call carries the user's speech as audio: each goes only
    /// to a model that takes it (voice-audio-input design §3.4,
    /// `spoken::may_hear`).
    hears: bool,
    /// A heard turn's spoken parts, which a later call to a model that
    /// cannot hear sends as the user row's words ([`unheard`], review V2).
    unheard: Option<unheard::Spoken>,
    /// The gate's headers for the admitted route: who answers on it
    /// ([`chat_turn::answered_by`], [`chat_turn::answering`]).
    admitted: crate::gate::GateHeaders,
    /// What the turn sends a fallback that cannot see (`chat_turn::blind`):
    /// asked on every route a model call goes out on.
    blind: std::sync::Arc<chat_turn::Blind>,
    /// What the turn's content lost to the thread's own model before any
    /// route was taken (`Turn::degraded`), for every call's row.
    turn_degraded: Option<String>,
    /// Whom every call's row is charged to, and the thread it is a turn of
    /// (`Turn::key`).
    key: crate::proxy::KeyRef,
    /// What the last model call went out as: the overrides its route
    /// dropped, and who answered — for the `done` event and the saved reply.
    answering: Mutex<Answering>,
}

#[derive(Default, Clone)]
struct Answering {
    ignored: Vec<&'static str>,
    answered_by: Option<String>,
    /// The last model call went to a llama-server (`SentAs::llama_server`).
    llama_server: bool,
    /// The route the last model call went out on, and why a fallback
    /// answered on it: what the title its first reply may earn is asked of
    /// (`chat::model_title`).
    route: Option<Route>,
    fallback: Option<crate::gate::FallbackReason>,
    /// How the last model call's reasoning off went out, and whether it
    /// reasoned anyway (model-capabilities design §5.6).
    fitted: Option<proxy::reasoning_fit::Fitted>,
    /// What the last model call's content lost to a model that lacks a
    /// capability, for its row ([`PerRoute::degraded`]).
    degraded: Option<String>,
}

/// The loop's request as each route takes it — the admitted one, and every
/// one the gate re-routes a model call to (review R1 finding 2): the
/// thread's own sampling split for that route, a continue refused where
/// there is no prefill, and the continuation fields only where llama-server
/// answers. Always from the loop's own request (the thread's own params),
/// never from what another route was sent.
impl PerRoute for ChatRunner {
    fn request<'a>(
        &'a self,
        route: &'a Route,
        hold: Option<&'a crate::vram::LocalHold>,
        rerouted: Option<&'a crate::gate::GateHeaders>,
        ir: &'a ChatRequest,
    ) -> Erased<'a, Result<Option<ChatRequest>, GatewayError>> {
        Box::pin(async move {
            // The pictures this turn's tool calls made, which the loop's
            // request names by ref (chat-media-tools design §6.4), first:
            // what follows judges the request as it goes out.
            let hydrated = self
                .media
                .hydrated(&ir.messages)
                .await
                .map(|messages| ChatRequest {
                    messages,
                    ..ir.clone()
                });
            let ir = hydrated.as_ref().unwrap_or(ir);
            // A fallback that cannot see gets the turn's PDFs as their text and
            // its other images as placeholders, first: everything below fits
            // that (`chat_turn::blind`).
            let blind = self.blind.on_route(&self.state, route, ir).await;
            let ir = blind.as_ref().unwrap_or(ir);
            // Only the first request of a continue ends with the reply; every
            // later one ends with tool results and goes out as it is.
            let continuing = self.continuing
                && ir
                    .messages
                    .last()
                    .is_some_and(|m| m.role == Role::Assistant);
            let headers = rerouted.unwrap_or(&self.admitted);
            let answered_by = chat_turn::answered_by(&self.state.snapshot(), headers);
            let answering = chat_turn::answering(answered_by.as_deref(), headers, &ir.model_alias);
            let fitted = chat_turn::fit_route(
                &self.state,
                (route, hold),
                answering,
                ir,
                (continuing, self.hears),
            )
            .await;
            // A model that cannot take the audio, once the user row is settled:
            // this call goes with the row's words (`unheard`, review V2).
            let (fit, as_text) = match fitted {
                Err(e) if e.kind() == chat_turn::AUDIO_NOT_HEARD => {
                    let text = match &self.unheard {
                        Some(spoken) => spoken.as_transcript(&self.state, ir).await?,
                        None => None,
                    };
                    let Some(text) = text else {
                        return Err(e);
                    };
                    tracing::info!(
                    "chat: {} cannot take this heard turn's audio ({e}); the call goes with the \
                     turn's transcript",
                    answering.name()
                );
                    let fit = chat_turn::fit_route(
                        &self.state,
                        (route, hold),
                        answering,
                        &text,
                        (continuing, false),
                    )
                    .await?;
                    (fit, Some(text))
                }
                other => (other?, None),
            };
            // The call's row says what its content lost: to the thread's own
            // model, to this route (`blind`), and a heard turn's audio going as
            // its transcript.
            let unheard = as_text.is_some().then(|| {
                crate::degraded::lacks(answering.name(), false, "audio", "transcript sent")
            });
            let degraded =
                crate::degraded::join([self.turn_degraded.clone(), self.blind.marker(), unheard]);
            *self.answering.lock().unwrap_or_else(|e| e.into_inner()) = Answering {
                ignored: fit.ignored,
                answered_by,
                llama_server: route.upstream.kind == crate::config::UpstreamKind::LlamaServer,
                route: Some(route.clone()),
                fallback: headers.fallback_reason(),
                fitted: None,
                degraded,
            };
            if hydrated.is_none()
                && blind.is_none()
                && as_text.is_none()
                && !continuing
                && !fit.params_changed
            {
                // The request as the loop built it is what this route takes —
                // no copy of the whole history for nothing.
                return Ok(None);
            }
            let mut req = as_text.unwrap_or_else(|| ir.clone());
            req.params = fit.params;
            if continuing {
                chat_turn::mark_continuation(route, &mut req);
            }
            Ok(Some(req))
        })
    }

    /// An off the route took in another form joins the overrides it dropped.
    fn fitted(&self, fitted: &proxy::reasoning_fit::Fitted) {
        let mut answering = self.answering.lock().unwrap_or_else(|e| e.into_inner());
        fitted.report(&mut answering.ignored);
        answering.fitted = Some(fitted.clone());
    }

    fn degraded(&self) -> Option<String> {
        self.answering
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .degraded
            .clone()
    }
}

impl TurnRunner for ChatRunner {
    fn run_turn<'a>(
        &'a self,
        ir: &'a ChatRequest,
        deadline: Duration,
        sink: &'a mut dyn DeltaSink,
    ) -> Erased<'a, Result<Completion, GatewayError>> {
        Box::pin(async move {
            let started = Instant::now();
            // One model call of a device's turn (L4): its key's check, a refusal
            // — its row written — failing the loop with the gateway error it was.
            self.caller
                .check(
                    &self.state,
                    ClientProto::Chat,
                    &ir.model_alias,
                    crate::telemetry::RequestClass::Chat,
                )
                .await?;
            // The claim, regained when a tool call let it go — or, when a GPU
            // block or a lost candidate refused that, where the gate sends the
            // call (`agent::claim`, review V12).
            let hold = match self.claim.call_on(&self.state, ir).await {
                Ok(CallOn::Claim(hold)) => hold,
                Ok(CallOn::Rerouted(opened)) => {
                    return proxy::stream_once_on(
                        &self.state,
                        opened.hold.as_ref(),
                        &opened.route,
                        opened.headers.fallback_reason(),
                        ir,
                        self.proto,
                        self.key.clone(),
                        deadline.saturating_sub(started.elapsed()),
                        sink,
                        Some((self, Some(&opened.headers))),
                    )
                    .await;
                }
                Err(r) => {
                    // Refused again: its request row, as any refusal of the
                    // loop's (`refused`).
                    let route = r.route.as_deref().unwrap_or(&self.route);
                    let fallback = if r.gate { r.fallback } else { self.fallback };
                    refused::record(
                        &self.state,
                        (self.key.clone(), &ir.model_alias),
                        self.proto,
                        route,
                        fallback,
                        started,
                        &r.error,
                    )
                    .await;
                    return Err(r.error);
                }
            };
            // `stream_once_on` is erased (`crate::erased`), so this poll frame
            // holds a pointer to its future, not the ~119 KB the inline call
            // added in a debug build. That keeps the turn -> gate chain within
            // the 2 MiB test-thread stack it shares. The block re-route call
            // above is boxed through the erased callee for the same reason.
            proxy::stream_once_on(
                &self.state,
                hold.as_ref(),
                &self.route,
                self.fallback,
                ir,
                self.proto,
                self.key.clone(),
                deadline.saturating_sub(started.elapsed()),
                sink,
                Some((self, None)),
            )
            .await
        })
    }
}

/// Turns loop events into the SSE frames the Chat island already speaks, and
/// accumulates the turn for persistence.
struct ChatSink {
    tx: Events,
    /// Raised the moment the turn is stopped. From then on no text is relayed
    /// or kept, so the partial reply is what the reader had been sent, and no
    /// frame waits for a reader that stopped reading.
    stop: StopSignal,
    text: String,
    reasoning: String,
    usage: Usage,
    first_at: Option<Instant>,
    /// The MCP Apps UI resource of each offered tool that links one
    /// (`Resolved::ui_resources`): a result frame's `ui_resource`.
    ui_resources: HashMap<String, String>,
    /// A stored thread's: which call started an MCP task, for its result
    /// frame's `task` (MCP Tasks design §4.3). `None` for a temporary one.
    tasks: Option<super::chat_tasks::FrameTasks>,
    /// The files the turn's media calls stored, for each result frame's
    /// `attachments` (chat-media-tools design §6.2).
    media_files: Option<std::sync::Arc<super::chat_media::ThreadFiles>>,
}

impl ChatSink {
    /// One of the loop's frames. Once the turn is stopped it waits for no
    /// reader: a frame that still has room goes out, any other is dropped.
    /// The turn's own last frame is [`Self::say`]'s.
    async fn emit_raw(&self, frame: TurnFrame) -> bool {
        if self.stop.is_raised() {
            return !matches!(
                self.tx.try_send(frame),
                Err(tokio::sync::mpsc::error::TrySendError::Closed(_))
            );
        }
        tokio::select! {
            biased;
            sent = self.tx.send(frame) => sent.is_ok(),
            // The stop landed while a stalled reader held this frame up.
            () = self.stop.raised() => true,
        }
    }

    /// A frame the reader must get even after a stop (`error`, `done`): sent
    /// once the loop and its GPU admission are gone, so waiting on a slow
    /// reader holds nothing.
    async fn say(&self, frame: TurnFrame) {
        let _ = self.tx.send(frame).await;
    }
}

impl EventSink for ChatSink {
    fn emit<'a>(&'a mut self, ev: LoopEvent) -> Erased<'a, bool> {
        Box::pin(async move {
            match ev {
                // A new turn after tool calls continues the same visible answer:
                // the island renders one assistant bubble per send, with the tool
                // activity shown inline, which is what the transcript looks like.
                LoopEvent::TurnStarted { .. } => {
                    if let Some(t) = self.tasks.as_mut() {
                        Box::pin(t.turn_started()).await;
                    }
                    true
                }
                // The turn's row carries it (Logs); the thread has no use for it.
                // A seal rides in the turn's IR, which the record keeps.
                LoopEvent::ServiceTier(_) | LoopEvent::ReasoningSeal(_) => true,
                // Nothing said after a stop is relayed or kept.
                LoopEvent::Text(_) | LoopEvent::Refusal(_) | LoopEvent::Reasoning(_)
                    if self.stop.is_raised() =>
                {
                    true
                }
                // The Chat shows a refusal as the reply it is.
                LoopEvent::Text(t) | LoopEvent::Refusal(t) => {
                    self.first_at.get_or_insert_with(Instant::now);
                    self.text.push_str(&t);
                    self.emit_raw(TurnFrame::of("delta", &frames::TextFrame { text: t }))
                        .await
                }
                LoopEvent::Reasoning(t) => {
                    self.first_at.get_or_insert_with(Instant::now);
                    self.reasoning.push_str(&t);
                    self.emit_raw(TurnFrame::of("reasoning", &frames::TextFrame { text: t }))
                        .await
                }
                LoopEvent::CallStarted { index, name, .. } => {
                    let start = frames::ToolStartFrame {
                        index,
                        id: None,
                        name,
                    };
                    self.emit_raw(TurnFrame::of("tool", &frames::ToolFrame::Start(start)))
                        .await
                }
                LoopEvent::CallArgs { index, fragment } => {
                    let args = frames::ToolArgsFrame { index, fragment };
                    self.emit_raw(TurnFrame::of("tool", &frames::ToolFrame::Args(args)))
                        .await
                }
                // What a client that shows the call's MCP Apps view needs before
                // the call runs (client-apps design §7.5): whether it waits for
                // an approval, the label it came from and its view.
                LoopEvent::CallReady {
                    index,
                    call_id,
                    name,
                    args,
                    server_label,
                    needs_approval,
                } => {
                    let ready = ToolReadyFrame {
                        index,
                        arguments: args,
                        call_id: Some(call_id),
                        server_label,
                        needs_approval: Some(needs_approval),
                        ui_resource: self.ui_resources.get(&name).cloned(),
                        name,
                    };
                    self.emit_raw(TurnFrame::of("tool", &frames::ToolFrame::Ready(ready)))
                        .await
                }
                // What an MCP Apps host needs besides the text (client-apps
                // design §7.3, §7.5): the label the tool came from, the
                // namespaced UI resource it links to, and the result as MCP has
                // it — its content blocks as sent, its structured content. No
                // bound of its own: a result is as large as its server sent it
                // (a device's by `mcp.host_max_message_mb`).
                LoopEvent::CallResult {
                    index,
                    call_id,
                    name,
                    server_label,
                    blocks,
                    is_error,
                    ms,
                    structured,
                    content,
                } => {
                    let (text, _) = flatten_tool_result(&blocks);
                    // A call that started an MCP task says which (§4.3), so a
                    // client never reads it out of `started, job …`.
                    let task = match self.tasks.as_ref() {
                        Some(t) => Box::pin(t.of_call(&call_id)).await,
                        None => None,
                    };
                    let result = ToolResultFrame {
                        index,
                        output: text,
                        is_error,
                        ms,
                        server_label: Some(server_label),
                        ui_resource: self.ui_resources.get(&name).cloned(),
                        structured_content: structured,
                        content: Some(content),
                        attachments: self
                            .media_files
                            .as_ref()
                            .map(|f| f.take_made(&call_id))
                            .unwrap_or_default(),
                        call_id: Some(call_id),
                        task,
                        name,
                    };
                    self.emit_raw(TurnFrame::of("tool", &frames::ToolFrame::Result(result)))
                        .await
                }
                LoopEvent::Done { usage, reason } => {
                    self.usage = usage;
                    // A cancel is the turn being stopped, and the turn says so
                    // itself (`report_stop`, or `done` to a caller that stopped
                    // it): there is no budget to raise.
                    let stopped = reason == StopReason::Incomplete(agent::REASON_CANCELED);
                    if let (StopReason::Incomplete(why), false) = (reason, stopped) {
                        let msg = format!(
                            "the run stopped early: {why} (raise it under Settings → Agents & \
                         tools if this was too tight)"
                        );
                        let error = frames::ErrorFrame {
                            message: msg,
                            ..Default::default()
                        };
                        self.emit_raw(TurnFrame::of("error", &error)).await;
                    }
                    true
                }
            }
        })
    }
}

/// The spawned worker behind a tool-enabled turn: resolve → loop → persist.
/// Every wait before the loop gives way the moment the turn is stopped or
/// replaced by a newer one, and the loop itself is cancelled then (its
/// model and tool calls dropped where they stand); a page that stopped
/// reading still gets the partial turn saved (review R1 finding 1).
pub(super) async fn run_send(
    state: SharedState,
    mut turn: Turn,
    ir: ChatRequest,
    plan: ToolPlan,
    tx: Events,
) {
    // A resumed turn's decided calls, settled before its first model call
    // (client-apps design §6.3).
    let resume = turn.take_resume();
    let started = Instant::now();
    let snap = state.snapshot();
    // A device's turn passes its key's scope and budget for the thread's
    // model before anything is resolved or admitted (review W3-2): the GPU
    // admission below may load the model and evict others, and a key that
    // may not use it must not get that far. Not counted: each model call of
    // the loop is counted as it is made (`ChatRunner::call`).
    if let Err(e) = Box::pin(turn.caller().precheck(
        &state,
        ClientProto::Chat,
        &ir.model_alias,
        crate::telemetry::RequestClass::Chat,
    ))
    .await
    {
        return turn.fail(&state, &tx, &e, None).await;
    }
    // The gate's routing stages — the GPU hold's re-route/refusal, like every
    // other interactive path (gpu-hold design §2). The runner below carries
    // this route for the whole tool loop, so the swap has to happen here or
    // not at all. Admission waits until the tools are resolved, so a thread
    // with nothing to call starts no container.
    let resolved = turn
        .or_stop(
            &tx,
            crate::gate::resolve(
                &state,
                &ir.model_alias,
                crate::gate::RouteCheck::None,
                crate::runtime::registry::Origin::Owner,
            ),
        )
        .await;
    let routed = match resolved {
        Ok(Ok(r)) => r,
        Ok(Err(f)) => {
            // `held` for the GPU hold or a benchmark, as the plain path says.
            super::chat_voice::held_at_resolve(&tx, &ir.model_alias, &f.error).await;
            return turn.fail(&state, &tx, &f.error, None).await;
        }
        Err(why) => return turn.report_stop(why, &tx).await,
    };

    let mut tools: Vec<ResolvedTool> = Vec::new();
    // Names the loop must run in-process rather than against a southbound
    // server: an admin thread's automatic `lmgw__*` wiring, plus whatever
    // built-in toolset the thread attached by label below.
    let mut builtin_names: Vec<String> = Vec::new();
    // The names the thread's labels offered, and the server each came from:
    // the only registered-server names the turn calls (`with_listed`).
    let mut offered: HashMap<String, i64> = HashMap::new();
    let mut ui_resources: HashMap<String, String> = HashMap::new();
    if plan.admin {
        let defs = self_admin_tools(&snap);
        builtin_names.extend(defs.iter().map(|d| d.name.clone()));
        tools.extend(
            defs.into_iter()
                .map(|d| ResolvedTool::server_side(SELF_ADMIN_LABEL, d)),
        );
    }

    // The thread's attached MCP servers, resolved exactly as `/v1/responses`
    // resolves an `{"type":"mcp"}` block. A server that cannot be resolved is
    // named to the owner instead of silently vanishing from the tool list —
    // "the model ignored my search tool" is otherwise indistinguishable from
    // "the server never connected". Tool mode's knowledge bases join as the
    // built-in `kb` label with its whole toolset (kb__list, kb__search,
    // kb__read); the executor below restricts them to the thread's bases,
    // and a `kb` label the thread also attached by hand is the same toolset,
    // attached once.
    // Which tools a collision moved, for the rules' spellings.
    let agg = if plan.mcp.is_empty() {
        crate::mcp::Aggregate::default()
    } else {
        Box::pin(state.mcp.aggregate(&snap)).await
    };
    let mut specs: Vec<McpToolSpec> = plan
        .mcp
        .iter()
        .filter(|m| plan.kb.is_none() || m.server_label != KB_LABEL)
        .map(|m| McpToolSpec {
            server_label: m.server_label.clone(),
            allowed_tools: m.allowed_tools.clone(),
            // The thread's own gate (client-apps design §6.1), no looser
            // than any rule the owner set for the server it names (§6.6).
            require_approval: plan.floor.rule(&snap, &agg, &m.server_label, &plan.mcp),
            server_url: None,
            connector_id: None,
        })
        .collect();
    if plan.kb.is_some() {
        specs.push(McpToolSpec {
            server_label: KB_LABEL.to_string(),
            allowed_tools: None,
            // The thread's `kb` entry and the owner's floor for it still
            // gate them (client-apps design §6.6): tool mode adds the
            // toolset, it never ungates it — with the entry removed too.
            require_approval: plan.floor.rule(&snap, &agg, KB_LABEL, &plan.mcp),
            server_url: None,
            connector_id: None,
        });
    }
    // Every label that failed did so only because its device is offline, or
    // is a device this caller is not granted (`Failed::absent`, client-apps
    // design §5.3 as changed 2026-10-15): reported, and the turn runs
    // without them.
    let mut only_absent = false;
    // The media tools' default models the listed tools name (chat-media-tools
    // §3.8): the executor below runs a model-less call on them.
    let mut media_defaults = lmgw_api_types::chat_media::MediaDefaults::default();
    if !specs.is_empty() {
        // The owner's own turn: the owner attached these labels, and the
        // gateway's scope reaches them. A device's turn resolves under its
        // key's tool scope and device-tools grant (client-apps design L4,
        // L16): a label it may not use is reported below with its reason.
        let scope = Box::pin(turn.caller().scope(&state)).await;
        let resolved = match turn
            .or_stop(
                &tx,
                Box::pin(mcp_exec::resolve_attached_in_thread(
                    &state,
                    &specs,
                    &scope,
                    &plan.media,
                )),
            )
            .await
        {
            Ok(r) => r,
            Err(why) => return turn.report_stop(why, &tx).await,
        };
        for f in &resolved.failed {
            let message = if f.label == KB_LABEL {
                format!("knowledge-base tools: {}", f.why)
            } else {
                format!("MCP server '{}': {}", f.label, f.why)
            };
            let error = frames::ErrorFrame {
                message,
                code: Some(f.code.as_str().to_string()),
                server_label: Some(f.label.clone()),
                ..Default::default()
            };
            let _ = tx.send(TurnFrame::of("error", &error)).await;
            // Said beside the reply after the stream too: saved with it.
            if let Some(notice) = error.label_notice() {
                turn.notice(notice);
            }
        }
        // A thread may attach the same self-admin toolset an admin thread gets
        // automatically; the set is what dispatches, so duplicates are inert.
        builtin_names.extend(resolved.builtin.iter().cloned());
        offered.extend(resolved.servers);
        ui_resources.extend(resolved.ui_resources);
        tools.extend(resolved.tools);
        media_defaults = resolved.media_defaults;
        only_absent = !resolved.failed.is_empty() && resolved.failed.iter().all(|f| f.absent);
    }

    // No tools at all: either self-admin is off, or every attached server
    // failed (each already reported above). Say which rather than letting the
    // model improvise an answer about a gateway or a search it cannot reach.
    if tools.is_empty() {
        // A device being off never refuses a turn (client-apps design §5.3,
        // R6), and neither does a device's label this caller is not granted
        // (2026-10-15): a phone in a folder whose label is the desktop's
        // answers as a plain chat turn, after the frame that says why.
        if only_absent && !plan.admin {
            // Boxed: the plain path's future inside this one's would make
            // one state machine of both.
            return Box::pin(super::chat::run_send(state, turn, ir, tx)).await;
        }
        let msg = if plan.admin {
            "self-admin tools are switched off — set Self-admin tools under Settings → \
             Network & access to 'read only' or 'full' to use Admin Chat"
        } else if plan.mcp.is_empty() {
            "the knowledge-base tools are not available (the error above says why) — \
             switch this thread's knowledge mode to auto, or enable the kb__* tools again"
        } else {
            "none of this thread's MCP servers offered a usable tool — check \
             them on the MCP page, or detach them under thread settings"
        };
        // A refusal that is no gateway error: its message alone.
        let error = frames::ErrorFrame {
            message: msg.to_string(),
            ..Default::default()
        };
        let frame = TurnFrame::of("error", &error);
        return turn.fail_with(&state, &tx, frame, msg.to_string()).await;
    }

    // GPU admission (§9b), held for the whole loop. A refusal is reported to
    // the island the same way an unresolvable alias is. A local route comes
    // back on the port its container answers on (§5), and the runner carries
    // it, so every turn of the loop forwards to the same held container. Each
    // turn still takes its own per-send lease (`proxy::stream_once`).
    // As in the plain chat: a candidate alias refuses a facet it does not
    // enable — tool calls among them, since this loop always gives the model
    // tools (`Routed::using`).
    let uses = crate::gate::request_facets(&ir, None).insert(crate::candidates::Facet::ToolCalls);
    // The loop's request rows' protocol, a refusal's below too.
    let proto = if plan.admin { ADMIN_PROTO } else { "chat" };
    let admitted = match routed.using(uses) {
        Ok(routed) => {
            let admit = Box::pin(super::chat_voice::admit_reporting(
                &state,
                routed,
                &ir.model_alias,
                &tx,
            ));
            turn.or_stop(&tx, admit).await
        }
        Err(f) => Ok(Err(f)),
    };
    let crate::gate::Opened {
        route,
        hold: admission,
        headers,
    } = match admitted {
        Ok(Ok(o)) => o,
        Ok(Err(f)) => {
            // Its request row, as the plain path writes one (`refused`).
            if let Some(route) = &f.route {
                let fallback = f.headers.fallback_reason();
                let (e, key) = (&f.error, turn.key());
                refused::record(
                    &state,
                    (key, ir.model_alias.as_str()),
                    proto,
                    route,
                    fallback,
                    started,
                    e,
                )
                .await;
            }
            let sent = chat_turn::SentAs::of(chat_turn::answered_by(&snap, &f.headers), &ir);
            return turn.fail(&state, &tx, &f.error, Some(sent)).await;
        }
        Err(why) => return turn.report_stop(why, &tx).await,
    };
    // A continue on the route admission settled on — see the plain path's
    // twin of this check in `chat::relay`; every re-route inside the loop is
    // checked again by the runner ([`PerRoute`]).
    let admitted_as = chat_turn::answered_by(&snap, &headers);
    // Raced against the stop: the capability check may read a provider's
    // catalog (review V9).
    let first = Box::pin(chat_turn::fit_route(
        &state,
        (&route, admission.as_ref()),
        chat_turn::answering(admitted_as.as_deref(), &headers, &ir.model_alias),
        &ir,
        (turn.is_continue(), turn.hears()),
    ));
    let first = match turn.or_stop(&tx, first).await {
        Ok(fit) => fit,
        Err(why) => return turn.report_stop(why, &tx).await,
    };
    let first = match first {
        Ok(fit) => fit,
        Err(e) => {
            let fallback = headers.fallback_reason();
            refused::record(
                &state,
                (turn.key(), ir.model_alias.as_str()),
                proto,
                &route,
                fallback,
                started,
                &e,
            )
            .await;
            let sent = chat_turn::SentAs::of(chat_turn::answered_by(&snap, &headers), &ir);
            return turn.fail(&state, &tx, &e, Some(sent)).await;
        }
    };
    let llama_server = route.upstream.kind == crate::config::UpstreamKind::LlamaServer;
    let runner = ChatRunner {
        state: state.clone(),
        caller: turn.caller().clone(),
        route,
        fallback: headers.fallback_reason(),
        proto,
        // A regain that loads the chat model again says so as the first
        // admission does (chat-media-tools design §5.3).
        claim: std::sync::Arc::new(
            LoopClaim::new(admission).reporting(super::chat_voice::RegainFrames::new(tx.clone())),
        ),
        media: super::chat_media::Hydrator::new(state.clone(), turn.repo, turn.thread_id),
        continuing: turn.is_continue(),
        hears: turn.hears(),
        // The spoken parts are the request's last message: the loop's
        // record follows it.
        unheard: turn.user_row().filter(|_| turn.hears()).map(|row| {
            unheard::Spoken::new(
                ir.messages.len().saturating_sub(1),
                turn.spoken_texts().to_vec(),
                turn.thread_id,
                row,
            )
        }),
        answering: Mutex::new(Answering {
            ignored: first.ignored,
            answered_by: admitted_as,
            llama_server,
            route: None,
            fallback: None,
            fitted: None,
            degraded: None,
        }),
        admitted: headers.clone(),
        blind: std::sync::Arc::clone(turn.blind()),
        turn_degraded: turn.degraded(),
        key: turn.key(),
    };
    // One executor for both planes, always: with no `lmgw__*` tools attached
    // the admin half simply never matches, which is cheaper than two code
    // paths that have to stay in agreement about which tool goes where.
    //
    // A device's turn calls them as its key (client-apps design L4): the
    // tool rows are its, the model calls a docs or knowledge search makes
    // are checked against it and charged to it, and every call is checked
    // against its tool scope again at the moment it is made
    // (`ScopedExecutor`) — a key narrowed mid-turn stops reaching.
    let (ctx, charged) = (turn.caller().ctx(), turn.caller().charged());
    let mut split = SplitExecutor::new(
        SelfAdminExecutor::new(state.clone(), ctx.clone()),
        DocsExecutor::new(state.clone(), ctx.clone())
            .with_client(DOCS_CLIENT)
            .charged_to(charged.clone()),
        builtin_names,
        late(
            &plan,
            &turn,
            McpExecutor::new(state.clone(), ctx.clone())
                .with_proto(CHAT_TOOL_PROTO)
                .with_caller(turn.caller().call_from())
                .with_listed(offered),
        ),
    );
    // Tool mode: the thread's bases and nothing else, whatever their
    // `mcp_visible` switch says (§9.4), with the thread's budget as the
    // tools' default.
    // The image and audio tools in a thread (chat-media-tools design §6.1):
    // their files are the thread's, named `att:N`, and the loop's claim is
    // let go before a call that needs the GPU.
    // Their model rows carry the thread's label (`admin` in an Admin Chat
    // thread, as its voice and card actions do); their tool rows are
    // `chat-tool`, as the thread's other tools'.
    let media_files = super::chat_media::ThreadFiles::new(state.clone(), turn.repo, turn.thread_id);
    let model_proto = if plan.admin {
        crate::ingress::ClientProto::AdminChat
    } else {
        crate::ingress::ClientProto::Chat
    };
    split = split.with_media(
        MediaExecutor::new(state.clone(), ctx.clone())
            .with_proto(CHAT_TOOL_PROTO)
            .with_model_proto(model_proto)
            .charged_to(charged.clone())
            .for_thread(media_files.clone())
            // The defaults a call that leaves out `model` uses (§3.8): the
            // ones the tool block named at the turn's start.
            .with_defaults(media_defaults)
            .with_hooks(std::sync::Arc::new(MediaClaim::new(
                state.clone(),
                runner.claim.clone(),
            )))
            // Each call's progress frames and its own cancel (§6.2, §6.5).
            .with_live(super::chat_media::ThreadLive::new(
                state.clone(),
                turn.thread_id,
                tx.clone(),
            )),
    );
    if let Some(kb) = &plan.kb {
        split = split.with_kb(
            KbExecutor::new(state.clone(), ctx.clone())
                .only(kb.ids.iter().copied())
                .with_default_budget(Some(kb.budget))
                .with_proto(CHAT_TOOL_PROTO)
                .charged_to(charged),
        );
    }
    let exec: Box<dyn ToolExecutor> = if turn.caller().is_device() {
        Box::new(ScopedExecutor::new(split, state.clone(), ctx).with_proto(CHAT_TOOL_PROTO))
    } else {
        Box::new(split)
    };
    // The thread's own tool names: a call to any other name is the model's
    // invention, and its record says so (`close_trailing_calls` below).
    let known: HashSet<String> = tools.iter().map(|t| t.def.name.clone()).collect();
    // The loop races every model and tool call and every frame against this
    // stop; it is raised the moment the turn is stopped or replaced, and a
    // model call in flight then ends at its next await and still writes its
    // row (chat-voice design §7.2).
    let (stop_run, stop_signal) = proxy::stop_pair();
    let mut cfg = RunConfig::new(tools, budget(&state), true)
        .with_cancel(Cancel::signal(stop_signal.clone()));
    cfg.resume = resume;
    // A heard voice turn's tools wait for its user row (`heard`), the
    // loop's claim let go meanwhile (`claim`).
    let exec = heard::HeardTools::new(&*exec, turn.user_row(), &stop_run, &runner.claim);
    let base_len = ir.messages.len();
    // What the loop's refusal below says its requests carried
    // (`TurnFrame::sent`).
    let images = crate::gate::media_parts(&ir, None).images > 0;
    let tasks = match turn.repo.is_temp() {
        true => None,
        false => Some(Box::pin(super::chat_tasks::FrameTasks::new(&state, turn.thread_id)).await),
    };
    let mut sink = ChatSink {
        tx: tx.clone(),
        stop: stop_signal,
        text: String::new(),
        reasoning: String::new(),
        usage: Usage::default(),
        first_at: None,
        ui_resources,
        tasks,
        media_files: Some(media_files.clone()),
    };

    let mut stopped = None;
    let result = {
        let mut run = Box::pin(agent::run(ir, cfg, &runner, &exec, &mut sink));
        // The stop first: once it is raised the loop is not polled again
        // before it hears of it.
        tokio::select! {
            biased;
            why = turn.stopped(&tx) => {
                stopped = Some(why);
                stop_run.stop();
                run.await
            }
            r = &mut run => r,
        }
    };
    // The calls a gated stop waits on (client-apps design §6.2).
    let mut waiting = None;
    // The model's own finish, when the loop ended on one.
    let mut finish = None;
    let (mut messages, err) = match result {
        Ok(r) => {
            if let StopReason::Done(f) = &r.reason {
                finish = Some(f.clone());
            }
            if r.reason == StopReason::Approval {
                waiting = Some(gated::pending_of(r.pending, turn.starter()));
            }
            (r.messages[base_len.min(r.messages.len())..].to_vec(), None)
        }
        // A turn that failed after tools ran keeps their record: the calls
        // happened, and the model must learn that they did, or it makes a
        // side-effecting call again.
        Err(e) => {
            sink.usage = *e.usage;
            let record = e.messages[base_len.min(e.messages.len())..].to_vec();
            (record, Some(e.error))
        }
    };
    // The loop is over. Its GPU admission goes now, before the last frames,
    // which a reader that stopped reading could hold up.
    let answering = runner
        .answering
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    // Whether the tool gate stopped the turn (`heard`), read before the
    // executor goes with the claim it borrows.
    let held_off = exec.held_off();
    drop(exec);
    drop(runner);
    if let Some(e) = err.as_ref().filter(|_| stopped.is_none()) {
        // With its code, as every refusal of the turn (WP11 server review
        // M1): a context overflow, a budget, a lost candidate — and who the
        // last model call went to.
        let sent = chat_turn::SentAs {
            answered_by: answering.answered_by.clone(),
            images,
            llama_server: answering.llama_server,
        };
        let _ = sink.tx.send(TurnFrame::error_sent(e, sent)).await;
    }

    // A continue whose continuation went into the tool loop: the model's
    // first message of the record carries what it wrote after the prefill,
    // but the prefill itself sat in the request before the record — put it
    // there, so the row's `content` (prefill + everything streamed) starts
    // with the record's text and a replay neither repeats nor loses it
    // (review R1 finding 4).
    if let Some(prefix) = turn.continued_text() {
        prefix_record(&mut messages, prefix);
    }
    // Calls the turn ended before making (the tool-call budget ran out, the
    // page left as they were announced, the model named a tool the thread
    // does not have) get a result too: a record ending in a call with none
    // is one no later request can replay. A thread's loop never hands a
    // call back to a client, so every trailing call was never made — but
    // for a gated stop's, which wait for their decision: the decision, or
    // the next message, answers them (`store::chat_approvals`).
    if waiting.is_none() {
        agent::close_trailing_calls(&mut messages, |name| {
            Some(if known.contains(name) {
                agent::UNMADE_CALL.to_string()
            } else {
                format!("not run: this thread has no tool named '{name}'")
            })
        });
    }

    // Persist the assistant turn: the visible text plus the IR the loop
    // produced, so the *next* turn replays the tool calls it actually made.
    // A turn that ran no tool leaves an empty record once its answer is
    // trimmed off: that is no record, and stored as none — the reply then
    // replays like a plain one, reasoning included, and can be continued.
    // A record holding no call is none too, its seals saved in the reply's
    // own column where each item stood in the reply's text (openai egress
    // design §7.3.2); a resumed turn's follows the prior turn's record.
    let prefix = turn.continued_text().map_or(0, str::len);
    let (record, reasoning_seals) = trim::record_or_seals(
        trim::trim_trailing_text(&messages, &sink.text),
        prefix,
        turn.is_resume(),
    );
    let ir_json = record.and_then(|record| serde_json::to_string(&record).ok());
    let wrote_nothing = sink.text.is_empty() && sink.reasoning.is_empty() && ir_json.is_none();
    // How it ended (`chat_turn::ends`): a loop that ended on a gated call,
    // a client tool or a spent budget is no end of these yet.
    let (end, end_error) = match (&stopped, &err) {
        (Some(_), _) => chat_turn::ends::of(true, None, true, None),
        (None, Some(e)) => chat_turn::ends::of(false, Some(&e.to_string()), !wrote_nothing, None),
        (None, None) => match &finish {
            Some(f @ crate::ir::FinishReason::Length) => {
                chat_turn::ends::of(false, None, true, Some(f))
            }
            _ => (None, None),
        },
    };
    let saved = Box::pin(turn.persist(
        &state,
        Reply {
            text: &sink.text,
            reasoning: &sink.reasoning,
            reasoning_seals,
            prompt_tokens: sink.usage.prompt_tokens.map(|v| v as i64),
            completion_tokens: sink.usage.completion_tokens.map(|v| v as i64),
            ir_messages: ir_json.as_deref(),
            answered_by: answering.answered_by.clone(),
            stopped: stopped.is_some(),
            failed: err.is_some(),
            pending: waiting.clone(),
            tool_files: media_files.stored(),
            end,
            error: end_error.clone(),
            error_code: None,
            error_facts: None,
        },
    ))
    .await;
    super::chat::model_title::after_reply(
        &state,
        &turn,
        super::chat::model_title::Answered {
            reply_id: saved.id,
            end,
            route: answering.route.clone(),
            fallback: answering.fallback,
        },
    );

    // A caller that raised its own stop still reads: it gets `done`, which
    // names the partial turn just saved.
    if let Some(why) = stopped.filter(|w| *w != Stopped::Interrupted) {
        return turn.report_stop(why, &tx).await;
    }
    // A turn that failed before it said or ran anything saves a reply row
    // marked failed, which later turns leave out of what they send: its
    // user message stays owed, and the next send merges with it (§7.4).
    // When even that row was not saved, `done {aborted}` with no message id.
    if err.is_some() && wrote_nothing && !saved.saved() {
        sink.say(TurnFrame::of("done", &frames::DoneFrame::aborted()))
            .await;
        return;
    }
    let ttfb = sink
        .first_at
        .map(|t| t.duration_since(started).as_millis() as i64);
    if saved.refused {
        let not_saved = frames::ErrorFrame {
            message: NOT_SAVED.into(),
            code: Some("not_saved".into()),
            ..Default::default()
        };
        sink.say(TurnFrame::of("error", &not_saved)).await;
    }
    // A gated stop, once its reply is saved: each waiting call announced,
    // and `done` lists them (client-apps design §6.2). One not saved waits
    // for nothing: no decision could find it.
    let pending_approvals = match waiting.as_ref().filter(|_| saved.saved()) {
        Some(p) => {
            gated::announce(&sink.tx, p).await;
            Some(p.requests())
        }
        None => None,
    };
    let done = frames::DoneFrame {
        aborted: err.is_some() || stopped.is_some() || held_off,
        saved: Some(frames::DoneSaved {
            message_id: saved.id,
            saved: saved.saved(),
            model: turn.model().to_string(),
            answered_by: answering.answered_by.clone(),
            prompt_tokens: sink.usage.prompt_tokens,
            completion_tokens: sink.usage.completion_tokens,
            ttfb_ms: ttfb,
            total_ms: started.elapsed().as_millis() as i64,
            timings: None,
            reasoning_ignored: answering.ignored.iter().map(|s| s.to_string()).collect(),
            // The model reasoned although off was asked, in a sentence.
            reasoning_note: answering
                .fitted
                .as_ref()
                .and_then(|f| f.note(answering.answered_by.as_deref().unwrap_or(turn.model()))),
            // A fallback that cannot see got the images as placeholders:
            // said only when it did, as on the plain path.
            images_note: turn.blind().note(),
            pending_approvals,
            end: end.filter(|_| saved.saved()),
            error: end_error.filter(|_| saved.saved()),
        }),
    };
    sink.say(TurnFrame::of("done", &done)).await;
}

/// The executor of a stored thread's turn takes the late path (MCP Tasks
/// design T4): a call that becomes an MCP task is answered `started, job …`
/// at once and its result enters the thread later. A temporary thread's
/// calls are bridged (its tasks are waited for, within the row's
/// `timeout_ms`): it is not stored, so nothing could land in it later.
/// A device hosting the tool learns the thread's id only for a thread
/// without lmgw's admin tools: whether one with them is in its reach
/// depends on its own admin level, which the call does not judge, and an
/// Admin Chat thread never is (client-apps L3).
fn late(plan: &ToolPlan, turn: &Turn, exec: McpExecutor) -> McpExecutor {
    if turn.repo.is_temp() {
        return exec;
    }
    let sees = !plan.admin && !crate::store::carries_self_admin(&plan.mcp);
    exec.with_late(turn.thread_id, sees)
}

/// Put a continue's prefill `prefix` in front of the record's first assistant
/// text (review R1 finding 4). A record with no assistant message (nothing
/// ran) is left alone.
fn prefix_record(record: &mut [Message], prefix: &str) {
    if prefix.is_empty() {
        return;
    }
    let Some(first) = record.iter_mut().find(|m| m.role == Role::Assistant) else {
        return;
    };
    match first.content.iter_mut().find_map(|p| match p {
        ContentPart::Text { text, .. } => Some(text),
        _ => None,
    }) {
        Some(text) => text.insert_str(0, prefix),
        None => {
            // Only reasoning or tool calls: the prefill goes before them.
            let at = first
                .content
                .iter()
                .position(|p| !matches!(p, ContentPart::Reasoning { .. }))
                .unwrap_or(first.content.len());
            first
                .content
                .insert(at, ContentPart::text(prefix.to_string()));
        }
    }
}
