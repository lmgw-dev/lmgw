//! A chat row's footprint: its weights, projector and drafter, its KV cache
//! as llama.cpp lays it out for the row's slots, and the compute buffers of
//! its contexts (decision-models design, Appendix C, chat).
//!
//! **Weights.** The files' bytes, less the input embeddings llama.cpp keeps
//! in host memory: `token_embd` beside an untied output head (a tied head is
//! copied to the card), and Gemma 4's per-layer embeddings, 1.5 GiB of an
//! E4B file ([`ModelSummary::host_input_bytes`]). Less, too, the weights
//! the row's tensor overrides keep in host memory: the `n_cpu_moe` field,
//! `--n-cpu-moe`, `--cpu-moe`, `--n-cpu-ffn` and `--override-tensor`
//! patterns to the CPU, matched against every tensor of every part; an
//! override to a device that matches the input embeddings charges them
//! ([`offload`]). A draft model's input embeddings and its own overrides
//! count against its file the same way.
//! The expert cache (`moe_cache_mib`, `--moe-cache-mib`) is charged in full
//! beside them while routed experts are kept in host memory.
//! With op offload a context whose ubatch reaches 32 is charged the largest
//! host-kept weight on top of its compute buffer, the copy llama.cpp makes
//! of it for a large batch's product.
//!
//! **KV cache.** Full-attention layers hold the whole context (padded to 256
//! cells); sliding-window layers hold `window + ubatch` cells per slot, or
//! `window · slots + ubatch` in a unified cache ([`cc::Graph::window_cells`]);
//! layers that reuse an earlier layer's cache (`attention.shared_kv_layers`)
//! hold none, and neither does V under multi-head latent attention. Cells are
//! charged at the cache type's real size, block scales included (q8_0 is
//! 8.5 bits). A linear-attention layer keeps a recurrent state per slot, and
//! one more per draft position a speculative row may roll back
//! (`n_rs_seq`). Matches every probed model to the MiB. A sparse-attention
//! indexer (`qwen4exp`) keeps a cache of its own beside it, a raw and a
//! pooled key per cell ([`qsa`]).
//!
//! **Second context.** A speculative row runs one: `draft-mtp` without a
//! draft model runs the weights' own MTP layers, with a cache of their own
//! at the draft cache types (f16 by default); a draft model runs its own
//! layers, with a cache of its own unless it shares the target's (a Gemma 4
//! MTP assistant shares all of its layers, so it reads the target's cache).
//! A draft model under `draft-mtp` runs in an MTP context too: where its
//! file has a trunk beside its MTP layers (Qwen3.8-Flash-Next's MTP file
//! states 49 layers, one of them MTP), the context holds the MTP layers'
//! cache alone and no recurrent state. Each context reserves its own compute
//! buffer ([`cc::bytes`]).
//!
//! **Compute buffer.** [`crate::vram::compute::chat`]: the masks, the f16
//! copy flash attention reads a quantized cache through, and the widest
//! phase's activations, per context.
//!
//! What a header cannot size is said in the note and left out: a recurrent
//! state without `ssm.*` keys, a draft model whose file cannot be read, a
//! cache type lmgw does not know (sized as f16). A projector's own compute
//! buffer and the CUDA context are the headroom's.

use std::path::PathBuf;

use crate::config::LocalModel;
use crate::gguf::{self, ModelSummary};
use crate::runtime::argv::flag_value;
use crate::vram::compute::chat::{self as cc, Graph};
use crate::vram::compute::layers::{Kind, Layout};
use crate::vram::compute::qsa;

use super::{cpu_only, cpu_only_args, Footprint, GgufFiles, PlanCache};

pub(crate) mod by_layer;
pub(crate) mod fit;
pub(crate) mod offload;
pub(crate) mod shape;
pub(crate) use shape::{Second, Shape};

/// A chat row's files, read: the weights, the projector's and the draft
/// model's bytes, the weights' header and the draft model's.
pub(crate) struct ChatFiles {
    pub files: GgufFiles,
    /// The draft model's header, when the row names a draft model.
    pub draft: Option<Result<ModelSummary, String>>,
    /// The row loads a projector (one of the companions is not the draft
    /// model): a split charges its compute buffer on the first card
    /// (`by_layer`).
    pub projector: bool,
}

