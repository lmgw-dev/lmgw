//! Embeddings, rerank, System One, legacy completions, image generations
//! and an image edit on an unreachable upstream, and an exhausted quota on
//! embeddings: each answered by its fallback with the attempt's own row.

use super::*;

/// A cloud alias `a` nobody listens for, with fallback `b`; `post`
/// sends one request of the route to `model`. Without the fallback the
/// route answers the `502`; with it, `b` answers, `x-lmgw-fallback`
/// saying so, and the rows are the attempt's and the answer's under
/// `class`. `b`'s mock got exactly one POST on `upstream_path`.
async fn handed_on<F, Fut>(class: &str, upstream_path: &str, post: F) -> Value
where
    F: Fn(Gw, &'static str) -> Fut,
    Fut: std::future::Future<Output = reqwest::Response>,
{
    let (g, gw) = world().await;
    let (base, _held) = refusing();
    upstream_alias(&g, "a", &base, Protocol::OpenaiCompatible).await;
    let without = post(gw.clone(), "a").await;
    assert_eq!(without.status(), 502, "{class}");
    assert!(h(&without, "x-lmgw-fallback").is_none());

    let b = serving(&g, "b").await;
    set_fallback(&g.state, "models", "a", Some("b")).await;
    let resp = post(gw.clone(), "a").await;
    answered_by(&resp, r#""b";reason=unreachable"#);
    let v: Value = resp.json().await.unwrap();
    handed_rows(&rows(&g, "a", 3).await[1..], class, "b", "unreachable");
    assert_eq!(posts(&b, upstream_path).await, 1, "{class}");
    v
}

#[tokio::test]
async fn embeddings_are_answered_by_the_fallback() {
    let v = handed_on("aux", "/v1/embeddings", |gw, model| async move {
        gw.client()
            .post(format!("{gw}/v1/embeddings"))
            .json(&json!({"model": model, "input": "hello"}))
            .send()
            .await
            .unwrap()
    })
    .await;
    assert_eq!(v["data"][0]["embedding"], json!([0.5, 0.25]), "{v}");
}

#[tokio::test]
async fn a_rerank_is_answered_by_the_fallback() {
    let v = handed_on("aux", "/v1/rerank", |gw, model| async move {
        gw.client()
            .post(format!("{gw}/v1/rerank"))
            .json(&json!({"model": model, "query": "q", "documents": ["d"]}))
            .send()
            .await
            .unwrap()
    })
    .await;
    assert_eq!(v["results"][0]["relevance_score"], json!(0.75), "{v}");
}

#[tokio::test]
async fn a_system_one_question_is_answered_by_the_fallback() {
    let v = handed_on("aux", "/v1/systemone", |gw, model| async move {
        gw.client()
            .post(format!("{gw}/v1/systemone"))
            .json(&json!({"model": model, "state": "I was charged twice.",
                          "questions": {"refund": {"type": "noul",
                                                   "instructions": "Money back?"}}}))
            .send()
            .await
            .unwrap()
    })
    .await;
    assert_eq!(v["answers"]["refund"], "from b", "{v}");
}

#[tokio::test]
async fn a_legacy_completion_is_answered_by_the_fallback() {
    let v = handed_on("chat", "/v1/completions", |gw, model| async move {
        gw.client()
            .post(format!("{gw}/v1/completions"))
            .json(&json!({"model": model, "prompt": "Say hi"}))
            .send()
            .await
            .unwrap()
    })
    .await;
    assert_eq!(v["choices"][0]["text"], "from b", "{v}");
}

#[tokio::test]
async fn an_image_generation_is_answered_by_the_fallback() {
    let v = handed_on("image", "/v1/images/generations", |gw, model| async move {
        gw.client()
            .post(format!("{gw}/v1/images/generations"))
            .json(&json!({"model": model, "prompt": "a red cube"}))
            .send()
            .await
            .unwrap()
    })
    .await;
    assert_eq!(v["data"][0]["b64_json"], "aGVsbG8=", "{v}");
}

#[tokio::test]
async fn an_image_edit_upload_is_sent_again_to_the_fallback() {
    let v = handed_on("image", "/v1/images/edits", |gw, model| async move {
        let form = reqwest::multipart::Form::new()
            .text("model", model)
            .text("prompt", "make it blue")
            .part(
                "image",
                reqwest::multipart::Part::bytes(b"\x89PNG\r\n\x1a\nfake".to_vec())
                    .file_name("in.png")
                    .mime_str("image/png")
                    .unwrap(),
            );
        gw.client()
            .post(format!("{gw}/v1/images/edits"))
            .multipart(form)
            .send()
            .await
            .unwrap()
    })
    .await;
    assert_eq!(v["data"][0]["b64_json"], "ZWRpdGVk", "{v}");
}

/// An exhausted quota on embeddings is remembered and handed on, and the
/// next request skips the upstream before anything is sent, with no row
/// of its own for the skipped hop.
#[tokio::test]
async fn an_exhausted_quota_on_embeddings_is_handed_on_and_remembered() {
    let (g, gw) = world().await;
    let a = MockServer::builder().start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(ResponseTemplate::new(429).set_body_json(quota_body()))
        .mount(&a)
        .await;
    upstream_alias(&g, "a", &a.uri(), Protocol::Openai).await;
    let embed = || {
        gw.client()
            .post(format!("{gw}/v1/embeddings"))
            .json(&json!({"model": "a", "input": "hello"}))
            .send()
    };

    // Without a fallback: OpenAI's 429, with where a fallback would be set.
    let resp = embed().await.unwrap();
    assert_eq!(resp.status(), 429);
    let v: Value = resp.json().await.unwrap();
    let msg = v["error"]["message"].as_str().unwrap();
    assert!(msg.contains("'a' has no fallback configured"), "{msg}");
    let up = upstream_id(&g, "platform-a").await;
    assert!(g.state.upstream_quota.get(up).is_some(), "remembered");
    g.state
        .upstream_quota
        .clear(up, "platform-a", "the test starts over");

    let _b = serving(&g, "b").await;
    set_fallback(&g.state, "models", "a", Some("b")).await;
    let resp = embed().await.unwrap();
    answered_by(&resp, r#""b";reason=quota"#);
    handed_rows(&rows(&g, "a", 3).await[1..], "aux", "b", "quota");
    assert!(g.state.upstream_quota.get(up).is_some(), "remembered");

    let resp = embed().await.unwrap();
    answered_by(&resp, r#""b";reason=quota"#);
    assert_eq!(posts(&a, "/embeddings").await, 2, "a was not asked again");
    assert_eq!(rows(&g, "a", 4).await.len(), 4);
}

/// A knowledge base's embedder is pinned to the model it names: an
/// upstream remembered out of quota does not send its probe to the
/// fallback (whose vectors the base would refuse after they were paid
/// for). The probe goes to the model asked for and gets its quota error;
/// the fallback gets nothing.
#[tokio::test]
async fn a_pinned_embedder_keeps_its_own_quota_error_and_the_fallback_gets_nothing() {
    let (g, gw) = world().await;
    let a = MockServer::builder().start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(ResponseTemplate::new(429).set_body_json(quota_body()))
        .mount(&a)
        .await;
    upstream_alias(&g, "a", &a.uri(), Protocol::Openai).await;
    let b = serving(&g, "b").await;
    // Remembered out of quota by a request of its own.
    let resp = gw
        .client()
        .post(format!("{gw}/v1/embeddings"))
        .json(&json!({"model": "a", "input": "hello"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 429);
    let up = upstream_id(&g, "platform-a").await;
    assert!(g.state.upstream_quota.get(up).is_some(), "remembered");
    set_fallback(&g.state, "models", "a", Some("b")).await;

    let (status, v) = crate::knowledge::post(
        &gw,
        "/api/knowledge/bases",
        json!({"name": "kb", "embed_alias": "a"}),
    )
    .await;
    assert_ne!(status, 200, "{v}");
    assert!(v.to_string().contains("quota"), "{v}");
    assert_eq!(
        posts(&b, "/v1/embeddings").await,
        0,
        "the fallback ran nothing"
    );
    assert_eq!(posts(&a, "/embeddings").await, 2, "the probe went to 'a'");
    crate::knowledge::cleanup(&g.state);
}

/// The id of the upstream row `name`.
async fn upstream_id(g: &Gpu, name: &str) -> i64 {
    sqlx::query_scalar("SELECT id FROM upstreams WHERE name = ?1")
        .bind(name)
        .fetch_one(&g.state.db)
        .await
        .unwrap()
}
