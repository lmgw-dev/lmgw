//! An OpenAI-compatible upstream whose catalog is asked for every output
//! modality (`?output_modalities=all`) and refuses that query with a 400,
//! 404 or 422 is asked once more for its plain `/models`: that list is its
//! catalog, and `/api/upstream-models` says `modalities_refused`. An upstream
//! that answers the query is listed as before, and one that fails it any
//! other way (a 500) fails as before, with no second request.

use lmgw_core::config::{Protocol, UpstreamKind};
use serde_json::{json, Value};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::chat_actions::{gateway, get_json};
use crate::common::Gw;

async fn upstream_id(gw: &Gw) -> i64 {
    get_json(gw, "/api/upstreams").await["upstreams"][0]["id"]
        .as_i64()
        .unwrap()
}

/// `/api/upstream-models` for the one upstream: status and body.
async fn catalog(gw: &Gw) -> (u16, Value) {
    let id = upstream_id(gw).await;
    let resp = gw
        .client()
        .get(format!("{gw}/api/upstream-models?id={id}"))
        .send()
        .await
        .unwrap();
    (resp.status().as_u16(), resp.json().await.unwrap())
}

/// A mock whose `?output_modalities=all` answers `status` (with `all` as its
/// list when 200) and whose plain `/models` answers `plain`.
async fn mock(status: u16) -> MockServer {
    let mock = MockServer::start().await;
    let list = |id: &str| json!({"object": "list", "data": [{"id": id, "object": "model"}]});
    Mock::given(method("GET"))
        .and(path("/models"))
        .and(query_param("output_modalities", "all"))
        .respond_with(ResponseTemplate::new(status).set_body_json(list("every-modality")))
        .with_priority(1)
        .mount(&mock)
        .await;
    Mock::given(method("GET"))
        .and(path("/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(list("plain")))
        .with_priority(5)
        .mount(&mock)
        .await;
    mock
}

async fn catalog_hits(mock: &MockServer) -> usize {
    mock.received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path() == "/models")
        .count()
}

#[tokio::test]
async fn a_refused_modality_query_falls_back_to_the_plain_list() {
    for status in [400, 404, 422] {
        let mock = mock(status).await;
        let (_state, gw) = gateway(&mock, UpstreamKind::Generic, Protocol::OpenaiCompatible).await;
        let (code, body) = catalog(&gw).await;
        assert_eq!(code, 200, "{status}: {body}");
        assert_eq!(body["models"], json!(["plain"]), "{status}: {body}");
        assert_eq!(body["modalities_refused"], true, "{status}: {body}");
        assert_eq!(catalog_hits(&mock).await, 2, "{status}");
    }
}

#[tokio::test]
async fn an_answered_query_lists_every_modality_without_the_mark() {
    let mock = mock(200).await;
    let (_state, gw) = gateway(&mock, UpstreamKind::Generic, Protocol::OpenaiCompatible).await;
    let (code, body) = catalog(&gw).await;
    assert_eq!(code, 200, "{body}");
    assert_eq!(body["models"], json!(["every-modality"]));
    assert_eq!(body["modalities_refused"], false);
    assert_eq!(catalog_hits(&mock).await, 1);
}

#[tokio::test]
async fn another_failure_of_the_query_is_not_asked_again() {
    let mock = mock(500).await;
    let (_state, gw) = gateway(&mock, UpstreamKind::Generic, Protocol::OpenaiCompatible).await;
    let (code, body) = catalog(&gw).await;
    assert_eq!(code, 400, "{body}");
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("models list failed (500"),
        "{body}"
    );
    assert_eq!(catalog_hits(&mock).await, 1);
}
