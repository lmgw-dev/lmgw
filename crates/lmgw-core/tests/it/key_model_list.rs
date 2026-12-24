//! What a key with a model scope is shown (usage-analytics design §4.2):
//! `GET /v1/models` lists, and `GET /v1/models/{id}` retrieves, exactly the
//! names a request with that key is admitted for, and an id outside the
//! scope is answered as one that does not exist. `GET /v1/audio/voices`
//! keeps to the scope as `/v1/audio/speech` does.
//!
//! The catalog holds one name of every kind the list carries: local rows, a
//! plain alias, a candidate alias, a passthrough catalog under its prefix,
//! and the aux, audio and image rows under theirs. The GPU hold is on, so an
//! admitted request for a local row stops at the hold and no container
//! starts; a cloud one is answered by the mock.

use std::collections::BTreeSet;

use lmgw_core::config::{hash_api_key, AuxKind, Protocol, UpstreamKind};
use lmgw_core::ops::{self, CandidateAliasPatch};
use lmgw_core::state::{AppState, SharedState};
use lmgw_core::store::{self, NewAlias, NewAudioModel, NewAuxModel, NewLocalModel, NewUpstream};
use serde_json::{json, Value};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::common::{self, Gw};

/// Every id the fixture exposes, as the owner lists them.
const EVERY_ID: &[&str] = &[
    "audio/kokoro",
    "claude-opus-5",
    "embed/e5-small",
    "fast",
    "image/z-image-turbo",
    "kilo/anthropic/claude-sonnet-5",
    "kilo/openai/gpt-5-mini",
    "qwen-big",
    "qwen-small",
    "smart",
];

/// The scopes walked, each a key of its own: `(name, mode, patterns)`.
const SCOPES: &[(&str, &str, &str)] = &[
    ("unscoped", "all", ""),
    ("kilo", "allow", "kilo/*"),
    ("one-local", "allow", "qwen-small"),
    ("pattern", "allow", "qwen-*\nembed/*"),
    ("alias", "allow", "fast"),
    ("candidate", "allow", "smart"),
    ("aux", "allow", "embed/e5-small"),
    ("no-media", "deny", "audio/*\nimage/*"),
    ("deny-cloud", "deny", "kilo/*\nfast\nclaude-*"),
    ("nothing", "allow", ""),
];

struct Fixture {
    state: SharedState,
    gw: Gw,
    _dir: tempfile::TempDir,
    _cloud: MockServer,
}

/// A header-only GGUF: the capability derivation reads the header alone.
fn write_gguf(path: &std::path::Path) {
    fn put_str(buf: &mut Vec<u8>, s: &str) {
        buf.extend_from_slice(&(s.len() as u64).to_le_bytes());
        buf.extend_from_slice(s.as_bytes());
    }
    let mut out = Vec::new();
    out.extend_from_slice(b"GGUF");
    out.extend_from_slice(&3u32.to_le_bytes());
    out.extend_from_slice(&0u64.to_le_bytes());
    out.extend_from_slice(&2u64.to_le_bytes());
    put_str(&mut out, "general.architecture");
    out.extend_from_slice(&8u32.to_le_bytes());
    put_str(&mut out, "qwen3");
    put_str(&mut out, "qwen3.context_length");
    out.extend_from_slice(&4u32.to_le_bytes());
    out.extend_from_slice(&32_768u32.to_le_bytes());
    std::fs::write(path, out).unwrap();
}

fn local(id: &str) -> NewLocalModel {
    NewLocalModel {
        model_id: id.into(),
        gguf_path: "m.gguf".into(),
        params: Default::default(),
        args: vec![],
        idle_seconds: 300,
        enabled: true,
        public: true,
        image: None,
        extra_run_args: None,
        warm_start: false,
        fallback: None,
        capabilities_override: Some(json!({
            "capabilities": {
                "vision": false,
                "input_modalities": ["text"],
                "tool_calls": {"kind": "none"},
                "reasoning": {"kind": "fixed", "enabled": false},
                "structured_output": {"json_schema": false, "json_object": false},
            }
        })),
        ladder: vec![],
    }
}

