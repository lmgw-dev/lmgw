//! The plan's `lazy_mode` (`modelinfo::lazy_table`): a per-layer table
//! larger than llama.cpp's own 4 GiB `auto` threshold is kept in memory
//! (`off`), with a rationale that names its size, measured over every part of
//! a split file; a smaller table, or none, gets nothing, so a row that left
//! it unset stays in sync with its plan; a row that chose a place for the
//! table is in sync whatever it chose. An image whose `--help` was read
//! without `--lazy-mode` gets nothing from the plan, and a row on one is never
//! told to add it. `lmgw__model_inspect` gives the bytes that stay off the
//! card.

use std::path::Path;
use std::sync::Arc;

use lmgw_core::config::{LlamaParams, Settings};
use lmgw_core::gguf::synth;
use lmgw_core::modelinfo;
use lmgw_core::state::{AppState, SharedState};
use lmgw_core::store::{self, NewLocalModel};
use serde_json::Value;

const GIB: u64 = 1024 * 1024 * 1024;
const TABLE: &str = "per_layer_token_embd.weight";
const BIG: &str = "ngram/big-Q4.gguf";
const SMALL: &str = "ngram/small-Q4.gguf";
const PART1: &str = "split/m-Q4-00001-of-00002.gguf";
const PART2: &str = "split/m-Q4-00002-of-00002.gguf";

/// A small chat header with a KV shape.
fn chat_header() -> synth::Header {
    let mut h = synth::chat("qwen4", 4096);
    h.u32("qwen4.embedding_length", 256)
        .u32("qwen4.feed_forward_length", 512)
        .u32("qwen4.attention.head_count", 8)
        .u32("qwen4.attention.head_count_kv", 8)
        .u32("qwen4.attention.key_length", 128)
        .u32("qwen4.attention.value_length", 128);
    h
}

/// `h` at `rel` with a per-layer table of `table` bytes as its last tensor,
/// the file extended sparsely so a test lays out gigabytes without the RAM.
fn with_table(root: &Path, rel: &str, mut h: synth::Header, table: u64) {
    h.tensor_shaped(TABLE, &[128, 1024], 1);
    let path = root.join(rel);
    h.write_to(&path);
    let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    let len = file.metadata().unwrap().len();
    crate::support::sparse::set_len(&file, len - 1 + table);
}

async fn state_on(dir: &Path) -> SharedState {
    let state = AppState::init_for_tests().await.unwrap();
    let mut settings = Settings::default();
    settings.router.models_dir = dir.display().to_string();
    store::save_settings(&state.db, &settings).await.unwrap();
    state
        .vram
        .set_probe(Arc::new(lmgw_core::vram::nvml::NoTelemetry("none".into())));
    state.reload_snapshot().await.unwrap();
    state
}

/// What an image's llama-server lists, as a read of its `--help` leaves it
/// (`vram::fit_vocab`): the fixture's whole help, or one without the flag.
fn note_help(state: &SharedState, image: &str, lists_lazy_mode: bool) {
    let help = if lists_lazy_mode {
        include_str!("../fixtures/llama/llama-server-help-4b1a27fa0.txt")
    } else {
        "--fit [on|off]                          whether to adjust unset arguments to fit\n"
    };
    state
        .vram
        .note_llama_vocab(image, &lmgw_core::llama_caps::parse_help(help));
}

/// The `lazy_mode` change the plan proposes to configured row `id`.
fn lazy_change(p: &Value, id: &str) -> Option<Value> {
    let c = p["configured_as"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["model_id"] == id)
        .unwrap_or_else(|| panic!("{id}: {p}"));
    c["change"]
        .as_array()
        .unwrap()
        .iter()
        .find(|ch| ch["field"] == "lazy_mode")
        .cloned()
}

async fn plan(state: &SharedState, rel: &str) -> Value {
    modelinfo::local_model_plan(state, rel, Some("chat"))
        .await
        .unwrap()
}

fn row(model_id: &str, gguf_path: &str, lazy_mode: Option<&str>) -> NewLocalModel {
    NewLocalModel {
        model_id: model_id.into(),
        gguf_path: gguf_path.into(),
        params: LlamaParams {
            lazy_mode: lazy_mode.map(str::to_string),
            ..Default::default()
        },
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
    }
}

#[tokio::test]
async fn a_table_above_four_gib_is_kept_in_memory_and_a_smaller_one_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    with_table(dir.path(), BIG, chat_header(), 5 * GIB);
    with_table(dir.path(), SMALL, chat_header(), 4 * GIB);
    let state = state_on(dir.path()).await;

    let big = plan(&state, BIG).await;
    assert_eq!(big["params"]["lazy_mode"], "off", "{big}");
    let why = big["rationale"]["lazy_mode"].as_str().unwrap();
    assert!(why.contains("5.0 GiB") && why.contains("4.0 GiB"), "{why}");

    // At the threshold llama.cpp keeps it resident by itself.
    let small = plan(&state, SMALL).await;
    assert!(small["params"].get("lazy_mode").is_none(), "{small}");
    assert!(small["rationale"].get("lazy_mode").is_none(), "{small}");

    // The table and the input embeddings stay off the card, as inspect says.
    let seen = modelinfo::model_inspect(&state, BIG, Some("chat"))
        .await
        .unwrap();
    assert_eq!(seen.vram_estimate.per_layer_table_bytes, Some(5 * GIB));
    assert_eq!(seen.vram_estimate.host_kept_bytes, 5 * GIB);
    assert!(
        seen.vram_estimate
            .note
            .contains("5.0 GiB of this file stays in host memory"),
        "{}",
        seen.vram_estimate.note
    );
}

