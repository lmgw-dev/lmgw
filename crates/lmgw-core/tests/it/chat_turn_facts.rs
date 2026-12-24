//! A Chat turn that fails says, beside its sentence, the code the Chat words
//! it by and the facts that wording needs, in its `error` frame and on the
//! `failed` row it keeps, so a reload words it the same: a provider not
//! reached at all is `upstream_unreachable`, an answer with an error status
//! stays `upstream`, a prompt too long for the model is
//! `context_length_exceeded` with the prompt, the limit and the last message
//! alone, the GPU hold is `gpu_hold`, and a local model that did not start
//! for the turn is `model_start_failed` with its row and the line of its
//! start that names why.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use lmgw_core::config::{Protocol, Settings, UpstreamKind};
use lmgw_core::erased::Erased;
use lmgw_core::runtime::registry::{CmdOutput, CommandRunner, Registry};
use lmgw_core::state::{AppState, SharedState};
use lmgw_core::store::{self, NewLocalModel};
use serde_json::{json, Value};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::chat_actions::{gateway, gateway_at, get_json, post, sse_events};
use crate::common::{self, Gw};

/// A thread on `model`, one message sent: its `error` frame and the reply
/// row the read lists.
async fn failed_turn(gw: &Gw, model: &str, text: &str) -> (Value, Value) {
    let tid = post(gw, "/chat/api/threads", json!({"model_alias": model}))
        .await
        .json::<Value>()
        .await
        .unwrap()["id"]
        .as_i64()
        .unwrap();
    let body = post(
        gw,
        &format!("/chat/api/threads/{tid}/send"),
        json!({"content": text}),
    )
    .await
    .text()
    .await
    .unwrap();
    let error = sse_events(&body)
        .into_iter()
        .find(|(e, _)| e == "error")
        .map(|(_, v)| v)
        .unwrap_or_else(|| panic!("no error frame: {body}"));
    let messages = get_json(gw, &format!("/chat/api/threads/{tid}")).await["messages"].clone();
    let reply = messages[1].clone();
    assert_eq!(reply["end"], "failed", "{reply}");
    (error, reply)
}

/// The frame's code and facts, which the stored row repeats.
fn said(error: &Value, reply: &Value) -> (String, Value) {
    assert_eq!(reply["error_code"], error["code"], "{reply} {error}");
    assert_eq!(
        reply.get("error_facts"),
        error.get("facts"),
        "{reply} {error}"
    );
    (
        error["code"].as_str().unwrap().to_string(),
        error.get("facts").cloned().unwrap_or(Value::Null),
    )
}

#[tokio::test]
async fn a_provider_not_reached_is_upstream_unreachable() {
    let port = crate::support::device_link::free_port();
    let (_state, gw) = gateway_at(
        &format!("http://127.0.0.1:{port}"),
        UpstreamKind::Generic,
        Protocol::OpenaiCompatible,
    )
    .await;
    let (error, reply) = failed_turn(&gw, "m", "hi").await;
    let (code, facts) = said(&error, &reply);
    assert_eq!(code, "upstream_unreachable", "{error}");
    assert_eq!(facts, json!({"model": "m"}));
}

#[tokio::test]
async fn an_error_status_stays_upstream_without_facts() {
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(500).set_body_string("upstream on fire"))
        .mount(&mock)
        .await;
    let (_state, gw) = gateway(&mock, UpstreamKind::Generic, Protocol::OpenaiCompatible).await;
    let (error, reply) = failed_turn(&gw, "m", "hi").await;
    let (code, facts) = said(&error, &reply);
    assert_eq!(code, "upstream", "{error}");
    assert!(facts.is_null(), "{error}");
}

#[tokio::test]
async fn a_prompt_too_long_names_the_prompt_the_limit_and_the_last_message() {
    let mock = MockServer::start().await;
    // Whichever route the OpenAI platform's egress posts to.
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({"error": {
            "message": "This model's maximum context length is 16384 tokens. However, your \
                        messages resulted in 104000 tokens.",
            "type": "invalid_request_error",
            "param": "messages",
            "code": "context_length_exceeded",
        }})))
        .mount(&mock)
        .await;
    let (_state, gw) = gateway(&mock, UpstreamKind::Generic, Protocol::Openai).await;
    let (error, reply) = failed_turn(&gw, "m", "a message of a few words").await;
    let (code, facts) = said(&error, &reply);
    assert_eq!(code, "context_length_exceeded", "{error}");
    assert_eq!(facts["model"], "m");
    assert_eq!(facts["prompt_tokens"], 104_000);
    assert_eq!(facts["limit"], 16_384);
    let last = facts["last_message_tokens"].as_u64().expect("counted");
    assert!((1..20).contains(&last), "{facts}");
}