async fn fixture(auth: bool) -> Fixture {
    let state = AppState::init_for_tests().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    write_gguf(&dir.path().join("m.gguf"));

    let cloud = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [
                {"id": "anthropic/claude-sonnet-5", "context_length": 200_000},
                {"id": "openai/gpt-5-mini", "context_length": 400_000},
            ]
        })))
        .mount(&cloud)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "chatcmpl-1",
            "object": "chat.completion",
            "created": 1,
            "model": "tgt",
            "choices": [{
                "index": 0,
                "message": {"role": "assistant", "content": "ok"},
                "finish_reason": "stop",
            }],
            "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2},
        })))
        .mount(&cloud)
        .await;
    let kilo = store::insert_upstream(
        &state.db,
        &NewUpstream {
            name: "kilo".into(),
            protocol: Protocol::OpenaiCompatible,
            kind: UpstreamKind::Generic,
            base_url: format!("{}/v1", cloud.uri()),
            api_key: None,
            extra_headers: vec![],
            timeout_ms: 5_000,
            enabled: true,
            expose_all: true,
            expose_prefix: "kilo".into(),
            supports_responses: false,
            catalog_all_modalities: false,
        },
    )
    .await
    .unwrap();
    for (alias, target) in [
        ("fast", "openai/gpt-5-mini"),
        ("claude-opus-5", "anthropic/claude-sonnet-5"),
    ] {
        store::insert_alias(
            &state.db,
            &NewAlias {
                alias: alias.into(),
                upstream_id: kilo,
                upstream_model_id: target.into(),
                param_overrides: Default::default(),
                enabled: true,
                capabilities_override: None,
                fallback: None,
            },
        )
        .await
        .unwrap();
    }

    let mut settings = state.snapshot().settings.clone();
    settings.router.models_dir = dir.path().display().to_string();
    settings.auth_enabled = auth;
    settings.hold.active = true;
    store::save_settings(&state.db, &settings).await.unwrap();

    for id in ["qwen-small", "qwen-big"] {
        store::insert_local_model(&state.db, &local(id))
            .await
            .unwrap();
    }
    store::insert_aux_model(
        &state.db,
        &NewAuxModel {
            model_id: "e5-small".into(),
            gguf_path: "e5-small.gguf".into(),
            kind: AuxKind::Embed,
            pooling: Some("mean".into()),
            ctx_size: None,
            ubatch_size: None,
            batch_size: None,
            mmproj_path: None,
            backend: None,
            threads: None,
            args: vec![],
            idle_seconds: 0,
            enabled: true,
            image: None,
            extra_run_args: None,
            warm_start: false,
            fallback: None,
        },
    )
    .await
    .unwrap();
    store::insert_audio_model(
        &state.db,
        &NewAudioModel {
            model_id: "kokoro".into(),
            family: "kokoro".into(),
            path: "audio-cpp/kokoro".into(),
            task: "tts".into(),
            mode: "offline".into(),
            lazy: None,
            busy_timeout_ms: None,
            backend: None,
            threads: None,
            load_options: Default::default(),
            session_options: Default::default(),
            default_request_options: Default::default(),
            model_spec_override: None,
            config_id: None,
            weight_id: None,
            voice_presets: serde_json::Map::from_iter([(
                "narrator".into(),
                json!({"voice": "af_heart"}),
            )]),
            default_voice_preset: Some(Value::String("narrator".into())),
            enabled: true,
            image: None,
            extra_run_args: None,
            warm_start: false,
            fallback: None,
        },
    )
    .await
    .unwrap();
    store::insert_image_model(
        &state.db,
        &store::NewImageModel {
            model_id: "z-image-turbo".into(),
            files: serde_json::Map::new(),
            args: serde_json::Map::new(),
            modes: vec![],
            edit: false,
            enabled: true,
            image: None,
            extra_run_args: None,
            warm_start: false,
            idle_seconds: 0,
            fallback: None,
            capabilities_override: None,
            prompt_style: None,
            preview_mode: None,
        },
    )
    .await
    .unwrap();
    state.reload_snapshot().await.unwrap();
    ops::candidate_alias_set(
        &state,
        CandidateAliasPatch {
            action: "create".into(),
            alias: Some("smart".into()),
            candidates: Some("qwen-small, qwen-big".into()),
            ..Default::default()
        },
    )
    .await
    .map_err(String::from)
    .unwrap();

    for (name, mode, patterns) in SCOPES {
        sqlx::query(
            "INSERT INTO api_keys (name, key_hash, enabled, scope_mode, scope_patterns)
             VALUES (?1, ?2, 1, ?3, ?4)",
        )
        .bind(name)
        .bind(hash_api_key(&secret(name)))
        .bind(mode)
        .bind(patterns)
        .execute(&state.db)
        .await
        .unwrap();
    }
    state.reload_snapshot().await.unwrap();

    let gw = common::serve(state.clone()).await;
    Fixture {
        state,
        gw,
        _dir: dir,
        _cloud: cloud,
    }
}

