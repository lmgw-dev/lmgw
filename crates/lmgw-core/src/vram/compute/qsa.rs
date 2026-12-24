//! The sparse attention of `qwen4exp` (Qwen3.8-Flash-Next, Qwen4-35B-A3B),
//! as llama.cpp runs it at 442cadf (`src/models/qwen4exp.cpp`,
//! `src/llama-memory-hybrid-idx.cpp`, `src/llama-context.cpp`,
//! `ggml/src/ggml-cuda/fattn.cu`): each full-attention layer attends only to
//! the cells an indexer picks, in blocks of `compress_ratio` cells, and the
//! indexer costs a cache and graph tensors the rest of the chat formula
//! ([`super::chat`]) does not know.
//!
//! **The indexer's cache.** `llama_memory_hybrid_idx` keeps, beside the
//! attention cache and the recurrent state, one row per cell in every
//! full-attention layer: the raw indexer key and the block's pooled key side
//! by side (`indexer_kpool_row` = 2, so `2 × attention.indexer.key_length`),
//! at the K cache type, no V. 10 layers × 524,288 cells × 256 at q8_0 is
//! 1,360 MiB, as measured; the MTP context's one layer at f16 256 MiB.
//!
//! **What the reserve graph holds** (`llama_memory_hybrid_idx_context`'s
//! full-cache constructor): it pools every block the cache can hold,
//! `n_max = cells per stream / ratio × slots`, and scores `P =
//! kpool_pad(n_max)` blocks (`max(64, pad(n_max + 1, 64))`). Inputs, live
//! through the graph: the block mask, f16 `[P, ub]`; the members, I32
//! `[ratio, P]`; the blocks' cells, I32 `[P]`; the tail, I32 `[ratio − 1,
//! ub]`; the blocks to pool, I32 `[ratio, n_max]`, I64 `[n_max]` and I32 `[4
//! n_max]`. Per layer: the members' raw keys gathered, f32 `[key, ratio
//! n_max]`, pooled into f32 `[key, n_max]` (the pooling); then every block's
//! pooled key gathered, f32 `[key, P]`, and its scores, f32 `[P, ub]` (the
//! scoring). What the selection is then depends on the path the image
//! takes ([`engine`]: lmgw charges the smaller one only where it knows the
//! image builds it):
//! - **Row lists**, on llama.cpp from b13156 with the CUDA backend, with
//!   flash attention on and one slot or a unified cache (`fused_kv_rows`,
//!   `llm_graph_input_kpool::sel_group`): one list of cells per group of 8
//!   tokens (1 at decode), `n_res = 8 · pad(n_sel, 256)` long with `n_sel =
//!   ratio · min(P, top_k / ratio) + ratio − 1`, as I32 `[n_res, ub / 8]`
//!   and an f16 mask `[n_res, ub]`. The attention reads only the listed
//!   rows. Its f16 copy of a quantized cache is still of every cell
//!   (`ggml_cuda_flash_attn_ext_get_alloc_size`).
//! - **The fused top-k mask** otherwise where the backend has the op
//!   (several slots on separate streams, flash attention off, a build
//!   before b13156, Vulkan): one stream's cells for every batch token, f16
//!   (f32 with flash attention off), the attention's mask.
//! - **Unfused**, where the backend lacks the fused mask, and wherever lmgw
//!   does not know the image's build or backend: the selection scattered
//!   into a mask of `n_kv + n_sel` cells per token beside the repeated
//!   zeros, the copy of the `n_kv` cells out of it, and the index
//!   arithmetic over `n_sel`, from the source (`qwen4exp.cpp` 442cadf lines
//!   1001–1054), not measured.
//! - **ik_llama.cpp** builds a graph of its own ([`Path::Ik`]), from its
//!   source at cc616943c, not measured.
//!
//! No llama.cpp path builds the plain `n_kv`-wide attention mask into the
//! graph while every full-attention layer is scored, so the chat formula's
//! masks are left out for such a header.
//!
//! **What sits beside what, and what is read from where.** The terms above
//! (every tensor's shape and type, which are inputs, the selection of each
//! path, the f16 copy) are read from the source. How they stack is not:
//! the buffer is `ggml-alloc`'s high-water mark, which reuses freed memory
//! only where the next tensor fits, and two stackings were fitted to the
//! measurements below rather than derived: the attention phase as the copy
//! beside the selection and, on the mask paths, beside the scores' slot as
//! well (`attention = score + mask`), and a block as `max(copy +
//! attention, pooled + score + selection, pooling) + activations`. Those
//! measurements are of one file shape: 2 KV heads of 256, an indexer key of
//! 128, ratio 4, top_k 2048 (Qwen4-35B-A3B; the 2026-11-09 Qwen3.8-Flash-Next
//! rows share it). Another shape (more KV heads, another ratio) is not
//! measured yet, and neither is a context growing under a prompt that fills
//! it: every figure here is the load's reserve. Flash attention off is from
//! the source only.
//!
//! **Measured** (2026-12-12, llama.cpp 442cadf as b13206, image
//! `localhost/lmgw-llama-server:official-master-442cadf-a17bf9`, on a 24 GiB
//! test GPU; Qwen4-35B-A3B UD-IQ4_XS, `--n-gpu-layers 999
//! --n-cpu-moe 41 --flash-attn on --cache-type-k q8_0 --cache-type-v q8_0
//! --jinja --spec-type draft-mtp --spec-draft-n-max 4 --lazy-mode off -lv
//! 4`, and per row `--parallel 1` at ubatch 512 (rows 1, 2), `--parallel 1
//! -ub 1024` (row 3), `--parallel 2 --kv-unified` (row 4), `--parallel 2`
//! (rows 5, 6); the `CUDA0 compute buffer size` lines, main / MTP context,
//! MiB; row 1 reproduced by `scripts/llama-fit-check.py --direct`, its
//! header gives the command):
//!
//! | ctx | ub | slots | measured | charged (with the op-offload copy) |
//! |---|---|---|---|---|
//! | 524,288 | 512 | 1 | 1,348.65 / 511.85 | 1,384.3 / 526.2 |
//! | 655,360 | 512 | 1 | 1,638.40 / 625.72 | 1,674.2 / 640.1 |
//! | 524,288 | 1,024 | 1 | 1,525.29 / 944.47 | 1,593.1 / 980.9 |
//! | 524,288 | 512 | 2 unified | 1,484.65 / 967.35 | 1,519.8 / 981.7 |
//! | 524,288 | 512 | 2 | 1,865.77 / 764.50 | 1,873.9 / 759.7 |
//! | 655,360 | 512 | 2 | 2,284.77 / 942.50 | 2,291.8 / 937.6 |
//!
//! The per-cell slopes are exact on both paths (2,318 / 911 bytes per cell
//! with row lists at ubatch 512, 3,352 / 1,424 without). What is not per
//! cell is the block's activations, the chat formula's fit, and the main
//! context's op-offload copy of the largest host-kept expert (144 MiB here),
//! which shows in its buffer. The MTP context on separate streams comes out
//! 5 MiB (0.6 %) under its line, not explained yet: the MTP graph's
//! hyper-connection tensors (`[n_embd, hc, ub]` f32, the residual, the
//! hidden-state input and the repeated token norm) sit beside the mask
//! path's block and the activations' fit does not count them, which would
//! be of that order, but no allocation trace confirms it.
//!
//! **The fused mask on an older build** (2026-12-12, llama.cpp e6d624b as
//! b12623, image `localhost/lmgw-llama-server:official-master-e6d624b-a17bf9`,
//! the same test GPU; Qwen3.8-Flash-Next UD-IQ4_XS with its F16
//! projector, ctx 262,144 over four auto slots in a unified cache,
//! `--n-gpu-layers 999 --flash-attn on --cache-type-k q8_0 --cache-type-v
//! q8_0 --threads 16 -lv 4`; `scripts/llama-fit-check.py --direct`): at
//! `--n-cpu-moe 43 -ub 1024` the main context's buffer is 2,755.57 MiB and
//! the process 18,666 MiB, at `--n-cpu-moe 41 -ub 512` 1,445.66 and 19,578.
//! lmgw charges those contexts 3,291 and 2,184 MiB (with the 550 MiB
//! op-offload copy): never under, and 535 and 738 MiB over, so on a unified
//! cache of four slots the mask path's stacking fitted above holds less
//! than charged; which tensors share memory there is not traced yet. The
//! caches match (KV 3,264, the indexer's two keys per cell 816 MiB); the
//! recurrent state is 450.28 MiB where 448 is charged, the 2.28 MiB not
//! explained yet.
//!
//! **Which build the 2026-11-09 rows ran.** The Qwen3.8-Flash-Next rows of
//! 2026-11-09 (`offload/tests.rs`, `measured_qwen38_rows_load_and_the_oom_row_is_refused`)
//! ran llama.cpp caa8191 as b11909, whose graph is the k-pool one with the
//! fused mask: their row lists were never there, and those rows are charged
//! the mask path.
//! 171e8846b (b11192) is only the source an earlier formula was read at.

