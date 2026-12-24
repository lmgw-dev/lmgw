//! What `<arch>.attention.compress_ratios` says of a sparse-attention
//! indexer (`qwen4exp`, [`crate::vram::compute::qsa`]), read as llama.cpp
//! reads it at 442cadf (`src/models/qwen4exp.cpp`, `load_arch_hparams`):
//! `get_key_or_arr`, so one number for every layer is as legal as an array
//! of one per layer. The block size is the one nonzero ratio of any layer
//! (llama.cpp refuses two different ones); a layer's selection is built only
//! where the layer attends (`build_layer_attn`), so a ratio on a recurrent
//! layer scores nothing. A layer attends where it is one of the MTP layers
//! after the main ones or, among the main layers, every
//! `full_attention_interval`-th (4 without the key), as llama.cpp lays out
//! `is_recr_impl` without an `attention.recurrent_layers` array and as
//! [`crate::vram::compute::layers::Layout`] counts them.

use super::{GgufMeta, GgufValue};

/// The indexer's block size and how many attending layers it scores.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct Ratios {
    /// The nonzero ratio (the smallest, should a file state two).
    pub ratio: Option<u64>,
    /// The attending layers, MTP layers included, whose ratio is nonzero.
    pub scored: Option<u64>,
}

/// [`Ratios`] of `meta`; both `None` without the key, or for an array that
/// was not retained whole or does not list every layer.
pub(super) fn ratios(meta: &GgufMeta) -> Ratios {
    let Some(v) = meta.arch_get("attention.compress_ratios") else {
        return Ratios::default();
    };
    let total = meta.arch_u64("block_count").unwrap_or(0);
    let nextn = meta.arch_u64("nextn_predict_layers").unwrap_or(0);
    let main = if nextn < total { total - nextn } else { total };
    let interval = meta
        .arch_u64("full_attention_interval")
        .filter(|k| *k > 0)
        .unwrap_or(4);
    let attends = |i: u64| i >= main || (i + 1).is_multiple_of(interval);
    if let Some(r) = v.as_u64() {
        // One ratio for every layer.
        let scored = if r > 0 {
            main / interval + (total - main)
        } else {
            0
        };
        return Ratios {
            ratio: (r > 0).then_some(r),
            scored: Some(scored),
        };
    }
    let Some(per_layer) = GgufValue::as_u64_array(v).filter(|a| a.len() as u64 == total) else {
        return Ratios::default();
    };
    Ratios {
        ratio: per_layer.iter().copied().filter(|r| *r > 0).min(),
        scored: Some(
            (0..total)
                .zip(&per_layer)
                .filter(|(i, r)| **r > 0 && attends(*i))
                .count() as u64,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gguf::synth::Header;

    /// 9 blocks, the last an MTP layer, every fourth main layer attending;
    /// `ratios` written by `put`.
    fn meta(put: impl FnOnce(&mut Header)) -> GgufMeta {
        let mut h = Header::default();
        h.str("general.architecture", "qwen4exp")
            .u32("qwen4exp.block_count", 9)
            .u32("qwen4exp.nextn_predict_layers", 1)
            .u32("qwen4exp.full_attention_interval", 4);
        put(&mut h);
        let bytes = h.bytes();
        crate::gguf::read_header_from(std::io::Cursor::new(&bytes), bytes.len() as u64).unwrap()
    }

    fn array(r: &'static [u64]) -> impl FnOnce(&mut Header) {
        move |h: &mut Header| {
            h.arr_u64("qwen4exp.attention.compress_ratios", r);
        }
    }

    /// Layers 3 and 7 attend among the main 8, and the MTP layer 8 does.
    #[test]
    fn a_ratio_counts_only_where_the_layer_attends() {
        let all = meta(array(&[0, 0, 0, 4, 0, 0, 0, 4, 4]));
        assert_eq!(
            ratios(&all),
            Ratios {
                ratio: Some(4),
                scored: Some(3)
            }
        );
        // A ratio on recurrent layer 2 and none on attending layer 7: one
        // attending layer is not scored, so it keeps the plain mask.
        let moved = meta(array(&[0, 0, 4, 4, 0, 0, 0, 0, 4]));
        assert_eq!(
            ratios(&moved),
            Ratios {
                ratio: Some(4),
                scored: Some(2)
            }
        );
    }

    /// `get_key_or_arr`: one number is every layer's ratio.
    #[test]
    fn a_scalar_ratio_is_every_layers() {
        let four = meta(|h| {
            h.u32("qwen4exp.attention.compress_ratios", 4);
        });
        assert_eq!(
            ratios(&four),
            Ratios {
                ratio: Some(4),
                scored: Some(3)
            }
        );
        let none = meta(|h| {
            h.u32("qwen4exp.attention.compress_ratios", 0);
        });
        assert_eq!(
            ratios(&none),
            Ratios {
                ratio: None,
                scored: Some(0)
            }
        );
        // An array that does not list every layer says nothing.
        assert_eq!(ratios(&meta(array(&[4, 4]))), Ratios::default());
    }
}