/// The plaintext of the key named `name`.
fn secret(name: &str) -> String {
    format!("lmgw-scope-test-{name}")
}

/// A `GET` with `bearer` (none: no credential), in the Anthropic dialect
/// when `anthropic`: the status, the content type and the raw body.
async fn get(base: &str, p: &str, bearer: Option<&str>, anthropic: bool) -> (u16, String, String) {
    let mut req = reqwest::Client::new().get(format!("{base}{p}"));
    if let Some(b) = bearer {
        req = req.header("authorization", format!("Bearer {b}"));
    }
    if anthropic {
        req = req.header("anthropic-version", "2023-06-01");
    }
    let resp = req.send().await.unwrap();
    let status = resp.status().as_u16();
    let ct = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    (status, ct, resp.text().await.unwrap())
}

fn ids_of(body: &str) -> BTreeSet<String> {
    let v: Value = serde_json::from_str(body).unwrap();
    v["data"]
        .as_array()
        .unwrap_or_else(|| panic!("no data: {v}"))
        .iter()
        .map(|e| e["id"].as_str().unwrap().to_string())
        .collect()
}

/// The ids `GET /v1/models` lists to `bearer`, in both dialects (they must
/// agree; Anthropic's page asks for all of them at once).
async fn listed(base: &str, bearer: Option<&str>) -> BTreeSet<String> {
    let (status, _, openai) = get(base, "/v1/models", bearer, false).await;
    assert_eq!(status, 200, "{openai}");
    let (status, _, anthropic) = get(base, "/v1/models?limit=1000", bearer, true).await;
    assert_eq!(status, 200, "{anthropic}");
    let (o, a) = (ids_of(&openai), ids_of(&anthropic));
    assert_eq!(o, a, "both dialects list the same ids");
    o
}

/// Whether a chat request for `model` with `bearer` gets past the key's
/// scope: anything but `403 key_scope` (the hold, the wrong class, an answer).
async fn admitted(base: &str, bearer: &str, model: &str) -> bool {
    let resp = reqwest::Client::new()
        .post(format!("{base}/v1/chat/completions"))
        .header("authorization", format!("Bearer {bearer}"))
        .json(&json!({
            "model": model,
            "max_tokens": 1,
            "messages": [{"role": "user", "content": "hi"}],
        }))
        .send()
        .await
        .unwrap();
    let status = resp.status().as_u16();
    let v: Value = resp.json().await.unwrap_or(Value::Null);
    let refused = v["error"]["code"] == "key_scope";
    if refused {
        assert_eq!(status, 403, "{model}: {v}");
    }
    !refused
}

fn set(ids: &[&str]) -> BTreeSet<String> {
    ids.iter().map(|s| s.to_string()).collect()
}

