//! What a key with a model scope is told by `/v1/realtime` (usage-analytics
//! design §4.2, realtime design §10.2): a name of its own outside the scope
//! is refused alike whether it exists or not, at the handshake and on a
//! `session.update` of the chat, transcription and speech models; and a
//! model the owner's settings chose that the key may not use is refused,
//! or reported broken, without its name. `?model=gpt-realtime` still reaches
//! an in-scope default, which the session names as before.

use lmgw_core::config::{hash_api_key, KeyPolicy, ScopeMode, Settings};
use lmgw_core::state::SharedState;
use lmgw_core::store::{self, NewAlias};
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Error as WsError;

use crate::support::realtime_audio::{add_asr_alias_named, asr_fake, AsrFake};
use crate::support::realtime_fakes::{
    chat_fake, gateway, next_event, open, send, ChatFake, Ws, KEY,
};
use crate::support::realtime_tts::{add_tts_alias, tts_fake, TtsFake, TTS_ALIAS, VOICES};

/// The phrase a refusal says for a model the key may not use.
const OUTSIDE: &str = "a model outside this key's scope";

struct World {
    state: SharedState,
    addr: String,
    _fakes: (ChatFake, AsrFake, TtsFake),
}

/// A gateway with the chat aliases `chatty` and `other`, the ASR aliases
/// `hear` and `hear-too`, the TTS aliases `speak` and `speak-too`, the
/// defaults `chatty` / `hear` / `speak` (changed by `tweak`), and the key
/// [`KEY`] allowed `patterns`.
async fn world(patterns: &str, tweak: impl FnOnce(&mut Settings)) -> World {
    let chat = chat_fake().await;
    let policy = KeyPolicy {
        scope_mode: ScopeMode::Allow,
        scope_patterns: patterns.into(),
        ..Default::default()
    };
    let (state, addr) = gateway(&chat, true, Some(policy), |s| {
        s.realtime.default_model = "chatty".into();
        s.realtime.asr_alias = "hear".into();
        s.realtime.tts_alias = TTS_ALIAS.into();
        s.realtime.default_voice = "alba".into();
        tweak(s);
    })
    .await;
    let asr = asr_fake().await;
    add_asr_alias_named(&state, &asr, "hear").await;
    add_asr_alias_named(&state, &asr, "hear-too").await;
    let tts = tts_fake(&VOICES).await;
    add_tts_alias(&state, &tts).await;
    let up: (i64,) = sqlx::query_as("SELECT upstream_id FROM models WHERE alias = ?1")
        .bind(TTS_ALIAS)
        .fetch_one(&state.db)
        .await
        .unwrap();
    store::insert_alias(
        &state.db,
        &NewAlias {
            alias: "speak-too".into(),
            upstream_id: up.0,
            upstream_model_id: "other-voice".into(),
            param_overrides: Default::default(),
            enabled: true,
            capabilities_override: Some(json!({ "capabilities": {
                "task": "tts", "endpoints": ["/v1/audio/speech"], "source": "owner"
            } })),
            fallback: None,
        },
    )
    .await
    .unwrap();
    state.reload_snapshot().await.unwrap();
    World {
        state,
        addr,
        _fakes: (chat, asr, tts),
    }
}

/// A second client key, `name`, allowed `patterns`: its bearer.
async fn another_key(w: &World, name: &str, patterns: &str) -> String {
    let secret = format!("lmgw-realtime-scope-{name}");
    sqlx::query(
        "INSERT INTO api_keys (name, key_hash, enabled, scope_mode, scope_patterns)
         VALUES (?1, ?2, 1, 'allow', ?3)",
    )
    .bind(name)
    .bind(hash_api_key(&secret))
    .bind(patterns)
    .execute(&w.state.db)
    .await
    .unwrap();
    w.state.reload_snapshot().await.unwrap();
    format!("Bearer {secret}")
}

fn bearer() -> String {
    format!("Bearer {KEY}")
}

/// A handshake that must be refused before the 101: its status and body.
async fn refused(addr: &str, path_and_query: &str, bearer: &str) -> (u16, Value) {
    let mut req = format!("ws://{addr}{path_and_query}")
        .into_client_request()
        .unwrap();
    req.headers_mut()
        .insert("authorization", bearer.parse().unwrap());
    match tokio_tungstenite::connect_async(req).await {
        Ok(_) => panic!("{path_and_query}: expected a refusal, got the upgrade"),
        Err(WsError::Http(resp)) => {
            let body = resp
                .body()
                .as_deref()
                .and_then(|b| serde_json::from_slice(b).ok())
                .unwrap_or(Value::Null);
            (resp.status().as_u16(), body)
        }
        Err(e) => panic!("handshake failed below HTTP: {e}"),
    }
}

