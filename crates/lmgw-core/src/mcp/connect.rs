//! Connecting one southbound server (§9): the claim that marks it
//! `Connecting`, the handshake and its bound, and the outcome that settles
//! the claim as `Ready` or `Error`; and the reconcile that drives them after
//! a reload. Each runs to its end on a task of its own, whoever waits for it.

use rmcp::model::Tool;
use rmcp::service::RunningService;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::{StreamableHttpClientTransport, TokioChildProcess};
use rmcp::{RoleClient, ServiceExt};

use super::container::{self, Container};
use super::*;

mod attempt;
mod call_wait;
#[cfg(unix)]
mod group;
mod redirect;
pub(super) use attempt::{abort, Attempt, Phase};
pub(super) use redirect::describe;

/// A server's live session and the tools it listed, as the handshake ends.
type Handshake = (RunningService<RoleClient, GatewayClientHandler>, Vec<Tool>);

/// A connected server: its live session, the container it runs in (a
/// Podman-isolated stdio server's) and the tools it listed.
pub(super) struct Connected {
    pub(super) running: RunningService<RoleClient, GatewayClientHandler>,
    pub(super) container: Option<Container>,
    pub(super) tools: Vec<Tool>,
}

impl Connected {
    /// Close the session, and with it the child process or the container
    /// ([`container::close`]).
    pub(super) async fn close(self) {
        container::close(Some(self.running), self.container).await;
    }
}

impl McpManager {
    /// Begin a connect of one server on a task of its own, which its conn
    /// entry owns ([`McpConn::connect`]), and return it without waiting for
    /// it (used by the reconcile, the status tick, the lazy list, a call). Marks
    /// `Connecting` first so the badge reflects a cold Podman pull, then
    /// `Ready`/`Error`. Honors the backoff window (§14): a recently-failed
    /// conn within its backoff is left `Error` untouched. The connect is of
    /// the row published now, not of `server` when the caller's is older.
    /// The connect that holds the entry after this, if one does: this one,
    /// or one of the same config already in flight.
    pub(super) async fn begin_start(&self, server: &McpServer) -> Option<Attempt> {
        // A device row is never dialled: it waits for its device's link
        // (client-apps design §5.2, `host`).
        if server.is_device() || !self.may_connect() {
            return None;
        }
        let app = self.app();

        // Atomically *claim* the connect under one write lock so concurrent
        // callers (lazy `tools/list`, the 5s tick, reconcile) can't each spawn a
        // duplicate `podman run` for the same server:
        // - already `Connecting` the same config ⇒ that attempt is the start;
        // - `Connecting` another (an older) config ⇒ that connect is aborted
        //   and this one claims the entry;
        // - within the backoff window after an `Error` ⇒ bail (§14, no hot-loop);
        // - otherwise mark `Connecting` and proceed (preserving the failure
        //   counter for backoff).
        // The task is spawned, and stored, under the same lock: a stop that
        // follows always finds it to abort.
        let (claimed, replaced) = {
            let mut conns = self.conns.write().await;
            // The row published now, whatever the caller holds: a caller with
            // an older one (a call's snapshot, the tick's) must neither start
            // the configuration it no longer has nor abort a newer one's
            // connect, and a row deleted or switched off since is not
            // connected at all. Read under the lock, as `settle` reads it: an
            // edit publishes before its reconcile takes this lock, so either
            // this sees the edit, or the edit's reconcile sees this claim and
            // restarts it.
            let newest = match &app {
                Some(app) => match app.snapshot().mcp_servers.get(&server.id) {
                    Some(row) if row.enabled => Some(row.clone()),
                    _ => return None,
                },
                None => None,
            };
            let server = newest.as_ref().unwrap_or(server);
            let hash = connection_config_hash(server);
            let entry = conns
                .entry(server.id)
                .or_insert_with(|| McpConn::stopped(hash));
            let mut replaced = None;
            if matches!(entry.status, McpStatus::Connecting) {
                if entry.config_hash == hash {
                    return entry.attempt();
                }
                replaced = entry.withdraw();
            } else if let Some(last) = entry.last_attempt {
                if matches!(entry.status, McpStatus::Error(_))
                    && last.elapsed() < backoff_delay(entry.consecutive_failures)
                {
                    return None;
                }
            }
            let claim = self.claim(entry, hash);
            let claimed = match &app {
                // From the claim to its outcome on a task of its own: a
                // caller dropped mid-connect — a request whose client hung
                // up, a reconcile inside it — used to leave the server
                // `Connecting`, and every later attempt bailed on that
                // claim until the gateway restarted.
                Some(app) => {
                    let task = tokio::spawn(attempt::run(app.clone(), server.clone(), claim));
                    let attempt = Attempt {
                        task: task.id(),
                        since: entry.claimed_at.unwrap_or_else(Instant::now),
                    };
                    entry.connect = Some(task);
                    Ok(attempt)
                }
                None => Err(claim),
            };
            (claimed, replaced)
        };
        if replaced.is_some() {
            self.settled.send_modify(|n| *n = n.wrapping_add(1));
        }
        attempt::abort(replaced).await;
        match claimed {
            Ok(attempt) => Some(attempt),
            // A manager without a gateway (a unit test's) connects in place.
            Err(claim) => {
                self.finish_start(server.clone(), &AtomicU64::new(claim))
                    .await;
                None
            }
        }
    }

