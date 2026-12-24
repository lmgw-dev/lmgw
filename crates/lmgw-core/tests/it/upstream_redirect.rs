//! The redirects the upstream client follows (`lmgw_core::redirect`'s
//! upstream rules): one on the request's own origin is followed as reqwest
//! followed it, with the body and the headers; one to another origin is not,
//! so an upstream's key header (`Authorization`, Anthropic's `x-api-key`,
//! Gemini's `x-goog-api-key`) and its `extra_headers` never reach it, and
//! the request fails as an upstream error that says where the redirect
//! pointed and what to set, on the wire and in the request's row, and so do
//! the upstream's Test and its model listing. An upload's redirect is never
//! followed, as its body is not sent twice, and says so in the same words.
//! The upgrade from `http` to `https` on the same host needs a TLS server
//! and is pinned on the policy itself (`redirect.rs`).

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use lmgw_core::config::{Protocol, UpstreamKind};
use lmgw_core::state::{AppState, SharedState};
use lmgw_core::store::{self, NewAlias, NewUpstream};
use serde_json::{json, Value};

use crate::common::{serve, Gw};

/// The row's key and its own extra header.
const KEY: &str = "sk-redirected";
const EXTRA: (&str, &str) = ("x-custom-key", "extra-secret");

/// What a server got: each request's path and headers.
type Seen = Arc<Mutex<Vec<(String, HeaderMap)>>>;

async fn listen(app: Router) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    addr
}

/// A server that keeps every request and answers it 404.
async fn recorder(seen: Seen) -> SocketAddr {
    listen(Router::new().fallback(move |uri: Uri, headers: HeaderMap| {
        let seen = seen.clone();
        async move {
            seen.lock().unwrap().push((uri.to_string(), headers));
            StatusCode::NOT_FOUND
        }
    }))
    .await
}

/// A server that answers every request with a 307 to the same path and
/// query on `to`.
async fn redirector(to: SocketAddr) -> SocketAddr {
    listen(Router::new().fallback(move |uri: Uri| async move {
        let path = uri.path_and_query().map(|p| p.as_str()).unwrap_or("/");
        (
            StatusCode::TEMPORARY_REDIRECT,
            [("location", format!("http://{to}{path}"))],
        )
            .into_response()
    }))
    .await
}

/// A gateway with alias `m` on an upstream of `protocol` at `base`, with
/// [`KEY`] and [`EXTRA`].
async fn gateway(base: &str, protocol: Protocol) -> (SharedState, Gw) {
    let state = AppState::init_for_tests().await.unwrap();
    let up = store::insert_upstream(
        &state.db,
        &NewUpstream {
            name: "moved".into(),
            protocol,
            kind: UpstreamKind::Generic,
            base_url: base.into(),
            api_key: Some(KEY.into()),
            extra_headers: vec![(EXTRA.0.into(), EXTRA.1.into())],
            timeout_ms: 5_000,
            enabled: true,
            expose_all: false,
            expose_prefix: String::new(),
            supports_responses: false,
            catalog_all_modalities: true,
        },
    )
    .await
    .unwrap();
    store::insert_alias(
        &state.db,
        &NewAlias {
            alias: "m".into(),
            upstream_id: up,
            upstream_model_id: "tgt".into(),
            param_overrides: Default::default(),
            enabled: true,
            capabilities_override: None,
            fallback: None,
        },
    )
    .await
    .unwrap();
    state.reload_snapshot().await.unwrap();
    let gw = serve(state.clone()).await;
    (state, gw)
}

/// A chat request on the client's route `route` (`/v1/chat/completions` or
/// `/v1/messages`): its status and body.
async fn chat(gw: &Gw, route: &str, stream: bool) -> (StatusCode, String) {
    let mut body = json!({
        "model": "m",
        "stream": stream,
        "messages": [{"role": "user", "content": "hi"}],
    });
    if route == "/v1/messages" {
        body["max_tokens"] = json!(16);
    }
    let resp = reqwest::Client::new()
        .post(format!("{gw}{route}"))
        .header("anthropic-version", "2023-06-01")
        .json(&body)
        .send()
        .await
        .unwrap();
    let status = StatusCode::from_u16(resp.status().as_u16()).unwrap();
    (status, resp.text().await.unwrap())
}

