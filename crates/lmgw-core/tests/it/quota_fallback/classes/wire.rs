//! Without a fallback, a `429` on the routes that read one whole
//! (`hand_on::quota_of`: legacy completions and System One) reaches the
//! client as before: an exhausted quota with the upstream's rate-limit
//! headers relayed, and any other `429` relayed as it came, with the
//! headers the route relays and its body byte for byte.

use super::*;

/// The rate-limit headers an upstream answers with.
const LIMITS: [(&str, &str); 3] = [
    ("x-ratelimit-limit-requests", "500"),
    ("x-ratelimit-remaining-requests", "0"),
    ("retry-after", "7"),
];

/// `resp` carries every one of [`LIMITS`] as the upstream sent it.
fn relays_limits(resp: &reqwest::Response) {
    for (k, v) in LIMITS {
        assert_eq!(h(resp, k).as_deref(), Some(v), "{k}: {:?}", resp.headers());
    }
}

#[tokio::test]
async fn a_legacy_completion_out_of_quota_relays_the_upstream_s_rate_limit_headers() {
    let (g, gw) = world().await;
    let a = MockServer::builder().start().await;
    let mut answer = ResponseTemplate::new(429).set_body_json(quota_body());
    for (k, v) in LIMITS {
        answer = answer.insert_header(k, v);
    }
    Mock::given(method("POST"))
        .and(path("/completions"))
        .respond_with(answer)
        .mount(&a)
        .await;
    upstream_alias(&g, "a", &a.uri(), Protocol::Openai).await;
    let resp = gw
        .client()
        .post(format!("{gw}/v1/completions"))
        .json(&json!({"model": "a", "prompt": "Say hi"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 429);
    assert!(h(&resp, "x-lmgw-fallback").is_none());
    relays_limits(&resp);
    let v: Value = resp.json().await.unwrap();
    assert_eq!(v["error"]["code"], "insufficient_quota", "{v}");
    assert_eq!(v["error"]["type"], "insufficient_quota", "{v}");
    let msg = v["error"]["message"].as_str().unwrap();
    assert!(msg.contains("'a' has no fallback configured"), "{msg}");
}

#[tokio::test]
async fn a_system_one_rate_limit_is_relayed_as_it_came() {
    let (g, gw) = world().await;
    let a = MockServer::builder().start().await;
    let body = br#"{"error":{"message":"Rate limit reached","type":"requests","code":"rate_limit_exceeded"}}"#;
    let mut answer = ResponseTemplate::new(429).set_body_raw(body.to_vec(), "application/json");
    for (k, v) in LIMITS {
        answer = answer.insert_header(k, v);
    }
    Mock::given(method("POST"))
        .and(path("/v1/systemone"))
        .respond_with(answer)
        .mount(&a)
        .await;
    upstream_alias(
        &g,
        "a",
        &format!("{}/v1", a.uri()),
        Protocol::OpenaiCompatible,
    )
    .await;
    let resp = gw
        .client()
        .post(format!("{gw}/v1/systemone"))
        .json(&json!({"model": "a", "state": "I was charged twice.",
                      "questions": {"refund": {"type": "noul", "instructions": "Money back?"}}}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 429);
    assert!(h(&resp, "x-lmgw-fallback").is_none());
    // The route relays the two headers it always relayed (`RelayedHead`).
    assert_eq!(h(&resp, "retry-after").as_deref(), Some("7"));
    assert_eq!(
        h(&resp, "content-type").as_deref(),
        Some("application/json")
    );
    assert_eq!(&resp.bytes().await.unwrap()[..], &body[..], "byte for byte");
}
