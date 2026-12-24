//! MCP tools as a [`ToolExecutor`] for the `/v1/responses` loop (§21).
//!
//! The northbound `/mcp` endpoint hands tools *out* to an agent; this hands the
//! same tools to a loop running **inside** the gateway. Both go through
//! [`McpManager`], so lazy connect, per-server timeouts, idle reaping and the
//! `request_logs` row are identical — a tool call made on the model's behalf is
//! as visible in the Logs tab as one an external agent made.
//!
//! ## Labels, not URLs
//!
//! OpenAI's `{"type":"mcp"}` tool names a `server_url` for its servers to dial.
//! lmgw resolves `server_label` against its own registered servers instead:
//! they are already connected, Podman-isolated, prefixed and reaped, and having
//! the gateway dial an arbitrary URL on a client's say-so would hand any
//! `/v1/responses` caller an outbound request primitive.
//!
//! ## The built-in toolsets are labels too, and opt-in
//!
//! [`resolve`] also answers three reserved labels — `lmgw` (self-admin),
//! `docs` (quickdoc) and `kb` (knowledge bases) — so a thread or a `/v1/responses` client can attach a
//! built-in toolset exactly like a registered server, with the same per-tool
//! `allowed_tools` narrowing. They are **never** attached implicitly: a caller
//! that does not name the label gets none of those tools, which is what keeps a
//! coding agent's ordinary request from carrying the gateway's configuration
//! API.
//!
//! `lmgw` stays bound by the [`SelfAdmin`](crate::config::SelfAdmin) mode gate
//! wherever it is reached from — attaching the label cannot escalate past the
//! Setting, and a refusal says so. It is also bound by **who asks**: a
//! `/v1/responses` caller attaches it only with an owner credential, the same
//! one the `/mcp/admin` route asks for ([`ToolScope`]).
//!
//! ## The caller's scope
//!
//! Every label resolves through the caller's [`ToolScope`] — a client key's
//! tool scope, an agent token's manifest — so a name outside it is neither
//! offered to the model nor executed. The gateway's own runs pass
//! [`ToolScope::gateway`].

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use serde_json::Value;

use crate::agent::{ResolvedTool, ToolExecutor, ToolOutcome};
use crate::config::Snapshot;
use crate::erased::Erased;
use crate::ir::{ToolDef, ToolResultBlock};
use crate::proxy::RequestCtx;
use crate::state::SharedState;

use super::kb::KbAccess;
use super::scope::ToolScope;
use super::spec::McpToolSpec;
use super::{docs, kb, media, selfadmin};

pub(crate) mod content;
mod effective;
mod labels;
mod media_exec;
mod served_by;
mod target;

pub use effective::ApprovalFloor;
use labels::shown_to;
pub use labels::{
    builtin_toolsets, label_entry, labels, list_label, list_label_unstarted, LabelEntry,
    LabelError, LabelKind, LabelTool, LabelTools,
};
pub use media_exec::MediaExecutor;
pub(crate) use media_exec::{LiveCall, LiveCalls};
pub(crate) use served_by::server_of;
pub(crate) use target::{label_target, label_target_in, LabelTarget, Target};

/// The label a client uses to name a registered server in a `{"type":"mcp"}`
/// tool: its tool prefix, or its name when it has none.
///
/// The prefix is the right default because it is already the visible namespace
/// — the tools appear as `<prefix>__<tool>` on `/mcp`, so the label a client
/// would guess is the one it has seen.
pub fn server_label(s: &crate::config::McpServer) -> String {
    match s.tool_prefix.trim() {
        "" => s.name.clone(),
        p => p.to_string(),
    }
}

pub use lmgw_api_types::chat_frames::LabelCode;

/// One label that resolved to no tools.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failed {
    /// The label as the entry wrote it.
    pub label: String,
    /// Why, in a sentence.
    pub why: String,
    /// What kind of failure: what a Chat `error` frame's `code` says for a
    /// label a thread or folder attached. A caller-supplied label that is
    /// answered as nonexistent ([`resolve`]) is `Unknown`, whatever kept it
    /// out.
    pub code: LabelCode,
    /// The label's tools are missing for a reason that never refuses a
    /// Chat turn by itself (client-apps design §5.3, as changed 2026-10-15):
    /// its device is offline, or it is a paired device's hosted tools this
    /// caller is not granted. Any other failure is something to fix, and a
    /// turn left with no tool by one is refused.
    pub absent: bool,
}

impl Failed {
    fn new(label: &str, code: LabelCode, why: impl Into<String>) -> Self {
        Self {
            label: label.to_string(),
            why: why.into(),
            code,
            absent: false,
        }
    }

    /// [`Failed::absent`].
    fn absent(mut self) -> Self {
        self.absent = true;
        self
    }
}

/// Who wrote the `{"type":"mcp"}` entries a run resolves, which decides how
/// much a failure may say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Origin {
    /// The caller itself: a `/v1/responses` or realtime client's tool spec.
    /// A server it can never use is answered as one that does not exist, so
    /// a scoped key cannot map the inventory by probing.
    Supplied,
    /// The thread or its folder (the owner, or a device writing within its
    /// reach), or an agent's manifest the owner installed: every failure
    /// says its real reason (client-apps design §5.3, 2026-10-15).
    Attached,
}

/// Whether a resolution may start a service agent a label names
/// (container-runtime §3.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Agents {
    /// A run's: naming the label is the explicit ask that starts it.
    Start,
    /// A reader that runs nothing (the Chat's tool picker, chat-plane design
    /// D16): an agent whose app is not running is said to be asleep, and its
    /// tools are listed only while it runs.
    AsTheyAre,
}

/// Tools resolved for one run, plus what to report per server.
pub struct Resolved {
    pub tools: Vec<ResolvedTool>,
    /// `(label, tools)` per successfully listed server → `mcp_list_tools`.
    pub listed: Vec<(String, Vec<ToolDef>)>,
    /// Each label that could not be resolved or listed, with why. One that
    /// failed only because its device is offline (`LabelCode::Offline`,
    /// client-apps design §5.3) never refuses a turn by itself.
    pub failed: Vec<Failed>,
    /// Names resolved from a **built-in** toolset. The run's executor routes
    /// exactly these in-process; anything else goes to the southbound manager.
    /// An explicit set rather than a prefix test, so a run that never attached
    /// `lmgw` cannot reach the self-admin plane by naming one of its tools.
    pub builtin: Vec<String>,
    /// Names resolved from a registered server, and its id: a call of one
    /// runs on that server or not at all ([`McpExecutor::with_listed`]).
    pub servers: HashMap<String, i64>,
    /// The MCP Apps UI resource each offered tool links to, namespaced as
    /// `/mcp` serves it (client-apps design §7.3): what a Chat `tool` frame
    /// carries as `ui_resource`.
    pub ui_resources: HashMap<String, String>,
    /// For each offered tool a collision gave its server's prefix
    /// ([`super::names`]), the tool's own name — its wire name.
    pub moved: HashMap<String, String>,
    /// The image and audio tools' default models the listed tools name
    /// (chat-media-tools design §3.8), resolved once with the list: the
    /// run's media executor takes them (`MediaExecutor::with_defaults`),
    /// so a call that leaves out `model` runs on what the description
    /// promised.
    pub media_defaults: lmgw_api_types::chat_media::MediaDefaults,
}

