//! Reads

use lmgw_api_types::{self as dto, self_admin};

use crate::candidates;
use crate::capabilities::{self};
use crate::detached::detached;
use crate::mcp::McpStatusView;
use crate::runtime::Class;
use crate::state::SharedState;
use crate::store::{self, LogFilter};

use super::*;

/// `GET /api/status`'s answer with the gateway's own views of the runtime
/// rows, the GPU ledger and the MCP connections: they serialize as the
/// document's `RuntimeStatus`, `VramStatus` and `McpStatus`.
pub type GatewayStatus =
    dto::GatewayStatus<crate::runtime::registry::RuntimeView, crate::vram::VramView, McpStatusView>;

/// Gateway health in one call: uptime, live request stats, the per-model
/// container runtime, the GPU ledger, southbound MCP connections, and
/// config-object counts.
pub async fn status(state: &SharedState) -> Result<GatewayStatus, String> {
    let snap = state.snapshot();
    let stats = state.telemetry.stats();
    let vram = state.vram.view(state).await;
    let mcp = state.mcp.status_views(&snap).await;

    Ok(dto::GatewayStatus {
        version: env!("CARGO_PKG_VERSION").to_string(),
        uptime_seconds: state.started_at.elapsed().as_secs(),
        bind_addr: snap.settings.bind_addr.clone(),
        auth_enabled: snap.settings.auth_enabled,
        self_admin: dto::AdminLevel::from(snap.settings.self_admin),
        requests: dto::RequestStats {
            total: stats.total_requests,
            errors: stats.total_errors,
            active: stats.active_requests,
            last_minute: stats.req_last_minute,
            errors_last_minute: stats.err_last_minute,
            prompt_tokens: stats.prompt_tokens,
            completion_tokens: stats.completion_tokens,
        },
        // One row per model lmgw believes is running (per-model-containers
        // §3.2/§8) — replaces the old fixed three-container list now that a
        // "container" is a per-model, not per-class, concept. Candidate
        // aliases (§4.4) are visible here too: an entry's `owner` names
        // "background" while background traffic's start owns it and nobody
        // has claimed it since; every entry carries `draining_for_owner`
        // while any owner admission waits for room — one global mark
        // (per-request background design §10). Both are absent (the
        // pre-phase-4 shape) otherwise.
        runtime: state.runtime().list(),
        // The GPU those containers share (§9b): what is resident, what it is
        // measured to cost, and anything queued behind it. Reported even when
        // admission is inactive — "inactive, and here is why" is the answer an
        // owner needs on a host where NVML did not load.
        vram,
        mcp_servers: mcp,
        counts: dto::ObjectCounts {
            upstreams: snap.upstreams.len() as u64,
            aliases: snap.aliases.len() as u64,
            local_models: snap.local_models.len() as u64,
            mcp_servers: snap.mcp_servers.len() as u64,
            api_keys: snap.api_keys.len() as u64,
        },
        candidate_aliases: candidate_alias_statuses(state, &snap).await?,
        // The device link's trust (device link design §9.2): read from the
        // files at most once, never the key, never the Secret Service; and
        // the device listener, as it serves now.
        devices: crate::devices::status(state),
        // The calls' UDP socket groups (realtime calls design §9): the
        // plain listener's and the device listener's, each with its rule
        // and its addresses or its bind error.
        webrtc: state.calls.status(),
        upstreams_out_of_quota: {
            let mut ups: Vec<_> = snap.upstreams.values().collect();
            ups.sort_by_key(|u| u.id);
            ups.into_iter()
                .filter_map(|u| {
                    Some(dto::UpstreamQuotaStatus {
                        id: u.id,
                        name: u.name.clone(),
                        quota: quota_view(state.upstream_quota.get(u.id)?),
                    })
                })
                .collect()
        },
        // The machine check's verdict (machine-check design §4.1): absent
        // until the boot check finished.
        machine: state.machine.summary(),
    })
}

/// [`crate::upstream_quota::Exhausted`] as the API shows it.
fn quota_view(e: crate::upstream_quota::Exhausted) -> dto::UpstreamQuota {
    dto::UpstreamQuota {
        since: e.since,
        code: e.code,
        message: e.message,
        next_check: e.next_check,
    }
}