    /// Mark `entry` `Connecting` for a connect of the configuration that
    /// hashes to `hash`, under a claim number of its own: that number.
    fn claim(&self, entry: &mut McpConn, hash: u64) -> u64 {
        let claim = self.claims.fetch_add(1, Ordering::SeqCst).wrapping_add(1);
        entry.status = McpStatus::Connecting;
        entry.config_hash = hash;
        entry.claim = Some(claim);
        entry.claimed_at = Some(Instant::now());
        claim
    }

    /// [`begin_start`](Self::begin_start) past its claim: connect, and settle
    /// the claim as `Ready` or `Error` ([`settle`](Self::settle)). A
    /// configuration changed meanwhile is connected again, under a claim of
    /// its own, which `held` then says; a connect whose claim was withdrawn
    /// closes its session.
    pub(super) async fn finish_start(&self, mut server: McpServer, held: &AtomicU64) {
        loop {
            let hash = connection_config_hash(&server);
            let result = self.connect(&server).await;
            let claim = held.load(Ordering::SeqCst);
            match self.settle(&server, claim, hash, result).await {
                Settled::Stored { ready } => {
                    // A newly-`Ready` server changed the aggregate composition
                    // (its tools now appear) — nudge every open `GET /mcp`
                    // subscriber to re-list (§8/§9). The signal is sent outside
                    // the conns lock.
                    if ready {
                        self.notify_tools_changed();
                    }
                    return;
                }
                Settled::Withdrawn(connected) => {
                    // Closed outside the lock, as `stop_one` closes one: the
                    // transport goes, and with it the child process, the
                    // container or the HTTP session.
                    if let Some(connected) = connected {
                        connected.close().await;
                    }
                    return;
                }
                Settled::Changed {
                    server: current,
                    claim: next,
                    connected,
                } => {
                    if let Some(connected) = connected {
                        connected.close().await;
                    }
                    server = *current;
                    held.store(next, Ordering::SeqCst);
                }
            }
        }
    }

    /// Settle claim `claim` on `server` with a connect's `result`, under the
    /// conns lock, against the snapshot published now (the begin-write
    /// review's B-2). A connect runs to its end whoever waited for it, so
    /// its outcome can arrive after the server was stopped, deleted,
    /// disabled or edited; one stored then was a live session, a child
    /// process or a container for a server that is not there, or not
    /// enabled, until some later reload stopped it.
    /// - The entry is gone, or its claim is not this one (a stop, a restart,
    ///   a delete's reconcile): the outcome is withdrawn, and the entry stays
    ///   as that left it.
    /// - The server is gone from the snapshot: withdrawn, and the entry goes
    ///   too. Disabled: withdrawn, and the entry is `Stopped`.
    /// - Its connection config changed: connected again with the current one,
    ///   under a new claim.
    /// - Otherwise `Ready` or `Error`, as ever.
    async fn settle(
        &self,
        server: &McpServer,
        claim: u64,
        hash: u64,
        result: Result<Connected, String>,
    ) -> Settled {
        let mut conns = self.conns.write().await;
        // Read under the lock: a delete or a disable publishes before its
        // reconcile takes the lock, so this sees the publish, or the
        // reconcile that follows it sees what is stored here.
        let current = self
            .app()
            .map(|app| app.snapshot().mcp_servers.get(&server.id).cloned());
        let Some(entry) = conns.get_mut(&server.id) else {
            return Settled::withdrawn(result);
        };
        if entry.claim != Some(claim) {
            return Settled::withdrawn(result);
        }
        // This connect lets go of the entry below, unless its config moved:
        // its own task handle is dropped (that detaches, it aborts nothing).
        match current {
            Some(None) => {
                conns.remove(&server.id);
                self.settled.send_modify(|n| *n = n.wrapping_add(1));
                return Settled::withdrawn(result);
            }
            Some(Some(row)) if !row.enabled => {
                drop(entry.withdraw());
                entry.status = McpStatus::Stopped;
                entry.tools.clear();
                self.settled.send_modify(|n| *n = n.wrapping_add(1));
                return Settled::withdrawn(result);
            }
            Some(Some(row)) if connection_config_hash(&row) != hash => {
                let claim = self.claim(entry, connection_config_hash(&row));
                return Settled::Changed {
                    server: Box::new(row),
                    claim,
                    connected: result.ok(),
                };
            }
            _ => {}
        }
        drop(entry.withdraw());
        self.settled.send_modify(|n| *n = n.wrapping_add(1));
        entry.last_attempt = Some(Instant::now());
        entry.config_hash = hash;
        match result {
            Ok(connected) => {
                entry.running = Some(connected.running);
                entry.container = connected.container;
                entry.tools = connected.tools;
                entry.status = McpStatus::Ready;
                entry.last_used = Instant::now();
                entry.consecutive_failures = 0;
                entry.idle_reaped = false; // alive again; clear the reaped marker
                Settled::Stored { ready: true }
            }
            Err(e) => {
                entry.running = None;
                entry.container = None;
                entry.tools.clear();
                entry.consecutive_failures = entry.consecutive_failures.saturating_add(1);
                entry.status = McpStatus::Error(e);
                Settled::Stored { ready: false }
            }
        }
    }