/// A podman that runs nothing: every container it makes has exited, with a
/// llama-server log of a bad flag value.
struct Dead;

const LOG: &str = "\
0.00.279.831 I srv    load_model: loading model '/models/m.gguf'
0.00.279.900 E invalid value for --rope-scaling: 'bogus-value'
0.01.066.129 E srv  server_run_i: exiting due to model loading error";

impl CommandRunner for Dead {
    fn run<'a>(
        &'a self,
        _program: &'a str,
        args: &'a [String],
    ) -> Erased<'a, std::io::Result<CmdOutput>> {
        let out = |stdout: &str| CmdOutput {
            status: 0,
            stdout: stdout.into(),
            stderr: String::new(),
        };
        Box::pin(async move {
            Ok(match args[0].as_str() {
                "inspect" => out(r#"[{"State":{"Status":"exited","Running":false,"ExitCode":1}}]"#),
                "logs" => out(LOG),
                _ => out(""),
            })
        })
    }
}

/// A gateway whose one local chat row `m` never starts.
async fn local(dir: &tempfile::TempDir) -> (SharedState, Gw, i64) {
    let state = AppState::init_for_tests().await.unwrap();
    let dead = crate::support::device_link::free_port();
    let ports = Arc::new(Mutex::new(VecDeque::<u16>::new()));
    state.set_runtime_for_tests(Arc::new(Registry::with_ports(
        Arc::new(Dead),
        reqwest::Client::new(),
        Arc::new(move || Ok(ports.lock().unwrap().pop_front().unwrap_or(dead))),
    )));
    let mut s = Settings::default();
    s.router.models_dir = dir.path().display().to_string();
    s.vram.load_timeout_seconds = 20;
    s.vram.unload_timeout_seconds = 5;
    store::save_settings(&state.db, &s).await.unwrap();
    std::fs::write(dir.path().join("m.gguf"), b"not a gguf").unwrap();
    let id = store::insert_local_model(
        &state.db,
        &NewLocalModel {
            model_id: "m".into(),
            gguf_path: "m.gguf".into(),
            params: Default::default(),
            args: vec![],
            idle_seconds: 0,
            enabled: true,
            public: true,
            image: None,
            extra_run_args: None,
            warm_start: false,
            fallback: None,
            capabilities_override: None,
            ladder: vec![],
        },
    )
    .await
    .unwrap();
    state.reload_snapshot().await.unwrap();
    let gw = common::serve(state.clone()).await;
    (state, gw, id)
}

#[tokio::test]
async fn the_hold_and_a_start_that_failed_say_their_facts() {
    let dir = tempfile::tempdir().unwrap();
    let (state, gw, id) = local(&dir).await;

    lmgw_core::ops::hold_set(&state, true).await.unwrap();
    let (error, reply) = failed_turn(&gw, "m", "hi").await;
    let (code, facts) = said(&error, &reply);
    assert_eq!(code, "gpu_hold", "{error}");
    assert_eq!(facts, json!({"model": "m"}));

    lmgw_core::ops::hold_set(&state, false).await.unwrap();
    let (error, reply) = failed_turn(&gw, "m", "hi").await;
    let (code, facts) = said(&error, &reply);
    assert_eq!(code, "model_start_failed", "{error}");
    assert_eq!(
        facts,
        json!({"model": "m", "row": {"class": "chat", "id": id},
               "reason": "invalid value for --rope-scaling: 'bogus-value'"}),
        "{error}"
    );
    // `/v1` keeps the gateway's own code for the same failure.
    let v1 = gw
        .client()
        .post(format!("{gw}/v1/chat/completions"))
        .json(&json!({"model": "m", "messages": [{"role": "user", "content": "hi"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(v1.status().as_u16(), 502);
    let body: Value = v1.json().await.unwrap();
    assert_ne!(body["error"]["code"], "model_start_failed", "{body}");
}
