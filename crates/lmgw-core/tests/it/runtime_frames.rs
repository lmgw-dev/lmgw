//! The live stream's `runtime` frame follows every change of a model's
//! runtime state in the registry as it happens (`state/runtime_frame.rs`,
//! `runtime/registry/changes.rs`), not at the next status tick: a page that
//! did not make the start or the stop (a model's editor while the Overview
//! starts it, a second window, a start an API request made) sees `starting`,
//! `ready`, `stopping` and the entry's going.
//!
//! The gateway here is `AppState::init_for_tests`, which never starts the
//! background tasks (`server::spawn_background_tasks`): there is no status
//! tick at all, so every frame a test reads came from a transition. The
//! bound each read has ([`WITHIN`]) is under the tick's 5 s only to say what
//! "at once" means; nothing waits it out.
//!
//! A fake podman answers every verb, and holds `podman run` or `podman stop`
//! where a test asks it to, so the state between is there to be seen; one
//! wiremock server is every container's readiness route.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use lmgw_core::config::{AuxKind, Settings};
use lmgw_core::erased::Erased;
use lmgw_core::ops;
use lmgw_core::runtime::registry::{CmdOutput, CommandRunner, Registry, RuntimeState, RuntimeView};
use lmgw_core::runtime::Class;
use lmgw_core::state::{AppState, SharedState};
use lmgw_core::store::{self, NewAuxModel, NewLocalModel};
use lmgw_core::telemetry::Event;
use tokio::sync::{broadcast, watch};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// How long a frame may take after its transition: well under the status
/// tick's 5 s, and no tick runs here anyway (module doc).
const WITHIN: Duration = Duration::from_secs(2);

/// A podman whose every verb succeeds, and whose `run` or `stop` waits for
/// the test while it is held.
#[derive(Default)]
struct Fake {
    held: Mutex<Vec<(&'static str, watch::Receiver<bool>)>>,
}

impl Fake {
    /// Every `podman <verb>` from now on waits until the returned sender
    /// sends `true`.
    fn hold(&self, verb: &'static str) -> watch::Sender<bool> {
        let (tx, rx) = watch::channel(false);
        self.held.lock().unwrap().push((verb, rx));
        tx
    }
}

impl CommandRunner for Fake {
    fn run<'a>(
        &'a self,
        program: &'a str,
        args: &'a [String],
    ) -> Erased<'a, std::io::Result<CmdOutput>> {
        Box::pin(async move {
            assert_eq!(program, "podman");
            let gate = self
                .held
                .lock()
                .unwrap()
                .iter()
                .find(|(verb, _)| *verb == args[0])
                .map(|(_, rx)| rx.clone());
            if let Some(mut gate) = gate {
                let _ = gate.wait_for(|open| *open).await;
            }
            Ok(CmdOutput {
                status: 0,
                stdout: if args[0] == "run" { "c0ffee\n" } else { "" }.into(),
                stderr: String::new(),
            })
        })
    }
}

struct Gateway {
    state: SharedState,
    podman: Arc<Fake>,
    _models_dir: tempfile::TempDir,
    _server: MockServer,
}