#[tokio::test]
async fn every_scope_lists_exactly_the_models_its_requests_are_admitted_for() {
    let f = fixture(true).await;
    let base = &f.gw.base;
    let every = listed(base, Some(&f.gw.key)).await;
    assert_eq!(every, set(EVERY_ID), "the owner sees every kind of id");

    for (name, _, _) in SCOPES {
        let key = secret(name);
        let shown = listed(base, Some(&key)).await;
        let mut usable = BTreeSet::new();
        for id in &every {
            if admitted(base, &key, id).await {
                usable.insert(id.clone());
            }
        }
        assert_eq!(shown, usable, "key {name}: listed against admitted");
    }

    // And what each scope comes to, so the walk above cannot pass on two
    // equally wrong sets.
    let expect: &[(&str, &[&str])] = &[
        ("unscoped", EVERY_ID),
        (
            "kilo",
            &["kilo/anthropic/claude-sonnet-5", "kilo/openai/gpt-5-mini"],
        ),
        ("one-local", &["qwen-small"]),
        ("pattern", &["embed/e5-small", "qwen-big", "qwen-small"]),
        // An alias is the name asked for: not the passthrough id it maps to.
        ("alias", &["fast"]),
        // A candidate alias is listed on its own name, not its candidates'.
        ("candidate", &["smart"]),
        ("aux", &["embed/e5-small"]),
        (
            "no-media",
            &[
                "claude-opus-5",
                "embed/e5-small",
                "fast",
                "kilo/anthropic/claude-sonnet-5",
                "kilo/openai/gpt-5-mini",
                "qwen-big",
                "qwen-small",
                "smart",
            ],
        ),
        (
            "deny-cloud",
            &[
                "audio/kokoro",
                "embed/e5-small",
                "image/z-image-turbo",
                "qwen-big",
                "qwen-small",
                "smart",
            ],
        ),
        ("nothing", &[]),
    ];
    for (name, ids) in expect {
        assert_eq!(listed(base, Some(&secret(name))).await, set(ids), "{name}");
    }
}

#[tokio::test]
async fn without_a_key_or_with_auth_off_the_list_is_whole() {
    let f = fixture(false).await;
    let base = &f.gw.base;
    assert_eq!(
        listed(base, None).await,
        set(EVERY_ID),
        "anonymous, auth off"
    );
    assert_eq!(listed(base, Some(&f.gw.key)).await, set(EVERY_ID), "owner");
    assert_eq!(listed(base, Some(&secret("unscoped"))).await, set(EVERY_ID));
    // A key presented with auth off is still held to its scope on a request
    // (the agent tokens' rule), so it is listed by that scope too.
    let kilo = secret("kilo");
    assert!(!admitted(base, &kilo, "qwen-small").await);
    assert_eq!(
        listed(base, Some(&kilo)).await,
        set(&["kilo/anthropic/claude-sonnet-5", "kilo/openai/gpt-5-mini"])
    );
}

#[tokio::test]
async fn an_id_outside_the_scope_is_retrieved_as_an_unknown_one() {
    let f = fixture(true).await;
    let base = &f.gw.base;
    let key = secret("kilo");
    for anthropic in [false, true] {
        // Inside: the list's own object.
        let (status, _, body) = get(
            base,
            "/v1/models/kilo/openai/gpt-5-mini",
            Some(&key),
            anthropic,
        )
        .await;
        assert_eq!(status, 200, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["id"], "kilo/openai/gpt-5-mini");

        // Outside, for every kind of id: what the same id would get if it
        // did not exist, byte for byte, which is what an unknown one gets.
        let (unknown_status, unknown_ct, unknown) =
            get(base, "/v1/models/no-such-model", Some(&key), anthropic).await;
        assert_eq!(unknown_status, 404, "{unknown}");
        for id in EVERY_ID.iter().filter(|id| !id.starts_with("kilo/")) {
            let (status, ct, body) =
                get(base, &format!("/v1/models/{id}"), Some(&key), anthropic).await;
            assert_eq!(
                (status, ct, body),
                (
                    unknown_status,
                    unknown_ct.clone(),
                    unknown.replace("no-such-model", id)
                ),
                "{id}, anthropic {anthropic}"
            );
            // The owner and an unscoped key are answered as before.
            let (status, _, _) = get(
                base,
                &format!("/v1/models/{id}"),
                Some(&f.gw.key),
                anthropic,
            )
            .await;
            assert_eq!(status, 200, "owner: {id}");
            let (status, _, _) = get(
                base,
                &format!("/v1/models/{id}"),
                Some(&secret("unscoped")),
                anthropic,
            )
            .await;
            assert_eq!(status, 200, "unscoped: {id}");
        }
    }
}

