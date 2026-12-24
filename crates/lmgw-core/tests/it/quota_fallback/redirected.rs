//! A cloud upstream that answers with a redirect to another origin, which
//! the upstream client does not follow (gateway design §13): nothing ran
//! there and nothing reached the client, so the hop is `unreachable`
//! (openai egress design decision 28). With a fallback, the fallback
//! answers, whole, streamed and on a native `/v1/responses` forward, and
//! the attempt's row keeps the refusal's sentence; without one, the `502`
//! with that sentence. The redirect's target never gets a request.

use wiremock::Request;

use super::native::{answered_text, respond};
use super::send::answering;
use super::*;

/// A server that answers every request with a 307 to the same path on a
/// server of its own that records what reaches it; both servers.
async fn moved() -> (MockServer, MockServer) {
    let elsewhere = MockServer::builder().start().await;
    let front = MockServer::builder().start().await;
    let to = elsewhere.uri();
    Mock::given(wiremock::matchers::any())
        .respond_with(move |r: &Request| {
            ResponseTemplate::new(307).insert_header("location", format!("{to}{}", r.url.path()))
        })
        .mount(&front)
        .await;
    (front, elsewhere)
}

/// `msg` is the refusal of the redirect from `front` to `elsewhere`.
fn says_refused(msg: &str, front: &MockServer, elsewhere: &MockServer) {
    assert!(msg.contains(&format!("{}/", front.uri())), "{msg}");
    assert!(msg.contains(&format!("to {}/", elsewhere.uri())), "{msg}");
    assert!(
        msg.contains("not followed, as the upstream's key and headers would go there too"),
        "{msg}"
    );
    assert!(
        msg.contains(&format!(
            "set its base URL to the one it has with {} in place of {}",
            elsewhere.uri(),
            front.uri()
        )),
        "{msg}"
    );
}

/// The refused attempt's row (a `502` of kind `unreachable` with the
/// refusal's sentence, handed to `b`) and the fallback's answer row.
fn handed_on(rows: &[store::RequestLogRow], front: &MockServer, elsewhere: &MockServer) {
    let [refused, answer] = rows else {
        panic!("{rows:#?}");
    };
    assert_eq!(refused.status, 502, "{refused:?}");
    assert_eq!(refused.error_kind.as_deref(), Some("unreachable"));
    let msg = refused.error_msg.as_deref().unwrap();
    says_refused(msg, front, elsewhere);
    assert!(
        msg.contains("; handed to fallback 'b' (unreachable)"),
        "{msg}"
    );
    assert_eq!(refused.fallback_reason, None);
    assert_eq!(answer.status, 200, "{answer:?}");
    assert_eq!(answer.fallback_reason.as_deref(), Some("unreachable"));
}

async fn nothing_reached(elsewhere: &MockServer) {
    let reached = elsewhere.received_requests().await.unwrap();
    assert!(
        reached.is_empty(),
        "the redirect's target was asked: {:?}",
        reached.iter().map(|r| r.url.path()).collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn a_refused_redirect_on_a_chat_is_answered_by_the_fallback() {
    let (g, gw) = world().await;
    let (front, elsewhere) = moved().await;
    upstream_alias(
        &g,
        "a",
        &format!("{}/v1", front.uri()),
        Protocol::OpenaiCompatible,
    )
    .await;

    // Without a fallback: the 502 with the refusal's sentence.
    let resp = ask(&gw, "a").await;
    assert_eq!(resp.status(), 502);
    let v: Value = resp.json().await.unwrap();
    says_refused(v["error"]["message"].as_str().unwrap(), &front, &elsewhere);
    let all = rows(&g, "a", 1).await;
    assert_eq!(all[0].status, 502, "{:?}", all[0]);
    says_refused(all[0].error_msg.as_deref().unwrap(), &front, &elsewhere);

    let _b = answering(&g, "b").await;
    set_fallback(&g.state, "models", "a", Some("b")).await;
    answered_along(
        ask(&gw, "a").await,
        "a",
        r#""b";reason=unreachable"#,
        "from the cloud",
    )
    .await;
    handed_on(&rows(&g, "a", 3).await[1..], &front, &elsewhere);

    let resp = gw
        .client()
        .post(format!("{gw}/v1/chat/completions"))
        .json(&json!({"model": "a", "stream": true,
                       "messages": [{"role": "user", "content": "hi"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(h(&resp, "x-lmgw-fallback").as_deref(), Some("b"));
    assert_eq!(
        h(&resp, "x-lmgw-fallback-reason").as_deref(),
        Some("unreachable")
    );
    let text = resp.text().await.unwrap();
    assert!(text.contains("from the cloud"), "{text}");
    handed_on(&rows(&g, "a", 5).await[3..], &front, &elsewhere);
    nothing_reached(&elsewhere).await;
}

#[tokio::test]
async fn a_refused_redirect_on_a_native_forward_is_answered_by_the_fallback() {
    let (g, gw) = world().await;
    let (front, elsewhere) = moved().await;
    upstream_alias(&g, "a", &front.uri(), Protocol::Openai).await;

    let resp = respond(&gw, "a").await;
    assert_eq!(resp.status(), 502);
    let v: Value = resp.json().await.unwrap();
    says_refused(v["error"]["message"].as_str().unwrap(), &front, &elsewhere);

    g.cloud("b", None).await;
    set_fallback(&g.state, "models", "a", Some("b")).await;
    let resp = respond(&gw, "a").await;
    assert_eq!(h(&resp, "x-lmgw-fallback").as_deref(), Some("b"));
    assert_eq!(
        h(&resp, "x-lmgw-fallback-reason").as_deref(),
        Some("unreachable")
    );
    assert_eq!(answered_text(resp).await, "from the cloud");
    handed_on(&rows(&g, "a", 3).await[1..], &front, &elsewhere);
    nothing_reached(&elsewhere).await;
}
