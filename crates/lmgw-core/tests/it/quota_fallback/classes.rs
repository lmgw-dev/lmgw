//! A configured fallback answers on every request class (openai egress
//! design §14.4, decision 28), not only on the chat routes: a cloud hop
//! whose upstream could not be reached, or answered an exhausted quota, is
//! handed on at the send with its own `502` (or quota) row and the answer
//! carries `x-lmgw-fallback`, its reason and the chain; without a fallback
//! the error stands. A held local row of each class goes on to its fallback
//! at resolve, and a chain mixes both.
//!
//! - [`audio`]: transcriptions (an upload, whose fields are sent again to
//!   the fallback and never twice to the hop), speech, a held ASR row, a
//!   chain of two, a loop met at use;
//! - [`others`]: embeddings (and an exhausted quota there, and a pinned
//!   corpus embedder that keeps its own), rerank, System One, legacy
//!   completions, image generations and an image edit (an upload too);
//! - [`speech`]: a spoken text and a voice-lab round handed on mid-way,
//!   naming who spoke each part and charging each upstream its own;
//! - [`wire`]: a `429` without a fallback on the routes that read one
//!   whole, as the client got it before.

use super::*;

mod audio;
mod others;
mod speech;
mod wire;

/// A base URL nothing listens on, and the socket that keeps its port
/// bound but not listening: a connect there is refused.
fn refusing() -> (String, tokio::net::TcpSocket) {
    let (port, socket) = crate::common::refusing_port();
    (format!("http://127.0.0.1:{port}/v1"), socket)
}

/// A plain alias `alias` on an `openai_compatible` row of its own whose
/// mock answers every non-chat route the gateway forwards, each answer
/// naming `alias`; the mock.
async fn serving(g: &Gpu, alias: &str) -> MockServer {
    let mock = MockServer::builder().start().await;
    let text = format!("from {alias}");
    Mock::given(method("POST"))
        .and(path("/v1/audio/transcriptions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"text": text})))
        .mount(&mock)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/audio/speech"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(text.clone(), "audio/mpeg"))
        .mount(&mock)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/embeddings"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "object": "list", "model": "gpt-test",
            "data": [{"object": "embedding", "index": 0, "embedding": [0.5, 0.25]}],
            "usage": {"prompt_tokens": 1, "total_tokens": 1},
        })))
        .mount(&mock)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/rerank"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [{"index": 0, "relevance_score": 0.75}],
        })))
        .mount(&mock)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/systemone"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "model": "gpt-test", "answers": {"refund": text},
        })))
        .mount(&mock)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "c", "object": "text_completion", "created": 0, "model": "gpt-test",
            "choices": [{"index": 0, "text": text, "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2},
        })))
        .mount(&mock)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/images/edits"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "created": 0, "data": [{"b64_json": "ZWRpdGVk"}],
        })))
        .mount(&mock)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/images/generations"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "created": 0, "data": [{"b64_json": "aGVsbG8="}],
        })))
        .mount(&mock)
        .await;
    upstream_alias(
        g,
        alias,
        &format!("{}/v1", mock.uri()),
        Protocol::OpenaiCompatible,
    )
    .await;
    mock
}

/// The POSTs `mock` got on `p`.
async fn posts(mock: &MockServer, p: &str) -> usize {
    mock.received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.method.as_str() == "POST" && r.url.path() == p)
        .count()
}

/// `resp` was answered by the last hop of `chain`, the three fallback
/// headers saying so.
fn answered_by(resp: &reqwest::Response, chain: &str) {
    assert_eq!(resp.status(), 200, "{:?}", resp.headers());
    let last = chain.rsplit(", ").next().unwrap();
    let (name, reason) = last.split_once(";reason=").unwrap();
    assert_eq!(
        h(resp, "x-lmgw-fallback").as_deref(),
        Some(name.trim_matches('"'))
    );
    assert_eq!(h(resp, "x-lmgw-fallback-reason").as_deref(), Some(reason));
    assert_eq!(h(resp, "x-lmgw-fallback-chain").as_deref(), Some(chain));
}

/// The refused attempt's row and the answer's for a request of `class`
/// handed to `to` for `reason`: the first the hop's own error, nothing
/// charged; the second the fallback's answer.
fn handed_rows(rows: &[store::RequestLogRow], class: &str, to: &str, reason: &str) {
    let [attempt, answer] = rows else {
        panic!("{rows:#?}");
    };
    let kind = match reason {
        "quota" => "insufficient_quota",
        other => other,
    };
    assert_eq!(attempt.error_kind.as_deref(), Some(kind), "{attempt:?}");
    let msg = attempt.error_msg.as_deref().unwrap_or_default();
    assert!(
        msg.contains(&format!("; handed to fallback '{to}' ({reason})")),
        "{msg}"
    );
    assert_eq!(attempt.class.as_deref(), Some(class), "{attempt:?}");
    assert_eq!(attempt.fallback_reason, None, "the name asked for");
    assert_eq!(attempt.cost_micro.unwrap_or(0), 0);
    assert_eq!(answer.status, 200, "{answer:?}");
    assert_eq!(answer.class.as_deref(), Some(class), "{answer:?}");
    assert_eq!(answer.fallback_reason.as_deref(), Some(reason));
    assert_eq!(
        answer.upstream_name.as_deref(),
        Some(&*format!("platform-{to}"))
    );
}

/// The error envelope of a `502` the gateway answered for an unreachable
/// upstream with no fallback.
async fn unreachable_502(resp: reqwest::Response) -> Value {
    assert_eq!(resp.status(), 502);
    assert!(h(&resp, "x-lmgw-fallback").is_none());
    let v: Value = resp.json().await.unwrap();
    assert_eq!(v["error"]["code"], "unreachable", "{v}");
    v
}
