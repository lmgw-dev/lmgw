//! A bare stdio MCP server and what it starts itself, stopped together
//! (MCP gateway design §9): the shape of an `npx` server (`npx` → `sh -c`
//! → `node`), with a shell as the server and a `sleep` it backgrounds as
//! its own child. Each `sleep` has an argument no other process has, so
//! `/proc` finds it, and its being gone is no pid reuse.
//!
//! - A delete of a server still connecting, of a ready one whose shell
//!   ends on its stdin closing, and of a ready one whose shell waits for its
//!   child: the shell and its child are gone.
//! - The quit with such a server ready: the same, within its bound; and a
//!   quit whose close does not end within the bound returns at the bound,
//!   naming what was still open.

use std::time::{Duration, Instant};

use lmgw_core::config::McpTransport;
use lmgw_core::state::{AppState, SharedState};
use lmgw_core::store::{self, NewMcpServer};

use crate::mcp_lifecycle::{action, gone, running, save, until};
use crate::mcp_stdio::SH_SERVER;

/// The argument the `sleep` of server `n` of this test process runs with.
fn arg(n: u32) -> String {
    format!("300.33{n}{}", std::process::id())
}

/// Every process whose command line names `arg`: the shell that runs the
/// server and the `sleep` it started.
fn mentioning(arg: &str) -> Vec<u32> {
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let needle = arg.as_bytes();
    dir.flatten()
        .filter_map(|e| {
            let pid: u32 = e.file_name().to_str()?.parse().ok()?;
            let cmdline = std::fs::read(e.path().join("cmdline")).ok()?;
            cmdline
                .windows(needle.len())
                .any(|w| w == needle)
                .then_some(pid)
        })
        .collect()
}

/// A bare stdio server `name` that runs `/bin/sh -c script`, autostart.
fn shell(name: &str, script: String) -> NewMcpServer {
    NewMcpServer {
        name: name.into(),
        enabled: true,
        transport: McpTransport::Stdio,
        command: Some("/bin/sh".into()),
        args: vec!["-c".into(), script],
        env: vec![],
        cwd: None,
        container_image: None,
        extra_run_args: vec![],
        url: None,
        headers: vec![],
        tool_prefix: name.into(),
        timeout_ms: 60_000,
        autostart: true,
        idle_seconds: 0,
        allow_sampling: false,
        sampling_alias: None,
        agent_id: None,
    }
}

/// Store `row` and reload: its id, once its `sleep` runs, with that pid
/// and every pid that names `arg`.
async fn started(state: &SharedState, row: NewMcpServer, arg: &str) -> (i64, Vec<u32>) {
    let id = store::insert_mcp_server(&state.db, &row).await.unwrap();
    state.reload_snapshot().await.unwrap();
    running(arg).await;
    let all = mentioning(arg);
    assert_eq!(all.len(), 2, "the shell and its sleep: {all:?}");
    (id, all)
}

/// The shell's own child: a `sleep` it backgrounds, then `rest`.
fn with_child(arg: &str, rest: &str) -> String {
    format!("/usr/bin/sleep {arg} &\n{rest}")
}

#[tokio::test]
async fn a_delete_of_a_server_still_connecting_ends_what_it_started() {
    let state = AppState::init_for_tests().await.unwrap();
    let (id, all) = started(&state, shell("hang", with_child(&arg(1), "wait")), &arg(1)).await;
    until(&state, id, "connecting").await;

    save(&state, action("delete", id)).await;
    for pid in all {
        gone(pid).await;
    }
    assert!(mentioning(&arg(1)).is_empty());
}

#[tokio::test]
async fn a_delete_of_a_ready_server_whose_shell_ends_on_eof_ends_its_child() {
    let state = AppState::init_for_tests().await.unwrap();
    let (id, all) = started(
        &state,
        shell("eof", with_child(&arg(2), SH_SERVER)),
        &arg(2),
    )
    .await;
    until(&state, id, "ready").await;

    save(&state, action("delete", id)).await;
    for pid in all {
        gone(pid).await;
    }
}

#[tokio::test]
async fn a_delete_of_a_ready_server_whose_shell_waits_for_its_child_ends_both() {
    let state = AppState::init_for_tests().await.unwrap();
    let script = with_child(&arg(3), &format!("{SH_SERVER}\nwait\n"));
    let (id, all) = started(&state, shell("waits", script), &arg(3)).await;
    until(&state, id, "ready").await;

    save(&state, action("delete", id)).await;
    for pid in all {
        gone(pid).await;
    }
}

/// The quit with a ready server whose shell waits for its child: both are
/// gone when it returns, well within its bound.
#[tokio::test]
async fn the_quit_ends_a_ready_server_and_what_it_started() {
    let state = AppState::init_for_tests().await.unwrap();
    let script = with_child(&arg(4), &format!("{SH_SERVER}\nwait\n"));
    let (id, all) = started(&state, shell("quit", script), &arg(4)).await;
    until(&state, id, "ready").await;

    let begun = Instant::now();
    lmgw_core::runtime::lifecycle::shutdown(&state).await;
    assert!(
        begun.elapsed() < lmgw_core::runtime::lifecycle::SHUTDOWN_TIMEOUT,
        "{:?}",
        begun.elapsed()
    );
    for pid in all {
        gone(pid).await;
    }
}

/// A quit whose close of a session does not end within its bound returns
/// at the bound and names the server it left; the session goes as it is
/// let go of. The close here is an HTTP server's session `DELETE` that is
/// never answered (rmcp waits 5 s for it), under a 1 s bound.
#[tokio::test]
async fn a_quit_returns_at_its_bound_and_names_what_was_still_open() {
    let state = AppState::init_for_tests().await.unwrap();
    let url = deaf_to_delete().await;
    let id = store::insert_mcp_server(
        &state.db,
        &NewMcpServer {
            transport: McpTransport::Http,
            command: None,
            args: vec![],
            url: Some(url),
            ..shell("deaf", String::new())
        },
    )
    .await
    .unwrap();
    state.reload_snapshot().await.unwrap();
    until(&state, id, "ready").await;

    let (log, capturing) = crate::common::captured_log::capture_log();
    let begun = Instant::now();
    state.mcp.shutdown_within(Duration::from_secs(1)).await;
    let took = begun.elapsed();
    drop(capturing);
    assert!(
        (Duration::from_millis(950)..Duration::from_secs(3)).contains(&took),
        "{took:?}"
    );
    let text = log.text();
    assert!(
        text.contains("the MCP servers were still stopping after 1 s: 'deaf'."),
        "{text}"
    );
}

/// An HTTP MCP server with no tools whose session `DELETE` never answers.
async fn deaf_to_delete() -> String {
    use axum::response::IntoResponse;
    use serde_json::{json, Value};
    let post = |body: String| async move {
        let req: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        let Some(id) = req.get("id").cloned() else {
            return axum::http::StatusCode::ACCEPTED.into_response();
        };
        let result = match req.get("method").and_then(Value::as_str) {
            Some("initialize") => json!({
                "protocolVersion": req.pointer("/params/protocolVersion")
                    .cloned().unwrap_or(json!("2025-06-18")),
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "deaf", "version": "0"},
            }),
            Some("tools/list") => json!({"tools": []}),
            _ => json!({}),
        };
        (
            [
                ("content-type", "application/json"),
                ("mcp-session-id", "deaf-session"),
            ],
            json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string(),
        )
            .into_response()
    };
    let delete = || std::future::pending::<axum::http::StatusCode>();
    let app = axum::Router::new().route("/mcp", axum::routing::post(post).delete(delete));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}/mcp")
}
