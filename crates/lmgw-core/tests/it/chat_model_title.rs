//! A conversation's own model writes its title after the first reply, asked
//! of the route that answered that reply and of no other: on a llama-server
//! the thread's derived title becomes the model's answer, cleaned, once; a
//! renamed thread keeps its name; a cloud-answered thread keeps its first
//! line unless the setting allows cloud titles; a reply a fallback answered
//! asks for none, the setting on or off; under the GPU hold none is asked
//! and nothing starts; an upstream switched off while the reply streamed is
//! asked nothing, and its fallback nothing either; a failed reply asks for
//! none; and the title's request row is marked apart from the turn's.

use std::time::Duration;

use lmgw_core::config::{Protocol, UpstreamKind};
use lmgw_core::store::{self, NewAlias, NewLocalModel, NewUpstream};
use serde_json::{json, Value};
use wiremock::matchers::{body_partial_json, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::chat_actions::{gateway, get_json, openai_sse, post};
use crate::common::{serve, Gw};
use crate::support::gpu_world::{Gpu, GIB};

/// Streamed turns answer "first answer" (after `delay`); the title request
/// (not streamed) answers `title`.
async fn mock_after(title: &str, delay: Duration) -> MockServer {
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .and(body_partial_json(json!({"stream": true})))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw(openai_sse("first answer", 5, 3), "text/event-stream")
                .set_delay(delay),
        )
        .with_priority(1)
        .mount(&mock)
        .await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "t", "object": "chat.completion", "created": 1, "model": "tgt-model",
            "choices": [{"index": 0, "finish_reason": "stop",
                         "message": {"role": "assistant", "content": title}}],
            "usage": {"prompt_tokens": 9, "completion_tokens": 4, "total_tokens": 13},
        })))
        .with_priority(5)
        .mount(&mock)
        .await;
    mock
}

async fn mock(title: &str) -> MockServer {
    mock_after(title, Duration::ZERO).await
}

/// The title requests the mock saw: its non-streamed posts.
async fn title_requests(mock: &MockServer) -> Vec<Value> {
    mock.received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path().ends_with("/chat/completions"))
        .filter_map(|r| serde_json::from_slice::<Value>(&r.body).ok())
        .filter(|b| b["stream"] != true)
        .collect()
}

async fn thread(gw: &Gw, model: &str) -> i64 {
    post(gw, "/chat/api/threads", json!({"model_alias": model}))
        .await
        .json::<Value>()
        .await
        .unwrap()["id"]
        .as_i64()
        .unwrap()
}

async fn send(gw: &Gw, tid: i64, text: &str) -> String {
    post(
        gw,
        &format!("/chat/api/threads/{tid}/send"),
        json!({"content": text}),
    )
    .await
    .text()
    .await
    .unwrap()
}

async fn title(gw: &Gw, tid: i64) -> String {
    get_json(gw, &format!("/chat/api/threads/{tid}")).await["thread"]["title"]
        .as_str()
        .unwrap()
        .to_string()
}

