//! The indexer's cache and graph tensors against llama.cpp 442cadf's own
//! buffer lines for Qwen4-35B-A3B (2026-12-12, module doc), and the shapes
//! of the `unsloth/Qwen3.8-Flash-Next-GGUF` UD-IQ4_XS header (2026-11-09).

use super::*;
use crate::vram::compute::chat::bytes;

const MIB: u64 = 1024 * 1024;

/// The header of `unsloth/Qwen3.8-Flash-Next-GGUF` UD-IQ4_XS, as far as the
/// footprint reads it: 48 layers, every fourth full attention (2 KV heads of
/// 256), 512 experts of 640 with 10 used, an indexer of one 128-wide key
/// head over blocks of 4. Its top_k and the count of scored layers were not
/// read from that header; the test gives the top_k Qwen4-35B-A3B states and
/// all 12 full-attention layers scored.
pub(crate) fn qwen38_flash_next() -> ModelSummary {
    ModelSummary {
        architecture: Some("qwen4exp".into()),
        block_count: Some(48),
        embedding_length: Some(2560),
        head_count: Some(24),
        head_count_kv: Some(2),
        key_length: Some(256),
        value_length: Some(256),
        full_attention_interval: Some(4),
        ssm_conv_kernel: Some(4),
        ssm_state_size: Some(128),
        ssm_group_count: Some(16),
        ssm_inner_size: Some(6144),
        has_recurrent_keys: true,
        expert_used_count: Some(10),
        expert_feed_forward_length: Some(640),
        expert_shared_feed_forward_length: Some(640),
        embedding_length_per_layer_input: Some(160),
        vocab_size: Some(248_320),
        indexer_key_length: Some(128),
        indexer_compress_ratio: Some(4),
        indexer_scored_layers: Some(12),
        indexer_top_k: Some(2048),
        ..Default::default()
    }
}

/// The header of `unsloth/Qwen4-35B-A3B-GGUF` UD-IQ4_XS (part 1 of 2, read
/// 2026-12-12), as far as the footprint reads it: 41 blocks, the last an
/// MTP layer; every fourth of the other 40 full attention (2 KV heads of
/// 256), the rest a gated delta net; 256 experts of 512 with 8 used; an
/// indexer of a 128-wide key over blocks of 4 in all 11 full-attention
/// layers, top_k 2048.
pub(crate) fn qwen4_35b_a3b() -> ModelSummary {
    ModelSummary {
        architecture: Some("qwen4exp".into()),
        block_count: Some(41),
        context_length: Some(1_048_576),
        embedding_length: Some(2048),
        head_count: Some(16),
        head_count_kv: Some(2),
        key_length: Some(256),
        value_length: Some(256),
        full_attention_interval: Some(4),
        ssm_conv_kernel: Some(4),
        ssm_state_size: Some(128),
        ssm_group_count: Some(16),
        ssm_inner_size: Some(4096),
        has_recurrent_keys: true,
        expert_used_count: Some(8),
        expert_feed_forward_length: Some(512),
        expert_shared_feed_forward_length: Some(512),
        embedding_length_per_layer_input: Some(128),
        nextn_predict_layers: Some(1),
        vocab_size: Some(248_320),
        indexer_key_length: Some(128),
        indexer_compress_ratio: Some(4),
        indexer_scored_layers: Some(11),
        indexer_top_k: Some(2048),
        ..Default::default()
    }
}

/// A context of `ctx` cells over `slots`, its cache quantized (`copied`)
/// or f16, flash attention on.
pub(crate) fn graph(ctx: u64, ubatch: u64, slots: u64, unified: bool, copied: bool) -> Graph {
    Graph {
        ctx,
        ubatch,
        batch: 2048,
        slots,
        unified,
        flash_attn_off: false,
        k_copied: copied,
        v_copied: copied,
        outputs: slots,
        single_layer: false,
        swa_full: false,
        qsa: Path::RowLists,
    }
}

