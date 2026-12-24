//! A save of an MCP server answers once the row is stored and served, not
//! when its connect ends (MCP gateway design §9): a bare stdio server's
//! handshake has no bound (`npx` installs inside it), and the create or
//! update that waited for it held the admin request for as long as the
//! server took. The connect runs on; its outcome is the server's status, as
//! a later connect failure's is. A Test still waits for its own result.

use std::time::{Duration, Instant};

use lmgw_core::ops::{self, McpServerPatch, RowWriter};
use lmgw_core::state::{AppState, SharedState};

use crate::support::mcp_stub::{held_stub, McpStub};

/// Longer than any test here runs: a connect held by the stub still waits
/// when the test ends.
const HANGS: u64 = 120_000;

/// How long a save may take here: far below [`HANGS`], so a save that
/// waited for its connect fails the test.
const PROMPT: Duration = Duration::from_secs(10);

/// The create of an autostart HTTP server at `stub` with `timeout_ms`.
fn create(stub: &McpStub, timeout_ms: u64) -> McpServerPatch {
    McpServerPatch {
        action: "create".into(),
        name: Some("slow".into()),
        transport: Some("http".into()),
        url: Some(stub.url.clone()),
        tool_prefix: Some("slow".into()),
        timeout_ms: Some(timeout_ms),
        autostart: Some(true),
        ..Default::default()
    }
}

async fn save(state: &SharedState, p: McpServerPatch) -> i64 {
    let saved = tokio::time::timeout(PROMPT, ops::mcp_server_set(state, p, RowWriter::Dashboard))
        .await
        .expect("the save answers without waiting for the connect")
        .unwrap();
    assert!(saved.ok, "{saved:?}");
    saved.id
}

/// MCP server `id`'s status and detail, `None` without an entry.
async fn status(state: &SharedState, id: i64) -> Option<(&'static str, Option<String>)> {
    state
        .mcp
        .status_view(id, &state.snapshot())
        .await
        .map(|v| (v.status, v.detail))
}

/// Until MCP server `id`'s status is `want`; fails after 15 s.
async fn until(state: &SharedState, id: i64, want: &str) -> Option<String> {
    let reached = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if let Some((s, detail)) = status(state, id).await {
                if s == want {
                    return detail;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    match reached {
        Ok(detail) => detail,
        Err(_) => panic!("never {want}: {:?}", status(state, id).await),
    }
}

/// A create whose server never answers its handshake answers at once, with
/// the row served; the server is `connecting` meanwhile.
#[tokio::test]
async fn a_create_answers_while_its_server_never_does() {
    let state = AppState::init_for_tests().await.unwrap();
    let stub = held_stub().await;
    let id = save(&state, create(&stub, HANGS)).await;
    assert!(state.snapshot().mcp_servers.contains_key(&id), "served");
    until(&state, id, "connecting").await;
}

/// A create whose server fails its handshake later answers before that,
/// and the failure reaches the server's status: `connecting`, then `error`
/// with the reason.
#[tokio::test]
async fn a_create_s_connect_failure_ends_in_the_status() {
    let state = AppState::init_for_tests().await.unwrap();
    let stub = held_stub().await;
    let started = Instant::now();
    let id = save(&state, create(&stub, 3_000)).await;
    assert!(
        started.elapsed() < Duration::from_millis(3_000),
        "the create waited for the handshake: {:?}",
        started.elapsed()
    );
    until(&state, id, "connecting").await;
    let detail = until(&state, id, "error").await;
    assert!(
        detail
            .as_deref()
            .is_some_and(|d| d.contains("no answer to the MCP handshake within 3000 ms")),
        "{detail:?}"
    );
}

/// An update that points a stopped server at one that never answers
/// answers at once too; its connect runs on.
#[tokio::test]
async fn an_update_answers_while_its_server_never_does() {
    let state = AppState::init_for_tests().await.unwrap();
    let stub = held_stub().await;
    let id = save(
        &state,
        McpServerPatch {
            enabled: Some(false),
            ..create(&stub, HANGS)
        },
    )
    .await;
    assert_eq!(status(&state, id).await.map(|s| s.0), None, "not started");

    save(
        &state,
        McpServerPatch {
            action: "enable".into(),
            id: Some(id),
            ..Default::default()
        },
    )
    .await;
    until(&state, id, "connecting").await;

    // An edit while it still connects answers as promptly.
    save(
        &state,
        McpServerPatch {
            action: "update".into(),
            id: Some(id),
            timeout_ms: Some(HANGS - 1),
            ..Default::default()
        },
    )
    .await;
}

/// A Test waits for its own connect: it answers with the handshake's
/// failure, once the server's `timeout_ms` passed.
#[tokio::test]
async fn a_test_waits_for_its_own_result() {
    let state = AppState::init_for_tests().await.unwrap();
    let stub = held_stub().await;
    let id = save(
        &state,
        McpServerPatch {
            autostart: Some(false),
            ..create(&stub, 1_500)
        },
    )
    .await;
    let started = Instant::now();
    let refused = ops::mcp_server_set(
        &state,
        McpServerPatch {
            action: "test".into(),
            id: Some(id),
            ..Default::default()
        },
        RowWriter::Dashboard,
    )
    .await
    .map_err(String::from)
    .unwrap_err();
    assert!(
        started.elapsed() >= Duration::from_millis(1_400),
        "the test answered before its connect ended: {:?}",
        started.elapsed()
    );
    assert!(
        refused.contains("no answer to the MCP handshake within 1500 ms"),
        "{refused}"
    );
}
