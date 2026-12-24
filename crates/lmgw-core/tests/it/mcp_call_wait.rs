//! A tool call that needs a server still connecting (MCP gateway design
//! §9): it waits at most the server's `timeout_ms`, and then answers that
//! the server is still connecting, and for how long, while the connect
//! runs on; a delete or a disable while it waits frees it at once, saying
//! which; a client that hangs up while it waits still leaves its row in
//! Logs. Each server is a bare `sleep` that never answers its handshake,
//! found in `/proc` by an argument of its own.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use lmgw_core::agent::{ToolExecutor, ToolOutcome};
use lmgw_core::mcp::exec::McpExecutor;
use lmgw_core::ops::McpServerPatch;
use lmgw_core::proxy::RequestCtx;
use lmgw_core::state::{AppState, SharedState};
use serde_json::json;

use crate::mcp_lifecycle::{action, gone, hanging, running, save, until};

/// The argument the `sleep` of server `n` of this test process runs with.
fn arg(n: u32) -> String {
    format!("300.31{n}{}", std::process::id())
}

/// A lazy bare server `name` running `sleep arg`, its `timeout_ms` as given.
fn lazy(name: &str, arg: &str, timeout_ms: u64) -> McpServerPatch {
    McpServerPatch {
        autostart: Some(false),
        timeout_ms: Some(timeout_ms),
        ..hanging(name, arg)
    }
}

/// An executor that offers `name__tool` from server `id`, as a
/// `/v1/responses` run listed it.
fn executor(state: &SharedState, name: &str, id: i64) -> (McpExecutor, String) {
    let tool = format!("{name}__tool");
    let listed: HashMap<String, i64> = [(tool.clone(), id)].into_iter().collect();
    let exec = McpExecutor::new(state.clone(), RequestCtx::default()).with_listed(listed);
    (exec, tool)
}

fn text(o: &ToolOutcome) -> String {
    lmgw_core::ir::flatten_tool_result(&o.blocks).0
}

/// The `(status, error_kind, error_msg)` of the tool rows of `tool`, once
/// there are `n`.
async fn rows(state: &SharedState, tool: &str, n: usize) -> Vec<(i64, Option<String>, String)> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let rows: Vec<(i64, Option<String>, Option<String>)> = sqlx::query_as(
            "SELECT status, error_kind, error_msg FROM request_logs WHERE mcp_tool = ? ORDER BY id",
        )
        .bind(tool)
        .fetch_all(&state.db)
        .await
        .unwrap();
        if rows.len() >= n {
            return rows
                .into_iter()
                .map(|(s, k, m)| (s, k, m.unwrap_or_default()))
                .collect();
        }
        assert!(
            Instant::now() < deadline,
            "{} rows of {tool}, not {n}",
            rows.len()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The call waits the server's `timeout_ms` and answers that the server is
/// still connecting; the connect, and its process, run on; the call's row
/// says the same.
#[tokio::test]
async fn a_call_waits_its_timeout_ms_for_a_hanging_connect_and_says_so() {
    let state = AppState::init_for_tests().await.unwrap();
    let id = save(&state, lazy("waits", &arg(1), 1_000)).await;
    let (exec, tool) = executor(&state, "waits", id);

    let started = Instant::now();
    let outcome = exec.call(&tool, &json!({})).await;
    let waited = started.elapsed();
    assert!(
        (Duration::from_millis(950)..Duration::from_secs(4)).contains(&waited),
        "the call waited {waited:?}"
    );
    assert!(outcome.is_error);
    let said = text(&outcome);
    assert!(
        said.starts_with("server 'waits' is still connecting (")
            && said.contains(
                "s): the call waited 1000ms for it (its timeout_ms) and was not sent. The \
                 connect goes on: call again once it ends"
            ),
        "{said}"
    );
    // The connect runs on.
    let pid = running(&arg(1)).await;
    until(&state, id, "connecting").await;

    let rows = rows(&state, &tool, 1).await;
    assert_eq!(rows[0].0, 502);
    assert_eq!(rows[0].1.as_deref(), Some("tool_error"));
    assert_eq!(rows[0].2, said);

    save(&state, action("delete", id)).await;
    gone(pid).await;
}

/// A delete and a disable while calls wait for their servers free both at
/// once, each saying what happened, and their rows say it too.
#[tokio::test]
async fn a_delete_or_a_disable_frees_a_waiting_call_and_says_which() {
    let state = AppState::init_for_tests().await.unwrap();
    let gone_id = save(&state, lazy("deleted", &arg(2), 120_000)).await;
    let off_id = save(&state, lazy("off", &arg(3), 120_000)).await;
    let (deleted, deleted_tool) = executor(&state, "deleted", gone_id);
    let (off, off_tool) = executor(&state, "off", off_id);
    let deleted_call =
        tokio::spawn(async move { text(&deleted.call(&deleted_tool, &json!({})).await) });
    let off_call = tokio::spawn(async move { text(&off.call(&off_tool, &json!({})).await) });
    let (a, b) = (running(&arg(2)).await, running(&arg(3)).await);
    until(&state, gone_id, "connecting").await;
    until(&state, off_id, "connecting").await;

    let started = Instant::now();
    save(&state, action("delete", gone_id)).await;
    save(&state, action("disable", off_id)).await;
    let freed = |call: tokio::task::JoinHandle<String>| async move {
        tokio::time::timeout(Duration::from_secs(5), call)
            .await
            .expect("the call is freed at once")
            .unwrap()
    };
    let (deleted_said, off_said) = (freed(deleted_call).await, freed(off_call).await);
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(
        deleted_said,
        "server 'deleted' is not connected: it was deleted while the call waited for it to \
         connect, so the call was not sent"
    );
    assert_eq!(
        off_said,
        "server 'off' is not connected: it was switched off while the call waited for it to \
         connect, so the call was not sent"
    );
    gone(a).await;
    gone(b).await;
    assert_eq!(rows(&state, "deleted__tool", 1).await[0].2, deleted_said);
    assert_eq!(rows(&state, "off__tool", 1).await[0].2, off_said);
}

/// A call dropped while it waits (its client hung up) still leaves its
/// row: `499`, `client_disconnected`, saying the server was still
/// connecting; the connect runs on.
#[tokio::test]
async fn a_call_whose_client_hangs_up_while_it_waits_leaves_its_row() {
    let state = AppState::init_for_tests().await.unwrap();
    let id = save(&state, lazy("dropped", &arg(4), 120_000)).await;
    let (exec, tool) = executor(&state, "dropped", id);
    let call = tokio::spawn(async move {
        exec.call("dropped__tool", &json!({})).await;
    });
    let pid = running(&arg(4)).await;
    until(&state, id, "connecting").await;
    call.abort();
    let _ = call.await;

    let rows = rows(&state, &tool, 1).await;
    assert_eq!(
        rows,
        vec![(
            499,
            Some("client_disconnected".to_string()),
            "its client went away while MCP server 'dropped' was still connecting, so the call \
             was not sent"
                .to_string()
        )]
    );
    assert_eq!(
        lmgw_core::mcp::McpStatus::Connecting.as_str(),
        state
            .mcp
            .status_view(id, &state.snapshot())
            .await
            .unwrap()
            .status
    );
    save(&state, action("delete", id)).await;
    gone(pid).await;
}