#[tokio::test]
async fn anthropic_paging_walks_the_scoped_list() {
    let f = fixture(true).await;
    let base = &f.gw.base;
    let key = secret("pattern");
    let (status, _, body) = get(base, "/v1/models?limit=2", Some(&key), true).await;
    assert_eq!(status, 200, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["first_id"], "embed/e5-small");
    assert_eq!(v["last_id"], "qwen-big");
    assert_eq!(v["has_more"], true);
    let (status, _, body) = get(
        base,
        "/v1/models?limit=2&after_id=qwen-big",
        Some(&key),
        true,
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(ids_of(&body), set(&["qwen-small"]));
    // A cursor outside the scope is a cursor outside the list.
    let (out, _, out_body) = get(base, "/v1/models?after_id=fast", Some(&key), true).await;
    let (unknown, _, unknown_body) =
        get(base, "/v1/models?after_id=no-such-model", Some(&key), true).await;
    assert_eq!(out, 400, "{out_body}");
    assert_eq!(
        (out, out_body),
        (unknown, unknown_body.replace("no-such-model", "fast"))
    );
}

#[tokio::test]
async fn the_voices_of_a_model_outside_the_scope_are_refused_as_its_speech_is() {
    let f = fixture(true).await;
    let base = &f.gw.base;
    let voices = "/v1/audio/voices?model=audio/kokoro";
    let (status, _, body) = get(base, voices, Some(&secret("kilo")), false).await;
    assert_eq!(status, 403, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["error"]["code"], "key_scope", "{v}");
    // The same refusal `/v1/audio/speech` gives that key for that model.
    let speech = reqwest::Client::new()
        .post(format!("{base}/v1/audio/speech"))
        .header("authorization", format!("Bearer {}", secret("kilo")))
        .json(&json!({"model": "audio/kokoro", "input": "hi", "voice": "narrator"}))
        .send()
        .await
        .unwrap();
    assert_eq!(speech.status().as_u16(), 403);
    let s: Value = speech.json().await.unwrap();
    assert_eq!(s["error"], v["error"]);
    // An unscoped key and the owner get past the scope, as before.
    for key in [secret("unscoped"), f.gw.key.clone()] {
        let (status, _, body) = get(base, voices, Some(&key), false).await;
        assert!(!body.contains("key_scope"), "{status} {body}");
    }
}

#[tokio::test]
async fn a_paired_device_lists_only_its_scope() {
    let f = fixture(true).await;
    let device = crate::support::device_pair::pair(
        &f.state,
        &f.gw,
        "phone",
        json!({"scope_mode": "allow", "scope_patterns": "qwen-*"}),
    )
    .await;
    let resp = device
        .client
        .get(format!("{}/v1/models", f.gw.base))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    assert_eq!(
        ids_of(&resp.text().await.unwrap()),
        set(&["qwen-big", "qwen-small"])
    );
    let resp = device
        .client
        .get(format!("{}/v1/models/kilo/openai/gpt-5-mini", f.gw.base))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 404);
}