/// The thread's title once it is `want`, or what it still is after a while.
async fn title_becomes(gw: &Gw, tid: i64, want: &str) -> String {
    for _ in 0..100 {
        let now = title(gw, tid).await;
        if now == want {
            return now;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    title(gw, tid).await
}

/// Long enough for a title request that was started to have landed.
async fn settle() {
    tokio::time::sleep(Duration::from_millis(400)).await;
}

async fn cloud_titles(state: &lmgw_core::state::SharedState, on: bool) {
    let mut s = state.snapshot().settings.clone();
    s.chat_titles_from_cloud = on;
    store::save_settings(&state.db, &s).await.unwrap();
    state.reload_snapshot().await.unwrap();
}

/// A plain alias `name` on an OpenAI-compatible upstream at `mock`.
async fn cloud_alias(state: &lmgw_core::state::SharedState, name: &str, mock: &MockServer) {
    let up = store::insert_upstream(
        &state.db,
        &NewUpstream {
            name: format!("cloud-{name}"),
            protocol: Protocol::OpenaiCompatible,
            kind: UpstreamKind::Generic,
            base_url: mock.uri(),
            api_key: Some("sk-cloud".into()),
            extra_headers: vec![],
            timeout_ms: 5_000,
            enabled: true,
            expose_all: false,
            expose_prefix: String::new(),
            supports_responses: false,
            catalog_all_modalities: true,
        },
    )
    .await
    .unwrap();
    store::insert_alias(
        &state.db,
        &NewAlias {
            alias: name.into(),
            upstream_id: up,
            upstream_model_id: "gpt".into(),
            param_overrides: Default::default(),
            enabled: true,
            capabilities_override: None,
            fallback: None,
        },
    )
    .await
    .unwrap();
    state.reload_snapshot().await.unwrap();
}

/// A local chat row `id` on a fake card, with `fallback`.
fn row(id: &str, fallback: Option<&str>) -> NewLocalModel {
    NewLocalModel {
        model_id: id.into(),
        gguf_path: format!("{id}.gguf"),
        params: Default::default(),
        args: vec![],
        idle_seconds: 0,
        enabled: true,
        public: true,
        image: None,
        extra_run_args: None,
        warm_start: false,
        fallback: fallback.map(str::to_string),
        capabilities_override: None,
        ladder: vec![],
    }
}

/// The non-streamed chat posts a fake card's containers got.
async fn local_title_requests(g: &Gpu) -> usize {
    g.posted()
        .await
        .iter()
        .filter(|r| r.url.path() == "/v1/chat/completions")
        .filter_map(|r| serde_json::from_slice::<Value>(&r.body).ok())
        .filter(|b| b["stream"] != true)
        .count()
}

#[tokio::test]
async fn a_llama_server_conversation_gets_its_title_from_its_model() {
    let mock = mock("\"Gateway setup notes.\"").await;
    let (state, gw) = gateway(&mock, UpstreamKind::LlamaServer, Protocol::LlamaCpp).await;
    let tid = thread(&gw, "m").await;
    send(&gw, tid, "# How do I set the gateway up?").await;
    assert_eq!(
        title_becomes(&gw, tid, "Gateway setup notes").await,
        "Gateway setup notes"
    );
    let row = store::get_chat_thread(&state.db, tid)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.title_source, "model");

    let asked = title_requests(&mock).await;
    assert_eq!(asked.len(), 1, "{asked:?}");
    let body = &asked[0];
    assert_eq!(body["max_tokens"], 64, "{body}");
    assert_eq!(
        body["chat_template_kwargs"]["enable_thinking"], false,
        "{body}"
    );
    let roles: Vec<&str> = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["role"].as_str().unwrap())
        .collect();
    assert_eq!(roles, ["system", "user", "assistant", "user"], "{body}");
    assert_eq!(
        body["messages"][1]["content"],
        "# How do I set the gateway up?"
    );
    assert_eq!(body["messages"][2]["content"], "first answer");

    // Its row is the title request's, told from the turn's: the Chat's
    // identity and the thread on both, the mark on the title's alone.
    let logs = get_json(&gw, "/api/logs?limit=5").await["logs"].clone();
    let protos: Vec<&str> = logs
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["ingress_proto"].as_str().unwrap())
        .collect();
    assert_eq!(protos, ["chat-title", "chat"], "{logs}");
    for r in logs.as_array().unwrap() {
        assert_eq!(r["chat_thread_id"], tid, "{r}");
    }
    assert!(logs[0]["key_id"].is_i64(), "{logs}");
    assert_eq!(
        logs[0]["key_id"], logs[1]["key_id"],
        "both the Chat's: {logs}"
    );
    assert_eq!(logs[0]["prompt_tokens"], 9, "{logs}");

    // A second reply asks for no title again.
    send(&gw, tid, "and then?").await;
    settle().await;
    assert_eq!(title_requests(&mock).await.len(), 1);
}

#[tokio::test]
async fn a_loaded_local_model_writes_the_title_on_its_running_container_once() {
    let g = Gpu::new(24 * GIB, 2, 2).await;
    g.row(row("p", None), 8 * GIB).await;
    g.world().thinking.insert("p".into());
    let gw = serve(g.state.clone()).await;
    let tid = thread(&gw, "p").await;
    send(&gw, tid, "what is the weather").await;
    assert_eq!(title_becomes(&gw, tid, "ok from p").await, "ok from p");
    assert_eq!(local_title_requests(&g).await, 1);
    assert_eq!(
        g.runs(),
        ["p"],
        "the title joined the container the turn ran on"
    );

    send(&gw, tid, "and tomorrow?").await;
    settle().await;
    assert_eq!(local_title_requests(&g).await, 1, "one title, once");
}