impl ChatFiles {
    /// Blocking: read `gguf_path`, `companions` and the draft model at
    /// `draft` under `models_dir`.
    pub(crate) fn read(
        models_dir: &str,
        gguf_path: &str,
        companions: &[String],
        draft: Option<&str>,
    ) -> Self {
        let root = PathBuf::from(models_dir);
        Self {
            projector: companions.iter().any(|c| Some(c.as_str()) != draft),
            files: GgufFiles::read(models_dir, gguf_path, companions),
            draft: draft.map(|d| {
                gguf::summarize(&root.join(d.trim_start_matches('/'))).map_err(|e| e.to_string())
            }),
        }
    }
}

/// Bits per 32-element block of a cache type, and the note an unknown one
/// earns (sized as f16).
fn bits(t: Option<&str>, which: &str, notes: &mut Vec<String>) -> u32 {
    shape::block_bits(t).unwrap_or_else(|| {
        notes.push(format!(
            "{which} cache type '{}' is not one lmgw knows: sized as f16",
            t.unwrap_or_default()
        ));
        512
    })
}

/// The KV cache a context of `layout` keeps at `g`, K and V at `bk` and `bv`
/// bits per 32 elements (module doc).
fn cache_bytes(layout: &Layout, g: &Graph, bk: u32, bv: u32) -> u64 {
    let of = |k: &Kind, cells: u64| {
        let bits =
            k.dk.saturating_mul(u64::from(bk))
                .saturating_add(k.dv.saturating_mul(u64::from(bv)));
        cells
            .saturating_mul(g.streams())
            .saturating_mul(k.own_heads)
            .saturating_mul(bits)
            / 256
    };
    let full = layout.full.as_ref().map_or(0, |k| of(k, g.full_cells()));
    let swa = layout
        .swa
        .as_ref()
        .map_or(0, |(k, w)| of(k, g.window_cells(*w)));
    full.saturating_add(swa)
}

/// The recurrent state of `layout`'s layers without attention, `states`
/// copies of it (slots × snapshots), or 0 with a note naming `whose` layers
/// when the header has no `ssm.*` keys to size it by.
fn recurrent(
    s: &ModelSummary,
    layout: &Layout,
    states: u64,
    whose: &str,
    notes: &mut Vec<String>,
) -> u64 {
    if layout.recurrent_layers == 0 {
        return 0;
    }
    match gguf::recurrent_state_bytes(s) {
        Some(per) => per
            .saturating_mul(layout.recurrent_layers)
            .saturating_mul(states),
        None => {
            notes.push(format!(
                "the recurrent state of {whose} {} layers without attention is not sized (the \
                 header states no ssm.state_size / ssm.inner_size)",
                layout.recurrent_layers
            ));
            0
        }
    }
}

/// The KV cache of a model of header `s` at `ctx` tokens for one slot at
/// llama-server's default ubatch, at cache type `cache` (both K and V), laid
/// out as a chat row's footprint lays it out, its recurrent state included:
/// what `model_inspect` reports for a chat model. `None` when the header
/// cannot be laid out or the type is not one lmgw knows.
pub(crate) fn one_slot_kv(s: &ModelSummary, ctx: u64, cache: &str) -> Option<u64> {
    let layout = Layout::of(s).ok()?;
    let bits = shape::block_bits(Some(cache))?;
    let g = Graph {
        ctx,
        ubatch: crate::runtime::aux_models::LLAMA_DEFAULT_UBATCH.unsigned_abs(),
        batch: crate::runtime::aux_models::LLAMA_DEFAULT_BATCH.unsigned_abs(),
        slots: 1,
        unified: false,
        flash_attn_off: false,
        k_copied: false,
        v_copied: false,
        outputs: 1,
        single_layer: false,
        swa_full: false,
        qsa: Default::default(),
    };
    let state = match layout.recurrent_layers {
        0 => 0,
        n => gguf::recurrent_state_bytes(s)
            .unwrap_or(0)
            .saturating_mul(n),
    };
    Some(
        cache_bytes(&layout, &g, bits, bits)
            .saturating_add(qsa::cache_bytes(s, &layout, &g, bits))
            .saturating_add(state),
    )
}