async fn session(w: &World, path_and_query: &str, bearer: &str) -> (Ws, Value) {
    let auth = [("authorization", bearer)];
    let mut ws = open(&w.addr, path_and_query, &auth).await;
    let created = next_event(&mut ws).await;
    assert_eq!(created["type"], "session.created", "{created}");
    (ws, created)
}

/// The `error` a `session.update` of `fields` answers with.
async fn update_refused(ws: &mut Ws, fields: Value) -> Value {
    let mut session = json!({"type": "realtime"});
    for (k, v) in fields.as_object().unwrap() {
        session[k] = v.clone();
    }
    send(ws, json!({"type": "session.update", "session": session})).await;
    let e = next_event(ws).await;
    assert_eq!(e["type"], "error", "{fields}: {e}");
    e
}

/// The fields of a `session.update` that names one model.
type Fields = dyn Fn(&str) -> Value;

/// `error` with the name it was asked for replaced, so two refusals of two
/// names compare.
fn without(v: &Value, name: &str) -> Value {
    serde_json::from_str(&v.to_string().replace(name, "<name>")).unwrap()
}

#[tokio::test]
async fn a_realtime_name_outside_the_scope_is_refused_alike_whether_it_exists_or_not() {
    let w = world("chatty\nhear\nspeak", |_| {}).await;
    let b = bearer();

    // The handshake: a chat alias, an ASR and a TTS alias, and a name that
    // is none, are the one 403.
    let (status, unknown) = refused(&w.addr, "/v1/realtime?model=no-such-model", &b).await;
    assert_eq!(
        (status, &unknown["error"]["code"]),
        (403, &json!("key_scope"))
    );
    for name in ["other", "hear-too", "speak-too"] {
        let (status, body) = refused(&w.addr, &format!("/v1/realtime?model={name}"), &b).await;
        assert_eq!(status, 403, "{name}: {body}");
        assert_eq!(
            without(&body, name),
            without(&unknown, "no-such-model"),
            "{name}"
        );
    }
    // Inside the scope an unknown name is still unknown.
    let wide = another_key(&w, "wide", "cha*\nhear\nspeak").await;
    let (status, body) = refused(&w.addr, "/v1/realtime?model=chat-nope", &wide).await;
    assert_eq!(
        (status, &body["error"]["code"]),
        (404, &json!("unknown_alias"))
    );

    // An OpenAI Realtime name reaches the in-scope default, named as before.
    let (mut ws, created) = session(&w, "/v1/realtime?model=gpt-realtime", &b).await;
    let resolved = &created["session"]["lmgw"]["resolved"];
    assert_eq!(resolved["chat"], "chatty");
    assert_eq!(resolved["asr"], "hear");
    assert_eq!(resolved["tts"], TTS_ALIAS);

    // session.update: the chat model, the transcription model and the
    // speech model, each an existing name, one of another task and an
    // unknown one.
    let asked = |name: &str| json!({"model": name});
    let heard = |name: &str| json!({"audio": {"input": {"transcription": {"model": name}}}});
    let spoken = |name: &str| json!({"lmgw": {"tts_model": name}});
    let cases: [(&str, &Fields, &[&str]); 3] = [
        ("session.model", &asked, &["other", "speak-too"]),
        (
            "session.audio.input.transcription.model",
            &heard,
            &["hear-too", "other"],
        ),
        ("session.lmgw.tts_model", &spoken, &["speak-too", "other"]),
    ];
    for (param, fields, existing) in cases {
        let unknown = update_refused(&mut ws, fields("no-such-model")).await;
        assert_eq!(unknown["error"]["code"], "key_scope", "{param}: {unknown}");
        assert_eq!(unknown["error"]["param"], param);
        for name in existing {
            let e = update_refused(&mut ws, fields(name)).await;
            assert_eq!(
                without(&e["error"], name),
                without(&unknown["error"], "no-such-model"),
                "{param}: {name}"
            );
        }
    }
}

