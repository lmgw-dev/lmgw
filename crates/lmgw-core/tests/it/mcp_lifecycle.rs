//! A bare stdio MCP server whose handshake never ends (MCP gateway design
//! §9): its connect is owned by its conn entry, and whatever ends the entry
//! ends the process. Each server here is a real `sleep` with an argument of
//! its own, found and watched in `/proc`.
//!
//! - A delete, a disable or an edit while it connects kills it; an edit
//!   starts the new config, and two quick edits end on the last one.
//! - The shutdown kills it.
//! - A boot with such a server enabled binds and answers, and its own
//!   reconcile starts the server.
//! - A `tools/list` waits for it once, within the lazy-list budget from its
//!   connect's start, and not again.
//! - A connect that panics ends `error` with its reason.
//! - A caller holding an older row connects the row published now.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lmgw_core::config::McpTransport;
use lmgw_core::erased::Erased;
use lmgw_core::ops::{self, McpServerPatch, RowWriter};
use lmgw_core::runtime::registry::{CmdOutput, CommandRunner};
use lmgw_core::state::{AppState, SharedState};
use lmgw_core::store::{self, NewMcpServer};
use lmgw_core::vram::nvml::NoTelemetry;

use crate::mcp_reconcile::begin_none;

/// The argument the `sleep` of server `n` of this test process runs with:
/// a number of seconds no other process on the machine sleeps.
fn arg(n: u32) -> String {
    format!("300.29{n}{}", std::process::id())
}

/// The processes running `sleep arg`.
pub(crate) fn pids(arg: &str) -> Vec<u32> {
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    dir.flatten()
        .filter_map(|e| {
            let pid: u32 = e.file_name().to_str()?.parse().ok()?;
            let cmdline = std::fs::read(e.path().join("cmdline")).ok()?;
            let mut words = cmdline.split(|b| *b == 0);
            let program = words.next()?;
            (program.ends_with(b"sleep") && words.next() == Some(arg.as_bytes())).then_some(pid)
        })
        .collect()
}