/// The footprint of a chat row of `shape` whose files were read (`files`):
/// weights + KV cache + compute buffers (module doc), led by the parts a
/// split GGUF among them is missing ([`GgufFiles::flag`]). Pure, so the
/// plan can ask it at other contexts without reading the files again.
pub(crate) fn footprint(files: &ChatFiles, gguf_path: &str, shape: &Shape) -> Footprint {
    files.files.flag(sized(files, gguf_path, shape))
}

/// [`footprint`] without the missing-part lead.
fn sized(files: &ChatFiles, gguf_path: &str, shape: &Shape) -> Footprint {
    let weights = files
        .files
        .main_bytes
        .saturating_add(files.files.companion_bytes);
    let s = match &files.files.summary {
        Ok(s) => s,
        Err(e) => {
            return Footprint::new(
                weights,
                0,
                None,
                Some(format!(
                    "KV cache and compute buffer not sized: '{gguf_path}' could not be read \
                     ({e}) — the estimate is weights only"
                )),
            )
        }
    };
    // The input embeddings llama.cpp keeps in host memory are not on the
    // card ([`ModelSummary::host_input_bytes`]), and neither are the weights
    // its tensor overrides keep there (`n_cpu_moe`, [`offload`]); an
    // override to a device may send the input embeddings to the card after
    // all, since llama.cpp applies the overrides to them too.
    let mut notes = Vec::new();
    let host = s.host_input_bytes.min(files.files.main_bytes);
    // `--n-gpu-layers N` short of all of them leaves the first layers on the
    // CPU, after every real override ([`offload::Family::Layer`]).
    let first_gpu = first_gpu_layer(s, &shape.fit);
    let mut overrides = shape.overrides.clone();
    if let Some(first) = first_gpu {
        overrides.push(offload::Override::FirstLayers {
            flag: format!("--n-gpu-layers {}", shape.fit.gpu_layers.unwrap_or(0)),
            family: offload::Family::Layer,
            layers: first,
        });
        notes.push(format!(
            "--n-gpu-layers {} puts {} of its {} layers and the output layer on the card, and \
             their share of the KV cache{}",
            shape.fit.gpu_layers.unwrap_or(0),
            s.block_count.unwrap_or(0).saturating_sub(first),
            s.block_count.unwrap_or(0),
            if shape.fit.kv_on_host {
                " (none: --no-kv-offload keeps it in host memory)"
            } else {
                ""
            }
        ));
    }
    let placed = offload::place(s, &overrides, "its");
    // The main model's weights on the card, without its companions: what a
    // split puts in its repeating layers and its output layer (`by_layer`).
    let main_on = match &placed {
        Some(p) => files
            .files
            .main_bytes
            .saturating_sub(host)
            .saturating_add(p.onto_card)
            .saturating_sub(p.off_card),
        None if shape.tensors_to_device && s.host_input_bytes > 0 => files.files.main_bytes,
        None => files.files.main_bytes.saturating_sub(host),
    };
    let mut weights = match &placed {
        Some(p) => {
            notes.extend(p.notes.iter().cloned());
            weights
                .saturating_sub(host)
                .saturating_add(p.onto_card)
                .saturating_sub(p.off_card)
        }
        None if shape.tensors_to_device && s.host_input_bytes > 0 => {
            notes.push(format!(
                "its input embeddings ({}) are charged to the card: a --override-tensor in its \
                 args sends tensors to a device buffer, and llama.cpp applies it to them too",
                crate::hf::fmt_bytes(s.host_input_bytes)
            ));
            weights
        }
        None => weights.saturating_sub(host),
    };
    let placed = placed.unwrap_or_default();
    // The expert cache sits on the card beside the weights, while the row
    // keeps routed experts in host memory ([`offload`]).
    if shape.moe_cache_mib > 0 {
        let cache = shape.moe_cache_mib.saturating_mul(1024 * 1024);
        if placed.experts_off > 0 || placed.experts_unknown {
            weights = weights.saturating_add(cache);
            notes.push(format!(
                "its cache for the experts kept in host memory (--moe-cache-mib {}) is charged \
                 to the card in full",
                shape.moe_cache_mib
            ));
        } else {
            notes.push(format!(
                "--moe-cache-mib {} is not charged: the row keeps no routed experts in host \
                 memory for it to cache",
                shape.moe_cache_mib
            ));
        }
    }
    let not_sized = |ctx: Option<u64>, why: String, notes: &[String]| {
        let fp = Footprint::new(weights, 0, ctx, Some(why));
        notes.iter().fold(fp, |fp, n| fp.noting(n.clone()))
    };
    let Some(ctx) = shape.ctx.or(s.context_length).filter(|c| *c > 0) else {
        return not_sized(
            None,
            "KV cache and compute buffer not sized: the row sets no ctx_size and the GGUF \
             declares no context length"
                .into(),
            &notes,
        );
    };
    let layout = match Layout::of(s) {
        Ok(l) => l,
        Err(why) => {
            return not_sized(
                Some(ctx),
                format!(
                    "KV cache and compute buffer not sized: {why}, and none of it is guessable"
                ),
                &notes,
            )
        }
    };
    let (bk, bv) = (
        bits(shape.cache_k.as_deref(), "K", &mut notes),
        bits(shape.cache_v.as_deref(), "V", &mut notes),
    );
    // The selection graph the image builds for an indexer, or the larger
    // one where lmgw does not know it ([`qsa::engine`]).
    let (qsa_path, qsa_why) = shape.engine.path();
    let graph = |outputs: u64, k: Option<&str>, v: Option<&str>, single_layer: bool| Graph {
        ctx,
        ubatch: shape.ubatch,
        batch: shape.batch,
        slots: shape.slots,
        unified: shape.unified,
        flash_attn_off: shape.flash_attn_off,
        k_copied: shape::copied(k),
        v_copied: shape::copied(v),
        outputs,
        single_layer,
        swa_full: shape.swa_full,
        qsa: qsa_path,
    };
    let main = graph(
        shape.main_outputs(),
        shape.cache_k.as_deref(),
        shape.cache_v.as_deref(),
        false,
    );
    // The cache sits with its layer: only the layers on the card count, and
    // none with `--no-kv-offload`.
    let on_card = match first_gpu {
        Some(first) => Layout::of_from(s, first).unwrap_or_else(|_| layout.clone()),
        None => layout.clone(),
    };
    let mut kv = cache_bytes(&on_card, &main, bk, bv)
        .saturating_add(qsa::cache_bytes(s, &on_card, &main, bk))
        .saturating_add(recurrent(
            s,
            &on_card,
            shape.slots.saturating_mul(1 + shape.rollback),
            "its",
            &mut notes,
        ));
    // The main context's cache by layer, for a split (`by_layer`): what of
    // it the layers from `i` on keep, less what those from `i + 1` keep.
    // Of it, the layers' recurrent state.
    let rs_from = |i: u64| -> u64 {
        if shape.fit.kv_on_host {
            return 0;
        }
        let Ok(l) = Layout::of_from(s, i) else {
            return 0;
        };
        let states = shape.slots.saturating_mul(1 + shape.rollback);
        match (l.recurrent_layers, gguf::recurrent_state_bytes(s)) {
            (0, _) | (_, None) => 0,
            (n, Some(per)) => per.saturating_mul(n).saturating_mul(states),
        }
    };
    let kv_from = |i: u64| -> u64 {
        if shape.fit.kv_on_host {
            return 0;
        }
        let Ok(l) = Layout::of_from(s, i) else {
            return 0;
        };
        cache_bytes(&l, &main, bk, bv)
            .saturating_add(qsa::cache_bytes(s, &l, &main, bk))
            .saturating_add(rs_from(i))
    };
    if shape.fit.kv_on_host {
        if first_gpu.is_none() {
            notes.push(
                "--no-kv-offload keeps its KV cache in host memory: none of it is charged to the \
                 card"
                    .into(),
            );
        }
        kv = 0;
    }
    if let (Some(why), Some(_)) = (&qsa_why, qsa::phases(s, &main)) {
        notes.push(format!(
            "its sparse attention is charged {}, since {why}",
            qsa::engine::charged(qsa_path)
        ));
    }
    let mut compute = match cc::bytes(s, &layout, &main) {
        Ok(c) => c,
        Err(why) => {
            notes.push(format!("compute buffer not sized: {why}"));
            0
        }
    };
    // Op offload copies a host-kept weight into a context's compute buffer
    // when its ubatch reaches the backend's minimum ([`offload`]).
    let offloads =
        shape.op_offload && shape.ubatch.min(shape.batch).min(ctx) >= offload::OP_OFFLOAD_MIN_BATCH;
    let copy = |compute: &mut u64, context: &str, bytes: u64, notes: &mut Vec<String>| {
        if offloads && bytes > 0 {
            *compute = compute.saturating_add(bytes);
            notes.push(offload::copy_note(context, bytes));
        }
    };
    copy(
        &mut compute,
        "its main context's",
        placed.largest_main,
        &mut notes,
    );
    // The main context's alone, before a second context adds its own.
    let (kv_main, compute_main) = (kv, compute);
    // Of it, the copy above: on a split the first card's alone (`by_layer`).
    let main_copy = match offloads {
        true => placed.largest_main,
        false => 0,
    };
    let (dk, dv) = (
        shape.draft_cache_k.as_deref(),
        shape.draft_cache_v.as_deref(),
    );
    let (dbk, dbv) = (
        bits(dk, "the draft context's K", &mut notes),
        bits(dv, "the draft context's V", &mut notes),
    );
    match &shape.second {
        Second::None => {}
        Second::Mtp => match Layout::mtp(s, &layout) {
            Some(mtp) => {
                let g = graph(shape.slots, dk, dv, true);
                kv = kv
                    .saturating_add(cache_bytes(&mtp, &g, dbk, dbv))
                    .saturating_add(qsa::cache_bytes(s, &mtp, &g, dbk));
                match cc::bytes(s, &mtp, &g) {
                    Ok(c) => compute = compute.saturating_add(c),
                    Err(why) => {
                        notes.push(format!("the MTP context's compute buffer not sized: {why}"))
                    }
                }
                copy(
                    &mut compute,
                    "the MTP context's",
                    placed.largest_mtp,
                    &mut notes,
                );
            }
            None => notes.push(
                "spec_type draft-mtp, but the header has no MTP layers (nextn_predict_layers): \
                 llama-server cannot start it, and no MTP context is sized"
                    .into(),
            ),
        },
        Second::Draft { path, block, mtp } => match &files.draft {
            Some(Ok(d)) => {
                // The draft model's input embeddings stay in host memory as
                // the model's do (llama.cpp keeps every model's input layer
                // there; measured on Qwen3.8-Flash-Next's MTP file, 644 MiB
                // of its 3,946), and its own overrides keep its weights
                // there the same way, or send those embeddings to the card.
                let dp = offload::place(d, &shape.draft_overrides, "the draft model's")
                    .unwrap_or_default();
                weights = weights
                    .saturating_sub(d.host_input_bytes.min(files.files.companion_bytes))
                    .saturating_add(dp.onto_card)
                    .saturating_sub(dp.off_card);
                notes.extend(dp.notes);
                match Layout::of(d) {
                    Ok(dl) => {
                        // A draft model whose every layer reuses the target's
                        // cache reads that cache, at the target's types.
                        let shares = d
                            .shared_kv_layers
                            .is_some_and(|n| n >= d.block_count.unwrap_or(u64::MAX));
                        // An EAGLE3 or DFlash drafter is an encoder to llama.cpp
                        // (`llama_model_has_encoder`), so its context reserves
                        // an output per batch token (measured: a
                        // DFlash drafter, 803 MiB of compute at batch 1024);
                        // a block drafter's otherwise `n_max + 1` per slot.
                        let outputs =
                            if matches!(d.architecture.as_deref(), Some("dflash" | "eagle3")) {
                                shape.batch
                            } else {
                                shape.slots.saturating_mul(if *block {
                                    shape.draft_n_max + 1
                                } else {
                                    1
                                })
                            };
                        // Under `draft-mtp` the draft model's context is an
                        // MTP context: of a file with a trunk and MTP layers
                        // it holds the MTP layers alone, their cache and a
                        // sparse-attention indexer's, and no recurrent state
                        // (`llama_model::create_memory`). A file that is MTP
                        // layers throughout runs them all, as below.
                        let head = match (*mtp && !shares, d.nextn_predict_layers) {
                            (true, Some(n)) if n < d.block_count.unwrap_or(0) => {
                                Layout::mtp(d, &dl)
                            }
                            _ => None,
                        };
                        let g = if let Some(head) = &head {
                            let g = graph(shape.slots, dk, dv, true);
                            kv = kv
                                .saturating_add(cache_bytes(head, &g, dbk, dbv))
                                .saturating_add(qsa::cache_bytes(d, head, &g, dbk));
                            g
                        } else if shares {
                            graph(
                                outputs,
                                shape.cache_k.as_deref(),
                                shape.cache_v.as_deref(),
                                false,
                            )
                        } else {
                            let g = graph(outputs, dk, dv, false);
                            // Its own cache, and a hybrid drafter's recurrent
                            // state, one per slot (a draft context keeps no
                            // rollback snapshots).
                            kv = kv
                                .saturating_add(cache_bytes(&dl, &g, dbk, dbv))
                                .saturating_add(recurrent(
                                    d,
                                    &dl,
                                    shape.slots,
                                    "the draft model's",
                                    &mut notes,
                                ));
                            g
                        };
                        match cc::bytes(d, head.as_ref().unwrap_or(&dl), &g) {
                            Ok(c) => compute = compute.saturating_add(c),
                            Err(why) => notes
                                .push(format!("the draft model's compute buffer not sized: {why}")),
                        }
                        // Op offload copies the largest host-kept weight of
                        // the layers the context runs: an MTP context's are
                        // the MTP layers'.
                        let largest = if head.is_some() {
                            dp.largest_mtp
                        } else {
                            dp.largest_main
                        };
                        copy(&mut compute, "the draft context's", largest, &mut notes);
                    }
                    Err(why) => {
                        notes.push(format!(
                            "the draft model's KV cache and compute buffer not sized: {why}"
                        ));
                        // Which layers its context runs is not known: the
                        // larger of the two copies.
                        copy(
                            &mut compute,
                            "the draft context's",
                            dp.largest_main.max(dp.largest_mtp),
                            &mut notes,
                        );
                    }
                }
            }
            Some(Err(e)) => {
                notes.push(format!(
                    "the draft model's KV cache and compute buffer not sized: '{path}' could not \
                     be read ({e})"
                ));
                if !shape.draft_overrides.is_empty() {
                    notes.push(
                        "what the draft model's tensor overrides keep in host memory is charged \
                         to the card: its header was not read"
                            .into(),
                    );
                }
            }
            None => notes.push(format!(
                "the draft model's KV cache and compute buffer not sized: '{path}' was not read"
            )),
        },
    }
    let note = (!notes.is_empty()).then(|| notes.join(". "));
    let mut fp = Footprint::new(weights, kv, Some(ctx), note).with_compute(compute);
    fp.by_layer = by_layer::ByLayer::of(by_layer::Parts {
        s,
        first_gpu: first_gpu.unwrap_or(0),
        overrides: &overrides,
        main_on,
        weights,
        kv_main,
        kv,
        compute_main,
        compute,
        kv_from: &kv_from,
        rs_from: &rs_from,
        second: &shape.second,
        copy: main_copy,
        // llama.cpp's condition for a pipeline, as far as the row decides
        // it (`by_layer`'s module doc: `src/llama-context.cpp` at
        // ggml-org/llama.cpp 97069ff6, lines 584–590).
        pipeline: first_gpu.is_none()
            && !shape.fit.kv_on_host
            && shape.overrides.is_empty()
            && shape.moe_cache_mib == 0,
        projector: files.projector,
    })
    .map(std::sync::Arc::new);
    fp
}