    /// [`handshake`](Self::handshake), bounded by the server's own
    /// `timeout_ms`, as each of its tool calls is (§9). A server that takes
    /// the connection, or starts, and never answers used to hold its
    /// connect, and the reconcile waiting on it, for good.
    ///
    /// What comes before the handshake is not bounded: a Podman-isolated
    /// stdio server's container is created first ([`Container::create`]),
    /// with the pull of a cold image when its run flags ask for one, and
    /// cutting that would kill the pull mid-way, so the next attempt starts
    /// it over (the lazy list's reason for detaching). The container's start
    /// counts, from `podman start` on, and a container whose handshake fails
    /// is removed; so is one whose connect is dropped before it ends (the
    /// [`Container`]'s drop). A bare stdio server's handshake is not bounded:
    /// a command such as `npx` installs its package inside the process it
    /// starts, and that cannot be told apart from the server's own start.
    pub(super) async fn connect(&self, server: &McpServer) -> Result<Connected, String> {
        self.panic_if_asked(server.id);
        let (running, tools, container) = match server.transport {
            McpTransport::Stdio if server.is_isolated() => {
                // lmgw's own CDI spec, made fresh and passed before `create`
                // and `start` when the server's container gets the graphics
                // card (machine-check design §3.6.4), within the load
                // timeout: before the handshake's clock, like the create.
                let globals = self.podman_globals(server).await?;
                let cdi = self.app().map(|app| app.cdi());
                let container =
                    Container::create(server, &self.instance(), &globals, cdi.as_deref()).await?;
                let start = (container.id(), globals.as_slice());
                match bounded(server, self.handshake(server, Some(start))).await {
                    Ok((running, tools)) => (running, tools, Some(container)),
                    Err(e) => {
                        container.discard().await;
                        return Err(e);
                    }
                }
            }
            McpTransport::Stdio => {
                let (running, tools) = self.handshake(server, None).await?;
                (running, tools, None)
            }
            McpTransport::Http | McpTransport::Sse => {
                let (running, tools) = bounded(server, self.handshake(server, None)).await?;
                (running, tools, None)
            }
            McpTransport::Device => return Err(self.offline_words(server).await),
        };
        Ok(Connected {
            running,
            container,
            tools,
        })
    }

    /// The Podman global options an isolated `server`'s create and start
    /// carry: lmgw's CDI spec dir, made fresh, when anything in its argv
    /// gives the container the graphics card ([`crate::runtime::cdi`]);
    /// none without a gateway (a test's manager).
    async fn podman_globals(&self, server: &McpServer) -> Result<Vec<String>, String> {
        match self.app() {
            Some(app) => container::podman_globals(&app, server).await,
            None => Ok(Vec::new()),
        }
    }

    /// [`crate::runtime::cdi::OwnSpec::refuse_unpointed`] for a podman argv
    /// this manager runs; nothing to check without a gateway.
    pub(super) fn refuse_unpointed(&self, argv: &[String]) -> Result<(), String> {
        match self.app() {
            Some(app) => app.cdi().refuse_unpointed(argv),
            None => Ok(()),
        }
    }

