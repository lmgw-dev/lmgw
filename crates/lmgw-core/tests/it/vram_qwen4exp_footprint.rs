//! A `qwen4exp` chat row's footprint through `PlanCache::local_on`, from a
//! header shaped like `unsloth/Qwen4-35B-A3B-GGUF` UD-IQ4_XS (decision-models
//! design, Appendix C.2, "Sparse attention"): each term against llama.cpp
//! 442cadf's own buffer lines, measured 2026-12-12 on a 24 GiB test GPU
//! with `--n-gpu-layers 999 --n-cpu-moe 41 --parallel 1
//! --flash-attn on --cache-type-k q8_0 --cache-type-v q8_0 --jinja
//! --spec-type draft-mtp --spec-draft-n-max 4 --lazy-mode off -lv 4`
//! (`scripts/llama-fit-check.py --direct`), and what an image lmgw has not
//! read, or an older one, is charged.

use lmgw_core::config::{LlamaParams, LocalModel};
use lmgw_core::gguf::synth;
use lmgw_core::vram::plan::{LlamaBackend, LlamaEngine, PlanCache};

const REL: &str = "unsloth/q4/qwen4exp.gguf";
const MIB: f64 = 1024.0 * 1024.0;

/// 41 blocks, the last an MTP layer; every fourth of the other 40 attends
/// (2 KV heads of 256), the rest a gated delta net; an indexer of a 128-wide
/// key over blocks of 4 in all 11 full-attention layers.
fn write_model(dir: &std::path::Path) {
    let tokens: Vec<String> = (0..248_320).map(|i| format!("t{i}")).collect();
    let tokens: Vec<&str> = tokens.iter().map(String::as_str).collect();
    let ratios: Vec<u64> = (0..41)
        .map(|i| u64::from((i + 1) % 4 == 0 || i == 40) * 4)
        .collect();
    let mut h = synth::chat("qwen4exp", 1_048_576);
    h.u32("qwen4exp.block_count", 41)
        .u32("qwen4exp.embedding_length", 2048)
        .u32("qwen4exp.attention.head_count", 16)
        .u32("qwen4exp.attention.head_count_kv", 2)
        .u32("qwen4exp.attention.key_length", 256)
        .u32("qwen4exp.attention.value_length", 256)
        .u32("qwen4exp.expert_count", 256)
        .u32("qwen4exp.expert_used_count", 8)
        .u32("qwen4exp.expert_feed_forward_length", 512)
        .u32("qwen4exp.expert_shared_feed_forward_length", 512)
        .u32("qwen4exp.nextn_predict_layers", 1)
        .u32("qwen4exp.ssm.conv_kernel", 4)
        .u32("qwen4exp.ssm.state_size", 128)
        .u32("qwen4exp.ssm.group_count", 16)
        .u32("qwen4exp.ssm.time_step_rank", 32)
        .u32("qwen4exp.ssm.inner_size", 4096)
        .u32("qwen4exp.full_attention_interval", 4)
        .u32("qwen4exp.embedding_length_per_layer_input", 128)
        .u32("qwen4exp.attention.indexer.head_count", 4)
        .u32("qwen4exp.attention.indexer.key_length", 128)
        .u32("qwen4exp.attention.indexer.top_k", 2048)
        .arr_u64("qwen4exp.attention.compress_ratios", &ratios)
        .arr_str("tokenizer.ggml.tokens", &tokens)
        .tensor_sized("token_embd.weight", 4096);
    h.write_to(&dir.join(REL));
}

