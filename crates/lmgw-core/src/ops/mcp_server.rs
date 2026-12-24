//! Southbound MCP server patch: `McpServerPatch` and `mcp_server_set`.

use lmgw_api_types as dto;
use serde::Deserialize;

use crate::config::McpTransport;
use crate::detached::detached;
use crate::principal::Refusal;
use crate::runtime::argv;
use crate::state::SharedState;
use crate::store::{self, NewMcpServer};

use super::credential_move::{self, RowWriter};
use super::*;

mod device_row;
pub(crate) use device_row::SAMPLING_REFUSAL as DEVICE_SAMPLING_REFUSAL;

/// Sparse patch for a southbound MCP server. `extra_run_args` is a list of
/// strings; the other list-valued fields arrive as newline-delimited text
/// (`args`), `KEY=VALUE` lines
/// (`env`), or `Name: Value` lines (`headers`) — flat strings rather than
/// nested JSON, so a small local model can fill them in.
#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
// The advertised inputSchema is closed (`additionalProperties: false`), so an
// argument we don't know is an error, not something to drop on the floor: a
// caller reaching for a field that doesn't exist (`self_admin` on a settings
// patch, say) must be told, never silently reported success.
#[serde(default, deny_unknown_fields)]
pub struct McpServerPatch {
    pub action: String,
    pub id: Option<i64>,
    pub name: Option<String>,
    pub transport: Option<String>,
    pub command: Option<String>,
    pub args: Option<String>,
    /// `KEY=value` lines — where a stdio server's credentials go.
    #[schemars(transform = lmgw_api_types::openapi_ext::secret)]
    pub env: Option<String>,
    pub cwd: Option<String>,
    pub container_image: Option<String>,
    /// One `podman run` argument per entry.
    pub extra_run_args: Option<Vec<String>>,
    pub url: Option<String>,
    /// `Name: value` lines — where an HTTP server's bearer goes.
    #[schemars(transform = lmgw_api_types::openapi_ext::secret)]
    pub headers: Option<String>,
    pub tool_prefix: Option<String>,
    pub timeout_ms: Option<u64>,
    pub autostart: Option<bool>,
    pub idle_seconds: Option<i64>,
    pub allow_sampling: Option<bool>,
    pub sampling_alias: Option<String>,
    pub enabled: Option<bool>,
}

/// The `lmgw__` namespace is reserved for the built-in self-admin tools, so a
/// southbound server may not claim it as its `tool_prefix` (see
/// [`crate::mcp::RESERVED_TOOL_PREFIX`]). Rejecting it here gives a clear error
/// at configuration time instead of silently-skipped tools at list time.
pub(super) fn validate_tool_prefix(prefix: &str) -> Result<(), String> {
    if prefix.is_empty() {
        return Ok(());
    }
    if !prefix
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err("The tool prefix may contain only letters, digits, '_' and '-'".into());
    }
    if crate::mcp::RESERVED_NAMESPACES
        .iter()
        .any(|(p, _)| prefix == *p)
    {
        return Err(format!(
            "The tool prefix '{prefix}' is reserved for one of lmgw's own built-in toolsets"
        ));
    }
    Ok(())
}

/// A paired device's hosting label is its tools' prefix (client-apps design
/// §1.5), so no server may take it as its name — the same uniqueness the
/// label was checked for when it was granted — nor a name whose spelling as
/// a prefix (`mcp::names::name_qualifier`, what a collision prefixes its
/// tools with) runs into the label's namespace: `phone.` and `phone_` are
/// `phone_`, whose `phone___…` would fall among `phone__…`. Nor a prefix
/// whose namespace runs into the label's ([`reject_device_namespace`]).
pub(crate) fn reject_device_label(
    snap: &crate::config::Snapshot,
    word: &str,
) -> Result<(), String> {
    let q = crate::mcp::names::name_qualifier(word);
    reject_device_word(snap, word, |l| {
        l.eq_ignore_ascii_case(word.trim()) || crate::devices::namespaces_overlap(l, &q)
    })
}

/// A tool prefix whose names would fall in a device's namespace, or whose
/// namespace a device's would fall in: `desktop`, `desktop_` (names
/// `desktop___…`), `desktop__x` beside label `desktop`.
pub(crate) fn reject_device_namespace(
    snap: &crate::config::Snapshot,
    prefix: &str,
) -> Result<(), String> {
    reject_device_word(snap, prefix, |l| {
        crate::devices::namespaces_overlap(l, prefix)
    })
}

