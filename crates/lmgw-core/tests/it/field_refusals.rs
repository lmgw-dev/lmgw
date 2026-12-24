//! A save the dashboard posts that is refused over one of its keys says
//! which: the error body carries `field`, the request's key as it wrote it
//! (a setting by its key in the settings form, `bind_addr`), next to a
//! message that still reads as a whole sentence. A refusal that is not about
//! one key has no `field` at all.

use lmgw_core::state::AppState;
use serde_json::{json, Value};

use crate::common::{self, Gw};

async fn post(gw: &Gw, path: &str, body: Value) -> (u16, Value) {
    let resp = gw
        .client()
        .post(format!("{gw}{path}"))
        .json(&body)
        .send()
        .await
        .unwrap();
    let status = resp.status().as_u16();
    (status, resp.json().await.unwrap())
}

async fn op(gw: &Gw, name: &str, body: Value) -> (u16, Value) {
    post(gw, &format!("/api/op/{name}"), body).await
}

/// The refusal's `field`, after checking it is a 400 with that code.
async fn field_of(gw: &Gw, name: &str, body: Value, code: &str) -> Value {
    let (status, live) = op(gw, name, body).await;
    assert_eq!(status, 400, "{name}: {live}");
    assert_eq!(live["code"], code, "{name}: {live}");
    live["field"].clone()
}

#[tokio::test]
async fn an_upstream_save_names_the_field_it_refuses() {
    let state = AppState::init_for_tests().await.unwrap();
    let gw = common::serve(state.clone()).await;

    let (status, live) = op(
        &gw,
        "upstream_set_full",
        json!({"action": "create", "name": " ", "base_url": "http://127.0.0.1:9/v1"}),
    )
    .await;
    assert_eq!(status, 400);
    assert_eq!(
        live,
        json!({"code": "invalid_input", "message": "A name is needed", "field": "name"})
    );
    assert_eq!(
        field_of(
            &gw,
            "upstream_set_full",
            json!({"action": "create", "name": "A", "base_url": "not a url"}),
            "invalid_input",
        )
        .await,
        "base_url"
    );
    assert_eq!(
        field_of(
            &gw,
            "upstream_set_full",
            json!({"action": "create", "name": "A", "base_url": ""}),
            "invalid_input",
        )
        .await,
        "base_url"
    );
    let (status, made) = op(
        &gw,
        "upstream_set_full",
        json!({"action": "create", "name": "Taken", "base_url": "http://127.0.0.1:9/v1"}),
    )
    .await;
    assert_eq!(status, 200, "{made}");
    assert_eq!(
        field_of(
            &gw,
            "upstream_set_full",
            json!({"action": "create", "name": "Taken", "base_url": "http://127.0.0.1:9/v1"}),
            "name_taken",
        )
        .await,
        "name"
    );
    // The tool-shaped save names the same keys.
    assert_eq!(
        field_of(
            &gw,
            "upstream_set",
            json!({"action": "create", "name": "B", "base_url": "ftp://x.example",
                   "protocol": "openai_compatible"}),
            "invalid_input",
        )
        .await,
        "base_url"
    );

    // An update that sends the name emptied is refused as the create is,
    // and the row keeps its name.
    let id = made["id"].as_i64().unwrap();
    let (status, live) = op(
        &gw,
        "upstream_set_full",
        json!({"action": "update", "id": id, "name": ""}),
    )
    .await;
    assert_eq!(status, 400, "{live}");
    assert_eq!(
        live,
        json!({"code": "invalid_input", "message": "A name is needed", "field": "name"})
    );
    assert_eq!(state.snapshot().upstreams[&id].name, "Taken");

    // So is an emptied base URL, on both saves, and the row keeps its
    // address.
    for name in ["upstream_set_full", "upstream_set"] {
        let (status, live) = op(
            &gw,
            name,
            json!({"action": "update", "id": id, "base_url": " "}),
        )
        .await;
        assert_eq!(status, 400, "{name}: {live}");
        assert_eq!(
            live,
            json!({"code": "invalid_input", "message": "A base URL is needed",
                   "field": "base_url"}),
            "{name}"
        );
    }
    assert_eq!(
        state.snapshot().upstreams[&id].base_url,
        "http://127.0.0.1:9/v1"
    );

    // An alias update's bad capability override names its key, as the
    // create's does.
    let (status, alias) = op(
        &gw,
        "alias_set",
        json!({"action": "create", "alias": "fast", "upstream_id": id,
               "upstream_model": "gpt-x"}),
    )
    .await;
    assert_eq!(status, 200, "{alias}");
    for action in ["create", "update"] {
        let body = match action {
            "create" => json!({"action": "create", "alias": "slow", "upstream_id": id,
                               "upstream_model": "gpt-x", "capabilities_override": "{not json"}),
            _ => json!({"action": "update", "id": alias["id"],
                        "capabilities_override": "{not json"}),
        };
        assert_eq!(
            field_of(&gw, "alias_set", body, "invalid_input").await,
            "capabilities_override",
            "{action}"
        );
    }

    // Not about one field: no `field` key at all.
    let (status, live) = op(
        &gw,
        "upstream_set_full",
        json!({"action": "update", "id": 999_999}),
    )
    .await;
    assert_eq!(status, 400, "{live}");
    assert_eq!(live["code"], "op_failed", "{live}");
    assert!(live.get("field").is_none(), "{live}");
}