/// A gateway with chat model `m1` and embedding model `e1`.
async fn gateway() -> Gateway {
    let state = AppState::init_for_tests().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start().await;
    for p in ["/health", "/v1/models"] {
        Mock::given(method("GET"))
            .and(path(p))
            .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"status":"ok"}"#))
            .mount(&server)
            .await;
    }
    let port = server.address().port();
    let podman = Arc::new(Fake::default());
    state.set_runtime_for_tests(Arc::new(Registry::with_ports(
        podman.clone(),
        reqwest::Client::new(),
        Arc::new(move || Ok(port)),
    )));

    let mut s = Settings::default();
    s.router.models_dir = dir.path().display().to_string();
    s.aux_router.models_dir = dir.path().display().to_string();
    s.vram.load_timeout_seconds = 5;
    s.vram.unload_timeout_seconds = 5;
    store::save_settings(&state.db, &s).await.unwrap();
    std::fs::write(dir.path().join("m1.gguf"), b"not a gguf").unwrap();
    store::insert_local_model(
        &state.db,
        &NewLocalModel {
            model_id: "m1".into(),
            gguf_path: "m1.gguf".into(),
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
    store::insert_aux_model(
        &state.db,
        &NewAuxModel {
            model_id: "e1".into(),
            gguf_path: "e1.gguf".into(),
            kind: AuxKind::Embed,
            pooling: None,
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
    state.reload_snapshot().await.unwrap();
    Gateway {
        state,
        podman,
        _models_dir: dir,
        _server: server,
    }
}

/// The next `runtime` frame, within [`WITHIN`].
async fn next_frame(live: &mut broadcast::Receiver<Event>, waiting_for: &str) -> Vec<RuntimeView> {
    tokio::time::timeout(WITHIN, async {
        loop {
            match live.recv().await {
                Ok(Event::Runtime(views)) => break views,
                Ok(_) => {}
                Err(e) => panic!("the live stream ended: {e}"),
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no runtime frame within {WITHIN:?}: {waiting_for}"))
}

/// The first `runtime` frame `ok` accepts, each within [`WITHIN`] of the
/// one before.
async fn frame_where(
    live: &mut broadcast::Receiver<Event>,
    waiting_for: &str,
    ok: impl Fn(&[RuntimeView]) -> bool,
) -> Vec<RuntimeView> {
    loop {
        let views = next_frame(live, waiting_for).await;
        if ok(&views) {
            return views;
        }
    }
}

fn states(views: &[RuntimeView]) -> Vec<(Class, &str, RuntimeState)> {
    views
        .iter()
        .map(|v| (v.class, v.model_id.as_str(), v.state))
        .collect()
}

async fn op(state: &SharedState, model: &'static str, action: &'static str) {
    let state = state.clone();
    tokio::spawn(async move {
        ops::container(&state, None, Some(model), action, false, None)
            .await
            .unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_start_and_a_stop_made_elsewhere_are_each_a_frame_as_they_happen() {
    let gw = gateway().await;
    let mut live = gw.state.telemetry.subscribe();

    let run = gw.podman.hold("run");
    let state = gw.state.clone();
    let start = tokio::spawn(async move { op(&state, "m1", "start").await });
    let frame = next_frame(&mut live, "the start's claim").await;
    assert_eq!(
        states(&frame),
        [(Class::Chat, "m1", RuntimeState::Starting)],
        "while podman run is held"
    );
    run.send_replace(true);
    let frame = next_frame(&mut live, "the start's end").await;
    assert_eq!(states(&frame), [(Class::Chat, "m1", RuntimeState::Ready)]);
    start.await.unwrap();

    let stop = gw.podman.hold("stop");
    let state = gw.state.clone();
    let stopping = tokio::spawn(async move { op(&state, "m1", "stop").await });
    let frame = next_frame(&mut live, "the stop's mark").await;
    assert_eq!(
        states(&frame),
        [(Class::Chat, "m1", RuntimeState::Stopping)],
        "while podman stop is held"
    );
    stop.send_replace(true);
    let frame = next_frame(&mut live, "the stop's end").await;
    assert!(frame.is_empty(), "{frame:?}");
    stopping.await.unwrap();
}

/// Any class, through the same place: an embedding model's start and stop,
/// not held, may be read once for several transitions, but the last state
/// of each always goes out.
#[tokio::test]
async fn an_aux_model_beside_a_chat_model_ends_each_burst_on_its_last_state() {
    let gw = gateway().await;
    let mut live = gw.state.telemetry.subscribe();

    op(&gw.state, "m1", "start").await;
    op(&gw.state, "e1", "start").await;
    frame_where(&mut live, "both ready", |v| {
        states(v)
            == [
                (Class::Chat, "m1", RuntimeState::Ready),
                (Class::Aux, "e1", RuntimeState::Ready),
            ]
    })
    .await;

    op(&gw.state, "e1", "stop").await;
    frame_where(&mut live, "the aux model gone, the chat model left", |v| {
        states(v) == [(Class::Chat, "m1", RuntimeState::Ready)]
    })
    .await;
}

/// The `vram` frame after the `runtime` frame `pred` accepts, each within
/// [`WITHIN`] of the event before.
async fn vram_after(
    live: &mut broadcast::Receiver<Event>,
    waiting_for: &str,
    pred: impl Fn(&[RuntimeView]) -> bool,
) -> lmgw_core::vram::VramView {
    frame_where(live, waiting_for, pred).await;
    tokio::time::timeout(WITHIN, async {
        loop {
            match live.recv().await {
                Ok(Event::Vram(view)) => break *view,
                Ok(_) => {}
                Err(e) => panic!("the live stream ended: {e}"),
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no vram frame within {WITHIN:?} after: {waiting_for}"))
}

/// Each state change carries the scheduler's view after its `runtime`
/// frame, from whatever path made it: a stop made elsewhere (the operator's
/// stop sends no frame of its own) leaves the Overview's VRAM card at its
/// mark, not at the next tick of a dashboard's stream.
#[tokio::test]
async fn a_stop_made_elsewhere_carries_its_vram_frame_with_no_tick() {
    let gw = gateway().await;
    let mut live = gw.state.telemetry.subscribe();
    op(&gw.state, "m1", "start").await;
    let up = vram_after(&mut live, "m1 ready", |v| {
        states(v) == [(Class::Chat, "m1", RuntimeState::Ready)]
    })
    .await;
    assert!(
        up.resident.iter().any(|r| r.model == "m1"),
        "resident at ready: {:?}",
        up.resident
    );

    let stop = gw.podman.hold("stop");
    let state = gw.state.clone();
    let stopping = tokio::spawn(async move { op(&state, "m1", "stop").await });
    let marked = vram_after(&mut live, "the stop's mark", |v| {
        states(v) == [(Class::Chat, "m1", RuntimeState::Stopping)]
    })
    .await;
    assert!(
        !marked.resident.iter().any(|r| r.model == "m1"),
        "a stopping model is no longer resident: {:?}",
        marked.resident
    );
    stop.send_replace(true);
    vram_after(&mut live, "the stop's end", |v| v.is_empty()).await;
    stopping.await.unwrap();
}