/// The cache holds the raw key and the block's pooled key per cell, in
/// every full-attention layer: Qwen4-35B-A3B's 10 main layers at q8_0 and
/// its MTP layer at f16, as llama.cpp's indexer KV buffer lines read.
#[test]
fn the_indexer_keeps_a_raw_and_a_pooled_key_per_cell() {
    let s = qwen4_35b_a3b();
    let main = Layout::of(&s).unwrap();
    let mtp = Layout::mtp(&s, &main).unwrap();
    for (ctx, main_mib, mtp_mib) in [(524_288, 1360, 256), (655_360, 1700, 320)] {
        let g = graph(ctx, 512, 1, false, true);
        assert_eq!(cache_bytes(&s, &main, &g, 272), main_mib * MIB);
        assert_eq!(cache_bytes(&s, &mtp, &g, 512), mtp_mib * MIB);
    }
    // Two slots on separate streams hold the same cells.
    let g = graph(524_288, 512, 2, false, true);
    assert_eq!(cache_bytes(&s, &main, &g, 272), 1360 * MIB);
    // Another architecture with the same keys builds no such cache.
    let other = ModelSummary {
        architecture: Some("qwen35moe".into()),
        ..qwen4_35b_a3b()
    };
    assert_eq!(cache_bytes(&other, &main, &g, 272), 0);
    assert_eq!(phases(&other, &g), None);
}

/// The k-pool sizes the reserve graph is built for: every block the cache
/// can hold, padded, and the inputs live through the graph.
#[test]
fn the_reserve_graph_pools_every_block_the_cache_holds() {
    assert_eq!(kpool_pad(0), 64);
    assert_eq!(kpool_pad(63), 64);
    assert_eq!(kpool_pad(64), 128);
    assert_eq!(kpool_pad(131_072), 131_136);
    let s = qwen4_35b_a3b();
    let q = phases(&s, &graph(524_288, 512, 1, false, true)).unwrap();
    let p = 131_136;
    let inputs = 2 * p * 512 + 16 * p + 4 * p + 4 * 3 * 512 + 40 * 131_072;
    assert_eq!(q.inputs, inputs);
    assert!(!q.dense_layers);
    // Two unified slots pool twice the blocks: `n_max` counts every slot.
    let u = phases(&s, &graph(524_288, 512, 2, true, true)).unwrap();
    let p = 262_208;
    assert_eq!(u.inputs, 2 * p * 512 + 20 * p + 4 * 3 * 512 + 40 * 262_144);
    // A header that scores fewer layers than attend keeps the plain mask.
    let mixed = ModelSummary {
        indexer_scored_layers: Some(10),
        ..qwen4_35b_a3b()
    };
    let g = graph(524_288, 512, 1, false, true);
    assert!(phases(&mixed, &g).unwrap().dense_layers);
    let main = Layout::of(&s).unwrap();
    assert_eq!(
        bytes(&mixed, &main, &g).unwrap() - bytes(&s, &main, &g).unwrap(),
        2 * 524_288 * 512
    );
}

/// Row lists with one slot or a unified cache, the context-wide mask on
/// separate streams or with flash attention off.
#[test]
fn the_selection_follows_the_path_llama_cpp_takes() {
    let s = qwen4_35b_a3b();
    let one = graph(524_288, 512, 1, false, true);
    assert!(row_lists(&one));
    assert!(row_lists(&graph(524_288, 512, 2, true, true)));
    let two = graph(524_288, 512, 2, false, true);
    assert!(!row_lists(&two));
    assert!(!row_lists(&Graph {
        flash_attn_off: true,
        ..one
    }));
    // Only an image known to build them ([`engine`]).
    for qsa in [Path::Mask, Path::Unfused, Path::Ik] {
        assert!(!row_lists(&Graph { qsa, ..one }));
    }
    // 8 × pad(4 × 512 + 3, 256) cells for 64 groups: f16 and I32.
    let lists = 18_432 * 512 * 2 + 18_432 * 64 * 4;
    assert_eq!(phases(&s, &one).unwrap().attention, lists);
    // One stream's 262,144 cells for each of 512 tokens, beside the scores.
    let q = phases(&s, &two).unwrap();
    let score = 4 * 131_136 * 512;
    assert_eq!(q.attention, score + 2 * 262_144 * 512);
    assert_eq!(q.scoring, 4 * 128 * 131_136 + score + 2 * 262_144 * 512);
}