/// Resolve the `{"type":"mcp"}` entries of a request against the registered
/// servers, filtered by each entry's `allowed_tools` and by the caller's
/// `scope`.
///
/// An unknown label is reported per-server rather than failing the request: the
/// other servers can still do useful work, and the client sees a failed
/// `mcp_list_tools` item naming what was available instead of a bare 400.
///
/// For entries the **caller** wrote (`/v1/responses`, realtime): a server it
/// can never use is answered like one that does not exist. Entries a thread,
/// its folder or an agent's manifest attached go through
/// [`resolve_attached`].
pub async fn resolve(state: &SharedState, specs: &[McpToolSpec], scope: &ToolScope) -> Resolved {
    resolve_as(
        state,
        specs,
        scope,
        (Origin::Supplied, Agents::Start),
        &media::MediaLayers::default(),
    )
    .await
}

/// [`resolve`] for entries a Chat thread or its folder attached, or an
/// agent's manifest the owner installed: each failure says its real reason
/// and carries its [`LabelCode`] (client-apps design §5.3, 2026-10-15) — a
/// paired device's hosted tools the caller is not granted, an offline host, a
/// disabled server, a label nothing registers. Nothing is learned by probing
/// here: whoever attached the label was allowed to (the owner, a device
/// granted it, the agent's installer), so the reason, host's name included,
/// reveals nothing the attacher did not already choose. A device writing a
/// thread's `mcp_tools` is checked on the write path instead, which names
/// the label but not its host.
pub async fn resolve_attached(
    state: &SharedState,
    specs: &[McpToolSpec],
    scope: &ToolScope,
) -> Resolved {
    resolve_as(
        state,
        specs,
        scope,
        (Origin::Attached, Agents::Start),
        &media::MediaLayers::default(),
    )
    .await
}

/// [`resolve_attached`] for a Chat thread: the image and audio tools are
/// listed with the default models of the thread and its folder laid over
/// Settings → Chat's (chat-media-tools design §3.8).
pub async fn resolve_attached_in_thread(
    state: &SharedState,
    specs: &[McpToolSpec],
    scope: &ToolScope,
    layers: &media::MediaLayers,
) -> Resolved {
    resolve_as(
        state,
        specs,
        scope,
        (Origin::Attached, Agents::Start),
        layers,
    )
    .await
}

