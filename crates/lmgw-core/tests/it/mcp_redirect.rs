//! The redirects an HTTP MCP server's client follows (MCP gateway design
//! §13): a 307 or 308 on the server's own origin, with the row's headers; a
//! redirect to another origin is not followed, so the headers never reach
//! it, and the connect fails with an error that names the redirect; a
//! redirect that would turn the POST into a GET is not followed either. A
//! redirect after the handshake (a tool call, a task-augmented one, a
//! resources/read) fails that request with the same words.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, post};
use axum::Router;
use lmgw_core::config::{McpServer, McpTransport};
use lmgw_core::state::{AppState, SharedState};
use lmgw_core::store::{self, NewMcpServer};
use serde_json::{json, Value};

/// The header the row carries, and its value.
const KEY: (&str, &str) = ("x-api-key", "example-secret");

/// The headers of every request an MCP endpoint got.
type Seen = Arc<Mutex<Vec<HeaderMap>>>;

/// An MCP endpoint with one tool that keeps the headers of every request.
fn mcp_endpoint(seen: Seen) -> axum::routing::MethodRouter {
    post(move |headers: HeaderMap, body: String| {
        let seen = seen.clone();
        async move { answer(&seen, headers, &body) }
    })
}

fn answer(seen: &Seen, headers: HeaderMap, body: &str) -> Response {
    seen.lock().unwrap().push(headers);
    let req: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let Some(id) = req.get("id").cloned() else {
        return StatusCode::ACCEPTED.into_response();
    };
    let result = match req["method"].as_str().unwrap_or("") {
        "initialize" => json!({
            "protocolVersion": req.pointer("/params/protocolVersion")
                .cloned().unwrap_or(json!("2025-06-18")),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "redirect-target", "version": "0.1.0"},
        }),
        "tools/list" => json!({"tools": [{
            "name": "echo",
            "description": "echo the input",
            "inputSchema": {"type": "object"},
        }]}),
        _ => json!({}),
    };
    (
        StatusCode::OK,
        [
            ("content-type", "application/json"),
            ("mcp-session-id", "redirect-session"),
        ],
        json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string(),
    )
        .into_response()
}

/// A route that answers every method with `status` and `Location: to`.
fn redirecting(status: StatusCode, to: String) -> axum::routing::MethodRouter {
    any(move || {
        let to = to.clone();
        async move { (status, [("location", to)]).into_response() }
    })
}

async fn serve(app: Router) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    addr
}

/// A state with one HTTP server row at `url` carrying [`KEY`], and the row.
async fn registered(url: &str) -> (SharedState, McpServer) {
    registered_as(url, false).await
}

/// [`registered`], connected at once with `autostart`.
async fn registered_as(url: &str, autostart: bool) -> (SharedState, McpServer) {
    let state = AppState::init_for_tests().await.unwrap();
    store::insert_mcp_server(
        &state.db,
        &NewMcpServer {
            name: "redirected".into(),
            enabled: true,
            transport: McpTransport::Http,
            command: None,
            args: vec![],
            env: vec![],
            cwd: None,
            container_image: None,
            extra_run_args: vec![],
            url: Some(url.into()),
            headers: vec![(KEY.0.into(), KEY.1.into())],
            tool_prefix: "r".into(),
            timeout_ms: 10_000,
            autostart,
            idle_seconds: 300,
            allow_sampling: false,
            sampling_alias: None,
            agent_id: None,
        },
    )
    .await
    .unwrap();
    state.reload_snapshot().await.unwrap();
    let server = state
        .snapshot()
        .mcp_servers
        .values()
        .next()
        .unwrap()
        .clone();
    (state, server)
}

#[tokio::test]
async fn a_redirect_to_another_origin_gets_no_headers_and_fails_the_connect() {
    let elsewhere: Seen = Arc::default();
    let other = serve(Router::new().route("/mcp", mcp_endpoint(elsewhere.clone()))).await;
    let target = format!("http://{other}/mcp");
    let front = serve(Router::new().route(
        "/mcp",
        redirecting(StatusCode::TEMPORARY_REDIRECT, target.clone()),
    ))
    .await;
    let (state, server) = registered(&format!("http://{front}/mcp")).await;

    let err = state.mcp.test_connection(&server).await.unwrap_err();
    assert!(
        elsewhere.lock().unwrap().is_empty(),
        "the other origin was asked"
    );
    assert!(err.contains(&target), "{err}");
    assert!(err.contains("307"), "{err}");
    assert!(err.contains("another scheme, host or port"), "{err}");
}

#[tokio::test]
async fn a_307_on_the_same_origin_is_followed_with_the_headers() {
    let seen: Seen = Arc::default();
    let app = Router::new()
        .route("/mcp", mcp_endpoint(seen.clone()))
        .route(
            "/old",
            redirecting(StatusCode::TEMPORARY_REDIRECT, "/mcp".into()),
        );
    let addr = serve(app).await;
    let (state, server) = registered(&format!("http://{addr}/old")).await;

    assert_eq!(state.mcp.test_connection(&server).await, Ok(1));
    let seen = seen.lock().unwrap();
    assert!(!seen.is_empty());
    for headers in seen.iter() {
        assert_eq!(headers.get(KEY.0).unwrap(), KEY.1, "{headers:?}");
    }
}

