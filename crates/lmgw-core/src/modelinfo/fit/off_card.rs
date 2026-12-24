//! What of a file stays off the graphics card, said beside its fit
//! (find-a-model design §3.1, D17 and D61 as revised 2026-12-11).
//!
//! llama.cpp keeps a model's input embeddings in the computer's memory
//! whatever `--n-gpu-layers` says (`ModelSummary::host_input_bytes`), and
//! creates a per-layer embedding table (`per_layer_token_embd.weight`:
//! Gemma 4's E-models, Qwen4's hashed n-gram table, DeepSeek 4.1's) to be
//! read from the file lazily on the CPU, looking up only the rows a token
//! needs. Such a table can be a third of the file or more (10.73 GiB of
//! `unsloth/Qwen4-35B-A3B-GGUF`'s 29.84 GiB `UD-IQ4_XS`), so a file's size
//! says little about what it puts on the card: the fit says how much stays
//! off it whenever the file holds one. No threshold: the table's presence
//! is the condition.

use crate::hf::fmt_bytes;

use super::super::plan_files::PlanFiles;

/// The bytes of `files`' weights that stay in the computer's memory or on
/// disk and not on the graphics card, by the file's own header, when it
/// holds a per-layer embedding table: every host-kept input embedding, the
/// table among them. `None` for a file without such a table, and for an
/// estimate from another file's header (whose host-kept bytes are another
/// quant's, so the estimate charges its own bytes whole and keeps none).
pub fn bytes(files: &PlanFiles) -> Option<u64> {
    let s = &files.summary;
    (s.head_tensors.per_layer.is_some() && s.host_input_bytes > 0).then_some(s.host_input_bytes)
}

/// The fit's note for `off` bytes of a file of `file_bytes` kept off the
/// card.
pub fn note(off: u64, file_bytes: u64) -> String {
    format!(
        "{} of the file's {} stay in the computer's memory or on disk, not on the graphics card: \
         llama.cpp keeps the model's input embeddings there, its per-layer embedding table \
         among them, and looks up only the rows each token needs",
        fmt_bytes(off),
        fmt_bytes(file_bytes)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_note_says_both_sizes_in_binary_units() {
        let gib = 1u64 << 30;
        let n = note(11 * gib, 30 * gib);
        assert!(n.starts_with("11.0 GiB of the file's 30.0 GiB stay"), "{n}");
    }
}