fn row(ctx: i64) -> LocalModel {
    LocalModel {
        id: 1,
        model_id: "qwen4".into(),
        gguf_path: REL.into(),
        params: LlamaParams {
            ctx_size: Some(ctx),
            parallel: Some(1),
            n_gpu_layers: Some(999),
            cache_type_k: Some("q8_0".into()),
            cache_type_v: Some("q8_0".into()),
            flash_attn: Some("on".into()),
            spec_type: Some("draft-mtp".into()),
            spec_draft_n_max: Some(4),
            jinja: true,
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

/// The recurrent state the footprint charges this row: 30 gated delta net
/// layers × 5 states (one slot and a draft window of 4) × the conv and the
/// SSM state, f32. llama.cpp 442cadf holds 71.49 MiB (one state replayed,
/// `rs_replay`); the 242.6 MiB more is the one known overcharge, not yet
/// corrected, and is kept apart from the terms below so it cushions none.
const RECURRENT: u64 = 30 * 5 * (3 * (4096 + 2 * 16 * 128) + 128 * 4096) * 4;

/// The image the loads ran: llama.cpp 442cadf, built by lmgw as b13206.
fn measured_image() -> LlamaEngine {
    LlamaEngine::llama_cpp(13_206, LlamaBackend::Cuda)
}

/// Each term against its own lines, on the image they were measured on:
/// the main and the MTP context's KV and indexer caches exactly as
/// llama.cpp lays them out, and their compute buffers never under the
/// lines and within 70 MiB above them (before the k-pool fix the footprint
/// grew by 25.2 KiB per token, where the process grew by 18.9).
#[tokio::test]
async fn each_term_matches_its_own_lines_on_the_measured_image() {
    let dir = tempfile::tempdir().unwrap();
    write_model(dir.path());
    let models = dir.path().display().to_string();
    let plans = PlanCache::default();
    let at = |ctx| {
        let (plans, models) = (&plans, &models);
        async move { plans.local_on(models, &row(ctx), measured_image()).await }
    };
    let (a, b, c) = (at(524_288).await, at(655_360).await, at(1_048_576).await);
    let mib = |bytes: u64| bytes as f64 / MIB;
    // The `KV buffer size` lines: main 5,440 / 6,800, its indexer 1,360 /
    // 1,700, the MTP layer's f16 cache 1,024 / 1,280 and its indexer 256 /
    // 320, at 524,288 / 655,360; the recurrent state apart.
    assert!(RECURRENT as f64 / MIB >= 71.49);
    assert_eq!(
        mib(a.kv_cache_bytes - RECURRENT),
        5440.0 + 1360.0 + 1024.0 + 256.0
    );
    assert_eq!(
        mib(b.kv_cache_bytes - RECURRENT),
        6800.0 + 1700.0 + 1280.0 + 320.0
    );
    // The `compute buffer size` lines, main / MTP: 1,348.65 / 511.85 and
    // 1,638.40 / 625.72; this header has no experts, so the main line's
    // 144 MiB op-offload copy is not charged here.
    for (fp, main, mtp) in [(&a, 1348.65, 511.85), (&b, 1638.40, 625.72)] {
        let lines = main - 144.0 + mtp;
        let charged = mib(fp.compute_bytes);
        assert!(
            (lines..lines + 70.0).contains(&charged),
            "{charged:.1} MiB of compute against the lines' {lines:.2}"
        );
    }
    // Per token, as the process grew between the two (2,424 MiB by
    // nvidia-smi for 131,072 tokens): 19,392 bytes.
    let per_token = (b.total_bytes - a.total_bytes) as f64 / 131_072.0;
    assert!((19_380.0..19_400.0).contains(&per_token), "{per_token}");
    // Linear on to the trained context.
    let long = (c.total_bytes - a.total_bytes) as f64 / 524_288.0;
    assert!((per_token - 1.0..per_token + 1.0).contains(&long), "{long}");
    assert!(a
        .note
        .as_deref()
        .unwrap_or("")
        .find("sparse attention")
        .is_none());
}

/// Row lists are charged only where the image is known to build them: an
/// image not read yet is charged the unfused scatter and says so; an older
/// build (b12623, before the row lists of b13156) the fused mask, without a
/// note, since lmgw knows that path; a Vulkan build the fused mask too
/// (its llama.cpp has no row-list op).
#[tokio::test]
async fn an_image_not_known_to_build_row_lists_is_charged_the_larger_graph() {
    let dir = tempfile::tempdir().unwrap();
    write_model(dir.path());
    let models = dir.path().display().to_string();
    let plans = PlanCache::default();
    let on = |engine| {
        let (plans, models) = (&plans, &models);
        async move { plans.local_on(models, &row(524_288), engine).await }
    };
    let rows = on(measured_image()).await;
    let older = on(LlamaEngine::llama_cpp(12_623, LlamaBackend::Cuda)).await;
    let vulkan = on(LlamaEngine::llama_cpp(13_206, LlamaBackend::Vulkan)).await;
    let unread = plans.local(&models, &row(524_288)).await;
    assert_eq!(older.compute_bytes, vulkan.compute_bytes);
    assert!(older.compute_bytes > rows.compute_bytes);
    assert!(unread.compute_bytes > older.compute_bytes);
    assert_eq!(older.kv_cache_bytes, rows.kv_cache_bytes);
    assert!(older
        .note
        .as_deref()
        .unwrap_or("")
        .find("sparse attention")
        .is_none());
    let note = unread.note.unwrap_or_default();
    assert!(
        note.contains("sparse attention") && note.contains("not read yet"),
        "{note}"
    );
}
