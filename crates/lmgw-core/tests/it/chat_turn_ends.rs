//! How a Chat reply that was not the model's whole answer ends, stored on
//! its row and said in its `done` frame: `stopped` when its reader stopped
//! it part way, `length` on a `length` finish, `cut` when the stream ended
//! without its finish, `failed` when the upstream refused before any answer
//! came — a row is kept for that one, with its sentence, and the next turn
//! leaves it out of what it sends. A whole answer has no end.

use std::time::Duration;

use lmgw_core::config::{Protocol, UpstreamKind};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::chat_actions::{gateway, gateway_at, get_json, openai_sse, post, sse_events};
use crate::common::Gw;

async fn thread(gw: &Gw) -> i64 {
    post(gw, "/chat/api/threads", json!({"model_alias": "m"}))
        .await
        .json::<Value>()
        .await
        .unwrap()["id"]
        .as_i64()
        .unwrap()
}

/// Send `text` and read the turn to its end: its `done` frame.
async fn send(gw: &Gw, tid: i64, text: &str) -> Value {
    let body = post(
        gw,
        &format!("/chat/api/threads/{tid}/send"),
        json!({"content": text}),
    )
    .await
    .text()
    .await
    .unwrap();
    let events = sse_events(&body);
    let (event, done) = events.last().unwrap().clone();
    assert_eq!(event, "done", "{body}");
    done
}

/// The thread's messages as the read lists them.
async fn messages(gw: &Gw, tid: i64) -> Vec<Value> {
    get_json(gw, &format!("/chat/api/threads/{tid}")).await["messages"]
        .as_array()
        .unwrap()
        .clone()
}

fn chunk(v: Value) -> String {
    format!("data: {v}\n\n")
}

async fn answering(body: String) -> (MockServer, Gw) {
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(body, "text/event-stream"))
        .mount(&mock)
        .await;
    let (_state, gw) = gateway(&mock, UpstreamKind::Generic, Protocol::OpenaiCompatible).await;
    (mock, gw)
}

#[tokio::test]
async fn a_whole_answer_has_no_end() {
    let (_mock, gw) = answering(openai_sse("all of it", 5, 3)).await;
    let tid = thread(&gw).await;
    let done = send(&gw, tid, "hi").await;
    assert!(done["end"].is_null() && done["error"].is_null(), "{done}");
    let reply = &messages(&gw, tid).await[1];
    assert!(
        reply["end"].is_null() && reply["error"].is_null(),
        "{reply}"
    );
}

#[tokio::test]
async fn a_length_finish_is_kept_as_length() {
    let body = chunk(json!({"choices": [{"delta": {"content": "so far"}}]}))
        + &chunk(json!({"choices": [{"delta": {}, "finish_reason": "length"}]}))
        + "data: [DONE]\n\n";
    let (_mock, gw) = answering(body).await;
    let tid = thread(&gw).await;
    let done = send(&gw, tid, "hi").await;
    assert_eq!(done["end"], "length", "{done}");
    assert!(done["error"].is_null());
    let reply = &messages(&gw, tid).await[1];
    assert_eq!(
        (reply["end"].as_str(), reply["content"].as_str()),
        (Some("length"), Some("so far"))
    );
}

#[tokio::test]
async fn a_stream_without_its_finish_is_cut() {
    // Text, then the body ends: no finish, no `[DONE]` — a killed server.
    let body = chunk(json!({"choices": [{"delta": {"content": "half an"}}]}));
    let (_mock, gw) = answering(body).await;
    let tid = thread(&gw).await;
    let done = send(&gw, tid, "hi").await;
    assert_eq!(done["end"], "cut", "{done}");
    let said = done["error"].as_str().unwrap();
    assert!(
        said.starts_with("The model's answer stopped before it finished"),
        "{said}"
    );
    let reply = &messages(&gw, tid).await[1];
    assert_eq!(reply["end"], "cut");
    assert_eq!(reply["error"].as_str(), Some(said));
    assert_eq!(reply["content"], "half an");
}