async fn resolve_as(
    state: &SharedState,
    specs: &[McpToolSpec],
    scope: &ToolScope,
    (origin, agents): (Origin, Agents),
    layers: &media::MediaLayers,
) -> Resolved {
    let mut out = Resolved {
        tools: Vec::new(),
        listed: Vec::new(),
        failed: Vec::new(),
        builtin: Vec::new(),
        servers: HashMap::new(),
        ui_resources: HashMap::new(),
        moved: HashMap::new(),
        media_defaults: Default::default(),
    };
    if specs.is_empty() {
        return out;
    }
    let snap = state.snapshot();
    // What the image and audio toolsets offer, read once: their tools are
    // listed from the rows, and a failed label names them among what may be
    // attached.
    let offer = media::offer(state)
        .await
        .within(&snap, scope.key())
        .layered(layers);
    out.media_defaults = offer.resolved_defaults();
    // A label naming a **service agent** is the explicit ask that starts its
    // container (container-runtime §3.3). The aggregate never starts one on its
    // own — listing every server's tools must not `podman run` every service on
    // the box — so a thread that attached this agent's label has to say so
    // here, before the list is taken. A start that fails is reported per-server
    // by the loop below, like any other server that could not be reached.
    //
    // Only for a caller who could use it: naming a label is not a reason to
    // start a container whose tools the caller's scope keeps out anyway. And
    // only for a run (`Agents::Start`): a reader that runs nothing lists
    // what is up.
    let mut woke = false;
    let starts = if agents == Agents::Start { specs } else { &[] };
    for spec in starts.iter().filter(|s| !leaves_nothing(s)) {
        let Some(server) = find_server(&snap, &spec.server_label) else {
            continue;
        };
        let Some(agent) = server.agent_id.clone() else {
            continue;
        };
        if !scope.may_reach(server) {
            continue;
        }
        woke = true;
        if let Err(e) = crate::agents::service::ensure_by_id(state, &agent).await {
            tracing::warn!(
                "agent '{agent}': its app could not be started for a tool list: {}",
                e.reason
            );
        }
    }
    // Only the servers named here are connected and listed (§1.2 of the
    // realtime-server-tools design): a built-in label needs none, and a label
    // the caller cannot reach is answered without one.
    let agg = state
        .mcp
        .list_tools_of(&snap, &listed_for(&snap, specs, scope))
        .await;
    // An agent's list names a label's *current* tools, and a service agent
    // that was asleep a moment ago had none; read it again now it is up.
    let refreshed = if woke {
        Some(scope.refresh(state).await)
    } else {
        None
    };
    let scope = refreshed.as_ref().unwrap_or(scope);

    for spec in specs {
        // A built-in toolset is resolved by its reserved label before the
        // registered servers are searched — `ops` refuses those labels for a
        // user-created server, so there is nothing here to shadow.
        if let Some(label) = builtin_label(&spec.server_label) {
            match resolve_builtin(&snap, &offer, label, spec, scope) {
                Ok(defs) => {
                    out.builtin.extend(defs.iter().map(|d| d.name.clone()));
                    out.tools.extend(defs.iter().map(|d| {
                        let short = builtin_short_name(label, &d.name);
                        ResolvedTool::server_side(label, d.clone())
                            .gated(spec.require_approval.requires(&d.name, short))
                    }));
                    out.listed.push((label.to_string(), defs));
                }
                Err((code, why)) => out.failed.push(Failed::new(&spec.server_label, code, why)),
            }
            continue;
        }
        // A server this caller can never use is answered like one that does
        // not exist when the caller named it, so a scoped key cannot map the
        // inventory by probing; a label the thread attached says why.
        let found = find_server(&snap, &spec.server_label);
        let Some(server) = found.filter(|s| reaches(s, &agg, scope)) else {
            out.failed
                .push(unreached((&snap, &offer), &agg, scope, spec, found, origin));
            continue;
        };
        if !server.enabled {
            out.failed.push(Failed::new(
                &spec.server_label,
                LabelCode::Disabled,
                format!("MCP server '{}' is disabled", server.name),
            ));
            continue;
        }
        if leaves_nothing(spec) {
            out.failed.push(Failed::new(
                &spec.server_label,
                LabelCode::Failed,
                ALLOWED_LEFT_NOTHING,
            ));
            continue;
        }

        // The aggregate keys tools by their *exposed* name and maps each back to
        // its owning server, which is exactly the filter needed here — and it is
        // the same map `tools/call` routes on, so a name listed here is a name
        // the executor below can dispatch.
        let mut defs: Vec<ToolDef> = Vec::new();
        // Which of them the client gated, decided here rather than in the loop:
        // `require_approval` is per *server entry*, and this is the only place
        // that knows both the entry and the tools it resolved to.
        let mut gated: Vec<bool> = Vec::new();
        // Tools the server offers that the caller's scope keeps out, so an
        // empty result can say it was the scope and not the server.
        let mut scoped_out = 0usize;
        // Tools for the server's app views only (MCP Apps visibility
        // without "model"), likewise.
        let mut app_only = 0usize;
        for t in &agg.tools {
            let Some((server_id, upstream_name)) = agg.reverse.get(t.name.as_ref()) else {
                continue;
            };
            if *server_id != server.id {
                continue;
            }
            // Match either spelling throughout: clients think in the upstream
            // tool's own name, but see the exposed one in `mcp_list_tools`.
            let exposed = t.name.as_ref();
            // The owner's per-tool switch, applied on every plane.
            if agg.tool_disabled(&snap, exposed) {
                continue;
            }
            if !spec.allows(exposed, upstream_name) {
                continue;
            }
            // A model is never offered a tool the MCP Apps extension keeps
            // for the server's views (client-apps design §7.2): its rule, a
            // host's MUST. `/mcp` still lists it, for the hosts.
            if !super::resources::model_visible(t) {
                app_only += 1;
                continue;
            }
            if !scope.admits(exposed) {
                scoped_out += 1;
                continue;
            }
            if let Some(uri) = super::resources::ui_resource(t.meta.as_ref()) {
                out.ui_resources
                    .insert(exposed.to_string(), uri.to_string());
            }
            if agg.qualified.contains_key(exposed) {
                let q = super::names::name_qualifier(&server.name);
                let own = exposed
                    .strip_prefix(q.as_str())
                    .and_then(|r| r.strip_prefix("__"))
                    .unwrap_or(exposed);
                out.moved.insert(exposed.to_string(), own.to_string());
            }
            // Gated when the rule gates the tool under any name it has or
            // would have (a collision's, before or after it): a rule written
            // while a collision moved it holds once the collision ends.
            gated.push(
                spec.require_approval.requires(exposed, upstream_name)
                    || agg.spellings.get(exposed).is_some_and(|all| {
                        all.iter()
                            .any(|n| spec.require_approval.requires(n, upstream_name))
                    }),
            );
            defs.push(ToolDef {
                name: t.name.to_string(),
                description: t.description.as_ref().map(|d| d.to_string()),
                parameters: serde_json::to_value(&t.input_schema)
                    .unwrap_or_else(|_| serde_json::json!({"type": "object"})),
                strict: None,
                anthropic_fields: Default::default(),
            });
        }

        if defs.is_empty() {
            // An offline device's label is reported at once, and is no
            // reason to refuse a turn (client-apps design §5.3).
            if server.is_device() && !state.mcp.is_ready(server.id).await {
                out.failed.push(
                    Failed::new(
                        &spec.server_label,
                        LabelCode::Offline,
                        state.mcp.offline_words(server).await,
                    )
                    .absent(),
                );
                continue;
            }
            // A service agent this resolution may not start, its app not
            // running: asleep, as the MCP page says, not a server that
            // exposes nothing.
            let asleep = (agents == Agents::AsTheyAre)
                .then_some(server.agent_id.as_deref())
                .flatten()
                .filter(|agent| state.agent_services.get(agent).is_none());
            // Prefer the connection's own error — "container image not found"
            // is a far better answer than "the server exposed no tools".
            let (code, detail) = match (state.mcp.status_view(server.id, &snap).await, asleep) {
                (Some(v), _) if v.detail.as_ref().is_some_and(|d| !d.is_empty()) => {
                    (LabelCode::Failed, v.detail.unwrap_or_default())
                }
                // A connect still in flight past the list's wait: nothing
                // yet, as a server that is down, and why.
                (Some(v), _) if v.status == super::McpStatus::Connecting.as_str() => (
                    LabelCode::Failed,
                    "the server is still connecting: its tools are listed once its handshake \
                     ends"
                        .to_string(),
                ),
                (_, Some(agent)) => (
                    LabelCode::Failed,
                    format!(
                        "the service agent '{agent}' is not running: its tools are listed once \
                         it runs, and a turn that attaches it starts it"
                    ),
                ),
                _ if scoped_out > 0 => (
                    LabelCode::Unreachable,
                    format!(
                        "none of the tools this server offers are within the tool scope of {}",
                        scope.describe()
                    ),
                ),
                _ if app_only > 0 => (
                    LabelCode::Failed,
                    "the tools this server offers here are for its app views only (MCP \
                    Apps _meta.ui.visibility without \"model\"): a model is offered none of \
                    them"
                        .to_string(),
                ),
                _ => (
                    LabelCode::Failed,
                    match &spec.allowed_tools {
                        Some(a) => {
                            format!("none of allowed_tools {a:?} are exposed by this server")
                        }
                        None => "the server exposed no tools".to_string(),
                    },
                ),
            };
            out.failed
                .push(Failed::new(&spec.server_label, code, detail));
            continue;
        }

        let label = server_label(server);
        out.servers
            .extend(defs.iter().map(|d| (d.name.clone(), server.id)));
        out.tools.extend(
            defs.iter()
                .zip(&gated)
                .map(|(d, g)| ResolvedTool::server_side(label.clone(), d.clone()).gated(*g)),
        );
        out.listed.push((label, defs));
    }
    out
}

/// The servers [`resolve`] connects and lists for `specs`: those the entries
/// name, bar a built-in label and an entry whose `allowed_tools` leaves
/// nothing, that `scope` may reach.
fn listed_for(snap: &Snapshot, specs: &[McpToolSpec], scope: &ToolScope) -> Vec<i64> {
    specs
        .iter()
        .filter(|s| builtin_label(&s.server_label).is_none() && !leaves_nothing(s))
        .filter_map(|s| find_server(snap, &s.server_label))
        .filter(|s| scope.may_reach(s))
        .map(|s| s.id)
        .collect()
}

/// Whether a registered server is there for this caller at all, given
/// `agg`, the list [`listed_for`] took: one `scope` may reach and, for a
/// bare server, one that lists the caller something. A bare server has no
/// namespace for `may_reach` to read (it is only worth connecting), so it is
/// known by what it lists: one that offers this caller nothing is not there
/// for it either.
fn reaches(server: &crate::config::McpServer, agg: &super::Aggregate, scope: &ToolScope) -> bool {
    scope.may_reach(server)
        && (!server.tool_prefix.trim().is_empty() || shown_to(server, agg, scope))
}

