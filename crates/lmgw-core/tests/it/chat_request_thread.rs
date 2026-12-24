//! A Chat turn's request rows name the stored thread they were a turn of
//! (`chat_thread_id` on `/api/logs`), so Traffic can open the conversation;
//! a `/v1` request and a temporary thread's turn name none.

use lmgw_core::config::{Protocol, UpstreamKind};
use serde_json::{json, Value};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::chat_actions::{gateway, get_json, openai_sse, post};
use crate::common::Gw;

async fn turn(gw: &Gw, temporary: bool) -> i64 {
    let tid = post(
        gw,
        "/chat/api/threads",
        json!({"model_alias": "m", "temporary": temporary}),
    )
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
    tid
}

/// The newest `/api/logs` row.
async fn newest(gw: &Gw) -> Value {
    get_json(gw, "/api/logs?limit=1").await["logs"][0].clone()
}

#[tokio::test]
async fn a_chat_turn_row_names_its_stored_thread_and_no_other_row_does() {
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw(openai_sse("hello there", 5, 3), "text/event-stream"),
        )
        .mount(&mock)
        .await;
    let (state, gw) = gateway(&mock, UpstreamKind::Generic, Protocol::OpenaiCompatible).await;
    let mut live = state.telemetry.subscribe();

    let tid = turn(&gw, false).await;
    let row = newest(&gw).await;
    assert_eq!(row["ingress_proto"], "chat", "{row}");
    assert_eq!(row["chat_thread_id"], tid, "{row}");
    // The live `request` frame says it as the stored row does.
    let frame = loop {
        match live.recv().await.unwrap() {
            lmgw_core::telemetry::Event::Request(r) => break r,
            _ => continue,
        }
    };
    let frame = serde_json::to_value(&*frame).unwrap();
    assert_eq!(frame["chat_thread_id"], tid, "{frame}");

    let temp = turn(&gw, true).await;
    assert!(temp < 0);
    let row = newest(&gw).await;
    assert_eq!(row["ingress_proto"], "chat", "{row}");
    assert!(row.get("chat_thread_id").is_none(), "{row}");

    let v1 = gw
        .client()
        .post(format!("{gw}/v1/chat/completions"))
        .json(&json!({"model": "m", "stream": true,
                      "messages": [{"role": "user", "content": "hi"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(v1.status().as_u16(), 200);
    v1.text().await.unwrap();
    let row = newest(&gw).await;
    assert_ne!(row["ingress_proto"], "chat", "{row}");
    assert!(row.get("chat_thread_id").is_none(), "{row}");
}