/// Chat row `m` sets its context (the field, `-c`, or a unified pool per
/// slot): what it runs with is its whole, which lmgw may split over several
/// cards (device-ledger design §5.2, WP6). A row that sets none is kept on
/// one card (ruling 15).
pub(crate) fn sets_context(m: &LocalModel) -> bool {
    Shape::of(&m.params, &m.args).fit.ctx_set
}

/// The first layer `fit`'s `--n-gpu-layers` puts on the card when that
/// leaves some on the CPU: llama.cpp counts the output layer as one more
/// layer and fills from the back (`i_gpu_start = n_layer + 1 − N`, b12244).
/// `None` for all of them, auto, or a header without a layer count.
pub(crate) fn first_gpu_layer(s: &ModelSummary, fit: &shape::Fit) -> Option<u64> {
    let n = fit.gpu_layers.filter(|n| *n > 0)?;
    let layers = s.block_count.filter(|b| *b > 0)?;
    (n <= layers).then(|| layers + 1 - n)
}

impl PlanCache {
    /// Chat row `m`'s footprint (module doc), on the CPU when its
    /// `n_gpu_layers` is 0, with nothing read of its image: an indexer is
    /// charged the larger graph ([`Self::local_on`]).
    pub async fn local(&self, models_dir: &str, m: &LocalModel) -> Footprint {
        self.local_on(models_dir, m, qsa::Engine::NotRead).await
    }