/// Per entry of `specs`, whether lmgw itself serves its label to this
/// caller: a built-in toolset's reserved label, or a registered server
/// [`resolve`] would find there for it ([`reaches`]). A `/v1/responses`
/// request naming such a label stays in lmgw's own loop on an upstream that
/// would otherwise get the request natively, since that upstream would try
/// to reach the server itself (openai egress design §6, decision 12).
///
/// The answer is `resolve`'s, so the path a request takes tells a scoped key
/// no more than `resolve`'s answer would: a server it may not reach, and a
/// bare one that lists it nothing, are not served, like a label nothing
/// registers. Only a bare server under a narrowing scope needs its list for
/// that; the servers are listed then, the same set `resolve` lists, and not
/// otherwise. A service agent's server that is asleep is not woken for the
/// question (`resolve` wakes it): asleep and bare, it lists nothing yet, and
/// counts as not served.
pub(crate) async fn serves(
    state: &SharedState,
    specs: &[McpToolSpec],
    scope: &ToolScope,
) -> Vec<bool> {
    let snap = state.snapshot();
    let needs_list = specs.iter().any(|spec| {
        builtin_label(&spec.server_label).is_none()
            && find_server(&snap, &spec.server_label).is_some_and(|s| {
                s.tool_prefix.trim().is_empty() && scope.may_reach(s) && scope.narrows_for(s)
            })
    });
    let agg = if needs_list {
        state
            .mcp
            .list_tools_of(&snap, &listed_for(&snap, specs, scope))
            .await
    } else {
        super::Aggregate::default()
    };
    specs
        .iter()
        .map(|spec| {
            builtin_label(&spec.server_label).is_some()
                || find_server(&snap, &spec.server_label).is_some_and(|s| reaches(s, &agg, scope))
        })
        .collect()
}

fn find_server<'a>(snap: &'a Snapshot, label: &str) -> Option<&'a crate::config::McpServer> {
    snap.mcp_servers
        .values()
        .find(|s| server_label(s) == label)
        // A server addressed by its name even though it has a prefix is a near
        // miss worth honoring rather than a 400 the user has to decode.
        .or_else(|| snap.mcp_servers.values().find(|s| s.name == label))
}

/// Why `spec`'s label resolves to no server this caller may use: `found` is
/// the server it names, if any.
///
/// A caller's own entry ([`Origin::Supplied`]) hears that no such server is
/// registered, whatever kept it out, with what it could attach and how lmgw
/// reads a label. A thread's ([`Origin::Attached`]) hears the real reason:
/// a paired device's hosted tools its key is not granted, a server its tool
/// scope keeps whole out, or a label nothing registers.
fn unreached(
    (snap, offer): (&Snapshot, &media::Offer),
    agg: &super::Aggregate,
    scope: &ToolScope,
    spec: &McpToolSpec,
    found: Option<&crate::config::McpServer>,
    origin: Origin,
) -> Failed {
    let label = spec.server_label.as_str();
    let unknown = || {
        format!(
            "no MCP server with label '{label}' is registered on this gateway (available: {})",
            available_labels(snap, offer, agg, scope)
        )
    };
    match (origin, found) {
        (Origin::Supplied, _) => Failed::new(
            label,
            LabelCode::Unknown,
            format!(
                "{}. lmgw resolves server_label against its own servers and does not dial a \
                 server_url.",
                unknown()
            ),
        ),
        (Origin::Attached, None) => Failed::new(label, LabelCode::Unknown, unknown()),
        (Origin::Attached, Some(s)) if scope.holds_back(s) => Failed::new(
            label,
            LabelCode::Unreachable,
            format!(
                "this device may not use the tools of device '{}' (label {}): grant it under \
                 the device's policy (Device tools)",
                crate::devices::short_name(&s.name),
                server_label(s)
            ),
        )
        .absent(),
        (Origin::Attached, Some(s)) => Failed::new(
            label,
            LabelCode::Unreachable,
            format!(
                "none of the tools of MCP server '{}' are within the tool scope of {}",
                s.name,
                scope.describe()
            ),
        ),
    }
}

/// The labels this caller could attach: a scoped caller is not told about a
/// server none of whose tools it may use, or it would learn the gateway's
/// inventory from its own typos. An unscoped caller still hears about a server
/// that offers nothing right now — its failure is reported where it is named.
fn available_labels(
    snap: &Snapshot,
    offer: &media::Offer,
    agg: &super::Aggregate,
    scope: &ToolScope,
) -> String {
    let mut labels: Vec<String> = snap
        .mcp_servers
        .values()
        .filter(|s| s.enabled && shown_to(s, agg, scope))
        .map(server_label)
        .collect();
    labels.sort();
    let admits_any = |entries: Vec<Value>| {
        entries.iter().any(|t| {
            t.get("name")
                .and_then(Value::as_str)
                .is_some_and(|n| scope.admits(n))
        })
    };
    for label in [media::AUDIO_LABEL, media::IMAGE_LABEL] {
        if admits_any(offer.tools(label)) {
            labels.insert(0, label.to_string());
        }
    }
    if admits_any(kb::list()) {
        labels.insert(0, KB_LABEL.to_string());
    }
    if admits_any(docs::list()) {
        labels.insert(0, DOCS_LABEL.to_string());
    }
    if scope.self_admin() {
        labels.insert(0, SELF_ADMIN_LABEL.to_string());
    }
    labels.join(", ")
}

// ---------------------------------------------------------------------------
// Built-in toolsets as attachable labels
// ---------------------------------------------------------------------------

/// The label the quickdoc toolset is attached by — the same string reserved
/// from southbound servers as their tool prefix.
pub const DOCS_LABEL: &str = super::RESERVED_DOCS_PREFIX;

/// The label the knowledge-base toolset is attached by (chat-complete design
/// §9.4) — the string reserved from southbound servers as their tool prefix.
pub const KB_LABEL: &str = super::RESERVED_KB_PREFIX;

/// The reserved label this spec names, if any.
///
/// Checked before the registered servers, not after: these labels are reserved
/// (`ops` refuses them as a tool prefix), and letting a server claim one by
/// being *named* `docs` would let it answer documentation lookups on the
/// gateway's behalf — the same shadowing [`build_aggregate`] already keeps
/// tool names out of.
fn builtin_label(label: &str) -> Option<&'static str> {
    match label {
        SELF_ADMIN_LABEL => Some(SELF_ADMIN_LABEL),
        DOCS_LABEL => Some(DOCS_LABEL),
        KB_LABEL => Some(KB_LABEL),
        media::IMAGE_LABEL => Some(media::IMAGE_LABEL),
        media::AUDIO_LABEL => Some(media::AUDIO_LABEL),
        _ => None,
    }
}

/// A built-in tool's own name: its full name minus `<label>__`, the second
/// spelling `allowed_tools` and `require_approval` match, as the upstream
/// name is for a registered server's tool.
fn builtin_short_name<'a>(label: &str, name: &'a str) -> &'a str {
    name.strip_prefix(label)
        .and_then(|rest| rest.strip_prefix("__"))
        .unwrap_or(name)
}

/// What a label resolves to when its `allowed_tools` is an empty list —
/// said as such, not as a server or toolset that offers nothing. Such a
/// server is neither woken nor connected.
const ALLOWED_LEFT_NOTHING: &str = "allowed_tools is an empty list, so it left nothing: \
     name the tools to allow, or leave allowed_tools out for all of them";

fn leaves_nothing(spec: &McpToolSpec) -> bool {
    spec.allowed_tools.as_ref().is_some_and(Vec::is_empty)
}

