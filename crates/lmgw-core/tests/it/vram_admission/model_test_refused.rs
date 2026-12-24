//! The model's Test beside an operator start, with other programs holding
//! the card: both answer at once, with the numbers. A client's request still
//! queues (`without_a_fallback_an_outside_shortfall_queues_and_times_out`).

use super::llama_fit::add_row;
use super::*;
use lmgw_api_types::ModelTest;
use lmgw_core::config::LlamaParams;

const MIB: u64 = 1024 * 1024;

/// A row of 68 MiB beside 40 MiB free: another program holds the rest.
async fn short_card() -> Fixture {
    let f = fixture(100 * MIB, 8 * MIB, 8 * MIB, 4).await;
    let pinned = LlamaParams {
        ctx_size: Some(8192),
        n_gpu_layers: Some(999),
        ..Default::default()
    };
    add_row(&f, "pinned", pinned, &[]).await;
    f.attribute(60 * MIB);
    request_gate::set_queue_timeout(&f, 300).await;
    f
}

#[tokio::test]
async fn the_test_is_refused_with_the_numbers_as_the_start_is() {
    let f = short_card().await;
    let start = lmgw_core::ops::container(&f.state, None, Some("pinned"), "start", false, None)
        .await
        .unwrap_err();
    assert!(
        start.contains("another process is using the GPU"),
        "{start}"
    );

    let began = std::time::Instant::now();
    let test = tokio::time::timeout(
        Duration::from_secs(10),
        lmgw_core::modelinfo::local_model_test(&f.state, "pinned", None),
    )
    .await
    .expect("the test answers; it does not queue for the 300 s budget")
    .unwrap();
    assert!(began.elapsed() < Duration::from_secs(5));
    let ModelTest::Failed(t) = test else {
        panic!("{test:?}")
    };
    assert!(!t.loaded);
    assert_eq!(t.code.as_deref(), Some("vram_outside_shortfall"), "{t:?}");
    assert!(
        t.error.contains("Not enough GPU memory to start it")
            && t.error.contains("40.0 MiB")
            && t.error.contains("outside lmgw's control"),
        "{}",
        t.error
    );
    assert!(f.runs().is_empty(), "nothing was started");
    let v = vram_status(&f.gateway).await;
    assert_eq!(v["queue"], json!([]), "it never queued");
}

/// The same test with room: admitted and probed as before.
#[tokio::test]
async fn the_test_with_room_still_loads_and_answers() {
    let f = short_card().await;
    f.attribute(0);
    let test = lmgw_core::modelinfo::local_model_test(&f.state, "pinned", None)
        .await
        .unwrap();
    assert!(matches!(test, ModelTest::ChatPassed(_)), "{test:?}");
}