    /// The instance this gateway's containers are labelled with: its
    /// `container_prefix` ([`container::LABEL_MCP`]).
    fn instance(&self) -> String {
        self.app()
            .map(|app| app.snapshot().settings.container_prefix.clone())
            .unwrap_or_else(crate::config::default_container_prefix)
    }

    /// Build the right `rmcp` transport for a server and `serve` it into a
    /// running peer, then `list_all_tools` (paged internally — no cap, §7).
    /// Returns the live service + discovered tools, or a human error string.
    /// `container` is a Podman-isolated server's container, created already
    /// ([`connect`](Self::connect)), and the Podman global options its create
    /// carried: it is started here with them, attached to its stdio.
    ///
    /// **Spawn asymmetry (M1 review):** for the bare stdio case `stdio_argv`
    /// returns just `(command, args)` and env/cwd are the spawner's job; for
    /// the isolated case env is already in the argv as `-e` flags and cwd is
    /// intentionally bare-only — so we apply `env`/`cwd` to the `Command` only
    /// when `!is_isolated()`.
    async fn handshake(
        &self,
        server: &McpServer,
        container: Option<(&str, &[String])>,
    ) -> Result<Handshake, String> {
        let handler = self.handler_for(server);
        let running = match server.transport {
            McpTransport::Stdio => {
                let (mut cmd, program) = match container {
                    Some((id, globals)) => {
                        let argv = server.container_start_argv(globals, id);
                        self.refuse_unpointed(&argv)?;
                        let mut cmd = tokio::process::Command::new("podman");
                        cmd.args(&argv);
                        crate::child::system_tool_tokio(&mut cmd);
                        (cmd, "podman".to_string())
                    }
                    None => {
                        // A bare server: the owner's own command, run as the
                        // owner wrote it.
                        let (program, args) = server.stdio_argv(&[]);
                        if program.trim().is_empty() {
                            return Err("stdio server has no command/container image".into());
                        }
                        let mut cmd = tokio::process::Command::new(&program);
                        cmd.args(&args);
                        // None of lmgw's descriptors, but its environment as
                        // the owner set it up. It dies with lmgw, however
                        // lmgw ends (forked on the lasting spawner thread
                        // below), and with its connect when that is dropped
                        // (rmcp kills it on a task, and the command kills on
                        // drop where that task never runs: a runtime shutting
                        // down). On unix it leads a process group of its own,
                        // and every one of those kills, and its own end, ends
                        // the group ([`group`]); what it started itself still
                        // outlives an lmgw killed outright, not yet tied.
                        crate::child::stdio_only(cmd.as_std_mut());
                        crate::child::spawner::die_with_parent(cmd.as_std_mut());
                        cmd.kill_on_drop(true);
                        (cmd, program)
                    }
                };
                if !server.is_isolated() {
                    // Bare subprocess: env + cwd are the spawner's responsibility.
                    if !server.env.is_empty() {
                        cmd.envs(server.env.iter().map(|(k, v)| (k.clone(), v.clone())));
                    }
                    if let Some(cwd) = server.cwd.as_deref().filter(|c| !c.trim().is_empty()) {
                        cmd.current_dir(cwd);
                    }
                }
                let spawning = |e: std::io::Error| format!("spawning `{program}`: {e}");
                let spawner = crate::child::spawner::Spawner::lasting().map_err(spawning)?;
                let wrap = match container {
                    #[cfg(unix)]
                    None => group::leading(cmd),
                    _ => process_wrap::tokio::CommandWrap::from(cmd),
                };
                let transport = spawner
                    .run(move || TokioChildProcess::new(wrap))
                    .await
                    .and_then(|spawned| spawned)
                    .map_err(spawning)?;
                handler
                    .serve(transport)
                    .await
                    .map_err(|e| format!("stdio handshake: {e}"))?
            }
            // rmcp 2.0 has no standalone legacy SSE client transport; the
            // streamable-HTTP client handles servers that reply with
            // `text/event-stream` too, so both `http` and `sse` route here.
            McpTransport::Http | McpTransport::Sse => {
                let url = server
                    .url
                    .as_deref()
                    .filter(|u| !u.trim().is_empty())
                    .ok_or_else(|| "http/sse server has no URL".to_string())?;
                let transport = build_http_transport(url, &self.dial_headers(server))?;
                handler
                    .serve(transport)
                    .await
                    .map_err(|e| format!("http handshake: {}", redirect::describe(&e)))?
            }
            McpTransport::Device => return Err(self.offline_words(server).await),
        };
        let tools = running
            .peer()
            .list_all_tools()
            .await
            .map_err(|e| format!("list_tools: {}", redirect::describe(&e)))?;
        Ok((running, tools))
    }