use super::chat::Graph;
use super::layers::Layout;
use crate::gguf::ModelSummary;

pub(crate) mod engine;
pub(crate) use engine::{Engine, Path};

/// The indexer's key width, for a header llama.cpp builds the indexer for:
/// a `qwen4exp` one stating `attention.indexer.key_length`.
fn indexer_key(s: &ModelSummary) -> Option<u64> {
    if s.architecture.as_deref() != Some("qwen4exp") {
        return None;
    }
    s.indexer_key_length.filter(|n| *n > 0)
}

/// The block size the indexer scores, for a header with an indexer.
fn ratio(s: &ModelSummary) -> Option<u64> {
    indexer_key(s)?;
    s.indexer_compress_ratio.filter(|r| *r > 0)
}

/// llama.cpp's padded block count: the last padded block is always unused
/// (`kpool_pad`).
pub(crate) fn kpool_pad(n: u64) -> u64 {
    n.saturating_add(1).div_ceil(64).saturating_mul(64).max(64)
}

fn mul(terms: &[u64]) -> u64 {
    terms.iter().fold(1u64, |a, b| a.saturating_mul(*b))
}

/// The indexer's cache at `g`, its rows at `bk` bits per 32 elements (the K
/// cache type's), in bytes; 0 for a header without an indexer (module doc).
/// A row is the raw key, and beside it the pooled key wherever the indexer
/// scores blocks.
pub(crate) fn cache_bytes(s: &ModelSummary, layout: &Layout, g: &Graph, bk: u32) -> u64 {
    let Some(key) = indexer_key(s) else {
        return 0;
    };
    let row = key.saturating_mul(if ratio(s).is_some() { 2 } else { 1 });
    let layers = layout.full.as_ref().map_or(0, |k| k.own_layers);
    mul(&[layers, g.full_cells(), g.streams(), row, u64::from(bk)]) / 256
}