#[tokio::test]
async fn a_responses_run_outside_the_scope_is_refused_before_it_is_routed() {
    let f = fixture(true).await;
    let base = &f.gw.base;
    let run = |key: String, model: &'static str| {
        let base = base.clone();
        async move {
            let resp = reqwest::Client::new()
                .post(format!("{base}/v1/responses"))
                .header("authorization", format!("Bearer {key}"))
                .json(&json!({"model": model, "input": "hi", "max_output_tokens": 16}))
                .send()
                .await
                .unwrap();
            let status = resp.status().as_u16();
            (status, resp.json::<Value>().await.unwrap_or(Value::Null))
        }
    };
    // A held local model, an embedder and a name that does not exist: one
    // answer, the scope's, where the hold, the class check and the not-found
    // used to tell them apart.
    for model in ["qwen-small", "embed/e5-small", "no-such-model"] {
        let (status, v) = run(secret("kilo"), model).await;
        assert_eq!(
            (status, v["error"]["code"].clone()),
            (403, json!("key_scope")),
            "{model}: {v}"
        );
    }
    // Inside the scope the run goes on to the mock.
    let (status, v) = run(secret("kilo"), "kilo/openai/gpt-5-mini").await;
    assert_eq!(status, 200, "{v}");
    // Unscoped, the routing answers as it did.
    let (status, v) = run(secret("unscoped"), "qwen-small").await;
    assert_eq!(v["error"]["code"], "gpu_hold", "{status} {v}");
    let (status, v) = run(secret("unscoped"), "no-such-model").await;
    assert_eq!(status, 404, "{v}");
}