#[tokio::test]
async fn a_renamed_conversation_keeps_its_name() {
    let mock = mock("Gateway setup notes").await;
    let (_state, gw) = gateway(&mock, UpstreamKind::LlamaServer, Protocol::LlamaCpp).await;
    let tid = thread(&gw, "m").await;
    post(
        &gw,
        &format!("/chat/api/threads/{tid}/title"),
        json!({"title": "My own name"}),
    )
    .await;
    send(&gw, tid, "hello").await;
    settle().await;
    assert_eq!(title(&gw, tid).await, "My own name");
    assert!(title_requests(&mock).await.is_empty());
}

#[tokio::test]
async fn a_cloud_conversation_gets_a_title_only_with_the_setting_on() {
    let mock = mock("Cloud chosen title").await;
    let (_state, gw) = gateway(&mock, UpstreamKind::Generic, Protocol::OpenaiCompatible).await;
    let off = thread(&gw, "m").await;
    send(&gw, off, "the first line").await;
    settle().await;
    assert_eq!(title(&gw, off).await, "the first line");
    assert!(title_requests(&mock).await.is_empty());

    let r = post(
        &gw,
        "/api/op/settings_set",
        json!({"chat_titles_from_cloud": true}),
    )
    .await;
    assert_eq!(r.status(), 200);
    let on = thread(&gw, "m").await;
    send(&gw, on, "the first line").await;
    assert_eq!(
        title_becomes(&gw, on, "Cloud chosen title").await,
        "Cloud chosen title"
    );
    assert_eq!(title_requests(&mock).await.len(), 1);
    let settings = get_json(&gw, "/api/settings-full").await;
    assert_eq!(settings["chat_titles_from_cloud"], true, "{settings}");
}

/// A local row under the hold is answered by its cloud fallback: no title,
/// with cloud titles off and on, and nothing local starts.
#[tokio::test]
async fn a_reply_a_fallback_gave_asks_for_no_title() {
    let g = Gpu::new(24 * GIB, 1, 2).await;
    let cloud = mock("Not this one").await;
    cloud_alias(&g.state, "cloud", &cloud).await;
    g.row(row("p", Some("cloud")), 8 * GIB).await;
    lmgw_core::ops::hold_set(&g.state, true).await.unwrap();
    let gw = serve(g.state.clone()).await;
    for on in [false, true] {
        cloud_titles(&g.state, on).await;
        let tid = thread(&gw, "p").await;
        send(&gw, tid, "while held").await;
        settle().await;
        let messages = get_json(&gw, &format!("/chat/api/threads/{tid}")).await["messages"].clone();
        assert_eq!(messages[1]["content"], "first answer", "{messages}");
        assert!(messages[1].get("end").is_none(), "{messages}");
        assert_eq!(title(&gw, tid).await, "while held");
    }
    assert!(title_requests(&cloud).await.is_empty());
    assert!(g.runs().is_empty(), "nothing local starts under the hold");
}

/// The hold comes on while a loaded model's reply streams: the reply ends,
/// and no title is asked of the model, nor of anything else.
#[tokio::test]
async fn the_hold_that_came_on_during_the_reply_asks_for_no_title() {
    let g = Gpu::new(24 * GIB, 2, 2).await;
    let cloud = mock("Not this one").await;
    cloud_alias(&g.state, "cloud", &cloud).await;
    g.row(row("p", Some("cloud")), 8 * GIB).await;
    g.world().thinking.insert("p".into());
    g.world().stream_delay = Duration::from_millis(600);
    cloud_titles(&g.state, true).await;
    let gw = serve(g.state.clone()).await;
    let tid = thread(&gw, "p").await;
    let turn = {
        let gw = gw.clone();
        tokio::spawn(async move { send(&gw, tid, "what is the weather").await })
    };
    tokio::time::sleep(Duration::from_millis(250)).await;
    lmgw_core::ops::hold_set(&g.state, true).await.unwrap();
    turn.await.unwrap();
    settle().await;
    let messages = get_json(&gw, &format!("/chat/api/threads/{tid}")).await["messages"].clone();
    assert_eq!(messages[1]["content"], "Es ist sonnig.", "{messages}");
    assert_eq!(title(&gw, tid).await, "what is the weather");
    assert_eq!(local_title_requests(&g).await, 0);
    assert!(
        cloud.received_requests().await.unwrap().is_empty(),
        "no fallback asked"
    );
    assert_eq!(g.runs(), ["p"], "nothing else started");
}

