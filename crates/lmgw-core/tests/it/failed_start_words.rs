//! What the dashboard reads when a model's container does not come up: the
//! Models page's Start, Restart and Apply answer "<id> did not start: <the
//! first error line this start's container printed>" (the self-admin tool
//! the whole text), `failed_starts` keeps that line, and the gateway's log
//! has the start's error and the container's whole output once.
//!
//! The fake podman runs nothing: `run` succeeds, and from the moment the
//! test says so the container is exited, with a llama-server log of a
//! missing LoRA file (shortened, invented paths) as its output.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use lmgw_core::config::Settings;
use lmgw_core::erased::Erased;
use lmgw_core::ops;
use lmgw_core::runtime::registry::{CmdOutput, CommandRunner, Registry};
use lmgw_core::state::{AppState, SharedState};
use lmgw_core::store::{self, NewLocalModel};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::common::captured_log::capture_log;

const LOG: &str = "\
0.00.279.831 I srv    load_model: loading model '/models/m.gguf'
0.01.065.196 E llama_adapter_lora_init: failed to open '/models/x-lora.gguf': No such file or directory
0.01.065.209 E srv    load_model: failed to create_context with model '/models/m.gguf'
0.01.065.210 I srv    operator(): operator(): cleaning up before exit...
0.01.066.129 E srv  server_run_i: exiting due to model loading error";

const CAUSE: &str = "failed to open '/models/x-lora.gguf': No such file or directory";

#[derive(Default)]
struct Fake {
    dead: AtomicBool,
}

fn ok(stdout: &str) -> CmdOutput {
    CmdOutput {
        status: 0,
        stdout: stdout.into(),
        stderr: String::new(),
    }
}

impl CommandRunner for Fake {
    fn run<'a>(
        &'a self,
        _program: &'a str,
        args: &'a [String],
    ) -> Erased<'a, std::io::Result<CmdOutput>> {
        Box::pin(async move {
            let dead = self.dead.load(Ordering::SeqCst);
            Ok(match args[0].as_str() {
                "inspect" if dead => {
                    ok(r#"[{"State":{"Status":"exited","Running":false,"ExitCode":1}}]"#)
                }
                "logs" if dead => ok(LOG),
                _ => ok(""),
            })
        })
    }
}

/// A gateway with chat row `m`, whose first and third starts land on a
/// healthy `/health` and every other one on a port nothing answers.
async fn fixture() -> (SharedState, Arc<Fake>, MockServer, tempfile::TempDir) {
    let state = AppState::init_for_tests().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/health"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    let (healthy, dead) = (
        server.address().port(),
        crate::support::device_link::free_port(),
    );
    let ports = Arc::new(Mutex::new(VecDeque::from([healthy, dead, healthy])));
    let fake = Arc::new(Fake::default());
    state.set_runtime_for_tests(Arc::new(Registry::with_ports(
        fake.clone(),
        reqwest::Client::new(),
        Arc::new(move || Ok(ports.lock().unwrap().pop_front().unwrap_or(dead))),
    )));
    let mut s = Settings::default();
    s.router.models_dir = dir.path().display().to_string();
    s.vram.load_timeout_seconds = 20;
    s.vram.unload_timeout_seconds = 5;
    store::save_settings(&state.db, &s).await.unwrap();
    std::fs::write(dir.path().join("m.gguf"), b"not a gguf").unwrap();
    store::insert_local_model(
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
    (state, fake, server, dir)
}

#[tokio::test]
async fn start_restart_and_apply_say_the_first_error_of_this_start() {
    let (log, _guard) = capture_log();
    let (state, fake, _server, _dir) = fixture().await;
    let people = |action: &'static str| {
        let st = state.clone();
        async move {
            ops::container_for_people(&st, None, Some("m"), action, false, None)
                .await
                .map(crate::common::container_wire)
        }
    };

    // Up first, so Restart and Apply have a container to replace.
    let up = people("start").await.unwrap();
    assert_eq!(up["message"], "'m' is running", "{up}");
    fake.dead.store(true, Ordering::SeqCst);

    let said = format!("m did not start: {CAUSE}");
    let e = people("restart").await.unwrap_err();
    assert_eq!(e.message, said, "restart");
    // Up again, for Apply to replace.
    fake.dead.store(false, Ordering::SeqCst);
    people("start").await.unwrap();
    fake.dead.store(true, Ordering::SeqCst);
    let e = people("apply").await.unwrap_err();
    assert_eq!(e.message, said, "apply");
    let e = people("start").await.unwrap_err();
    assert_eq!(e.message, said, "start");

    let kept = state.failed_starts.list();
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(kept[0].line, CAUSE);

    // The tool reads the whole text.
    let tool = ops::container(&state, None, Some("m"), "start", false, None)
        .await
        .unwrap_err();
    assert!(tool.starts_with("starting 'm' (chat) failed: "), "{tool}");
    assert!(tool.contains(CAUSE), "{tool}");

    // The log has each failed start's error and the container's whole output.
    let text = log.text();
    assert!(
        text.contains("chat model 'm' did not start: the container exited with code 1"),
        "{text}"
    );
    assert!(
        text.contains("whole output of this start, 5 lines"),
        "{text}"
    );
    assert!(
        text.contains("exiting due to model loading error"),
        "{text}"
    );
}