/// The one process running `sleep arg`, once it runs; fails after 15 s.
pub(crate) async fn running(arg: &str) -> u32 {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        match pids(arg).as_slice() {
            [pid] => return *pid,
            [] if Instant::now() < deadline => {}
            found => panic!("sleep {arg}: {found:?}"),
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Until `/proc/<pid>` is gone (killed and reaped); fails after 10 s.
pub(crate) async fn gone(pid: u32) {
    let path = format!("/proc/{pid}");
    let deadline = Instant::now() + Duration::from_secs(10);
    while std::path::Path::new(&path).exists() {
        assert!(Instant::now() < deadline, "process {pid} is still there");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// MCP server `id`'s status and detail, `None` without an entry.
pub(crate) async fn status(state: &SharedState, id: i64) -> Option<(&'static str, Option<String>)> {
    state
        .mcp
        .status_view(id, &state.snapshot())
        .await
        .map(|v| (v.status, v.detail))
}

/// Until MCP server `id`'s status is `want`; its detail. Fails after 15 s.
pub(crate) async fn until(state: &SharedState, id: i64, want: &str) -> Option<String> {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some((s, detail)) = status(state, id).await {
            if s == want {
                return detail;
            }
        }
        assert!(
            Instant::now() < deadline,
            "never {want}: {:?}",
            status(state, id).await
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

pub(crate) async fn save(state: &SharedState, p: McpServerPatch) -> i64 {
    let saved = tokio::time::timeout(
        Duration::from_secs(10),
        ops::mcp_server_set(state, p, RowWriter::Dashboard),
    )
    .await
    .expect("the save answers without waiting for the connect")
    .map_err(String::from)
    .unwrap();
    assert!(saved.ok, "{saved:?}");
    saved.id
}

/// The create of an autostart bare stdio server that runs `sleep arg`.
pub(crate) fn hanging(name: &str, arg: &str) -> McpServerPatch {
    McpServerPatch {
        action: "create".into(),
        name: Some(name.into()),
        transport: Some("stdio".into()),
        command: Some("/usr/bin/sleep".into()),
        args: Some(arg.into()),
        tool_prefix: Some(name.into()),
        autostart: Some(true),
        ..Default::default()
    }
}

pub(crate) fn action(action: &str, id: i64) -> McpServerPatch {
    McpServerPatch {
        action: action.into(),
        id: Some(id),
        ..Default::default()
    }
}

pub(crate) fn edit(id: i64, arg: &str) -> McpServerPatch {
    McpServerPatch {
        args: Some(arg.into()),
        ..action("update", id)
    }
}

/// A delete while the handshake hangs kills the process and drops the
/// entry.
#[tokio::test]
async fn a_delete_kills_the_process_of_a_server_still_connecting() {
    let state = AppState::init_for_tests().await.unwrap();
    let id = save(&state, hanging("hang", &arg(1))).await;
    let pid = running(&arg(1)).await;
    until(&state, id, "connecting").await;

    save(&state, action("delete", id)).await;
    gone(pid).await;
    assert_eq!(
        status(&state, id).await,
        None,
        "the entry went with the row"
    );
}

/// A disable while the handshake hangs kills the process, and the row
/// reads `stopped`, not `connecting`.
#[tokio::test]
async fn a_disable_kills_the_process_and_the_row_reads_stopped() {
    let state = AppState::init_for_tests().await.unwrap();
    let id = save(&state, hanging("hang", &arg(2))).await;
    let pid = running(&arg(2)).await;

    save(&state, action("disable", id)).await;
    gone(pid).await;
    until(&state, id, "stopped").await;
    // And it stays so: a reconcile and the status tick, which are what
    // begin connects on their own, begin none.
    begin_none(&state).await;
    assert_eq!(status(&state, id).await.map(|s| s.0), Some("stopped"));
    assert!(pids(&arg(2)).is_empty());
}

/// An edit while the handshake hangs kills the old process and starts the
/// new config; two quick edits end on the last one, with no process of the
/// one between left.
#[tokio::test]
async fn an_edit_replaces_the_process_and_two_quick_edits_end_on_the_last() {
    let state = AppState::init_for_tests().await.unwrap();
    let id = save(&state, hanging("hang", &arg(3))).await;
    let old = running(&arg(3)).await;

    save(&state, edit(id, &arg(4))).await;
    gone(old).await;
    let new = running(&arg(4)).await;
    until(&state, id, "connecting").await;

    // Two saves back to back, each reconciling on a task of its own.
    save(&state, edit(id, &arg(5))).await;
    save(&state, edit(id, &arg(6))).await;
    gone(new).await;
    let last = running(&arg(6)).await;
    until(&state, id, "connecting").await;
    // Whatever ran the config between is gone too, and stays gone: a
    // reconcile and the tick begin no connect.
    begin_none(&state).await;
    assert!(pids(&arg(5)).is_empty(), "{:?}", pids(&arg(5)));
    assert_eq!(pids(&arg(6)), [last]);

    save(&state, action("delete", id)).await;
    gone(last).await;
}

/// The shutdown kills the process of a server still connecting, and no
/// connect begins after it.
#[tokio::test]
async fn the_shutdown_kills_the_process_of_a_server_still_connecting() {
    let state = AppState::init_for_tests().await.unwrap();
    let id = save(&state, hanging("hang", &arg(7))).await;
    let pid = running(&arg(7)).await;

    tokio::time::timeout(
        Duration::from_secs(10),
        lmgw_core::runtime::lifecycle::shutdown(&state),
    )
    .await
    .expect("the shutdown does not wait for the handshake");
    gone(pid).await;
    assert_eq!(status(&state, id).await.map(|s| s.0), Some("stopped"));

    // A list, a reload or the tick after it begins no connect.
    let claims = state.mcp.claims_for_tests();
    let _ = state.mcp.list_tools(&state.snapshot()).await;
    state.reload_snapshot().await.unwrap();
    assert_eq!(state.mcp.claims_for_tests(), claims);
    begin_none(&state).await;
    assert!(pids(&arg(7)).is_empty());
}

/// The first `tools/list` waits for a server that never answers within the
/// lazy-list budget from its connect's start; the next one does not wait
/// for it again, and neither names a tool of it.
#[tokio::test]
async fn a_tools_list_waits_for_a_hanging_server_once() {
    let state = AppState::init_for_tests().await.unwrap();
    let id = save(
        &state,
        McpServerPatch {
            autostart: Some(false),
            ..hanging("lazy", &arg(8))
        },
    )
    .await;
    assert!(pids(&arg(8)).is_empty(), "a lazy server waits for a list");

    let started = Instant::now();
    let first = state.mcp.list_tools(&state.snapshot()).await;
    let waited = started.elapsed();
    assert!(
        (Duration::from_secs(9)..Duration::from_secs(13)).contains(&waited),
        "the first list waits the budget: {waited:?}"
    );
    assert!(first.tools.is_empty());
    let pid = running(&arg(8)).await;
    assert_eq!(status(&state, id).await.map(|s| s.0), Some("connecting"));

    let started = Instant::now();
    let next = state.mcp.list_tools(&state.snapshot()).await;
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "the next list waited again: {:?}",
        started.elapsed()
    );
    assert!(next.tools.is_empty());
    assert_eq!(pids(&arg(8)), [pid], "no second process");

    save(&state, action("delete", id)).await;
    gone(pid).await;
}

/// A caller holding an older row of a lazy server (a call's snapshot, the
/// status tick's) begins a connect of the row published now: an edit's
/// arguments, not the ones it read. It used to claim the entry with its
/// own row and start the old command, which then ran while the row showed
/// the new one, until a later reconcile.
#[tokio::test]
async fn a_caller_with_an_older_row_connects_the_row_published_now() {
    let state = AppState::init_for_tests().await.unwrap();
    let lazy = McpServerPatch {
        autostart: Some(false),
        ..hanging("lazy", &arg(30))
    };
    let id = save(&state, lazy).await;
    let old_row = state.snapshot().mcp_servers.get(&id).cloned().unwrap();

    save(&state, edit(id, &arg(40))).await;
    // The edit's reconcile starts nothing: the server is lazy.
    state.reconcile_mcp().await;
    assert!(pids(&arg(30)).is_empty() && pids(&arg(40)).is_empty());

    state.mcp.begin_start_for_tests(&old_row).await;
    let pid = running(&arg(40)).await;
    assert!(pids(&arg(30)).is_empty(), "{:?}", pids(&arg(30)));
    until(&state, id, "connecting").await;

    save(&state, action("delete", id)).await;
    gone(pid).await;
}

/// A connect that panics leaves the row `error` with the reason, not
/// `connecting`; the save that began it answered as ever.
#[tokio::test]
async fn a_connect_that_panics_ends_in_error_with_its_reason() {
    let state = AppState::init_for_tests().await.unwrap();
    let id = save(
        &state,
        McpServerPatch {
            enabled: Some(false),
            ..hanging("boom", &arg(9))
        },
    )
    .await;
    state.mcp.panic_connects_for_tests(id);
    save(&state, action("enable", id)).await;
    let detail = until(&state, id, "error").await;
    assert!(
        detail.as_deref().is_some_and(|d| d.contains("a panic")),
        "{detail:?}"
    );
    assert!(pids(&arg(9)).is_empty(), "the panic came before the spawn");
}

/// A podman with nothing in it, for the boot's passes.
#[derive(Default)]
struct EmptyPodman {
    calls: Mutex<Vec<Vec<String>>>,
}

impl CommandRunner for EmptyPodman {
    fn run<'a>(
        &'a self,
        _program: &'a str,
        args: &'a [String],
    ) -> Erased<'a, std::io::Result<CmdOutput>> {
        Box::pin(async move {
            self.calls.lock().unwrap().push(args.to_vec());
            let stdout = if args.first().map(String::as_str) == Some("ps") {
                "[]".to_string()
            } else {
                String::new()
            };
            Ok(CmdOutput {
                status: 0,
                stdout,
                stderr: String::new(),
            })
        })
    }
}

/// A boot whose data dir has an enabled autostart server that never
/// answers: `init` returns without connecting it, the server binds and
/// answers `/v1/models` at once, the boot's own reconcile starts the
/// process, and the quit's teardown kills it.
#[tokio::test]
async fn a_boot_with_a_hanging_server_binds_and_answers() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().to_path_buf();
    {
        let db = store::open(&data.join("lmgw.sqlite")).await.unwrap();
        let mut s = store::load_snapshot(&db).await.unwrap().settings;
        s.builds_dir = Some(data.join("builds").display().to_string());
        s.container_prefix = format!("lmgw-it-mcplife-{}", std::process::id());
        store::save_settings(&db, &s).await.unwrap();
        store::insert_mcp_server(
            &db,
            &NewMcpServer {
                name: "hang".into(),
                enabled: true,
                transport: McpTransport::Stdio,
                command: Some("/usr/bin/sleep".into()),
                args: vec![arg(10)],
                env: vec![],
                cwd: None,
                container_image: None,
                extra_run_args: vec![],
                url: None,
                headers: vec![],
                tool_prefix: "hang".into(),
                timeout_ms: 60_000,
                autostart: true,
                idle_seconds: 0,
                allow_sampling: false,
                sampling_alias: None,
                agent_id: None,
            },
        )
        .await
        .unwrap();
        db.close().await;
    }

    let state = tokio::time::timeout(
        Duration::from_secs(30),
        AppState::init_with_host(
            data.clone(),
            true,
            Arc::new(EmptyPodman::default()),
            Arc::new(NoTelemetry("test: no GPU".into())),
            Arc::new(lmgw_machine::fake::FakeFacts::new()),
        ),
    )
    .await
    .expect("init does not wait for an MCP handshake")
    .unwrap();
    assert!(pids(&arg(10)).is_empty(), "init connects nothing");

    let listener = lmgw_core::server::bind(&state, "127.0.0.1:0".parse().unwrap())
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let served = tokio::spawn(lmgw_core::server::serve(
        state.clone(),
        listener,
        async {
            let _ = stopped.await;
        },
        None,
    ));
    let started = Instant::now();
    let models = reqwest::get(format!("http://{addr}/v1/models"))
        .await
        .unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(models.status(), 200);
    let pid = running(&arg(10)).await;

    stop.send(()).unwrap();
    served.await.unwrap().unwrap();
    lmgw_core::runtime::lifecycle::shutdown(&state).await;
    gone(pid).await;
}