/// The llama-server upstream that answered is switched off while its reply
/// streams: the title is asked of nothing — not of it, and not of the alias's
/// cloud fallback, which a request resolving the alias again would reach.
#[tokio::test]
async fn an_upstream_switched_off_during_the_reply_is_asked_nothing_and_its_fallback_neither() {
    let local = mock_after("Local title", Duration::from_millis(600)).await;
    let cloud = mock("Cloud title").await;
    let (state, gw) = gateway(&local, UpstreamKind::LlamaServer, Protocol::LlamaCpp).await;
    let cloud_up = store::insert_upstream(
        &state.db,
        &NewUpstream {
            name: "cloud-up".into(),
            protocol: Protocol::OpenaiCompatible,
            kind: UpstreamKind::Generic,
            base_url: cloud.uri(),
            api_key: Some("sk-cloud".into()),
            extra_headers: vec![],
            timeout_ms: 5_000,
            enabled: true,
            expose_all: false,
            expose_prefix: String::new(),
            supports_responses: false,
            catalog_all_modalities: true,
        },
    )
    .await
    .unwrap();
    store::insert_alias(
        &state.db,
        &NewAlias {
            alias: "c".into(),
            upstream_id: cloud_up,
            upstream_model_id: "gpt".into(),
            param_overrides: Default::default(),
            enabled: true,
            capabilities_override: None,
            fallback: None,
        },
    )
    .await
    .unwrap();
    let m = state.snapshot().aliases["m"].clone();
    let local_up = m.upstream_id;
    store::update_alias(
        &state.db,
        m.id,
        &NewAlias {
            alias: "m".into(),
            upstream_id: local_up,
            upstream_model_id: "tgt-model".into(),
            param_overrides: Default::default(),
            enabled: true,
            capabilities_override: None,
            fallback: Some("c".into()),
        },
    )
    .await
    .unwrap();
    state.reload_snapshot().await.unwrap();

    let tid = thread(&gw, "m").await;
    let turn = {
        let gw = gw.clone();
        tokio::spawn(async move { send(&gw, tid, "the first line").await })
    };
    tokio::time::sleep(Duration::from_millis(250)).await;
    store::update_upstream(
        &state.db,
        local_up,
        &NewUpstream {
            name: "test-up".into(),
            protocol: Protocol::LlamaCpp,
            kind: UpstreamKind::LlamaServer,
            base_url: local.uri(),
            api_key: None,
            extra_headers: vec![],
            timeout_ms: 5_000,
            enabled: false,
            expose_all: false,
            expose_prefix: String::new(),
            supports_responses: false,
            catalog_all_modalities: true,
        },
        false,
    )
    .await
    .unwrap();
    state.reload_snapshot().await.unwrap();
    turn.await.unwrap();
    settle().await;
    let messages = get_json(&gw, &format!("/chat/api/threads/{tid}")).await["messages"].clone();
    assert_eq!(messages[1]["content"], "first answer", "{messages}");
    assert_eq!(title(&gw, tid).await, "the first line");
    assert!(title_requests(&local).await.is_empty());
    assert!(
        cloud.received_requests().await.unwrap().is_empty(),
        "the fallback got nothing"
    );
}

#[tokio::test]
async fn a_failed_reply_asks_for_no_title() {
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(500).set_body_string("upstream broke"))
        .mount(&mock)
        .await;
    let (_state, gw) = gateway(&mock, UpstreamKind::LlamaServer, Protocol::LlamaCpp).await;
    let tid = thread(&gw, "m").await;
    send(&gw, tid, "the first line").await;
    settle().await;
    assert_eq!(title(&gw, tid).await, "the first line");
    assert!(title_requests(&mock).await.is_empty());
}