#[tokio::test]
async fn the_other_row_saves_name_their_fields() {
    let state = AppState::init_for_tests().await.unwrap();
    let gw = common::serve(state.clone()).await;

    for (name, body, field) in [
        (
            "mcp_server_set",
            json!({"action": "create", "name": "", "transport": "http",
                   "url": "http://127.0.0.1:9/mcp"}),
            "name",
        ),
        (
            "mcp_server_set",
            json!({"action": "create", "name": "m", "transport": "http", "url": "nope"}),
            "url",
        ),
        (
            "local_model_set",
            json!({"action": "create", "model_id": " ", "gguf_path": "x.gguf"}),
            "model_id",
        ),
        (
            "local_model_set",
            json!({"action": "create", "model_id": "m", "gguf_path": "../x.gguf"}),
            "gguf_path",
        ),
        (
            "aux_model_set",
            json!({"action": "create", "model_id": "e", "gguf_path": "e.gguf",
                   "kind": "nonsense"}),
            "kind",
        ),
        (
            "audio_model_set",
            json!({"action": "create", "model_id": " ", "family": "f", "path": "p",
                   "task": "tts"}),
            "model_id",
        ),
        (
            "alias_set",
            json!({"action": "create", "alias": " ", "upstream_id": 1}),
            "alias",
        ),
        (
            "candidate_alias_set",
            json!({"action": "create", "alias": "c", "candidates": "not-a-model"}),
            "candidates",
        ),
        ("key_create", json!({"name": " "}), "name"),
        (
            "settings_set_full",
            json!({"bind_addr": "127.0.0.1:notaport"}),
            "bind_addr",
        ),
        (
            "settings_set",
            json!({"quota_recheck_seconds": 0}),
            "quota_recheck_seconds",
        ),
        (
            "settings_set_full",
            json!({"responses_timeout_seconds": 0}),
            "responses_timeout_seconds",
        ),
        // A nested setting, by its dotted key, as the Settings page names
        // its rows.
        (
            "settings_set_full",
            json!({"vram": {"load_timeout_seconds": 0}}),
            "vram.load_timeout_seconds",
        ),
        (
            "settings_set_full",
            json!({"devices": {"port": 0}}),
            "devices.port",
        ),
        (
            "settings_set_full",
            json!({"devices": {"token_minutes": 0}}),
            "devices.token_minutes",
        ),
        (
            "settings_set_full",
            json!({"realtime": {"threshold": 1.5}}),
            "realtime.threshold",
        ),
        (
            "settings_set_full",
            json!({"mcp": {"task_poll_interval_s": 0}}),
            "mcp.task_poll_interval_s",
        ),
        (
            "settings_set_full",
            json!({"docs_search": {"limit": 0}}),
            "docs_search.limit",
        ),
        (
            "settings_set_full",
            json!({"chat_feed_page_size": 0}),
            "chat_feed_page_size",
        ),
        (
            "mcp_server_set",
            json!({"action": "create", "name": "t", "transport": "carrier-pigeon"}),
            "transport",
        ),
        (
            "key_create",
            json!({"name": "k", "scope_mode": "bogus"}),
            "scope_mode",
        ),
        (
            "key_create",
            json!({"name": "k", "self_admin": "full"}),
            "self_admin",
        ),
        (
            "upstream_set_full",
            json!({"action": "create", "name": "L", "base_url": "http://127.0.0.1:9/v1",
                   "protocol": "openai_compatible", "kind": "llama_server"}),
            "protocol",
        ),
    ] {
        assert_eq!(
            field_of(&gw, name, body.clone(), "invalid_input").await,
            field,
            "{name} {body}"
        );
    }

    // A model id another row of the class holds, in each of the four.
    let dir = tempfile::tempdir().unwrap();
    let mut settings = state.snapshot().settings.clone();
    for d in [
        &mut settings.router.models_dir,
        &mut settings.aux_router.base.models_dir,
        &mut settings.audio.models_dir,
        &mut settings.image.models_dir,
    ] {
        *d = dir.path().display().to_string();
    }
    lmgw_core::store::save_settings(&state.db, &settings)
        .await
        .unwrap();
    state.reload_snapshot().await.unwrap();
    for f in ["c.gguf", "e.gguf", "i.gguf"] {
        std::fs::write(dir.path().join(f), b"x").unwrap();
    }
    std::fs::create_dir_all(dir.path().join("a")).unwrap();
    for (name, body) in [
        (
            "local_model_set",
            json!({"action": "create", "model_id": "taken", "gguf_path": "c.gguf"}),
        ),
        (
            "aux_model_set",
            json!({"action": "create", "model_id": "taken", "gguf_path": "e.gguf"}),
        ),
        (
            "audio_model_set",
            json!({"action": "create", "model_id": "taken", "family": "f", "path": "a",
                   "task": "tts"}),
        ),
        (
            "image_model_set",
            json!({"action": "create", "model_id": "taken", "files": {"model": "i.gguf"}}),
        ),
    ] {
        let (status, made) = op(&gw, name, body.clone()).await;
        assert_eq!(status, 200, "{name}: {made}");
        assert_eq!(
            field_of(&gw, name, body.clone(), "name_taken").await,
            "model_id",
            "{name} {body}"
        );
        // A second row renamed to the taken id is refused the same way.
        let mut other = body.clone();
        other["model_id"] = json!("other");
        let (status, made) = op(&gw, name, other).await;
        assert_eq!(status, 200, "{name}: {made}");
        let rename = json!({"action": "update", "id": made["id"], "model_id": "taken"});
        assert_eq!(
            field_of(&gw, name, rename.clone(), "name_taken").await,
            "model_id",
            "{name} {rename}"
        );
        let (_, live) = op(&gw, name, rename).await;
        assert_eq!(
            live["message"], "A model with the id 'taken' exists already: pick another one",
            "{name}"
        );
    }

    // A profile's name, on the Chat's own route.
    let (status, live) = post(&gw, "/chat/api/profiles", json!({"name": "  "})).await;
    assert_eq!(status, 400, "{live}");
    assert_eq!(live["field"], "name", "{live}");
}
