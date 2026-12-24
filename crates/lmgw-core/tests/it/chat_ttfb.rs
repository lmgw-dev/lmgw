//! A request row's time to first byte is the time to the answer's first
//! text, refusal or tool call, on the Chat's turn as on `/v1`: a thinking
//! model's reasoning before it does not count, and an answer that is only
//! reasoning has none. The fake upstream sends [`REASONING`] reasoning
//! chunks [`GAP`] apart before its text, so a row that counted the first
//! reasoning would read under one [`GAP`].

use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::response::Response;
use axum::routing::post as route_post;
use axum::Router;
use lmgw_core::config::{Protocol, UpstreamKind};
use serde_json::{json, Value};

use crate::chat_actions::{gateway_at, post};
use crate::common::Gw;
use crate::stream_usage::row_after;

const GAP: Duration = Duration::from_millis(150);
const REASONING: usize = 3;

fn chunk(v: Value) -> Bytes {
    Bytes::from(format!("data: {v}\n\n"))
}

/// An upstream that reasons [`REASONING`] times [`GAP`] apart, then answers
/// `pong` when `answers`, and finishes.
async fn thinking_upstream(answers: bool) -> String {
    let app = Router::new().route(
        "/chat/completions",
        route_post(move || async move {
            let mut frames: Vec<(Bytes, bool)> = (0..REASONING)
                .map(|_| {
                    let r =
                        json!({"choices": [{"index": 0, "delta": {"reasoning_content": "hm "}}]});
                    (chunk(r), true)
                })
                .collect();
            if answers {
                let t = json!({"choices": [{"index": 0, "delta": {"content": "pong"}}]});
                frames.push((chunk(t), false));
            }
            let fin = json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]});
            frames.push((chunk(fin), false));
            frames.push((Bytes::from_static(b"data: [DONE]\n\n"), false));
            let stream = futures::stream::unfold(frames.into_iter(), |mut it| async move {
                let (bytes, pause) = it.next()?;
                if pause {
                    tokio::time::sleep(GAP).await;
                }
                Some((Ok::<_, std::io::Error>(bytes), it))
            });
            Response::builder()
                .header("content-type", "text/event-stream")
                .body(Body::from_stream(stream))
                .unwrap()
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}")
}

async fn chat_turn(gw: &Gw) {
    let tid = post(gw, "/chat/api/threads", json!({"model_alias": "m"}))
        .await
        .json::<Value>()
        .await
        .unwrap()["id"]
        .as_i64()
        .unwrap();
    post(
        gw,
        &format!("/chat/api/threads/{tid}/send"),
        json!({"content": "hi"}),
    )
    .await
    .text()
    .await
    .unwrap();
}

async fn rows(state: &lmgw_core::state::SharedState) -> usize {
    lmgw_core::store::query_logs(&state.db, &Default::default())
        .await
        .unwrap()
        .len()
}

async fn v1_turn(gw: &Gw) {
    let body =
        json!({"model": "m", "stream": true, "messages": [{"role": "user", "content": "hi"}]});
    let r = post(gw, "/v1/chat/completions", body).await;
    assert_eq!(r.status(), 200);
    r.text().await.unwrap();
}

#[tokio::test]
async fn reasoning_before_the_answer_does_not_count_as_its_first_byte() {
    let base = thinking_upstream(true).await;
    let (state, gw) = gateway_at(&base, UpstreamKind::Generic, Protocol::OpenaiCompatible).await;
    let least = (GAP * REASONING as u32).as_millis() as i64;
    chat_turn(&gw).await;
    let chat = row_after(&state, 0).await;
    assert_eq!(chat.ingress_proto, "chat", "{chat:?}");
    let ttfb = chat.ttfb_ms.expect("the Chat turn's row has a first byte");
    assert!(ttfb >= least, "{ttfb} ms counts the reasoning: {chat:?}");
    let before = rows(&state).await;
    v1_turn(&gw).await;
    let v1 = row_after(&state, before).await;
    assert_ne!(v1.ingress_proto, "chat", "{v1:?}");
    let ttfb = v1.ttfb_ms.expect("the /v1 row has a first byte");
    assert!(ttfb >= least, "{ttfb} ms counts the reasoning: {v1:?}");
}

#[tokio::test]
async fn a_reasoning_only_answer_has_no_first_byte() {
    let base = thinking_upstream(false).await;
    let (state, gw) = gateway_at(&base, UpstreamKind::Generic, Protocol::OpenaiCompatible).await;
    chat_turn(&gw).await;
    let chat = row_after(&state, 0).await;
    assert_eq!(chat.ttfb_ms, None, "{chat:?}");
    let before = rows(&state).await;
    v1_turn(&gw).await;
    let v1 = row_after(&state, before).await;
    assert_eq!(v1.ttfb_ms, None, "{v1:?}");
}
