//! Under the GPU hold the dashboard's paths that would start a model answer
//! one sentence with code `gpu_hold`, as the Models page's start does: the
//! Test and the Benchmarks' start here, the plan's `blocked` in `bench`.
//! Without the hold nothing of it shows; the self-admin tools keep their
//! own text.

use lmgw_core::state::AppState;
use lmgw_core::store::{self, NewLocalModel};
use serde_json::{json, Value};

use crate::common::{self, Gw};

const HOLD: &str = "The GPU is on hold: nothing new starts on it until you release the hold.";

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

async fn gateway(held: bool) -> Gw {
    let state = AppState::init_for_tests().await.unwrap();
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
    let mut s = store::load_settings(&state.db).await.unwrap();
    s.hold.active = held;
    store::save_settings(&state.db, &s).await.unwrap();
    state.reload_snapshot().await.unwrap();
    common::serve(state).await
}

#[tokio::test]
async fn the_test_and_the_benchmarks_say_the_hold_in_one_sentence() {
    let gw = gateway(true).await;
    let (status, test) = post(&gw, "local_model_test", json!({"model_id": "m"})).await;
    assert_eq!(
        (status, test["code"].as_str()),
        (400, Some("gpu_hold")),
        "{test}"
    );
    assert_eq!(test["message"], HOLD);

    // The plan's `blocked` under the hold is pinned with a plannable row
    // (`bench::…`); a start is refused before the row is read.
    let (status, start) = post(&gw, "bench_start", json!({"model_id": "m"})).await;
    assert_eq!(
        (status, start["code"].as_str()),
        (400, Some("gpu_hold")),
        "{start}"
    );
    assert_eq!(start["message"], HOLD);
}

#[tokio::test]
async fn without_the_hold_the_test_and_the_plan_say_their_own() {
    let gw = gateway(false).await;
    let (_, test) = post(&gw, "local_model_test", json!({"model_id": "m"})).await;
    assert_ne!(test["code"], "gpu_hold", "{test}");
    let (_, plan) = post(&gw, "bench_plan", json!({"model_id": "m"})).await;
    assert_ne!(plan["blocked"]["reason"], "hold", "{plan}");
}