/// A `tools/list` JSON entry as an IR tool definition.
fn tool_def(entry: &Value) -> ToolDef {
    ToolDef {
        name: entry
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        description: entry
            .get("description")
            .and_then(Value::as_str)
            .map(String::from),
        parameters: entry
            .get("inputSchema")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({"type": "object"})),
        strict: None,
        anthropic_fields: Default::default(),
    }
}

/// One built-in toolset, narrowed by `allowed_tools` and by the owner's
/// per-tool switch. `Err` is the reason to report against the label, in the
/// same `mcp_list_tools`-failed slot an unreachable server uses — a toolset
/// that resolved to nothing must say why rather than quietly not being there.
fn resolve_builtin(
    snap: &Snapshot,
    offer: &media::Offer,
    label: &'static str,
    spec: &McpToolSpec,
    scope: &ToolScope,
) -> Result<Vec<ToolDef>, (LabelCode, String)> {
    // Who asks, before what the Setting allows: an answer about the mode would
    // tell a client key how to get the configuration API, and no mode does.
    if label == SELF_ADMIN_LABEL && !scope.self_admin() {
        return Err((
            LabelCode::Unreachable,
            "the 'lmgw' self-admin toolset needs an owner credential: a client key, an agent \
             token or a device not allowed lmgw's admin tools does not reach the gateway's \
             configuration. Present an owner key (Usage → Keys), or use /mcp/admin."
                .to_string(),
        ));
    }
    // The self-admin mode gate is applied by `selfadmin::list` itself, so
    // attaching the label can never widen what the Setting allows.
    let entries = match label {
        // At the caller's level: a device's own, capped by the gateway's.
        SELF_ADMIN_LABEL => selfadmin::list(scope.admin_level(snap.settings.self_admin)),
        KB_LABEL => kb::list(),
        media::IMAGE_LABEL | media::AUDIO_LABEL => offer.tools(label),
        _ => docs::list(),
    };
    if entries.is_empty() {
        let why = match label {
            media::IMAGE_LABEL | media::AUDIO_LABEL => media::Offer::nothing_offered(label),
            _ => "the self-admin tools are switched off (Self-admin tools, under Settings → \
                  Network & access)"
                .to_string(),
        };
        return Err((
            LabelCode::Disabled,
            format!("the '{label}' toolset offers nothing right now: {why}"),
        ));
    }
    let offered: Vec<ToolDef> = entries.iter().map(tool_def).collect();
    let defs: Vec<ToolDef> = offered
        .iter()
        .filter(|d| !snap.tool_disabled(&d.name))
        .filter(|d| spec.allows(&d.name, builtin_short_name(label, &d.name)))
        .cloned()
        .collect();
    let in_scope: Vec<ToolDef> = defs
        .iter()
        .filter(|d| scope.admits(&d.name))
        .cloned()
        .collect();
    if in_scope.is_empty() && !defs.is_empty() {
        return Err((
            LabelCode::Unreachable,
            format!(
                "none of the '{label}' toolset's tools are within the tool scope of {}",
                scope.describe()
            ),
        ));
    }
    let defs = in_scope;
    if defs.is_empty() {
        let names: Vec<&str> = offered.iter().map(|d| d.name.as_str()).collect();
        return Err(match &spec.allowed_tools {
            Some(a) if a.is_empty() => (LabelCode::Failed, ALLOWED_LEFT_NOTHING.to_string()),
            Some(a) => (
                LabelCode::Failed,
                format!(
                    "none of allowed_tools {a:?} are offered by the '{label}' toolset \
                     (it has: {})",
                    names.join(", ")
                ),
            ),
            _ => (
                LabelCode::Disabled,
                format!("every tool in the '{label}' toolset is disabled by the owner"),
            ),
        });
    }
    Ok(defs)
}

/// Executes resolved MCP tools, logging each call like any other request (§10).
pub struct McpExecutor {
    state: SharedState,
    ctx: RequestCtx,
    proto: &'static str,
    /// The names the run was offered from a registered server, and its id
    /// ([`Self::with_listed`]): the only names it calls.
    listed: HashMap<String, i64>,
    /// Who the calls run as, for a device-hosted server's `_meta`
    /// (client-apps design §5.5): the context's principal unless told
    /// otherwise ([`Self::with_caller`]).
    from: super::host::CallFrom,
    /// The stored Chat thread the run's tasks belong to, and whether a
    /// device may know its id ([`Self::with_late`]).
    late: Option<(i64, bool)>,
}

impl McpExecutor {
    pub fn new(state: SharedState, ctx: RequestCtx) -> Self {
        Self {
            from: super::host::CallFrom::of(&ctx),
            state,
            ctx,
            proto: crate::telemetry::RESPONSES_TOOL_PROTO,
            listed: HashMap::new(),
            late: None,
        }
    }

    /// The calls run as `from` (a Chat turn's starter, which the owner's
    /// turns do not carry in their context).
    pub fn with_caller(mut self, from: super::host::CallFrom) -> Self {
        self.from = from;
        self
    }

    /// The names the run offered the model ([`Resolved::servers`]): each
    /// runs on the server the run listed it from, and nowhere else
    /// ([`McpManager::call_listed`](super::McpManager::call_listed)) —
    /// between the listing and the call another server may have come to own
    /// the name. **Any other name is refused**, as a tool error naming why:
    /// a model that emits a name it was never offered (a guess, a prompt
    /// injection) reaches no server, a device-hosted one least of all,
    /// whose calls carry the run's caller as trusted `_meta`. Without this
    /// call the executor runs nothing.
    pub fn with_listed(mut self, listed: HashMap<String, i64>) -> Self {
        self.listed = listed;
        self
    }

    /// Log this executor's calls under a different `ingress_proto`, so Logs
    /// distinguishes a tool a Chat thread ran from one `/v1/responses` ran —
    /// the same distinction `"chat"` and `"responses"` already make for the
    /// model turns between them.
    pub fn with_proto(mut self, proto: &'static str) -> Self {
        self.proto = proto;
        self
    }

    /// The run is a turn of stored Chat thread `thread_id` (MCP Tasks design
    /// T4): a call that becomes an MCP task takes the late path — answered
    /// `started, job <task id>` at once, the task followed across turns, its
    /// result stored for the thread — instead of the bridge, which waits for
    /// it within the row's `timeout_ms`. `device_sees_thread` is whether a
    /// device may know the thread's id (not for Admin Chat, client-apps L3).
    /// Only a stored thread can take a result later, so only the Chat sets
    /// it.
    pub fn with_late(mut self, thread_id: i64, device_sees_thread: bool) -> Self {
        self.late = Some((thread_id, device_sees_thread));
        self
    }

    /// Who this call runs as, where a task it starts goes, and who that
    /// task's request rows are written under.
    fn call_from(&self) -> super::host::CallFrom {
        let mut from = self.from.clone();
        from.logged_as = super::tasks::LoggedAs {
            client_key: self.ctx.client_key.clone(),
            proto: self.proto,
        };
        from.late = self
            .late
            .map(|(thread_id, device_sees_thread)| super::tasks::Late {
                thread_id,
                device_sees_thread,
                call_id: crate::agent::current_call_id().unwrap_or_default(),
            });
        // A call an approval decided carries its approver to a device
        // (`agent::approval`) — beside a task's `lmgw/task`, when it becomes
        // one; any other carries none.
        if let Some(by) = crate::agent::approval::approved_by() {
            from = from.approved_by(by);
        }
        from
    }
}