/// The error message of an error envelope in either shape.
fn message(body: &str) -> String {
    let v: Value = serde_json::from_str(body).unwrap_or_else(|_| panic!("not JSON: {body}"));
    v.pointer("/error/message")
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("no error message: {body}"))
        .to_string()
}

/// The `error_msg` of the gateway's chat rows, once there are `n`.
async fn row_errors(state: &SharedState, n: usize) -> Vec<String> {
    for _ in 0..500 {
        let rows: Vec<(Option<String>,)> = sqlx::query_as(
            "SELECT error_msg FROM request_logs WHERE requested_alias = 'm' ORDER BY id",
        )
        .fetch_all(&state.db)
        .await
        .unwrap();
        if rows.len() >= n {
            return rows.into_iter().map(|(e,)| e.unwrap_or_default()).collect();
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("fewer than {n} rows for 'm'");
}

/// A cross-origin redirect from an upstream of `protocol` (the client asks
/// on `route`): the other origin gets no request, whole or streamed, and the
/// client and the row are told where the redirect pointed and what to set.
async fn refused_for(protocol: Protocol, route: &str) {
    let elsewhere: Seen = Arc::default();
    let other = recorder(elsewhere.clone()).await;
    let front = redirector(other).await;
    let (state, gw) = gateway(&format!("http://{front}/v1"), protocol).await;
    for stream in [false, true] {
        let (status, body) = chat(&gw, route, stream).await;
        assert_eq!(
            status,
            StatusCode::BAD_GATEWAY,
            "{protocol:?} stream {stream}: {body}"
        );
        let msg = message(&body);
        assert!(msg.contains(&format!("http://{front}/")), "{msg}");
        assert!(msg.contains(&format!("to http://{other}/")), "{msg}");
        assert!(msg.contains("307"), "{msg}");
        assert!(
            msg.contains("not followed, as the upstream's key and headers would go there too"),
            "{msg}"
        );
        assert!(
            msg.contains(&format!(
                "set its base URL to the one it has with http://{other} in place of \
                 http://{front}"
            )),
            "{msg}"
        );
        if route == "/v1/messages" {
            let v: Value = serde_json::from_str(&body).unwrap();
            assert_eq!(v["type"], "error", "{body}");
        }
    }
    let rows = row_errors(&state, 2).await;
    for e in &rows {
        assert!(e.contains(&format!("to http://{other}/")), "{rows:?}");
        assert!(e.contains("set its base URL"), "{rows:?}");
    }
    let seen = elsewhere.lock().unwrap();
    assert!(
        seen.is_empty(),
        "the other origin was asked: {:?}",
        seen.iter().map(|(p, _)| p).collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn an_openai_compatible_upstreams_redirect_to_another_origin_is_refused() {
    refused_for(Protocol::OpenaiCompatible, "/v1/chat/completions").await;
}

#[tokio::test]
async fn an_anthropic_upstreams_redirect_to_another_origin_is_refused() {
    refused_for(Protocol::Anthropic, "/v1/messages").await;
}

#[tokio::test]
async fn a_gemini_upstreams_redirect_to_another_origin_is_refused() {
    refused_for(Protocol::Gemini, "/v1/chat/completions").await;
}

/// An OpenAI-compatible provider under `/new`: a chat completion, whole or
/// streamed, keeping the headers and body of every request.
fn provider(seen: Arc<Mutex<Vec<(HeaderMap, Value)>>>) -> axum::routing::MethodRouter {
    axum::routing::post(move |headers: HeaderMap, body: String| {
        let seen = seen.clone();
        async move {
            let body: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
            let stream = body["stream"] == true;
            seen.lock().unwrap().push((headers, body));
            let message = json!({"role": "assistant", "content": "ok"});
            let answer: Response = if stream {
                let chunk = json!({
                    "id": "c1", "object": "chat.completion.chunk", "created": 0, "model": "tgt",
                    "choices": [{"index": 0, "delta": message, "finish_reason": "stop"}],
                });
                (
                    [("content-type", "text/event-stream")],
                    format!("data: {chunk}\n\ndata: [DONE]\n\n"),
                )
                    .into_response()
            } else {
                axum::Json(json!({
                    "id": "c1", "object": "chat.completion", "created": 0, "model": "tgt",
                    "choices": [{"index": 0, "message": message, "finish_reason": "stop"}],
                    "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2},
                }))
                .into_response()
            };
            answer
        }
    })
}

/// A redirect on the upstream's own origin is followed as before, whole and
/// streamed, with the request's body, its key and its extra headers.
#[tokio::test]
async fn a_redirect_on_the_upstreams_own_origin_is_followed_with_its_headers() {
    let seen: Arc<Mutex<Vec<(HeaderMap, Value)>>> = Arc::default();
    let app = Router::new()
        .route("/new/chat/completions", provider(seen.clone()))
        .fallback(|uri: Uri| async move {
            let path = uri.path().strip_prefix("/old").unwrap_or("/nowhere");
            (
                StatusCode::TEMPORARY_REDIRECT,
                [("location", format!("/new{path}"))],
            )
                .into_response()
        });
    let addr = listen(app).await;
    let (_state, gw) = gateway(&format!("http://{addr}/old"), Protocol::OpenaiCompatible).await;
    for stream in [false, true] {
        let (status, body) = chat(&gw, "/v1/chat/completions", stream).await;
        assert_eq!(status, StatusCode::OK, "stream {stream}: {body}");
        assert!(body.contains("ok"), "{body}");
    }
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2, "{seen:?}");
    for (headers, body) in seen.iter() {
        assert_eq!(body["model"], "tgt", "{body}");
        assert_eq!(
            headers.get("authorization").unwrap(),
            &format!("Bearer {KEY}"),
            "{headers:?}"
        );
        assert_eq!(headers.get(EXTRA.0).unwrap(), EXTRA.1, "{headers:?}");
    }
}

/// The id of the gateway's one upstream row.
async fn row_id(state: &SharedState) -> i64 {
    sqlx::query_scalar("SELECT id FROM upstreams WHERE name = 'moved'")
        .fetch_one(&state.db)
        .await
        .unwrap()
}

/// `text` says the redirect from `front` to `other` was refused, and the
/// base URL that would reach the upstream there.
fn says_where(text: &str, front: SocketAddr, other: SocketAddr) {
    assert!(text.contains(&format!("to http://{other}/")), "{text}");
    assert!(
        text.contains("not followed, as the upstream's key and headers would go there too"),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "set its base URL to the one it has with http://{other} in place of \
             http://{front}"
        )),
        "{text}"
    );
}

/// The upstream's Test and its model listing read the catalog through the
/// same client: a redirect to another origin is refused there too, in the
/// same words, for every protocol's listing.
#[tokio::test]
async fn the_upstreams_test_and_model_listing_say_where_a_refused_redirect_pointed() {
    for protocol in [
        Protocol::OpenaiCompatible,
        Protocol::Anthropic,
        Protocol::Gemini,
    ] {
        let elsewhere: Seen = Arc::default();
        let other = recorder(elsewhere.clone()).await;
        let front = redirector(other).await;
        let (state, gw) = gateway(&format!("http://{front}/v1"), protocol).await;
        let id = row_id(&state).await;

        let resp = gw
            .client()
            .post(format!("{gw}/api/op/upstream_test"))
            .json(&json!({"id": id}))
            .send()
            .await
            .unwrap();
        let (status, body) = (resp.status(), resp.text().await.unwrap());
        assert_ne!(status, StatusCode::OK, "{protocol:?}: {body}");
        says_where(&body, front, other);

        let resp = gw
            .client()
            .get(format!("{gw}/api/upstream-models?id={id}"))
            .send()
            .await
            .unwrap();
        let (status, body) = (resp.status(), resp.text().await.unwrap());
        assert_ne!(status, StatusCode::OK, "{protocol:?}: {body}");
        says_where(&body, front, other);

        let seen = elsewhere.lock().unwrap();
        assert!(
            seen.is_empty(),
            "{protocol:?}: the other origin was asked: {:?}",
            seen.iter().map(|(p, _)| p).collect::<Vec<_>>()
        );
    }
}

/// A transcription upload on `m`: its status and error message.
async fn transcribe(gw: &Gw) -> (StatusCode, String) {
    let form = reqwest::multipart::Form::new().text("model", "m").part(
        "file",
        reqwest::multipart::Part::bytes(vec![0u8; 64])
            .file_name("clip.wav")
            .mime_str("audio/wav")
            .unwrap(),
    );
    let resp = gw
        .client()
        .post(format!("{gw}/v1/audio/transcriptions"))
        .multipart(form)
        .send()
        .await
        .unwrap();
    let status = StatusCode::from_u16(resp.status().as_u16()).unwrap();
    (status, message(&resp.text().await.unwrap()))
}

/// An upload's body is a stream that is not sent twice, so its redirect is
/// handed back unjudged, to another origin or on the upstream's own: it
/// fails as an upstream error that says where it pointed and what to set,
/// and its target gets no request.
#[tokio::test]
async fn an_uploads_redirect_says_where_it_pointed_and_what_to_set() {
    let elsewhere: Seen = Arc::default();
    let other = recorder(elsewhere.clone()).await;
    let front = redirector(other).await;
    let (_state, gw) = gateway(&format!("http://{front}/v1"), Protocol::OpenaiCompatible).await;
    let (status, msg) = transcribe(&gw).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{msg}");
    assert!(
        msg.contains(&format!(
            "http://{front}/v1/audio/transcriptions redirected (307 Temporary Redirect) to \
             http://{other}/v1/audio/transcriptions"
        )),
        "{msg}"
    );
    assert!(
        msg.contains("the request's body is a file upload, which is not sent twice"),
        "{msg}"
    );
    assert!(
        msg.contains(&format!(
            "set its base URL to the one it has with http://{other} in place of \
             http://{front}"
        )),
        "{msg}"
    );
    assert!(elsewhere.lock().unwrap().is_empty());

    // On the upstream's own origin, under another path.
    let seen: Seen = Arc::default();
    let kept = seen.clone();
    let app = Router::new()
        .route(
            "/new/audio/transcriptions",
            axum::routing::post(move |uri: Uri, headers: HeaderMap| {
                let kept = kept.clone();
                async move {
                    kept.lock().unwrap().push((uri.to_string(), headers));
                    StatusCode::NOT_FOUND
                }
            }),
        )
        .fallback(|uri: Uri| async move {
            let path = uri.path().strip_prefix("/old").unwrap_or("/nowhere");
            (
                StatusCode::TEMPORARY_REDIRECT,
                [("location", format!("/new{path}"))],
            )
                .into_response()
        });
    let addr = listen(app).await;
    let (_state, gw) = gateway(&format!("http://{addr}/old"), Protocol::OpenaiCompatible).await;
    let (status, msg) = transcribe(&gw).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{msg}");
    assert!(
        msg.contains(&format!("to http://{addr}/new/audio/transcriptions")),
        "{msg}"
    );
    assert!(
        msg.contains(&format!(
            "if the upstream lives there, set its base URL to its address on http://{addr}"
        )),
        "{msg}"
    );
    assert!(seen.lock().unwrap().is_empty());
}
