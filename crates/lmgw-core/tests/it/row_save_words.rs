//! What a save of an upstream, an MCP server or an alias answers for what a
//! person typed wrong: an address that is not one, an empty field, a name
//! another row holds. Each is refused before the write, in a sentence that
//! names the field as the form labels it, never a config key and never the
//! database's constraint text; a good save still passes, and a row stored
//! with a bad address before the check stays editable.

use lmgw_core::config::{Protocol, UpstreamKind};
use lmgw_core::state::AppState;
use lmgw_core::store::{self, NewUpstream};
use serde_json::{json, Value};

use crate::common::{self, Gw};

async fn post(gw: &Gw, name: &str, body: Value) -> (u16, Value) {
    let resp = gw
        .client()
        .post(format!("{gw}/api/op/{name}"))
        .json(&body)
        .send()
        .await
        .unwrap();
    let status = resp.status().as_u16();
    (status, resp.json().await.unwrap())
}

async fn ok(gw: &Gw, name: &str, body: Value) -> Value {
    let (status, live) = post(gw, name, body).await;
    assert_eq!(status, 200, "{name}: {live}");
    live
}

/// The refusal's message, checked for the words it must never carry.
async fn refused(gw: &Gw, name: &str, body: Value) -> String {
    let (status, live) = post(gw, name, body).await;
    assert_eq!(status, 400, "{name}: {live}");
    // A refusal about one field names it (`field_refusals`); the rest stay
    // the flat `op_failed`.
    assert!(
        ["invalid_input", "name_taken", "op_failed"].contains(&live["code"].as_str().unwrap()),
        "{live}"
    );
    let m = live["message"].as_str().unwrap().to_string();
    for word in [
        "base_url",
        "requires",
        "SQLite",
        "UNIQUE",
        "constraint",
        "db:",
        "builder",
    ] {
        assert!(!m.contains(word), "{name}: '{m}' carries '{word}'");
    }
    m
}

#[tokio::test]
async fn an_upstream_save_refuses_a_bad_address_an_empty_field_and_a_taken_name() {
    let state = AppState::init_for_tests().await.unwrap();
    let gw = common::serve(state.clone()).await;
    let op = "upstream_set_full";

    assert_eq!(
        refused(
            &gw,
            op,
            json!({"action": "create", "name": "My OpenAI", "base_url": "not a url"})
        )
        .await,
        "Base URL 'not a url' is not an http:// or https:// address"
    );
    assert_eq!(
        refused(
            &gw,
            op,
            json!({"action": "create", "name": "My OpenAI", "base_url": "ftp://x.example"})
        )
        .await,
        "Base URL 'ftp://x.example' is not an http:// or https:// address"
    );
    assert_eq!(
        refused(
            &gw,
            op,
            json!({"action": "create", "name": "My OpenAI", "base_url": " "})
        )
        .await,
        "A base URL is needed"
    );
    assert_eq!(
        refused(
            &gw,
            op,
            json!({"action": "create", "name": "", "base_url": "https://api.example/v1"})
        )
        .await,
        "A name is needed"
    );

    let made = ok(
        &gw,
        op,
        json!({"action": "create", "name": "My OpenAI", "base_url": "https://api.example/v1"}),
    )
    .await;
    let a = made["id"].as_i64().unwrap();
    let other = ok(
        &gw,
        op,
        json!({"action": "create", "name": "Other", "base_url": "http://127.0.0.1:9/v1"}),
    )
    .await;
    let b = other["id"].as_i64().unwrap();

    let taken = "An upstream named 'My OpenAI' exists already: pick another name";
    assert_eq!(
        refused(
            &gw,
            op,
            json!({"action": "create", "name": "My OpenAI", "base_url": "https://b.example"})
        )
        .await,
        taken
    );
    // The self-admin tool's path answers the same.
    assert_eq!(
        refused(
            &gw,
            "upstream_set",
            json!({"action": "create", "name": "My OpenAI", "base_url": "https://b.example",
                   "protocol": "openai_compatible"})
        )
        .await,
        taken
    );
    assert_eq!(
        refused(
            &gw,
            op,
            json!({"action": "update", "id": b, "name": "My OpenAI"})
        )
        .await,
        taken
    );
    assert_eq!(
        refused(
            &gw,
            op,
            json!({"action": "update", "id": b, "base_url": "not a url"})
        )
        .await,
        "Base URL 'not a url' is not an http:// or https:// address"
    );
    assert_eq!(
        refused(
            &gw,
            op,
            json!({"action": "update", "id": b, "base_url": ""})
        )
        .await,
        "A base URL is needed"
    );
    assert_eq!(
        refused(
            &gw,
            "upstream_set",
            json!({"action": "update", "id": b, "base_url": "nope"})
        )
        .await,
        "Base URL 'nope' is not an http:// or https:// address"
    );
    // Keeping its own name is no clash; a good save passes.
    ok(
        &gw,
        op,
        json!({"action": "update", "id": a, "name": "My OpenAI", "base_url": "https://c.example/v1"}),
    )
    .await;

    // A row stored with a bad address before the check loads and saves with
    // it unchanged.
    let old = store::insert_upstream(
        &state.db,
        &NewUpstream {
            name: "old".into(),
            protocol: Protocol::OpenaiCompatible,
            kind: UpstreamKind::Generic,
            base_url: "not a url".into(),
            api_key: None,
            extra_headers: vec![],
            timeout_ms: 1_000,
            enabled: true,
            expose_all: false,
            expose_prefix: String::new(),
            supports_responses: false,
            catalog_all_modalities: true,
        },
    )
    .await
    .unwrap();
    state.reload_snapshot().await.unwrap();
    ok(
        &gw,
        op,
        json!({"action": "update", "id": old, "base_url": "not a url", "timeout_ms": 2_000}),
    )
    .await;
}