impl ToolExecutor for McpExecutor {
    fn call<'a>(&'a self, name: &'a str, args: &'a Value) -> Erased<'a, ToolOutcome> {
        Box::pin(async move {
            let started = Instant::now();
            let arguments = match args {
                Value::Object(m) => Some(m.clone()),
                // The model emitted something that isn't an object. Pass nothing and
                // let the tool's own schema validation explain — better than a
                // gateway-authored guess at what it meant.
                _ => None,
            };
            let snap = self.state.snapshot();
            // The call's row, should its future be dropped first: its
            // client gone, its run stopped (`ingress::Unwritten`).
            let listed_on = self
                .listed
                .get(name)
                .and_then(|id| snap.mcp_servers.get(id))
                .map(|s| s.name.clone());
            let mut unwritten = super::ingress::Unwritten::open(
                &self.state,
                &self.ctx,
                self.proto,
                (name, listed_on),
                started,
            );
            // A tool the owner switched off is refused inside `McpManager::call`,
            // by name — hiding it from `tools/list` is not enough, because a model
            // working from an earlier list still reaches here. It arrives as a tool
            // error carrying the reason, like any other routing failure.
            //
            // Only a name the run offered is called, on the server it was offered
            // from (`with_listed`); never routed by the aggregate as it stands.
            let routed = match self.listed.get(name) {
                Some(&server) => Ok(unwritten
                    .scope(self.state.mcp.call_listed(
                        &snap,
                        name,
                        server,
                        arguments,
                        &self.call_from(),
                    ))
                    .await),
                None => Err(not_offered(name)),
            };
            let (server_name, outcome) = match routed {
                Err(why) => (None, ToolOutcome::error(why)),
                Ok(routed) => match routed {
                    Ok((result, server)) => {
                        let is_error = result.is_error == Some(true);
                        (
                            Some(server),
                            ToolOutcome {
                                blocks: blocks_from_result(&result),
                                is_error,
                                structured: result.structured_content.clone(),
                                content: Some(content::of_result(&result)),
                            },
                        )
                    }
                    // A routing/transport failure is still the *model's* to
                    // recover from — it can try another tool or answer without
                    // one — so it comes back as a tool error rather than aborting
                    // the run.
                    Err(e) => (
                        e.server().map(str::to_string),
                        ToolOutcome::error(e.to_string()),
                    ),
                },
            };
            unwritten.disarm();
            super::ingress::record_tool_call(
                &self.state,
                &self.ctx,
                self.proto,
                name,
                server_name,
                started,
                if outcome.is_error {
                    Some(preview(&outcome.blocks))
                } else {
                    None
                },
            )
            .await;
            outcome
        })
    }
}

/// The refusal of a name the run never offered the model
/// ([`McpExecutor::with_listed`]).
fn not_offered(name: &str) -> String {
    format!(
        "tool '{name}' was not offered to this run, so it was not called: a run calls only the \
         tools its own MCP labels listed — attach the label that serves it"
    )
}

// ---------------------------------------------------------------------------
// The self-admin plane, as a ToolExecutor (Admin Chat)
// ---------------------------------------------------------------------------

/// The `lmgw__*` built-ins offered to a run, as IR tool definitions.
///
/// Filtered by the same [`SelfAdmin`](crate::config::SelfAdmin) mode gate the
/// `/mcp/admin` route uses, so read-only really means read-only wherever the
/// tools are reached from: at `read_only` the mutating tools are not listed,
/// and [`selfadmin::call`] refuses them even if a model names one anyway. The
/// owner's per-tool switch applies on top, as it does on every other plane.
pub fn self_admin_tools(snap: &Snapshot) -> Vec<ToolDef> {
    selfadmin::list(snap.settings.self_admin)
        .iter()
        .map(tool_def)
        .filter(|d| !snap.tool_disabled(&d.name))
        .collect()
}

/// Label the self-admin tools carry in a run, and in the `mcp_call` items a
/// transcript shows. The same string reserved from southbound tool prefixes.
pub const SELF_ADMIN_LABEL: &str = super::RESERVED_TOOL_PREFIX;

/// Executes the built-in `lmgw__*` tools for an in-process run (Admin Chat).
///
/// The counterpart of [`McpExecutor`] for the other half of the tool plane. It
/// goes through [`selfadmin::call`], so the mode gate, the argument validation
/// and the `isError` result shape are the same code an MCP client hits — the
/// only difference is that no HTTP and no token are involved, because nothing
/// left the process.
pub struct SelfAdminExecutor {
    state: SharedState,
    ctx: RequestCtx,
    proto: &'static str,
    /// How the audit log names this executor's writing calls (§5.8): the
    /// dashboard's Chat unless the run says otherwise.
    via: crate::audit::Via,
}

impl SelfAdminExecutor {
    pub fn new(state: SharedState, ctx: RequestCtx) -> Self {
        Self {
            state,
            ctx,
            proto: crate::telemetry::ADMIN_TOOL_PROTO,
            via: crate::audit::Via::Chat,
        }
    }

    /// Name this executor's writing calls in the audit log as reaching the
    /// gateway by `via` (a `/v1/responses` or realtime caller's `api`, an
    /// agent run's `agent`).
    pub fn audited_as(mut self, via: crate::audit::Via) -> Self {
        self.via = via;
        self
    }

    /// Log this executor's calls under a different `ingress_proto`, the way
    /// [`McpExecutor::with_proto`] does and for the same reason: "which surface
    /// asked" is a property of the run, not of the toolset. An agent run that
    /// attaches the `lmgw` label is an agent's tool call, not Admin Chat's.
    pub fn with_proto(mut self, proto: &'static str) -> Self {
        self.proto = proto;
        self
    }
}

impl ToolExecutor for SelfAdminExecutor {
    fn call<'a>(&'a self, name: &'a str, args: &'a Value) -> Erased<'a, ToolOutcome> {
        Box::pin(async move {
            let started = Instant::now();
            let arguments = match args {
                Value::Object(m) => Some(m.clone()),
                _ => None,
            };
            let snap = self.state.snapshot();
            let call = if snap.tool_disabled(name) {
                Ok(selfadmin::err_result(&super::disabled_message(name)))
            } else {
                // A device's own level caps what its calls may do (the
                // pre-merge review's P-3), read as stored when the call is made,
                // and nobody changes the access settings through a tool (L5's
                // notes, 2026-10-07).
                let caller = selfadmin::Caller::of(&self.ctx.principal);
                let actor = crate::audit::Actor::with_via(&snap, &self.ctx, self.via);
                selfadmin::call_capped(&self.state, name, arguments, caller, Some(&actor)).await
            };
            let outcome = match call {
                Ok(v) => ToolOutcome {
                    blocks: ToolResultBlock::one(builtin_text(&v)),
                    is_error: v.get("isError") == Some(&Value::Bool(true)),
                    structured: None,
                    content: None,
                },
                // An unknown name reaches the model as a tool error it can correct,
                // not as a failed run: the model picked the name, and it is the one
                // that has to pick a different one.
                Err(e) => ToolOutcome::error(e.to_string()),
            };
            super::ingress::record_tool_call(
                &self.state,
                &self.ctx,
                self.proto,
                name,
                Some(SELF_ADMIN_SERVER.to_string()),
                started,
                if outcome.is_error {
                    Some(preview(&outcome.blocks))
                } else {
                    None
                },
            )
            .await;
            outcome
        })
    }
}