/// The table sits in the second part of the split set; the plan reads it
/// there.
#[tokio::test]
async fn a_table_in_a_later_part_counts() {
    let dir = tempfile::tempdir().unwrap();
    let mut p1 = chat_header();
    p1.u64("split.no", 0)
        .u64("split.count", 2)
        .u64("split.tensors.count", 2);
    p1.tensor_shaped("token_embd.weight", &[256, 1024], 1024 * 1024);
    p1.write_to(&dir.path().join(PART1));
    let mut p2 = synth::Header::default();
    p2.u64("split.no", 1)
        .u64("split.count", 2)
        .u64("split.tensors.count", 1);
    with_table(dir.path(), PART2, p2, 11 * GIB);
    let state = state_on(dir.path()).await;

    let got = plan(&state, PART1).await;
    assert_eq!(got["params"]["lazy_mode"], "off", "{got}");
    let why = got["rationale"]["lazy_mode"].as_str().unwrap();
    assert!(why.contains("11.0 GiB"), "{why}");

    let seen = modelinfo::model_inspect(&state, PART1, Some("chat"))
        .await
        .unwrap();
    assert_eq!(seen.vram_estimate.per_layer_table_bytes, Some(11 * GIB));
}

/// A row that left the table to llama.cpp is told the plan's `off`; one
/// that chose a place for it, any of the three, is in sync; on a file whose table
/// the plan sets nothing for, an unset row is in sync too.
#[tokio::test]
async fn a_row_that_chose_where_the_table_lives_is_in_sync() {
    let dir = tempfile::tempdir().unwrap();
    with_table(dir.path(), BIG, chat_header(), 5 * GIB);
    with_table(dir.path(), SMALL, chat_header(), GIB);
    let state = state_on(dir.path()).await;
    for (id, file, mode) in [
        ("unset", BIG, None),
        ("disk", BIG, Some("on")),
        ("memory", BIG, Some("off")),
        ("engine", BIG, Some("auto")),
        ("small", SMALL, None),
    ] {
        store::insert_local_model(&state.db, &row(id, file, mode))
            .await
            .unwrap();
    }
    state.reload_snapshot().await.unwrap();

    let big = plan(&state, BIG).await;
    let unset = lazy_change(&big, "unset").expect("the unset row is told the plan's value");
    assert_eq!(unset["planned"], "off");
    assert!(unset["current"].is_null());
    assert_eq!(lazy_change(&big, "disk"), None);
    assert_eq!(lazy_change(&big, "memory"), None);
    assert_eq!(lazy_change(&big, "engine"), None);
    let small = plan(&state, SMALL).await;
    assert_eq!(lazy_change(&small, "small"), None);
}

/// ik_llama.cpp and llama.cpp before bebc9350ec have no `--lazy-mode` and
/// keep the table in memory anyway: where the class's image was read without
/// the flag the plan proposes nothing, and a row on such an image (its own,
/// here, beside a class image that has the flag) is not told to add it. A row
/// on the class's image is, once that image lists the flag. An image not read
/// yet plans as one that has it (the tests above).
#[tokio::test]
async fn an_image_without_the_flag_gets_no_lazy_mode() {
    let dir = tempfile::tempdir().unwrap();
    with_table(dir.path(), BIG, chat_header(), 5 * GIB);
    let state = state_on(dir.path()).await;
    let class_image = state.snapshot().settings.router.image.clone();
    let ik = "localhost/ik-llama:test";
    store::insert_local_model(&state.db, &row("unset", BIG, None))
        .await
        .unwrap();
    let mut on_ik = row("ik", BIG, None);
    on_ik.image = Some(ik.into());
    store::insert_local_model(&state.db, &on_ik).await.unwrap();
    state.reload_snapshot().await.unwrap();

    note_help(&state, &class_image, false);
    note_help(&state, ik, false);
    let got = plan(&state, BIG).await;
    assert!(got["params"].get("lazy_mode").is_none(), "{got}");
    assert!(got["rationale"].get("lazy_mode").is_none(), "{got}");
    assert_eq!(lazy_change(&got, "unset"), None);
    assert_eq!(lazy_change(&got, "ik"), None);

    note_help(&state, &class_image, true);
    let got = plan(&state, BIG).await;
    assert_eq!(got["params"]["lazy_mode"], "off", "{got}");
    assert_eq!(
        lazy_change(&got, "unset").expect("its image has the flag")["planned"],
        "off"
    );
    assert_eq!(lazy_change(&got, "ik"), None, "{got}");
    let ik_row = got["configured_as"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["model_id"] == "ik")
        .unwrap();
    assert!(
        ik_row["apply"].get("lazy_mode").is_none_or(Value::is_null),
        "{ik_row}"
    );
}