#[tokio::test]
async fn an_mcp_server_save_refuses_a_bad_address_an_empty_field_and_a_taken_name() {
    let state = AppState::init_for_tests().await.unwrap();
    let gw = common::serve(state).await;
    let op = "mcp_server_set";
    assert_eq!(
        refused(
            &gw,
            op,
            json!({"action": "create", "name": "x", "transport": "http", "url": "nope"})
        )
        .await,
        "URL 'nope' is not an http:// or https:// address"
    );
    let made = ok(
        &gw,
        op,
        json!({"action": "create", "name": "x", "transport": "http", "url": "http://127.0.0.1:9/x",
               "autostart": false}),
    )
    .await;
    let other = ok(
        &gw,
        op,
        json!({"action": "create", "name": "y", "transport": "http", "url": "http://127.0.0.1:9/y",
               "autostart": false}),
    )
    .await;
    let taken = "An MCP server named 'x' exists already: pick another name";
    assert_eq!(
        refused(
            &gw,
            op,
            json!({"action": "create", "name": "x", "transport": "http", "url": "http://127.0.0.1:9/z"})
        )
        .await,
        taken
    );
    let y = other["id"].as_i64().unwrap();
    assert_eq!(
        refused(&gw, op, json!({"action": "update", "id": y, "name": "x"})).await,
        taken
    );
    assert_eq!(
        refused(
            &gw,
            op,
            json!({"action": "update", "id": y, "url": "ftp://x.example/mcp"})
        )
        .await,
        "URL 'ftp://x.example/mcp' is not an http:// or https:// address"
    );
    let x = made["id"].as_i64().unwrap();
    ok(&gw, op, json!({"action": "update", "id": x, "name": "x"})).await;

    // An empty name or URL, on create and emptied on update.
    assert_eq!(
        refused(
            &gw,
            op,
            json!({"action": "create", "name": " ", "transport": "http", "url": "http://127.0.0.1:9/e"})
        )
        .await,
        "A name is needed"
    );
    assert_eq!(
        refused(
            &gw,
            op,
            json!({"action": "create", "name": "e", "transport": "sse", "url": ""})
        )
        .await,
        "A URL is needed"
    );
    assert_eq!(
        refused(&gw, op, json!({"action": "update", "id": x, "name": ""})).await,
        "A name is needed"
    );
    assert_eq!(
        refused(&gw, op, json!({"action": "update", "id": x, "url": " "})).await,
        "A URL is needed"
    );
}

#[tokio::test]
async fn an_alias_save_refuses_a_taken_name_on_both_paths() {
    let state = AppState::init_for_tests().await.unwrap();
    let gw = common::serve(state).await;
    let up = ok(
        &gw,
        "upstream_set_full",
        json!({"action": "create", "name": "cloud", "base_url": "http://127.0.0.1:9/v1"}),
    )
    .await["id"]
        .as_i64()
        .unwrap();
    assert_eq!(
        refused(
            &gw,
            "alias_set",
            json!({"action": "create", "upstream_id": up})
        )
        .await,
        "An alias is needed"
    );
    ok(
        &gw,
        "alias_set",
        json!({"action": "create", "alias": "fast", "upstream_id": up, "upstream_model": "a"}),
    )
    .await;
    let slow = ok(
        &gw,
        "alias_set",
        json!({"action": "create", "alias": "slow", "upstream_id": up, "upstream_model": "b"}),
    )
    .await["id"]
        .as_i64()
        .unwrap();
    let taken = "An alias named 'fast' exists already: pick another name";
    assert_eq!(
        refused(
            &gw,
            "alias_set",
            json!({"action": "create", "alias": "fast", "upstream_id": up, "upstream_model": "c"})
        )
        .await,
        taken
    );
    assert_eq!(
        refused(
            &gw,
            "alias_set",
            json!({"action": "update", "id": slow, "alias": "fast"})
        )
        .await,
        taken
    );
    assert_eq!(
        refused(
            &gw,
            "model_set",
            json!({"action": "create", "alias": "fast", "upstream": "cloud", "upstream_model": "c"})
        )
        .await,
        taken
    );
    assert_eq!(
        refused(
            &gw,
            "model_set",
            json!({"action": "update", "id": slow, "alias": "fast"})
        )
        .await,
        taken
    );
}