/// The compute buffer of each context against llama.cpp's own lines (module
/// doc): (ctx, ubatch, slots, unified, measured main, measured MTP), MiB.
/// The main context is compared with the op-offload copy the footprint adds
/// for that row (144 MiB, the largest host-kept expert). Never under on the
/// main context; the MTP context on separate streams is the 5 MiB the
/// module doc names.
#[test]
fn the_buffers_match_llama_cpps_lines() {
    let s = qwen4_35b_a3b();
    let main = Layout::of(&s).unwrap();
    let mtp = Layout::mtp(&s, &main).unwrap();
    const OFFLOAD: f64 = 144.0;
    for (ctx, ub, slots, unified, main_mib, mtp_mib) in [
        (524_288, 512, 1, false, 1348.65, 511.85),
        (655_360, 512, 1, false, 1638.40, 625.72),
        (524_288, 1024, 1, false, 1525.29, 944.47),
        (524_288, 512, 2, true, 1484.65, 967.35),
        (524_288, 512, 2, false, 1865.77, 764.50),
        (655_360, 512, 2, false, 2284.77, 942.50),
    ] {
        let g = graph(ctx, ub, slots, unified, true);
        let got = bytes(&s, &main, &g).unwrap() as f64 / MIB as f64 + OFFLOAD;
        assert!(
            (0.0..=70.0).contains(&(got - main_mib)),
            "main {ctx} ub {ub} × {slots}: {got:.1} MiB against {main_mib}"
        );
        let g = Graph {
            single_layer: true,
            k_copied: false,
            v_copied: false,
            ..g
        };
        let got = bytes(&s, &mtp, &g).unwrap() as f64 / MIB as f64;
        assert!(
            (-5.0..=40.0).contains(&(got - mtp_mib)),
            "MTP {ctx} ub {ub} × {slots}: {got:.1} MiB against {mtp_mib}"
        );
    }
}

/// Every cell is no longer scored: at a long context the main buffer grows
/// by the f16 copy, the block mask and the block lists, not by 9 bytes per
/// cell and token.
#[test]
fn the_buffer_grows_by_the_copy_and_the_block_mask() {
    let s = qwen4_35b_a3b();
    let main = Layout::of(&s).unwrap();
    let at = |ctx| bytes(&s, &main, &graph(ctx, 512, 1, false, true)).unwrap();
    let per_cell = (at(1_048_576) - at(524_288)) as f64 / 524_288.0;
    // 2,048 for the f16 copy of K and V, 256 for the block mask, 15 for
    // the block lists.
    assert!((2319.0..2319.1).contains(&per_cell), "{per_cell}");
    // Without an indexer ratio no block is scored.
    let none = ModelSummary {
        indexer_compress_ratio: None,
        ..qwen38_flash_next()
    };
    assert_eq!(phases(&none, &graph(262_144, 1024, 4, true, true)), None);
}

/// What each path charges the measured row at 524,288 tokens, ubatch 512,
/// one slot (main context with its 144 MiB op-offload copy left out; the
/// MTP context at f16): row lists only where the image is known to build
/// them, the fused mask and the unfused scatter otherwise, ik_llama.cpp's
/// masks over the whole context beside the plain one.
#[test]
fn each_path_is_charged_what_its_graph_holds() {
    let s = qwen4_35b_a3b();
    let main = Layout::of(&s).unwrap();
    let mtp = Layout::mtp(&s, &main).unwrap();
    let on = |qsa| {
        let g = Graph {
            qsa,
            ..graph(524_288, 512, 1, false, true)
        };
        let m = Graph {
            single_layer: true,
            k_copied: false,
            v_copied: false,
            ..g
        };
        (
            bytes(&s, &main, &g).unwrap(),
            bytes(&s, &mtp, &m).unwrap(),
            phases(&s, &g).unwrap(),
        )
    };
    let (rows_main, rows_mtp, rows) = on(Path::RowLists);
    let (mask_main, mask_mtp, mask) = on(Path::Mask);
    let (unf_main, unf_mtp, unf) = on(Path::Unfused);
    let (ik_main, ik_mtp, ik) = on(Path::Ik);
    // The mask path: one stream's cells for every token, f16, beside the
    // scores, where row lists hold 22.5 MiB.
    let cells_by_tokens = 524_288 * 512;
    assert_eq!(rows.attention, 18_432 * 512 * 2 + 18_432 * 64 * 4);
    assert_eq!(mask.attention, 4 * 131_136 * 512 + 2 * cells_by_tokens);
    assert_eq!(unf.attention, mask.attention);
    // Unfused: the mask of n_kv + n_sel cells, the repeated zeros, the copy
    // out of it and the index arithmetic over n_sel = 2,051.
    let n_sel = 4 * 512 + 3;
    assert_eq!(
        unf.scoring - mask.scoring,
        2 * (524_288 + n_sel) * 512 + 2 * n_sel * 512 + 32 * n_sel * 512
    );
    assert!(!rows.dense_layers && !mask.dense_layers && !unf.dense_layers);
    assert!(ik.dense_layers);
    let mib = |b: u64| b / MIB;
    assert_eq!(
        [rows_main, mask_main, unf_main, ik_main].map(mib),
        [1240, 1985, 1985, 3652]
    );
    assert_eq!(
        [rows_mtp, mask_mtp, unf_mtp, ik_mtp].map(mib),
        [526, 1015, 1563, 2618]
    );
}