fn reject_device_word(
    snap: &crate::config::Snapshot,
    word: &str,
    clashes: impl Fn(&str) -> bool,
) -> Result<(), String> {
    if word.is_empty() {
        return Ok(());
    }
    match snap
        .api_keys
        .iter()
        .find(|k| k.hosts_label.as_deref().is_some_and(&clashes))
    {
        Some(k) => {
            let label = k.hosts_label.as_deref().unwrap_or_default();
            Err(format!(
                "'{word}' clashes with the hosting label '{label}' of device '{}': its tools \
                 are named '{label}__…', and no other server's name or tool names may fall \
                 among them. Pick another",
                crate::devices::short_name(&k.name)
            ))
        }
        None => Ok(()),
    }
}

/// What an update-class action did, for the answer's sentence.
pub(crate) fn saved_verb(action: &str) -> &'static str {
    match action {
        "enable" => "enabled",
        "disable" => "disabled",
        _ => "updated",
    }
}

/// Publish the snapshot a create or an update of a server wrote, then
/// reconcile the connections against the snapshot published then (the newest:
/// a reconcile of an older one, after a quicker second save's, would stop
/// or restart what that one connected) on a task of its own that the answer
/// does not wait for.
///
/// A bare stdio server's handshake has no bound ([`crate::mcp`]'s `connect`:
/// `npx` installs its package inside the process it starts), so a save that
/// waited for its reconcile answered only once the server did, for as long as
/// that took. The row is stored and served once the snapshot is published;
/// how its connect ends reaches the page as a later connect failure does, in
/// the server's status (`/api/mcp-servers`, the `mcp` frame of
/// `/api/events`). The reconcile starts and stops connections, and fires
/// `tools/list_changed` for what it connects, as it did inside the save. It
/// does not wait for a handshake itself, only for its stops (an edit's or a
/// disable's, each within the server's `timeout_ms`).
async fn publish_and_connect(st: &SharedState) -> Result<(), String> {
    use tracing::Instrument;
    st.publish_snapshot().await.map_err(|e| e.to_string())?;
    let st = st.clone();
    tokio::spawn(async move { st.reconcile_mcp().await }.in_current_span());
    Ok(())
}