/// Executes the built-in `docs__*` tools for an in-process run.
///
/// The quickdoc counterpart of [`SelfAdminExecutor`]: same [`docs::call`] an
/// MCP client on `/mcp` reaches, so a corpus query from a Chat thread and one
/// from a coding agent are the same code path with the same results.
pub struct DocsExecutor {
    state: SharedState,
    ctx: RequestCtx,
    /// Who to record as the asker on a `docs__request` (quickdoc §7). `/mcp`
    /// takes it from `initialize`; an in-process run has to say so itself.
    client: Option<String>,
    proto: &'static str,
    /// Whose request a `docs__query`'s model calls are charged to
    /// ([`Self::charged_to`]).
    charged: Option<RequestCtx>,
}

impl DocsExecutor {
    pub fn new(state: SharedState, ctx: RequestCtx) -> Self {
        Self {
            state,
            ctx,
            client: None,
            proto: crate::telemetry::RESPONSES_TOOL_PROTO,
            charged: None,
        }
    }

    /// Charge a query's embedder and reranker calls to `caller` — checked
    /// against its key, its rows (client-apps design L4: a device's Chat
    /// turn). `None`, the default, keeps the gateway's own charging.
    pub fn charged_to(mut self, caller: Option<RequestCtx>) -> Self {
        self.charged = caller;
        self
    }

    pub fn with_client(mut self, client: impl Into<String>) -> Self {
        self.client = Some(client.into());
        self
    }

    /// See [`McpExecutor::with_proto`]: the docs toolset is reachable from more
    /// than one surface, and the log row should name the one that asked.
    pub fn with_proto(mut self, proto: &'static str) -> Self {
        self.proto = proto;
        self
    }
}

impl ToolExecutor for DocsExecutor {
    fn call<'a>(&'a self, name: &'a str, args: &'a Value) -> Erased<'a, ToolOutcome> {
        Box::pin(async move {
            let started = Instant::now();
            let arguments = match args {
                Value::Object(m) => Some(m.clone()),
                _ => None,
            };
            let call = if self.state.snapshot().tool_disabled(name) {
                Ok(selfadmin::err_result(&super::disabled_message(name)))
            } else {
                // The run's own traffic (per-request background design §7):
                // a `/v1/responses` guest's query embeds as a guest.
                let charged = self.charged.as_ref();
                docs::call(
                    &self.state,
                    name,
                    arguments,
                    self.client.as_deref(),
                    (charged, self.ctx.origin()),
                )
                .await
            };
            let outcome = match call {
                Ok(v) => ToolOutcome {
                    blocks: ToolResultBlock::one(builtin_text(&v)),
                    is_error: v.get("isError") == Some(&Value::Bool(true)),
                    structured: None,
                    content: None,
                },
                Err(e) => ToolOutcome::error(e.to_string()),
            };
            super::ingress::record_tool_call(
                &self.state,
                &self.ctx,
                self.proto,
                name,
                Some(DOCS_SERVER.to_string()),
                started,
                if outcome.is_error {
                    Some(preview(&outcome.blocks))
                } else {
                    None
                },
            )
            .await;
            outcome
        })
    }
}

/// Executes the built-in `kb__*` tools for an in-process run (chat-complete
/// design §9.3 tool mode, and any run that attaches the `kb` label).
///
/// The same [`kb::call`] `/mcp` reaches. What differs per caller is **which
/// bases** the tools see: by default the ones shared on `/mcp`
/// ([`KbAccess::McpVisible`]); a Chat thread restricts them to its own
/// selection with [`Self::only`], which ignores that switch.
pub struct KbExecutor {
    state: SharedState,
    ctx: RequestCtx,
    access: KbAccess,
    /// `budget_tokens` when the model passes none — a Chat thread's
    /// retrieval budget. `None`: the owner's `chat_kb_budget_tokens`.
    default_budget: Option<usize>,
    proto: &'static str,
    /// Whose request a search's model calls are charged to
    /// ([`Self::charged_to`]).
    charged: Option<RequestCtx>,
}

impl KbExecutor {
    pub fn new(state: SharedState, ctx: RequestCtx) -> Self {
        Self {
            state,
            ctx,
            access: KbAccess::McpVisible,
            default_budget: None,
            proto: crate::telemetry::RESPONSES_TOOL_PROTO,
            charged: None,
        }
    }

    /// Charge a search's embedder and reranker calls to `caller`, as
    /// [`DocsExecutor::charged_to`].
    pub fn charged_to(mut self, caller: Option<RequestCtx>) -> Self {
        self.charged = caller;
        self
    }

    /// Reach exactly these bases, whatever their `mcp_visible` says.
    pub fn only(mut self, kb_ids: impl IntoIterator<Item = i64>) -> Self {
        self.access = KbAccess::Only(kb_ids.into_iter().collect());
        self
    }

    pub fn with_access(mut self, access: KbAccess) -> Self {
        self.access = access;
        self
    }

    pub fn with_default_budget(mut self, budget: Option<usize>) -> Self {
        self.default_budget = budget;
        self
    }

    /// See [`McpExecutor::with_proto`].
    pub fn with_proto(mut self, proto: &'static str) -> Self {
        self.proto = proto;
        self
    }
}

impl ToolExecutor for KbExecutor {
    fn call<'a>(&'a self, name: &'a str, args: &'a Value) -> Erased<'a, ToolOutcome> {
        Box::pin(async move {
            let started = Instant::now();
            let arguments = match args {
                Value::Object(m) => Some(m.clone()),
                _ => None,
            };
            let call = if self.state.snapshot().tool_disabled(name) {
                Ok(selfadmin::err_result(&super::disabled_message(name)))
            } else {
                kb::call(
                    &self.state,
                    name,
                    arguments,
                    &self.access,
                    (
                        self.default_budget,
                        self.charged.as_ref(),
                        self.ctx.origin(),
                    ),
                )
                .await
            };
            let outcome = match call {
                Ok(v) => ToolOutcome {
                    blocks: ToolResultBlock::one(builtin_text(&v)),
                    is_error: v.get("isError") == Some(&Value::Bool(true)),
                    structured: None,
                    content: None,
                },
                Err(e) => ToolOutcome::error(e.to_string()),
            };
            super::ingress::record_tool_call(
                &self.state,
                &self.ctx,
                self.proto,
                name,
                Some(KB_SERVER.to_string()),
                started,
                if outcome.is_error {
                    Some(preview(&outcome.blocks))
                } else {
                    None
                },
            )
            .await;
            outcome
        })
    }
}