    /// Reconcile live connections against the snapshot published now (§9).
    /// Called after every `reload_snapshot()` and once on boot. Diff is the
    /// pure [`plan_reconcile`]; this method only performs the resulting IO.
    ///
    /// The snapshot is read inside the reconcile's task, never handed in by
    /// its caller: a reconcile of the snapshot a caller published, run after
    /// a newer one's (a key save's just after an MCP edit's), saw the edit's
    /// connect as a config change and restarted it into the older row.
    ///
    /// On a task of its own, which the caller waits for, as a Chat write
    /// runs to its end (`chat_live::to_its_end`): the reconcile after a
    /// reload runs inside the request that saved, and a client that hung up
    /// on it while a stop was slow used to cut it there, its stops and
    /// starts half done. It waits for its stops (each bounded by the
    /// server's `timeout_ms` and rmcp's wait for a child to end), not for the
    /// connects it begins: those run on tasks their entries own, so neither
    /// a save nor the boot waits for a handshake. A manager without a
    /// gateway (a unit test's) has no snapshot, and reconciles nothing.
    pub async fn reconcile(&self) {
        let Some(app) = self.app() else {
            return;
        };
        let reconcile = tokio::spawn(async move {
            let snap = app.snapshot();
            app.mcp.reconcile_now(&snap).await
        });
        if let Err(e) = reconcile.await {
            if e.is_panic() {
                std::panic::resume_unwind(e.into_panic());
            }
        }
    }
}

/// `handshake`, failed with the sentence that says so when `server`'s
/// `timeout_ms` passes first.
async fn bounded(
    server: &McpServer,
    handshake: impl std::future::Future<Output = Result<Handshake, String>>,
) -> Result<Handshake, String> {
    tokio::time::timeout(Duration::from_millis(server.timeout_ms), handshake)
        .await
        .unwrap_or_else(|_| {
            Err(format!(
                "no answer to the MCP handshake within {} ms (the server's timeout_ms)",
                server.timeout_ms
            ))
        })
}

/// How [`McpManager::settle`] settled a connect's outcome.
enum Settled {
    /// Stored as the entry's outcome: `Ready` (`ready`) or `Error`.
    Stored { ready: bool },
    /// Not stored: the claim was withdrawn. The session, if the connect
    /// made one, is the caller's to close.
    Withdrawn(Option<Connected>),
    /// The server's connection config changed while it connected: connect
    /// `server`, its current row, under `claim`, after closing `connected`.
    Changed {
        server: Box<McpServer>,
        claim: u64,
        connected: Option<Connected>,
    },
}

impl Settled {
    fn withdrawn(result: Result<Connected, String>) -> Self {
        Self::Withdrawn(result.ok())
    }
}

/// Build the streamable-HTTP client transport for a remote server, injecting
/// the per-server headers (§5). Confined here so the `http`/`rmcp` header types
/// never leak past the `mcp` boundary.
fn build_http_transport(
    url: &str,
    headers: &[(String, String)],
) -> Result<StreamableHttpClientTransport<reqwest::Client>, String> {
    use reqwest::header::{HeaderName, HeaderValue};
    let mut map: HashMap<HeaderName, HeaderValue> = HashMap::new();
    for (name, value) in headers {
        let hn = HeaderName::from_bytes(name.trim().as_bytes())
            .map_err(|e| format!("invalid header name `{name}`: {e}"))?;
        let hv = HeaderValue::from_str(value.trim())
            .map_err(|e| format!("invalid value for header `{name}`: {e}"))?;
        map.insert(hn, hv);
    }
    let config =
        StreamableHttpClientTransportConfig::with_uri(url.trim().to_string()).custom_headers(map);
    // The default client would decode gzip (the build has the feature on for
    // the hub's reads, find-a-model design D141); a server's stream stays as
    // it was. Its redirects stay on the server's origin, where its headers
    // belong ([`redirect`]).
    let client = reqwest::Client::builder()
        .no_gzip()
        .redirect(redirect::policy())
        .build()
        .map_err(|e| format!("building the MCP HTTP client: {e}"))?;
    Ok(StreamableHttpClientTransport::with_client(client, config))
}