/// `writer` is who asks: a self-admin tool's move of a row with headers to
/// another address must restate them ([`RowWriter`]).
pub async fn mcp_server_set(
    state: &SharedState,
    p: McpServerPatch,
    writer: RowWriter,
) -> Result<dto::McpServerSaved, Refusal> {
    let snap = state.snapshot();
    let id_of = || {
        p.id.ok_or_else(|| format!("The action '{}' needs an id", p.action))
    };

    match p.action.as_str() {
        "create" => {
            require_all(&[
                ("name", p.name.is_some()),
                ("transport (stdio|http|sse)", p.transport.is_some()),
            ])?;
            let name =
                opt(&p.name).ok_or_else(|| Refusal::invalid("name", super::needed("a name")))?;
            reject_agent_name(&name).map_err(|m| Refusal::invalid("name", m))?;
            let transport = {
                let t = opt(&p.transport)
                    .ok_or_else(|| Refusal::invalid("transport", "A transport is needed"))?;
                McpTransport::parse(&t).ok_or_else(|| {
                    Refusal::invalid(
                        "transport",
                        format!("Unknown transport '{t}' (stdio, http or sse)"),
                    )
                })?
            };
            if transport == McpTransport::Device {
                return Err(device_row::create_refusal().into());
            }
            let command = opt(&p.command);
            let container_image = opt(&p.container_image);
            let url = opt(&p.url);
            match transport {
                McpTransport::Stdio if command.is_none() && container_image.is_none() => {
                    return Err(
                        "A stdio server needs an image (isolated) or a command (bare)".into(),
                    );
                }
                McpTransport::Http | McpTransport::Sse => {
                    let u = url
                        .as_deref()
                        .ok_or_else(|| Refusal::invalid("url", super::needed("a URL")))?;
                    super::web_address("URL", u).map_err(|m| Refusal::invalid("url", m))?;
                    reject_self_loop(&snap, u).map_err(|m| Refusal::invalid("url", m))?;
                }
                _ => {}
            }
            let tool_prefix = opt(&p.tool_prefix).unwrap_or_default();
            validate_tool_prefix(&tool_prefix).map_err(|m| Refusal::invalid("tool_prefix", m))?;
            reject_device_namespace(&snap, &tool_prefix)
                .map_err(|m| Refusal::invalid("tool_prefix", m))?;
            reject_device_label(&snap, &name).map_err(|m| Refusal::invalid("name", m))?;
            super::mcp_server_name_taken(&snap, &name, None)
                .map_err(|m| Refusal::taken("name", m))?;

            let new = NewMcpServer {
                name: name.clone(),
                enabled: p.enabled.unwrap_or(true),
                transport,
                command,
                args: argv::parse_args_text(p.args.as_deref().unwrap_or_default())?,
                env: parse_env(p.env.as_deref().unwrap_or_default())?,
                cwd: opt(&p.cwd),
                container_image,
                extra_run_args: p
                    .extra_run_args
                    .as_deref()
                    .map(arg_list)
                    .transpose()?
                    .unwrap_or_default(),
                url,
                headers: parse_headers(p.headers.as_deref().unwrap_or_default())?,
                tool_prefix,
                timeout_ms: p.timeout_ms.unwrap_or(DEFAULT_MCP_TIMEOUT_MS),
                autostart: p.autostart.unwrap_or(true),
                idle_seconds: p.idle_seconds.unwrap_or(0),
                allow_sampling: p.allow_sampling.unwrap_or(false),
                sampling_alias: opt(&p.sampling_alias),
                // Never through this op: an agent's own row is written by the
                // agent lifecycle, and the name check above is what keeps an
                // owner from creating one by hand (§3.3).
                agent_id: None,
            };
            // The write and the publish are a task of their own (*changed
            // 2026-10-24*, see [`crate::detached::detached`]): a dropped
            // request would leave the snapshot without the new server. Its
            // connect is not waited for ([`publish_and_connect`]).
            let st = state.clone();
            detached("creating the MCP server", async move {
                let id = store::insert_mcp_server(&st.db, &new)
                    .await
                    .map_err(|e| e.to_string())?;
                publish_and_connect(&st).await?;
                Ok(dto::McpServerSaved {
                    ok: true,
                    id,
                    message: format!("MCP server '{name}' created"),
                    ..Default::default()
                })
            })
            .await
            .map_err(|r| r.message)?
        }
        "update" | "enable" | "disable" => {
            let id = id_of()?;
            let cur = store::get_mcp_server(&state.db, id)
                .await
                .map_err(|e| e.to_string())?
                .ok_or_else(|| format!("No MCP server with id {id}"))?;
            if cur.is_device() {
                return device_row::update(state, &p, &cur)
                    .await
                    .map_err(Into::into);
            }
            let enabled = match p.action.as_str() {
                "enable" => true,
                "disable" => false,
                _ => p.enabled.unwrap_or(cur.enabled),
            };
            let transport = match opt(&p.transport) {
                Some(t) => match McpTransport::parse(&t) {
                    Some(McpTransport::Device) => return Err(device_row::create_refusal().into()),
                    Some(t) => t,
                    None => {
                        return Err(Refusal::invalid(
                            "transport",
                            format!("Unknown transport '{t}' (stdio, http or sse)"),
                        ))
                    }
                },
                None => cur.transport,
            };
            // A field the form sent emptied is refused rather than read as
            // "keep": a name always, a URL where the transport dials one.
            let emptied = |f: &Option<String>| f.as_deref().is_some_and(|v| v.trim().is_empty());
            if emptied(&p.name) {
                return Err(Refusal::invalid("name", super::needed("a name")));
            }
            if emptied(&p.url) && matches!(transport, McpTransport::Http | McpTransport::Sse) {
                return Err(Refusal::invalid("url", super::needed("a URL")));
            }
            let url = match opt(&p.url) {
                Some(u) => {
                    // An agent's row is dialled with the `owner:dashboard`
                    // bearer, because it points at lmgw's own
                    // `/agents/<id>/mcp` — an `Admin` route (principals §10
                    // Part 1). Re-pointing it is therefore not an edit to a
                    // URL, it is a request to post the owner's door key to an
                    // address of the caller's choosing, and an `Admin` caller
                    // includes a model driving `/mcp/admin`. The URL is
                    // derived from the manifest and `bind_addr` — refused
                    // here, and the dial checks the address again anyway.
                    if let Some(agent) = cur.agent_id.as_deref() {
                        return Err(format!(
                            "'{}' is agent '{agent}''s own MCP registration (container-runtime \
                             §3.3); its URL is derived from the agent's service and this \
                             gateway's bind address, and lmgw keeps it in step with both, so it \
                             cannot be set here.",
                            cur.name
                        )
                        .into());
                    }
                    // Only a new address is checked: a row stored before
                    // the check stays editable.
                    if cur.url.as_deref() != Some(u.as_str()) {
                        super::web_address("URL", &u).map_err(|m| Refusal::invalid("url", m))?;
                    }
                    reject_self_loop(&snap, &u).map_err(|m| Refusal::invalid("url", m))?;
                    Some(u)
                }
                None => cur.url.clone(),
            };
            // Whichever action this is, a move of the row's address checks
            // the stored headers against the call's; `null` restates
            // nothing, it keeps the stored ones (V-2).
            if let Some(why) = credential_move::mcp_server_refusal(
                writer,
                &cur,
                url.as_deref(),
                p.headers.as_deref(),
            ) {
                return Err(why.into());
            }
            let tool_prefix = opt(&p.tool_prefix).unwrap_or(cur.tool_prefix.clone());
            validate_tool_prefix(&tool_prefix).map_err(|m| Refusal::invalid("tool_prefix", m))?;
            if tool_prefix != cur.tool_prefix {
                reject_device_namespace(&snap, &tool_prefix)
                    .map_err(|m| Refusal::invalid("tool_prefix", m))?;
            }

            // Redacted-on-read fields are only rewritten when supplied, so a
            // read→partial-write round trip can't persist the `<set>` marker.
            let env = match p.env.as_deref() {
                Some(raw) => parse_env(raw)?,
                None => cur.env,
            };
            let headers = match p.headers.as_deref() {
                Some(raw) => parse_headers(raw)?,
                None => cur.headers,
            };
            let renamed = opt(&p.name);
            // Renaming *into* the reserved space is the same problem as
            // creating there; renaming an agent's own row *out* of it would
            // orphan the registration the agent lifecycle looks for by name.
            if let Some(n) = renamed.as_deref().filter(|n| *n != cur.name) {
                reject_device_label(&snap, n).map_err(|m| Refusal::invalid("name", m))?;
            }
            if let Some(n) = renamed.as_deref() {
                reject_agent_name(n).map_err(|m| Refusal::invalid("name", m))?;
                super::mcp_server_name_taken(&snap, n, Some(id))
                    .map_err(|m| Refusal::taken("name", m))?;
            }
            if cur.agent_id.is_some() && renamed.is_some() {
                return Err(format!(
                    "'{}' is agent '{}''s own MCP registration (container-runtime §3.3); lmgw \
                     keeps it in step with the manifest, so it cannot be renamed here. Edit the \
                     agent's `run.provides.mcp` instead.",
                    cur.name,
                    cur.agent_id.as_deref().unwrap_or_default()
                )
                .into());
            }
            let new = NewMcpServer {
                name: renamed.unwrap_or(cur.name),
                enabled,
                transport,
                command: opt(&p.command).or(cur.command),
                args: match p.args.as_deref() {
                    Some(raw) => argv::parse_args_text(raw)?,
                    None => cur.args,
                },
                env,
                cwd: opt(&p.cwd).or(cur.cwd),
                container_image: opt(&p.container_image).or(cur.container_image),
                extra_run_args: match &p.extra_run_args {
                    Some(a) => arg_list(a)?,
                    None => cur.extra_run_args,
                },
                url,
                headers,
                tool_prefix,
                timeout_ms: p.timeout_ms.unwrap_or(cur.timeout_ms),
                autostart: p.autostart.unwrap_or(cur.autostart),
                idle_seconds: p.idle_seconds.unwrap_or(cur.idle_seconds),
                allow_sampling: p.allow_sampling.unwrap_or(cur.allow_sampling),
                sampling_alias: opt(&p.sampling_alias).or(cur.sampling_alias),
                // Kept, not editable: an agent's row stays its agent's.
                agent_id: cur.agent_id,
            };
            let message = format!("MCP server '{}' {}", new.name, saved_verb(&p.action));
            // The write and the publish are a task of their own (*changed
            // 2026-10-24*, see [`crate::detached::detached`]): a dropped
            // request would leave the snapshot serving the old row. The
            // connection's start, stop or restart is not waited for
            // ([`publish_and_connect`]).
            let st = state.clone();
            detached("updating the MCP server", async move {
                store::update_mcp_server(&st.db, id, &new)
                    .await
                    .map_err(|e| e.to_string())?;
                publish_and_connect(&st).await?;
                Ok(dto::McpServerSaved {
                    ok: true,
                    id,
                    message,
                    ..Default::default()
                })
            })
            .await
            .map_err(|r| r.message)?
        }
        "delete" => {
            let id = id_of()?;
            // As with upstreams: confirm the row exists rather than reporting a
            // no-op delete as done.
            let cur = store::get_mcp_server(&state.db, id)
                .await
                .map_err(|e| e.to_string())?
                .ok_or_else(|| format!("No MCP server with id {id}"))?;
            if cur.is_device() {
                return Err(device_row::delete_refusal(&cur).into());
            }
            // The delete and everything after it are a task of their own
            // (*changed 2026-10-24*, see [`crate::detached::detached`]): a
            // dropped request would leave its tasks' results outside their
            // threads, the snapshot serving the deleted row and its
            // connection open.
            let st = state.clone();
            detached("deleting the MCP server", async move {
                store::delete_mcp_server(&st.db, id)
                    .await
                    .map_err(|e| e.to_string())?;
                // Its MCP tasks ended with the row: the results enter their
                // threads (MCP Tasks design §1.6).
                crate::web::chat_tasks::servers_gone(&st).await;
                st.reload_snapshot().await.map_err(|e| e.to_string())?;
                Ok(dto::McpServerSaved {
                    ok: true,
                    id,
                    message: format!("MCP server '{}' deleted", cur.name),
                    ..Default::default()
                })
            })
            .await
            .map_err(|r| r.message)?
        }
        "test" => {
            let id = id_of()?;
            let server = store::get_mcp_server(&state.db, id)
                .await
                .map_err(|e| e.to_string())?
                .ok_or_else(|| format!("No MCP server with id {id}"))?;
            match state.mcp.test_connection(&server).await {
                Ok(n) => Ok(dto::McpServerSaved {
                    ok: true,
                    id,
                    tool_count: Some(n as u64),
                    message: format!(
                        "Connected to '{}': {}",
                        server.name,
                        super::counted(n, "tool", "tools")
                    ),
                }),
                Err(e) => Err(format!("The test of '{}' failed: {e}", server.name).into()),
            }
        }
        other => Err(format!(
            "Unknown action '{other}' (create|update|delete|enable|disable|test)"
        )
        .into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ApiKey, ApiKeyKind, KeyPolicy, Snapshot};

    /// A server's name whose spelling as a prefix runs into a device's
    /// label is refused, as the label itself is: a collision would put its
    /// tools among the device's.
    #[test]
    fn a_name_spelt_into_a_device_s_namespace_is_refused() {
        let mut snap = Snapshot::default();
        snap.api_keys.push(ApiKey {
            id: 7,
            name: "device:phone".into(),
            key_hash: String::new(),
            enabled: true,
            kind: ApiKeyKind::Device,
            key_plain: None,
            agent_id: None,
            policy: KeyPolicy::default(),
            note: String::new(),
            hosts_label: Some("phone".into()),
            self_admin: crate::config::DeviceAdmin::Off,
            link: Default::default(),
            ..Default::default()
        });
        for name in ["phone", "PHONE", "phone.", "phone_", "phone!"] {
            let e = reject_device_label(&snap, name).expect_err(name);
            assert!(e.contains("hosting label 'phone'"), "{name}: {e}");
        }
        for name in ["phones", "my phone", "phon", "phone x"] {
            assert_eq!(reject_device_label(&snap, name), Ok(()), "{name}");
        }
    }
}