/// Whether the selection is row lists (module doc): an image known to build
/// them ([`engine`]), flash attention on, and one slot or a unified cache.
pub(crate) fn row_lists(g: &Graph) -> bool {
    g.qsa == Path::RowLists && !g.flash_attn_off && (g.unified || g.slots <= 1)
}

/// What the indexer adds to one context's compute buffer (module doc).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Phases {
    /// The k-pool inputs, live through the graph.
    pub inputs: u64,
    /// Beside the f16 copy in the attention phase: the selection, and on
    /// the mask paths the scores' slot under it.
    pub attention: u64,
    /// The widest of the pooling and the scoring with the selection.
    pub scoring: u64,
    /// Some full-attention layer is not scored, so it attends densely
    /// through the plain mask; ik_llama.cpp's graph always builds it.
    pub dense_layers: bool,
}

/// The indexer's tensors in a context of `s` at `g`, on the path `g.qsa`
/// names; `None` for a header without an indexer that scores blocks
/// (module doc).
pub(crate) fn phases(s: &ModelSummary, g: &Graph) -> Option<Phases> {
    let key = indexer_key(s)?;
    let r = ratio(s)?;
    let ub = g.ub();
    let cells = g.full_cells();
    let full_layers = Layout::of(s).ok().map_or(0, |l| {
        s.block_count
            .unwrap_or(0)
            .saturating_sub(l.recurrent_layers)
    });
    let dense_layers = s.indexer_scored_layers.is_none_or(|n| n < full_layers);
    let width = if g.flash_attn_off { 4 } else { 2 };
    let mask = mul(&[width, cells, ub]);
    if g.qsa == Path::Ik {
        return Some(ik(s, g, key, r, mask));
    }
    let n_max = (cells / r).saturating_mul(g.slots.max(1));
    let p = kpool_pad(n_max);
    let n_new = n_max.max(1);
    let inputs = mul(&[2, p, ub])
        .saturating_add(mul(&[4, r, p]))
        .saturating_add(mul(&[4, p]))
        .saturating_add(mul(&[4, r - 1, ub]))
        .saturating_add(mul(&[r.saturating_mul(4).saturating_add(24), n_new]));
    let pooled = mul(&[4, key, p]);
    let score = mul(&[4, p, ub]);
    let pooling = mul(&[4, key, r, n_new]).saturating_add(mul(&[4, key, n_new]));
    // A missing top_k would stop llama.cpp loading; every block is the
    // bound then.
    let top = s
        .indexer_top_k
        .filter(|k| *k > 0)
        .map_or(p, |k| (k / r).min(p));
    let n_sel = r.saturating_mul(top).saturating_add(r - 1);
    let (selection, attention) = if row_lists(g) {
        // Groups of 8 tokens for a prompt, 1 at decode: the larger.
        let lists = [1u64, 8]
            .iter()
            .map(|grp| {
                let n_res = grp.saturating_mul(n_sel.div_ceil(256).saturating_mul(256));
                let rows = ub.div_ceil(*grp);
                mul(&[n_res, *grp, rows, 2]).saturating_add(mul(&[n_res, rows, 4]))
            })
            .max()
            .unwrap_or(0);
        (lists, lists)
    } else if g.qsa == Path::Unfused {
        // `mask_all` (the cells and a dump row per selected slot) beside
        // the repeated zeros and the copy of the cells out of it, and the
        // index arithmetic: the selection's I32 lists twice, and six f32
        // `[n_sel, ub]` steps (`live`, its fill and cumulative sum, `dump`,
        // the cast and the difference), every one counted.
        let scatter = mul(&[width, cells.saturating_add(n_sel), ub])
            .saturating_add(mul(&[width, n_sel, ub]))
            .saturating_add(mask)
            .saturating_add(mul(&[8 + 6 * 4, n_sel, ub]));
        (scatter, score.saturating_add(mask))
    } else {
        (mask, score.saturating_add(mask))
    };
    let scoring = pooled
        .saturating_add(score)
        .saturating_add(selection)
        .max(pooling);
    Some(Phases {
        inputs,
        attention,
        scoring,
        dense_layers,
    })
}

/// ik_llama.cpp's indexer graph at `g` ([`Path::Ik`]), from its source:
/// the f32 bias input and the cut mask live through the graph, each layer's
/// mask sits beside the attention, the pooling re-pools every block at the
/// reserve (`qsa_pooled_stale`), and the fused top-k keeps `top_k + r − 1`
/// cells per token. The plain mask is the chat formula's (`dense_layers`).
fn ik(s: &ModelSummary, g: &Graph, key: u64, r: u64, mask: u64) -> Phases {
    let ub = g.ub();
    let cells = g.full_cells();
    let blocks = cells.div_ceil(r);
    let width = s.indexer_top_k.unwrap_or(cells).saturating_add(r - 1);
    let inputs = mul(&[4, cells, ub])
        .saturating_add(mask)
        .saturating_add(mul(&[4, cells]))
        .saturating_add(mul(&[4, r.saturating_add(5), blocks]));
    let pooling = mul(&[4, key, r, blocks]).saturating_add(mul(&[4, key, blocks]));
    let attention = mask.saturating_add(mul(&[4, width, ub]));
    Phases {
        inputs,
        attention,
        scoring: pooling.max(attention),
        dense_layers: true,
    }
}

#[cfg(test)]
pub(crate) mod tests;