    /// [`Self::local`] for a row whose image's llama-server is `engine`
    /// ([`qsa::engine`]).
    pub async fn local_on(
        &self,
        models_dir: &str,
        m: &LocalModel,
        engine: qsa::Engine,
    ) -> Footprint {
        let mut shape = Shape::of(&m.params, &m.args);
        shape.engine = engine;
        let draft = match &shape.second {
            Second::Draft { path, .. } => Some(path.clone()),
            _ => None,
        };
        // The projector and the drafter load beside the weights. The fields
        // first; a copy still riding in the args renders too.
        let mmproj = m
            .params
            .mmproj_path
            .clone()
            .filter(|p| !p.is_empty())
            .or_else(|| {
                flag_value(&m.args, "mmproj")
                    .map(|p| p.trim().trim_start_matches("/models/").to_string())
            });
        let companions: Vec<String> = [mmproj, draft.clone()]
            .into_iter()
            .flatten()
            .filter(|p| !p.is_empty())
            .collect();
        // The structured field first; the freeform escape hatch is read too
        // because the argv renderer honours whichever one is present.
        let cpu = m.params.n_gpu_layers == Some(0) || cpu_only_args(&m.args);
        let key = format!(
            "local|{models_dir}|{}|{}|{shape:?}|{cpu}",
            m.gguf_path,
            companions.join(",")
        );
        let (dir, path) = (models_dir.to_string(), m.gguf_path.clone());
        self.get_or_insert(key, move || {
            let files =
                std::sync::Arc::new(ChatFiles::read(&dir, &path, &companions, draft.as_deref()));
            let fp = footprint(&files, &path, &shape);
            if cpu {
                // The CPU note replaces the footprint's; a missing part
                // still stops the load, so it still leads.
                files.files.flag(cpu_only(fp))
            } else {
                // A row llama.cpp's `--fit` would shrink carries how far
                // ([`fit`]); admission fits it to the card.
                let sizer = fit::Sizer::of(files.clone(), &path, &shape);
                Footprint {
                    llama: sizer.map(|s| fit::LlamaFit {
                        sizer: std::sync::Arc::new(s),
                        target: Default::default(),
                        fits_card: true,
                    }),
                    ..fp
                }
            }
        })
        .await
    }
}

#[cfg(test)]
mod tests;