#[tokio::test]
async fn a_redirect_that_turns_the_post_into_a_get_is_not_followed() {
    let seen: Seen = Arc::default();
    let app = Router::new()
        .route("/mcp", mcp_endpoint(seen.clone()))
        .route("/old", redirecting(StatusCode::FOUND, "/mcp".into()));
    let addr = serve(app).await;
    let (state, server) = registered(&format!("http://{addr}/old")).await;

    let err = state.mcp.test_connection(&server).await.unwrap_err();
    assert!(seen.lock().unwrap().is_empty(), "the redirect was followed");
    assert!(err.contains("302"), "{err}");
    assert!(err.contains(&format!("http://{addr}/mcp")), "{err}");
}

/// An MCP endpoint that answers the handshake and the listings itself, with
/// a plain tool `echo`, a tool `build` that requires a task and a resource
/// `file:///a.txt`, and answers `tools/call` and `resources/read` with a 307
/// to `to`.
fn redirecting_after_the_handshake(seen: Seen, to: String) -> axum::routing::MethodRouter {
    post(move |headers: HeaderMap, body: String| {
        let (seen, to) = (seen.clone(), to.clone());
        async move {
            let req: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
            let method = req["method"].as_str().unwrap_or("");
            if matches!(method, "tools/call" | "resources/read") {
                return (StatusCode::TEMPORARY_REDIRECT, [("location", to)]).into_response();
            }
            seen.lock().unwrap().push(headers);
            let Some(id) = req.get("id").cloned() else {
                return StatusCode::ACCEPTED.into_response();
            };
            let result = match method {
                "initialize" => json!({
                    "protocolVersion": req.pointer("/params/protocolVersion")
                        .cloned().unwrap_or(json!("2025-11-25")),
                    "capabilities": {
                        "tools": {},
                        "resources": {},
                        "tasks": {"requests": {"tools": {"call": {}}}},
                    },
                    "serverInfo": {"name": "redirect-later", "version": "0.1.0"},
                }),
                "tools/list" => json!({"tools": [
                    {"name": "echo", "description": "echo", "inputSchema": {"type": "object"}},
                    {"name": "build", "description": "build", "inputSchema": {"type": "object"},
                     "execution": {"taskSupport": "required"}},
                ]}),
                "resources/list" => json!({"resources": [
                    {"uri": "file:///a.txt", "name": "a"},
                ]}),
                "resources/templates/list" => json!({"resourceTemplates": []}),
                _ => json!({}),
            };
            (
                StatusCode::OK,
                [
                    ("content-type", "application/json"),
                    ("mcp-session-id", "redirect-later-session"),
                ],
                json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string(),
            )
                .into_response()
        }
    })
}

/// A server whose handshake went through and whose calls and reads then
/// redirect to another origin, connected: its state, the other origin's
/// requests and the redirect's target.
async fn connected_then_redirecting() -> (SharedState, Seen, String) {
    let elsewhere: Seen = Arc::default();
    let other = serve(Router::new().route("/mcp", mcp_endpoint(elsewhere.clone()))).await;
    let target = format!("http://{other}/mcp");
    let front = serve(Router::new().route(
        "/mcp",
        redirecting_after_the_handshake(Arc::default(), target.clone()),
    ))
    .await;
    let (state, _) = registered_as(&format!("http://{front}/mcp"), true).await;
    state.mcp.reconcile().await;
    crate::common::patience::within("the server connected", async {
        loop {
            let agg = state.mcp.aggregate(&state.snapshot()).await;
            if agg.reverse.contains_key("r__echo") && agg.reverse.contains_key("r__build") {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await;
    (state, elsewhere, target)
}

fn assert_refused(err: &str, target: &str) {
    assert!(err.contains(target), "{err}");
    assert!(err.contains("307"), "{err}");
    assert!(err.contains("another scheme, host or port"), "{err}");
    assert!(err.contains("set its URL to"), "{err}");
}

#[tokio::test]
async fn a_redirect_of_a_tool_call_after_the_handshake_names_its_target() {
    let (state, elsewhere, target) = connected_then_redirecting().await;
    let from = lmgw_core::mcp::host::CallFrom::gateway();
    for tool in ["r__echo", "r__build"] {
        let err = state
            .mcp
            .call(&state.snapshot(), tool, None, &from)
            .await
            .map(|_| ())
            .unwrap_err()
            .to_string();
        assert_refused(&err, &target);
    }
    assert!(
        elsewhere.lock().unwrap().is_empty(),
        "the other origin was asked"
    );
}

#[tokio::test]
async fn a_redirect_of_a_resource_read_names_its_target() {
    let (state, elsewhere, target) = connected_then_redirecting().await;
    let err = state
        .mcp
        .read_resource(
            &state.snapshot(),
            "file://r__/a.txt",
            &lmgw_core::mcp::scope::ToolScope::gateway(),
            &lmgw_core::mcp::host::CallFrom::gateway(),
        )
        .await
        .unwrap_err()
        .to_string();
    assert_refused(&err, &target);
    assert!(
        elsewhere.lock().unwrap().is_empty(),
        "the other origin was asked"
    );
}