#[tokio::test]
async fn a_default_the_key_may_not_use_is_refused_without_its_name() {
    let b = bearer();
    // The chat default, through no name, an OpenAI name and the model map.
    let w = world("chatty\nhear\nspeak", |s| {
        s.realtime.default_model = "other".into();
        s.realtime
            .model_map
            .insert("my-voice".into(), "other".into());
    })
    .await;
    for (query, what) in [
        (
            "",
            "the default realtime model (the setting realtime.default_model)",
        ),
        (
            "?model=gpt-realtime",
            "the default realtime model (the setting realtime.default_model)",
        ),
        (
            "?model=my-voice",
            "the realtime model the setting realtime.model_map maps this name to",
        ),
    ] {
        let (status, body) = refused(&w.addr, &format!("/v1/realtime{query}"), &b).await;
        assert_eq!((status, &body["error"]["code"]), (403, &json!("key_scope")));
        assert_eq!(
            body["error"]["message"],
            format!("key 'voice' is not allowed to use {what}: it is outside this key's scope"),
            "{query}"
        );
    }
    // And on an update that switches to it.
    let (mut ws, _) = session(&w, "/v1/realtime?model=chatty", &b).await;
    let e = update_refused(&mut ws, json!({"model": "gpt-realtime-2.1"})).await;
    assert_eq!(e["error"]["code"], "key_scope");
    assert_eq!(e["error"]["param"], "session.model");
    assert!(!e.to_string().contains("other"), "{e}");
    // The request_logs row still names it, for the owner.
    let (rows,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM request_logs WHERE error_kind = 'key_scope' AND requested_alias = \
         'other'",
    )
    .fetch_one(&w.state.db)
    .await
    .unwrap();
    assert!(rows >= 1);

    // The speech-to-text and the text-to-speech defaults.
    let w = world("chatty\nspeak", |_| {}).await;
    let (status, body) = refused(&w.addr, "/v1/realtime?model=chatty", &b).await;
    assert_eq!(status, 403);
    assert_eq!(
        body["error"]["message"],
        "key 'voice' is not allowed to use the default speech-to-text model (the setting \
         realtime.asr_alias): it is outside this key's scope"
    );
    let w = world("chatty\nhear", |_| {}).await;
    let (status, body) = refused(&w.addr, "/v1/realtime?model=chatty", &b).await;
    assert_eq!(status, 403);
    assert_eq!(
        body["error"]["message"],
        "key 'voice' is not allowed to use the default text-to-speech model (the setting \
         realtime.tts_alias): it is outside this key's scope"
    );
}

#[tokio::test]
async fn a_broken_realtime_setting_names_its_model_only_to_a_key_that_may_use_it() {
    let b = bearer();
    // The chat default names a speech model, which is no chat alias.
    let w = world("chatty\nhear", |s| {
        s.realtime.default_model = TTS_ALIAS.into()
    })
    .await;
    let (status, body) = refused(&w.addr, "/v1/realtime", &b).await;
    assert_eq!(
        (status, &body["error"]["code"]),
        (404, &json!("unknown_alias"))
    );
    let message = body["error"]["message"].as_str().unwrap();
    assert!(message.contains(OUTSIDE), "{message}");
    assert!(!message.contains(TTS_ALIAS), "{message}");
    let wide = another_key(&w, "wide", "chatty\nhear\nspeak").await;
    let (_, body) = refused(&w.addr, "/v1/realtime", &wide).await;
    let message = body["error"]["message"].as_str().unwrap();
    assert!(
        message.starts_with("unknown model alias: speak (named by"),
        "{message}"
    );

    // The speech setting names a chat alias: the session opens and an
    // audio response says the setting is broken.
    let w = world("chatty\nhear", |s| s.realtime.tts_alias = "other".into()).await;
    let (mut ws, created) = session(&w, "/v1/realtime?model=chatty", &b).await;
    assert_eq!(created["session"]["lmgw"]["resolved"]["tts"], Value::Null);
    send(&mut ws, json!({"type": "response.create"})).await;
    let e = next_event(&mut ws).await;
    assert_eq!(e["error"]["code"], "tts_not_configured", "{e}");
    let message = e["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("the setting realtime.tts_alias names a model outside this key's scope"),
        "{message}"
    );
    let wide = another_key(&w, "wide", "chatty\nhear\nother").await;
    let (mut ws, _) = session(&w, "/v1/realtime?model=chatty", &wide).await;
    send(&mut ws, json!({"type": "response.create"})).await;
    let e = next_event(&mut ws).await;
    let message = e["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("the setting realtime.tts_alias names 'other'"),
        "{message}"
    );
}