/// The first note of `id`'s entry as `bearer` is listed and retrieved it,
/// in both dialects (all four must agree), and the raw bodies.
async fn first_note(base: &str, bearer: &str, id: &str) -> (String, Vec<String>) {
    let mut notes = BTreeSet::new();
    let mut bodies = Vec::new();
    for anthropic in [false, true] {
        let (status, _, list) = get(base, "/v1/models?limit=1000", Some(bearer), anthropic).await;
        assert_eq!(status, 200, "{list}");
        let v: Value = serde_json::from_str(&list).unwrap();
        let entry = v["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["id"] == id)
            .unwrap_or_else(|| panic!("{id} is not listed: {v}"))
            .clone();
        notes.insert(entry["notes"][0].as_str().unwrap().to_string());
        let (status, _, one) =
            get(base, &format!("/v1/models/{id}"), Some(bearer), anthropic).await;
        assert_eq!(status, 200, "{one}");
        let v: Value = serde_json::from_str(&one).unwrap();
        notes.insert(v["notes"][0].as_str().unwrap().to_string());
        bodies.push(entry.to_string());
        bodies.push(one);
    }
    assert_eq!(
        notes.len(),
        1,
        "list and retrieve, both dialects: {notes:?}"
    );
    (notes.into_iter().next().unwrap(), bodies)
}

/// Insert a client key named `name` with an allow scope of `patterns`.
async fn allow_key(f: &Fixture, name: &str, patterns: &str) -> String {
    sqlx::query(
        "INSERT INTO api_keys (name, key_hash, enabled, scope_mode, scope_patterns)
         VALUES (?1, ?2, 1, 'allow', ?3)",
    )
    .bind(name)
    .bind(hash_api_key(&secret(name)))
    .bind(patterns)
    .execute(&f.state.db)
    .await
    .unwrap();
    f.state.reload_snapshot().await.unwrap();
    secret(name)
}

#[tokio::test]
async fn a_candidate_alias_note_names_only_the_candidates_the_key_may_use() {
    let f = fixture(true).await;
    let base = &f.gw.base;
    let whole = "Candidate alias: primary 'qwen-small', alternates qwen-big.";
    for key in [f.gw.key.clone(), secret("unscoped"), secret("deny-cloud")] {
        assert_eq!(first_note(base, &key, "smart").await.0, whole);
    }
    // Allowed the alias alone: told there are candidates, not which.
    let (note, bodies) = first_note(base, &secret("candidate"), "smart").await;
    assert_eq!(
        note,
        "Candidate alias: a primary this key cannot use by name, 1 alternate this key cannot \
         use by name."
    );
    for body in bodies {
        assert!(!body.contains("qwen-"), "{body}");
    }
    // Allowed one candidate too: that one is named.
    let key = allow_key(&f, "candidate-big", "smart\nqwen-big").await;
    assert_eq!(
        first_note(base, &key, "smart").await.0,
        "Candidate alias: a primary this key cannot use by name, alternates qwen-big."
    );
}

#[tokio::test]
async fn an_alias_whose_target_is_not_in_its_catalog_names_it_only_to_a_key_that_may_use_it() {
    let f = fixture(true).await;
    let base = &f.gw.base;
    let kilo: (i64,) = sqlx::query_as("SELECT id FROM upstreams WHERE name = 'kilo'")
        .fetch_one(&f.state.db)
        .await
        .unwrap();
    store::insert_alias(
        &f.state.db,
        &NewAlias {
            alias: "ghost".into(),
            upstream_id: kilo.0,
            upstream_model_id: "openai/gpt-ghost".into(),
            param_overrides: Default::default(),
            enabled: true,
            capabilities_override: None,
            fallback: None,
        },
    )
    .await
    .unwrap();
    f.state.reload_snapshot().await.unwrap();
    let whole = "The upstream catalog of 'kilo' does not list this model, so nothing about its \
                 capabilities could be read; requests are still forwarded to 'openai/gpt-ghost' \
                 there.";
    assert_eq!(first_note(base, &f.gw.key, "ghost").await.0, whole);
    let key = allow_key(&f, "ghost-and-kilo", "ghost\nkilo/*").await;
    assert_eq!(first_note(base, &key, "ghost").await.0, whole);
    let key = allow_key(&f, "ghost-only", "ghost").await;
    let (note, bodies) = first_note(base, &key, "ghost").await;
    assert_eq!(
        note,
        "The upstream catalog of 'kilo' does not list this model, so nothing about its \
         capabilities could be read; requests are still forwarded to the model this alias \
         names there, which this key cannot use by name."
    );
    for body in bodies {
        assert!(!body.contains("gpt-ghost"), "{body}");
    }
}

#[tokio::test]
async fn head_and_a_deny_scope_retrieve_an_id_outside_the_scope_as_an_unknown_one() {
    let f = fixture(true).await;
    let base = &f.gw.base;
    let head = |key: String, id: &'static str| {
        let base = base.clone();
        async move {
            let r = reqwest::Client::new()
                .head(format!("{base}/v1/models/{id}"))
                .header("authorization", format!("Bearer {key}"))
                .send()
                .await
                .unwrap();
            let ct = r
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_string();
            (r.status().as_u16(), ct)
        }
    };
    let unknown = head(secret("kilo"), "no-such-model").await;
    assert_eq!(unknown.0, 404);
    assert_eq!(head(secret("kilo"), "qwen-small").await, unknown);
    assert_eq!(head(secret("kilo"), "kilo/openai/gpt-5-mini").await.0, 200);
    assert_eq!(head(secret("unscoped"), "qwen-small").await.0, 200);
    // A deny scope: what it excludes is an unknown id, the rest is there.
    for anthropic in [false, true] {
        let key = secret("deny-cloud");
        let (status, ct, unknown) =
            get(base, "/v1/models/no-such-model", Some(&key), anthropic).await;
        assert_eq!(status, 404);
        let excluded = get(base, "/v1/models/fast", Some(&key), anthropic).await;
        assert_eq!(
            excluded,
            (status, ct, unknown.replace("no-such-model", "fast"))
        );
        let (status, _, _) = get(base, "/v1/models/qwen-small", Some(&key), anthropic).await;
        assert_eq!(status, 200);
    }
}

#[tokio::test]
async fn probing_the_engine_for_the_voices_of_a_model_outside_the_scope_is_refused_too() {
    let f = fixture(true).await;
    let base = &f.gw.base;
    let (status, _, plain) = get(
        base,
        "/v1/audio/voices?model=audio/kokoro",
        Some(&secret("kilo")),
        false,
    )
    .await;
    assert_eq!(status, 403, "{plain}");
    let (status, _, probed) = get(
        base,
        "/v1/audio/voices?model=audio/kokoro&probe=engine",
        Some(&secret("kilo")),
        false,
    )
    .await;
    assert_eq!(status, 403, "{probed}");
    let (p, q): (Value, Value) = (
        serde_json::from_str(&plain).unwrap(),
        serde_json::from_str(&probed).unwrap(),
    );
    assert_eq!(q["error"]["code"], "key_scope");
    assert_eq!(p["error"], q["error"]);
    // Nothing was started for it.
    assert!(f.state.runtime().list().is_empty());
}