/// The text blocks of a built-in tool result, joined — both built-in planes
/// answer with a single text block by design (`selfadmin::ok_result`).
fn builtin_text(v: &Value) -> String {
    v.get("content")
        .and_then(Value::as_array)
        .map(|blocks| {
            blocks
                .iter()
                .filter_map(|b| b.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

/// Routes a run's tool calls to whichever plane owns the tool.
///
/// A thread can hold tools from all three planes at once — the self-admin
/// built-ins, the quickdoc built-ins and registered MCP servers — and the loop
/// has one executor. Dispatch is on the tool's name against **the built-in
/// names this run actually resolved**, not on the `lmgw__`/`docs__` prefix: a
/// run that never attached the self-admin toolset must not be able to reach it
/// by having the model guess a name. Everything else goes to MCP, which calls
/// only the names the run offered and answers any other with a tool error
/// the model can correct ([`McpExecutor::with_listed`]).
pub struct SplitExecutor {
    admin: SelfAdminExecutor,
    docs: DocsExecutor,
    kb: KbExecutor,
    media: MediaExecutor,
    builtin_names: HashSet<String>,
    mcp: McpExecutor,
}

impl SplitExecutor {
    /// The `kb__*` half starts as the `/mcp` view of the knowledge bases
    /// (the `mcp_visible` ones), logged like the docs half; a caller that
    /// restricts it to its own selection replaces it with [`Self::with_kb`].
    pub fn new(
        admin: SelfAdminExecutor,
        docs: DocsExecutor,
        builtin_names: impl IntoIterator<Item = String>,
        mcp: McpExecutor,
    ) -> Self {
        // Charged as the docs half is: a device's `kb__search` through a
        // hand-attached `kb` label is the device's (review W3-3).
        let kb = KbExecutor::new(docs.state.clone(), docs.ctx.clone())
            .with_proto(docs.proto)
            .charged_to(docs.charged.clone());
        // Thread-less (chat-media-tools design §3.6): `att:N` names nothing
        // here, and the files come back in the result. The Chat replaces it
        // with its thread's ([`Self::with_media`]).
        let media = MediaExecutor::new(docs.state.clone(), docs.ctx.clone())
            .with_proto(docs.proto)
            .charged_to(docs.charged.clone());
        Self {
            admin,
            docs,
            kb,
            media,
            builtin_names: builtin_names.into_iter().collect(),
            mcp,
        }
    }

    /// The image and audio half this run uses — a Chat thread's, which
    /// stores the files ([`MediaExecutor::for_thread`]).
    pub fn with_media(mut self, media: MediaExecutor) -> Self {
        self.media = media;
        self
    }

    /// The media defaults the run's tool block named
    /// ([`Resolved::media_defaults`]).
    pub fn with_media_defaults(
        mut self,
        defaults: lmgw_api_types::chat_media::MediaDefaults,
    ) -> Self {
        self.media = self.media.with_defaults(defaults);
        self
    }

    /// The image and audio half lets the run's GPU claim go before a call
    /// that needs the GPU ([`MediaExecutor::with_hooks`],
    /// `agent::claim::media`).
    pub(crate) fn with_media_hooks(
        mut self,
        hooks: std::sync::Arc<dyn crate::proxy::image_call::Hooks>,
    ) -> Self {
        self.media = self.media.with_hooks(hooks);
        self
    }

    /// The knowledge-base half this run uses — a Chat thread's, restricted
    /// to its selected bases ([`KbExecutor::only`]).
    pub fn with_kb(mut self, kb: KbExecutor) -> Self {
        self.kb = kb;
        self
    }
}

impl ToolExecutor for SplitExecutor {
    fn call<'a>(&'a self, name: &'a str, args: &'a Value) -> Erased<'a, ToolOutcome> {
        Box::pin(async move {
            if !self.builtin_names.contains(name) {
                return self.mcp.call(name, args).await;
            }
            if selfadmin::owns(name) {
                self.admin.call(name, args).await
            } else if kb::owns(name) {
                self.kb.call(name, args).await
            } else if media::owns(name) {
                self.media.call(name, args).await
            } else {
                self.docs.call(name, args).await
            }
        })
    }
}

/// `upstream_name` on a self-admin tool call's log row, so the Logs tab shows a
/// provenance instead of a blank.
const SELF_ADMIN_SERVER: &str = "lmgw (self-admin)";

/// Same, for a `docs__*` call made inside the gateway.
const DOCS_SERVER: &str = "lmgw (docs)";

/// Same, for a `kb__*` call.
pub(super) const KB_SERVER: &str = "lmgw (knowledge)";

/// First ~200 characters of a failed result, for the log row's error message.
fn preview(blocks: &[ToolResultBlock]) -> String {
    let (text, _) = crate::ir::flatten_tool_result(blocks);
    text.chars().take(200).collect()
}

/// `CallToolResult` → IR blocks (§7), what the model is given of it. This is
/// the conversion the block-shaped `ToolResult` exists for: an MCP tool that
/// returns an image reaches the model as an image, instead of being
/// stringified on the way in. Its `structuredContent` only when `content` is
/// empty (below).
pub(crate) fn blocks_from_result(result: &rmcp::model::CallToolResult) -> Vec<ToolResultBlock> {
    let mut out: Vec<ToolResultBlock> = Vec::new();
    for c in &result.content {
        let raw = match serde_json::to_value(c) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let block = match raw.get("type").and_then(Value::as_str) {
            Some("text") => {
                ToolResultBlock::text(raw.get("text").and_then(Value::as_str).unwrap_or_default())
            }
            Some("image") => ToolResultBlock::Image {
                mime: raw
                    .get("mimeType")
                    .and_then(Value::as_str)
                    .unwrap_or("image/png")
                    .to_string(),
                data: raw
                    .get("data")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                cache_control: None,
            },
            Some("audio") => ToolResultBlock::Audio {
                mime: raw
                    .get("mimeType")
                    .and_then(Value::as_str)
                    .unwrap_or("audio/wav")
                    .to_string(),
                data: raw
                    .get("data")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            },
            Some("resource") => {
                let r = raw.get("resource").cloned().unwrap_or(Value::Null);
                ToolResultBlock::Resource {
                    uri: r
                        .get("uri")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    mime: r.get("mimeType").and_then(Value::as_str).map(String::from),
                    text: r.get("text").and_then(Value::as_str).map(String::from),
                }
            }
            // A content type this build of rmcp knows and we don't: keep it as
            // structured JSON so the model still sees it (§14).
            _ => ToolResultBlock::Json { value: raw },
        };
        out.push(block);
    }
    // `content` is what MCP gives the model, `structuredContent` what it
    // gives the host and its views (client-apps design §7.5, the owner,
    // 2026-10-09): a tool that sends both has said it twice, and the model
    // reads `content` only. A result whose `content` is empty has said it
    // only there, so the model gets it then — as structured JSON, which is
    // also what Gemini's functionResponse wants. The host's copy travels
    // beside the blocks (`ToolOutcome::structured`).
    if let (true, Some(sc)) = (result.content.is_empty(), &result.structured_content) {
        out.push(ToolResultBlock::Json { value: sc.clone() });
    }
    if out.is_empty() {
        out.push(ToolResultBlock::text(""));
    }
    out
}