#[tokio::test]
async fn a_refusal_before_any_answer_is_kept_as_failed_and_not_sent_again() {
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(500).set_body_string("upstream on fire"))
        .up_to_n_times(1)
        .mount(&mock)
        .await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw(openai_sse("now it works", 5, 3), "text/event-stream"),
        )
        .mount(&mock)
        .await;
    let (_state, gw) = gateway(&mock, UpstreamKind::Generic, Protocol::OpenaiCompatible).await;
    let tid = thread(&gw).await;

    let done = send(&gw, tid, "first").await;
    assert_eq!(done["aborted"], true, "{done}");
    assert_eq!(done["end"], "failed", "{done}");
    assert_eq!(done["saved"], true);
    let id = done["message_id"].as_i64().unwrap();
    assert!(id > 0);
    let said = done["error"].as_str().unwrap().to_string();
    assert!(!said.is_empty());

    let rows = messages(&gw, tid).await;
    assert_eq!(rows.len(), 2, "the failed reply is a row: {rows:?}");
    assert_eq!(
        (
            rows[1]["id"].as_i64(),
            rows[1]["role"].as_str(),
            rows[1]["end"].as_str()
        ),
        (Some(id), Some("assistant"), Some("failed"))
    );
    assert_eq!(rows[1]["content"], "");
    assert_eq!(rows[1]["error"].as_str(), Some(said.as_str()));

    // The next send goes without it: the two user messages as one, and no
    // empty assistant turn between them.
    let done = send(&gw, tid, "second").await;
    assert!(done["end"].is_null(), "{done}");
    let sent: Value = mock
        .received_requests()
        .await
        .unwrap()
        .last()
        .unwrap()
        .body_json()
        .unwrap();
    let roles: Vec<&str> = sent["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["role"].as_str().unwrap())
        .filter(|r| *r != "system")
        .collect();
    assert_eq!(roles, ["user"], "{sent}");
    let text = sent["messages"].as_array().unwrap().last().unwrap()["content"].to_string();
    assert!(text.contains("first") && text.contains("second"), "{text}");
    assert_eq!(messages(&gw, tid).await.len(), 4);
}

/// An upstream that sends one chunk of text, then holds the stream open
/// until the gateway hangs up.
async fn one_chunk_then_silence() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            tokio::spawn(async move {
                read_request(&mut sock).await;
                let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\
                            connection: close\r\n\r\n";
                let _ = sock.write_all(head.as_bytes()).await;
                let first = chunk(json!({"choices": [{"delta": {"content": "part"}}]}));
                let _ = sock.write_all(first.as_bytes()).await;
                let mut b = [0u8; 256];
                while matches!(sock.read(&mut b).await, Ok(k) if k > 0) {}
            });
        }
    });
    base
}

/// Read one HTTP/1.1 request: headers, then `content-length` bytes of body.
async fn read_request(sock: &mut tokio::net::TcpStream) {
    let mut buf = Vec::new();
    let mut part = [0u8; 4096];
    let head_end = loop {
        let k = sock.read(&mut part).await.unwrap_or(0);
        if k == 0 {
            return;
        }
        buf.extend_from_slice(&part[..k]);
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break p + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_lowercase();
    let len: usize = head
        .lines()
        .find_map(|l| l.strip_prefix("content-length:"))
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(0);
    while buf.len() < head_end + len {
        let k = sock.read(&mut part).await.unwrap_or(0);
        if k == 0 {
            return;
        }
        buf.extend_from_slice(&part[..k]);
    }
}

#[tokio::test]
async fn a_reply_its_reader_stopped_is_kept_as_stopped() {
    let base = one_chunk_then_silence().await;
    let (_state, gw) = gateway_at(&base, UpstreamKind::Generic, Protocol::OpenaiCompatible).await;
    let tid = thread(&gw).await;
    let mut turn = post(
        &gw,
        &format!("/chat/api/threads/{tid}/send"),
        json!({"content": "hi"}),
    )
    .await;
    // Read until the text came, then stop reading: the page's Stop.
    let mut seen = String::new();
    while !seen.contains("\"part\"") {
        let c = turn.chunk().await.unwrap().expect("the turn's frames");
        seen.push_str(std::str::from_utf8(&c).unwrap());
    }
    drop(turn);
    let mut reply = Value::Null;
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        if let Some(r) = messages(&gw, tid).await.get(1) {
            reply = r.clone();
            break;
        }
    }
    assert_eq!(reply["end"], "stopped", "{reply}");
    assert_eq!(reply["content"], "part");
    assert!(reply["error"].is_null());
}