/// Candidate aliases (§6), by name: `None` unless at least one is configured,
/// so an install without any reads exactly as it did before this key existed —
/// no empty array, no key at all.
async fn candidate_alias_statuses(
    state: &SharedState,
    snap: &crate::config::Snapshot,
) -> Result<Option<Vec<dto::CandidateAliasStatus>>, String> {
    if snap.candidate_aliases.is_empty() {
        return Ok(None);
    }
    let deferral_counts = candidates::deferrals::deferrals_24h(&state.db)
        .await
        .map_err(|e| e.to_string())?;
    let mut out: Vec<dto::CandidateAliasStatus> = Vec::new();
    for c in snap.candidate_aliases.values() {
        let d = candidates::derive::derive(state, snap, c).await;
        out.push(dto::CandidateAliasStatus {
            name: c.alias.clone(),
            mode: if c.background { "background" } else { "owner" }.to_string(),
            primary: c.primary().map(str::to_string),
            alternates: c.candidates.iter().skip(1).cloned().collect(),
            enabled_facets: d.enabled.names(),
            problems: d.problems,
            deferrals_24h: candidates::deferrals::for_alias(&deferral_counts, &c.alias)
                .unwrap_or(0),
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(Some(out))
}

/// Model names the gateway can route, by source. `kind` is one of
/// `all | alias | local | aux | audio`;
/// `search` is a case-insensitive substring filter over the client-facing name.
///
/// Statically-known names only — passthrough catalogs (`expose_all` upstreams)
/// require live upstream HTTP calls and are reported as a per-upstream note
/// instead of being fetched here (their catalogs are still fetched once, in
/// the [`capabilities::exposed::exposed_entries`] call below, so an
/// expose-all upstream that is reachable pays the same cached HTTP cost that
/// `GET /v1/models` does — see the tool description).
pub async fn models(
    state: &SharedState,
    kind: Option<&str>,
    search: Option<&str>,
) -> Result<self_admin::ModelList, String> {
    let snap = state.snapshot();
    // One pass over the same builder `/v1/models` renders from (design §8
    // item 9): every entry below is joined onto its capabilities by name
    // rather than re-derived, so the two views of "what this model can do"
    // cannot drift apart. Passthrough-catalog rows are not in this map either
    // (`exposed_entries` only lists them when a name isn't already claimed by
    // an alias/local/aux/audio row, and those are exactly the rows this
    // function itself does not list), so the "not listed" behaviour is
    // unchanged.
    let exposed: std::collections::HashMap<String, capabilities::exposed::ExposedEntry> =
        capabilities::exposed::exposed_entries(state)
            .await
            .into_iter()
            .map(|e| (e.name.clone(), e))
            .collect();
    // What `/v1/models` knows about `name`: each key is left out when the
    // entry does not state it.
    let facts = |name: &str| match exposed.get(name) {
        Some(e) => self_admin::ModelFacts {
            context_length: e.context_length,
            max_output_tokens: e.max_output_tokens,
            capabilities: e.capabilities.clone(),
            notes: e.notes.clone(),
            ..Default::default()
        },
        None => self_admin::ModelFacts::default(),
    };
    // Each model's and alias's one fallback beside its facts (openai egress
    // design §14.11), and whether it names a hop that can stand in now.
    let with_fallback = |mut f: self_admin::ModelFacts, key: crate::config::HopKey| {
        if let Some(fb) = snap.fallback_of(&key) {
            f.fallback_usable = Some(
                snap.hop_key(fb).is_some()
                    && !snap.candidate_aliases.contains_key(&fb.to_lowercase()),
            );
            f.fallback = Some(fb.to_string());
        }
        f
    };
    let kind = kind.unwrap_or("all");
    if !matches!(kind, "all" | "alias" | "local" | "aux" | "audio" | "image") {
        return Err(format!(
            "Unknown kind '{kind}' (expected all, alias, local, aux, audio or image)"
        ));
    }
    let needle = search.map(|s| s.to_lowercase());
    let matches = |name: &str| {
        needle
            .as_ref()
            .is_none_or(|n| name.to_lowercase().contains(n.as_str()))
    };

    let mut out: Vec<self_admin::ModelEntry> = Vec::new();

    // Deferrals over the last 24 h, by the name a request asked for: a
    // candidate alias's (§6), and a local model's whose background requests
    // deferred (per-request background design §10). One grouped query for
    // every name at once. `for_alias` always counts: a real zero is a
    // number. A query that fails shows zero with a warning, as
    // `GET /api/models/full` does, rather than failing the whole list over
    // one column.
    let deferral_counts = candidates::deferrals::deferrals_24h(&state.db)
        .await
        .unwrap_or_else(|e| {
            tracing::warn!("deferrals_24h query failed, showing zero for every model: {e}");
            Default::default()
        });
    let deferrals =
        |name: &str| candidates::deferrals::for_alias(&deferral_counts, name).unwrap_or(0);

    if kind == "all" || kind == "alias" {
        for a in snap.aliases.values() {
            if !matches(&a.alias) {
                continue;
            }
            let upstream = snap.upstreams.get(&a.upstream_id);
            out.push(self_admin::ModelEntry::Alias(self_admin::AliasEntry {
                name: a.alias.clone(),
                enabled: a.enabled,
                upstream: upstream.map(|u| u.name.clone()),
                upstream_model: a.upstream_model_id.clone(),
                facts: with_fallback(facts(&a.alias), crate::config::HopKey::Alias(a.id)),
            }));
        }
        // Candidate aliases (candidate-aliases design §4.1) share the
        // `alias`/`all` bucket rather than a fifth `kind` value — a caller
        // asking "what are the names I can send as `model`" wants both kinds
        // of alias together — but each entry carries its own `"kind":
        // "candidate_alias"` so the two never look interchangeable, and
        // every plain-alias entry above stays byte-identical.
        for c in snap.candidate_aliases.values() {
            if !matches(&c.alias) {
                continue;
            }
            let d = candidates::derive::derive(state, &snap, c).await;
            out.push(self_admin::ModelEntry::CandidateAlias(
                self_admin::CandidateAliasEntry {
                    name: c.alias.clone(),
                    id: c.id,
                    enabled: c.enabled,
                    candidates: c.candidates.clone(),
                    background: c.background,
                    enabled_facets: d.enabled.names(),
                    common_facets: d.common.names(),
                    routable_candidates: d.routable,
                    problems: d.problems,
                    advisories: d.advisories,
                    deferrals_24h: deferrals(&c.alias),
                    facts: self_admin::ModelFacts {
                        fallback: c.fallback.clone(),
                        fallback_usable: c.fallback.as_ref().map(|_| d.fallback_usable),
                        ..facts(&c.alias)
                    },
                },
            ));
        }
    }
    if kind == "all" || kind == "local" {
        for m in &snap.local_models {
            let name = snap.local_public_name(&m.model_id);
            if !matches(&name) {
                continue;
            }
            out.push(self_admin::ModelEntry::Local(self_admin::LocalEntry {
                enabled: m.enabled,
                public: m.public,
                gguf_path: m.gguf_path.clone(),
                id: m.id,
                deferrals_24h: deferrals(&name),
                facts: with_fallback(
                    facts(&name),
                    crate::config::HopKey::Local(Class::Chat, m.model_id.clone()),
                ),
                name,
            }));
        }
    }
    if kind == "all" || kind == "aux" {
        for m in &snap.aux_models {
            let name = snap.aux_public_name(m);
            if !matches(&name) {
                continue;
            }
            out.push(self_admin::ModelEntry::Aux(self_admin::AuxEntry {
                aux_kind: m.kind.as_str().to_string(),
                enabled: m.enabled,
                id: m.id,
                gguf_path: m.gguf_path.clone(),
                pooling: m.pooling.clone(),
                deferrals_24h: deferrals(&name),
                facts: with_fallback(
                    facts(&name),
                    crate::config::HopKey::Local(Class::Aux, m.model_id.clone()),
                ),
                name,
            }));
        }
    }
    if kind == "all" || kind == "audio" {
        for m in store::list_audio_models(&state.db)
            .await
            .map_err(|e| e.to_string())?
        {
            let prefix = snap.settings.audio.public_prefix.trim_matches('/');
            let name = if prefix.is_empty() {
                m.model_id.clone()
            } else {
                format!("{prefix}/{}", m.model_id)
            };
            if !matches(&name) {
                continue;
            }
            out.push(self_admin::ModelEntry::Audio(self_admin::AudioEntry {
                enabled: m.enabled,
                task: m.task,
                family: m.family,
                id: m.id,
                deferrals_24h: deferrals(&name),
                facts: with_fallback(
                    facts(&name),
                    crate::config::HopKey::Local(Class::Audio, m.model_id.clone()),
                ),
                name,
            }));
        }
    }

    // The image class (image-generation design §8): a row is a set of files
    // rather than one path, so the listing names the pipeline's loader and
    // what it says it does — the whole map is `lmgw__local_model_get`'s.
    if kind == "all" || kind == "image" {
        for m in &snap.image_models {
            let name = snap.image_public_name(&m.model_id);
            if !matches(&name) {
                continue;
            }
            out.push(self_admin::ModelEntry::Image(self_admin::ImageEntry {
                enabled: m.enabled,
                id: m.id,
                modes: m.modes(),
                edit: m.edit,
                loads: m
                    .files
                    .get("model")
                    .or_else(|| m.files.get("diffusion_model"))
                    .cloned(),
                deferrals_24h: deferrals(&name),
                facts: with_fallback(
                    facts(&name),
                    crate::config::HopKey::Local(Class::Image, m.model_id.clone()),
                ),
                name,
            }));
        }
    }

    out.sort_by(|a, b| a.name().cmp(b.name()));

    // Passthrough upstreams serve names we can't enumerate without calling them.
    let passthrough_upstreams = snap
        .upstreams
        .values()
        .filter(|u| u.enabled && u.expose_all)
        .map(|u| self_admin::PassthroughNote {
            upstream: u.name.clone(),
            prefix: u.prefix().to_string(),
            note: "expose_all upstream — request <prefix>/<model>; \
                   its full catalog is only known by calling the upstream"
                .to_string(),
        })
        .collect();

    Ok(self_admin::ModelList {
        models: out,
        passthrough_upstreams,
    })
}

/// Configured upstreams, as `GET /api/upstreams` answers them: a key is
/// reported as set or unset and header values are redacted, never returned.
pub async fn upstreams(state: &SharedState) -> Result<dto::UpstreamsResponse, String> {
    let rows = store::list_upstreams(&state.db)
        .await
        .map_err(|e| e.to_string())?;
    let snap = state.snapshot();
    let upstreams = rows
        .into_iter()
        .map(|u| dto::UpstreamView {
            id: u.id,
            name: u.name,
            protocol: u.protocol.as_str().to_string(),
            kind: u.kind.as_str().to_string(),
            // Before `base_url` moves out of the row.
            host_note: crate::config::openai_host_note(u.protocol, &u.base_url),
            base_url: u.base_url,
            has_api_key: u.api_key.is_some(),
            extra_headers: u
                .extra_headers
                .into_iter()
                .map(|(k, _)| (k, REDACTED.to_string()))
                .collect(),
            timeout_ms: u.timeout_ms,
            enabled: u.enabled,
            expose_all: u.expose_all,
            expose_prefix: u.expose_prefix,
            supports_responses: u.supports_responses,
            catalog_all_modalities: !snap.catalog_bare.contains(&u.id),
            // What a llama.cpp row's server said in `GET /props`, and a
            // router per model (llama egress design §4.2); empty on the
            // other protocols.
            llama_facts: state.llama_facts.view(u.id),
            quota: state.upstream_quota.get(u.id).map(quota_view),
        })
        .collect();
    Ok(dto::UpstreamsResponse { upstreams })
}

/// Registered MCP servers: their config (secrets redacted) joined with the live
/// connection status and discovered tool count from the manager.
pub async fn mcp_servers(state: &SharedState) -> Result<dto::McpServersResponse, String> {
    let snap = state.snapshot();
    let views = state.mcp.status_views(&snap).await;
    let rows = store::list_mcp_servers(&state.db)
        .await
        .map_err(|e| e.to_string())?;
    // A `dev_url` row is served by a process lmgw never started, so "the app
    // container is not running" is not what is going on and the page must not
    // say it (container-runtime §3.4).
    let dev = store::agent_dev_urls(&state.db).await.unwrap_or_default();
    // The tasks each server runs for Chat threads now (MCP Tasks design §6);
    // a failed read shows none rather than failing the list (logged).
    let open_tasks = store::mcp_tasks::open_counts(&state.db)
        .await
        .unwrap_or_else(|e| {
            tracing::warn!("mcp servers: counting the open tasks failed: {e}");
            Default::default()
        });
    let mcp_servers = rows
        .iter()
        .map(|s| {
            let live = views.iter().find(|v| v.id == s.id);
            dto::McpServerView {
                id: s.id,
                name: s.name.clone(),
                enabled: s.enabled,
                transport: s.transport.as_str().to_string(),
                command: s.command.clone(),
                args: s.args.join("\n"),
                env: redact_pairs(&s.env, "="),
                cwd: s.cwd.clone(),
                container_image: s.container_image.clone(),
                extra_run_args: s.extra_run_args.clone(),
                url: s.url.clone(),
                headers: redact_pairs(&s.headers, ": "),
                tool_prefix: s.tool_prefix.clone(),
                timeout_ms: s.timeout_ms,
                autostart: s.autostart,
                idle_seconds: s.idle_seconds,
                allow_sampling: s.allow_sampling,
                sampling_alias: s.sampling_alias.clone(),
                // Set for an agent's own registration (container-runtime
                // §3.3), so the MCP page can say who owns a row it must not
                // offer to edit rather than leaving it looking hand-made.
                agent_id: s.agent_id.clone(),
                // A paired device's hosted tools (client-apps design §5.2):
                // the page shows the row with its device and a "device"
                // transport chip, and offers only what the grant leaves.
                device_key_id: s.device_key_id,
                device: s
                    .device_key_id
                    .map(|_| crate::devices::short_name(&s.name).to_string()),
                status: live.map(|v| v.status).unwrap_or("stopped").to_string(),
                tool_count: live.map(|v| v.tool_count as i64).unwrap_or(0),
                open_tasks: open_tasks.get(&s.id).copied().unwrap_or(0),
                // An agent's row whose app container is not running is
                // **sleeping**, not failed (container-runtime §3.3): the
                // aggregate deliberately does not connect it, because
                // connecting means `podman run`. Said here rather than left to
                // read as a server that could not be reached.
                status_detail: match s.agent_id.as_deref() {
                    Some(agent) if dev.contains_key(agent) => Some(format!(
                        "served from a dev server at {} — this agent's app is overridden by a \
                         dev_url, so lmgw starts nothing for it and its tools are listed \
                         whenever that server answers.",
                        dev[agent]
                    )),
                    Some(agent) if state.agent_services.get(agent).is_none() => Some(
                        "sleeping — the app container is not running. Listing its tools would \
                         start one, which an aggregate tools/list never does; a tools/call on \
                         one of them, a chat thread attaching this agent's label, or the App \
                         tab starts it."
                            .to_string(),
                    ),
                    _ => live.and_then(|v| v.detail.clone()),
                },
                status_last_seen: live.and_then(|v| v.last_seen.clone()),
            }
        })
        .collect();
    Ok(dto::McpServersResponse { mcp_servers })
}

/// One server's tools, in the **exposed** spelling a run resolves against.
///
/// The aggregate is the single source of truth for what a server offers right
/// now — hidden and renamed tools are already applied — so the thread picker
/// offers exactly the names `mcp::exec::resolve` will match, instead of a list
/// assembled from a second, staler place. Listing connects the server lazily,
/// like any `tools/list` does; a server that cannot connect returns no tools
/// and the caller shows its status.
pub async fn mcp_server_tools(
    state: &SharedState,
    id: i64,
) -> Result<dto::McpServerToolsResponse, String> {
    let snap = state.snapshot();
    let agg = state.mcp.list_tools(&snap).await;
    let tools = agg
        .tools
        .iter()
        // A tool the owner switched off is not offered to anyone, so the picker
        // must not show a tick for it either.
        .filter(|t| !agg.tool_disabled(&snap, t.name.as_ref()))
        .filter_map(|t| {
            let (server_id, upstream) = agg.reverse.get(t.name.as_ref())?;
            (*server_id == id).then(|| dto::McpToolView {
                name: t.name.to_string(),
                upstream_name: upstream.to_string(),
                description: t.description.as_ref().map(|d| d.to_string()),
            })
        })
        .collect();
    Ok(dto::McpServerToolsResponse { tools })
}

/// Everything this gateway can serve northbound, with its source and state.
///
/// The MCP page lists *servers*; this is the tool-level view under it, and the
/// only place the built-in `lmgw__*` / `docs__*` toolsets are visible at all.
pub async fn tools(state: &SharedState) -> Result<dto::ToolInventory, String> {
    Ok(crate::mcp::inventory::list(state).await)
}

/// Flip the owner's per-tool switch.
///
/// Disabling requires the tool to be offered right now: a typo would otherwise
/// persist a switch for a name that does not exist, which is exactly the
/// invisible state the inventory's stale rows exist to prevent. Enabling never
/// checks — that is how a stale row is cleared.
pub async fn tool_set(
    state: &SharedState,
    name: &str,
    enabled: bool,
) -> Result<dto::MessageAck, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Pass the fully-qualified tool name".into());
    }
    if enabled {
        // The write, the reload and the nudge are a task of their own
        // (*changed 2026-10-24*, see [`crate::detached::detached`]): a
        // dropped request would leave the tool switched off in the snapshot.
        let st = state.clone();
        let owned = name.to_string();
        let (cleared, snap) = detached("switching the tool on", async move {
            let cleared = store::enable_tool(&st.db, &owned)
                .await
                .map_err(|e| e.to_string())?;
            let snap = st.reload_snapshot().await.map_err(|e| e.to_string())?;
            st.mcp.notify_tools_changed_now();
            Ok::<_, String>((cleared, snap))
        })
        .await
        .map_err(|r| r.message)??;
        // A switch under another name of the same tool (the name it had
        // before a collision, or the one a collision gave it) still holds
        // it off: say which.
        let agg = state.mcp.aggregate(&snap).await;
        if let Some(by) = agg.disabled_by(&snap, name) {
            return Ok(dto::MessageAck::new(format!(
                "'{name}' is still off: it is switched off as '{by}', another name of the \
                 same tool — switch '{by}' on to offer it"
            )));
        }
        return Ok(dto::MessageAck::new(if cleared > 0 {
            format!("'{name}' is offered again")
        } else {
            format!("'{name}' was not disabled")
        }));
    }
    let inv = crate::mcp::inventory::list(state).await;
    let source = inv
        .tools
        .iter()
        .find(|t| t.name == name && !t.stale)
        .map(|t| t.source_label.clone())
        .ok_or_else(|| format!("No tool named '{name}' is offered by this gateway right now"))?;
    // The write, the reload and the nudge are a task of their own (*changed
    // 2026-10-24*, see [`crate::detached::detached`]): a dropped request
    // would leave the snapshot offering a tool the store has switched off.
    let st = state.clone();
    let owned = name.to_string();
    detached("switching the tool off", async move {
        store::disable_tool(&st.db, &owned, &source)
            .await
            .map_err(|e| e.to_string())?;
        st.reload_snapshot().await.map_err(|e| e.to_string())?;
        // Northbound clients hold their own copy of `tools/list`; nudge them
        // to re-list rather than letting them keep offering a tool that now
        // refuses.
        st.mcp.notify_tools_changed_now();
        Ok::<_, String>(())
    })
    .await
    .map_err(|r| r.message)??;
    Ok(dto::MessageAck::new(format!(
        "'{name}' is disabled — it is no longer listed or callable"
    )))
}

/// Tail the unified request log. `limit` is the caller's own bound — passed to
/// SQL verbatim, with no second ceiling silently clamping it.
pub async fn logs(
    state: &SharedState,
    limit: Option<i64>,
    errors_only: Option<bool>,
    alias: Option<&str>,
    before_id: Option<i64>,
) -> Result<self_admin::LogTail, String> {
    let filter = LogFilter {
        alias: alias.map(str::to_string),
        upstream_name: None,
        errors_only: errors_only.unwrap_or(false),
        limit: limit.unwrap_or(50),
        before_id,
        ..Default::default()
    };
    let rows = store::query_logs(&state.db, &filter)
        .await
        .map_err(|e| e.to_string())?;
    let logs: Vec<self_admin::LogEntry> = rows
        .into_iter()
        .map(|r| self_admin::LogEntry {
            log_id: r.id,
            ts: r.ts,
            ingress_proto: r.ingress_proto,
            requested_alias: r.requested_alias,
            upstream_name: r.upstream_name,
            upstream_model: r.upstream_model,
            mcp_tool: r.mcp_tool,
            status: r.status as u16,
            ttfb_ms: r.ttfb_ms,
            total_ms: r.total_ms,
            prompt_tokens: r.prompt_tokens,
            completion_tokens: r.completion_tokens,
            streamed: r.streamed,
            error_kind: r.error_kind,
            error_msg: r.error_msg,
            fallback_reason: r.fallback_reason,
            rung: r.rung,
            service_tier: r.service_tier,
            price_note: r.price_note,
        })
        .collect();
    Ok(self_admin::LogTail { logs })
}

/// Current settings, with every secret redacted.
pub async fn settings(state: &SharedState) -> Result<self_admin::SettingsRead, String> {
    let snap = state.snapshot();
    let s = &snap.settings;
    // One shape per class (§6): the image every model of the class inherits,
    // where its GGUFs live, the extra `podman run` flags, and the prefix its
    // models are exposed under. Container names are derived (§3.3) and ports
    // are dynamic (§3.5), so neither is a setting any more.
    let class = |r: &crate::config::RouterSettings| self_admin::ClassRead {
        image: r.image.clone(),
        models_dir: r.models_dir.clone(),
        extra_run_args: r.extra_run_args.clone(),
        public_prefix: r.public_prefix.clone(),
    };
    let builds_dir = state.builds_dir();
    Ok(self_admin::SettingsRead {
        bind_addr: s.bind_addr.clone(),
        auth_enabled: s.auth_enabled,
        retention_days: s.retention_days,
        retention_max_rows: s.retention_max_rows,
        jobs_retention_days: s.jobs_retention_days,
        jobs_max_rows: s.jobs_max_rows,
        max_body_mb: s.max_body_mb,
        quota_recheck_seconds: s.quota_recheck_seconds,
        chat_archive_days: s.chat_archive_days,
        chat_purge_days: s.chat_purge_days,
        docs_ingest_reply_tokens: s.docs_ingest_reply_tokens,
        docs_embed_batch: s.docs_embed_batch,
        docs_fetch_delay_ms: s.docs_fetch_delay_ms,
        docs_search: (&s.docs_search).into(),
        docs_rerank_model: s.docs_rerank_model.clone(),
        sampling_alias: s.sampling_alias.clone(),
        self_admin: s.self_admin.into(),
        update_check_enabled: s.update_check_enabled,
        has_hf_token: !s.hf_token.is_empty(),
        has_update_token: !s.update_token.is_empty(),
        container_prefix: s.container_prefix.clone(),
        agent_origin_suffix: s.agent_origin_suffix.clone(),
        agent_script_image: s.agent_script_image.clone(),
        // `active` is reported but never patchable here — see
        // `ops::hold_set` (gpu-hold design §3.1): engaging the hold runs the
        // sweep, a side effect a generic settings save must not grow.
        hold: dto::HoldSettingsDto {
            active: s.hold.active,
        },
        // Next to the hold: both decide when a fallback answers instead of
        // the local model; and the headroom, with what it is now. The rest
        // of `VramSettings` is not exposed over MCP yet.
        vram: self_admin::VramRead {
            fallback_on_external: s.vram.fallback_on_external,
            headroom_mode: s.vram.headroom_mode,
            headroom_mb: s.vram.headroom_mb,
            keep_free: s.vram.keep_free.clone(),
            headroom: state.vram.headroom_now(&snap),
        },
        router: class(&s.router),
        aux_router: self_admin::AuxClassRead {
            base: class(&s.aux_router),
            decision_prefix: s.aux_router.decision_prefix.clone(),
        },
        audio: self_admin::AudioRead {
            image: s.audio.image.clone(),
            models_dir: s.audio.models_dir.clone(),
            backend: s.audio.backend.clone(),
            device: s.audio.device,
            threads: s.audio.threads,
            lazy_load: s.audio.lazy_load,
            // The four bounds and the voice library go into every model's
            // `server.json`; 0 is "no bound" on each, and a reader that cannot
            // see them cannot explain a 503 server_busy or a reloaded model.
            busy_timeout_ms: s.audio.busy_timeout_ms,
            idle_unload_ms: s.audio.idle_unload_ms,
            min_free_memory_mb: s.audio.min_free_memory_mb,
            max_request_body_mb: s.audio.max_request_body_mb,
            voice_dir: s.audio.voice_dir.clone(),
            extra_run_args: s.audio.extra_run_args.clone(),
            public_prefix: s.audio.public_prefix.clone(),
            // Which local model writes voice-clip transcripts (empty: none).
            voice_transcribe_alias: s.audio.voice_transcribe_alias.clone(),
            // What an audio catalog download takes (the spec's pin, or main) —
            // what `lmgw__settings_set audio_catalog_revision` sets.
            catalog_revision: s.audio.catalog_revision.as_str().to_string(),
        },
        // The image class has no engine fields at all (image-generation design
        // §4): sd-server has no config file, and everything per-process is a
        // flag in some row's `args`.
        image: self_admin::ClassRead {
            image: s.image.image.clone(),
            models_dir: s.image.models_dir.clone(),
            extra_run_args: s.image.extra_run_args.clone(),
            public_prefix: s.image.public_prefix.clone(),
        },
        // The Chat change feed's limits (client-apps design §2.3).
        chat_feed_retention_days: s.chat_feed_retention_days,
        chat_feed_keepalive_s: s.chat_feed_keepalive_s,
        chat_feed_keepalive_max_s: s.chat_feed_keepalive_max_s,
        chat_feed_page_size: s.chat_feed_page_size,
        chat_feed_live_buffer: s.chat_feed_live_buffer,
        // The default Chat prompt: the one in force, and whether it is the
        // built-in one (which then shows it).
        chat_system_prompt: s.default_chat_prompt().to_string(),
        chat_system_prompt_is_builtin: s.chat_system_prompt.is_none(),
        // The profile new threads start with, in the shape `lmgw__settings_set`
        // takes back (a number, or null for none).
        chat_profile: s.chat_profile,
        chat_pdf_mode: s.chat_pdf_mode.clone(),
        chat_stt_alias: s.chat_stt_alias.clone(),
        // The Chat's Voice group (chat-voice design §2.1), in the shape
        // `lmgw__settings_set` takes back.
        chat_tts_alias: s.chat_tts_alias.clone(),
        chat_voice: s.chat_voice.clone(),
        chat_speech_style: s.chat_speech_style.clone(),
        chat_voice_language: s.chat_voice_language.clone(),
        chat_voice_reply_language: s.chat_voice_reply_language.clone(),
        chat_read_aloud: s.chat_read_aloud,
        chat_turn_detection: s.chat_turn_detection.clone(),
        chat_voice_audio_input: s.chat_voice_audio_input.clone(),
        chat_kb_budget_tokens: s.chat_kb_budget_tokens,
        chat_titles_from_cloud: s.chat_titles_from_cloud,
        // The media tools' default models (chat-media-tools design §3.8),
        // in the shape `lmgw__settings_set chat_media_defaults` takes back.
        chat_media_defaults: s.chat_media_defaults.clone(),
        // Container builds (container-builds §5, §7, §8). The configured dir
        // and the one builds actually use are both shown, since "unset" means a
        // default that differs between prod and a dev instance.
        builds_dir: s.builds_dir.clone(),
        builds_dir_effective: builds_dir.display().to_string(),
        builds_dir_warning: crate::backends::paths::tmpfs_refusal(&builds_dir),
        forge_tokens: redact_map(&s.forge_tokens),
        build_update_check_hours: s.build_update_check_hours,
        // `GET /v1/realtime`'s section (realtime design §12), in the shape
        // `lmgw__settings_set realtime` takes back.
        realtime: super::realtime_view(&s.realtime),
    })
}
