//! Where a chat plan keeps a file's per-layer table on the host
//! (`lazy_mode`).
//!
//! Some models ship a large lookup table read row by row per token:
//! `per_layer_token_embd.weight` (Qwen4's and DeepSeek 4.1's hashed n-gram
//! table, Gemma 4 E-models' per-layer embeddings). llama.cpp never puts it
//! on the card, and the footprint leaves it out
//! ([`crate::gguf::ModelSummary::host_input_bytes`]); what `--lazy-mode`
//! decides is whether it stays resident in host memory (`off`) or its rows
//! are read from disk as each batch needs them (`on`). llama.cpp's default,
//! `auto`, reads it from disk only above [`AUTO_LAZY_ABOVE`], so a smaller
//! table is resident whatever the row says.
//!
//! The plan keeps a table above that size in memory, where it is fastest,
//! and says how to read it from disk instead where memory is short. It never
//! moves the value with a momentary reading of the memory available: a row
//! would flap in and out of sync with its plan. A reading that says the
//! table doesn't fit now is a warning beside the same value. That reading is
//! the host's `MemAvailable`, not a container's memory limit.
//!
//! **Engines without the flag.** ik_llama.cpp and llama.cpp before
//! bebc9350ec have no `--lazy-mode`: their llama-server exits on it. They
//! load the table into host memory like any other weight, which is what
//! `off` asks for, so the plan proposes nothing for a row on an image whose
//! `--help` was read without the flag (`vram::fit_vocab`), and a configured
//! row there is never told to add it. Where the image's flags were not read
//! yet, the plan proposes as on an image that has it.

use serde_json::{json, Value};

use crate::gguf::ModelSummary;
use crate::hf::fmt_bytes;

/// The size above which llama.cpp's `--lazy-mode auto` reads a marked
/// tensor from disk on demand instead of keeping it resident: `auto_min_size
/// = 4ull * 1024 * 1024 * 1024`, compared as `ggml_nbytes(t) <=
/// auto_min_size` → resident (`src/llama-model-loader.cpp:1189-1190` at
/// e6d624b, 2026-11-21).
pub(crate) const AUTO_LAZY_ABOVE: u64 = 4 << 30;

/// The per-layer table's bytes in `s`, every part's of a split file once
/// its later parts were read ([`ModelSummary::of_set`]); `None` when the
/// file has none.
pub(crate) fn table_bytes(s: &ModelSummary) -> Option<u64> {
    s.head_tensors.per_layer.filter(|b| *b > 0)
}

/// The plan's `lazy_mode` for `s`, through `put`, and its warning when the
/// table is larger than `available` (the memory available now, or why it
/// couldn't be read; an unread one warns of nothing). Nothing for a file
/// without a table, with one llama.cpp keeps resident by itself, or where
/// `lists_flag` says the image's llama-server has no `--lazy-mode` (module
/// doc; `None`: not read yet).
pub(super) fn plan(
    s: &ModelSummary,
    lists_flag: Option<bool>,
    available: Result<u64, String>,
    put: &mut dyn FnMut(&str, Value, String),
    warnings: &mut Vec<String>,
) {
    if lists_flag == Some(false) {
        return;
    }
    let Some(table) = table_bytes(s).filter(|b| *b > AUTO_LAZY_ABOVE) else {
        return;
    };
    put(
        "lazy_mode",
        json!("off"),
        format!(
            "the per-layer table (per_layer_token_embd) is {}: kept in the computer's memory, \
             where reading it is fastest (llama.cpp's default reads a table above {} from disk \
             as each batch needs it); on reads it from disk where memory is short. It never \
             goes on the graphics card either way",
            fmt_bytes(table),
            fmt_bytes(AUTO_LAZY_ABOVE),
        ),
    );
    if let Ok(free) = available {
        if table > free {
            warnings.push(format!(
                "The per-layer table ({}) is larger than the memory available now ({}). \
                 Where that stays so, set lazy_mode to on (\"Read from disk as needed\"), \
                 which reads its rows from disk as each batch needs them.",
                fmt_bytes(table),
                fmt_bytes(free),
            ));
        }
    }
}

/// Whether a configured row's `lazy_mode` (`current`) is in sync with the
/// plan whatever the plan says: it chose a place for the table, which is the
/// owner's trade of memory against disk reads, or its image's llama-server
/// has no `--lazy-mode` (`row_lists_flag`, module doc). A blank string is
/// no choice.
pub(super) fn row_keeps_its_own(current: &Value, row_lists_flag: Option<bool>) -> bool {
    row_lists_flag == Some(false) || current.as_str().is_some_and(|v| !v.trim().is_empty())
}

/// The sentence `model_inspect` adds for a chat file that keeps `kept`
/// bytes in host memory, off the card, `table` of them the per-layer table;
/// empty where it keeps none.
pub(super) fn host_note(kept: u64, table: Option<u64>) -> String {
    match (kept, table.filter(|b| *b > 0)) {
        (0, _) => String::new(),
        (kept, Some(table)) => format!(
            " {} of this file stays in host memory and never goes on the card, {} of it the \
             per-layer table, which lazy_mode keeps resident (off) or reads from disk as each \
             batch needs it (on; llama.cpp's default auto does that only above {}).",
            fmt_bytes(kept),
            fmt_bytes(table),
            fmt_bytes(AUTO_LAZY_ABOVE),
        ),
        (kept, None) => format!(
            " {} of this file (the input embeddings) stays in host memory and never goes on \
             the card.",
            fmt_bytes(kept),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Qwen4-35B-A3B UD-IQ4_XS's per-layer table, in bytes.
    const QWEN4_TABLE: u64 = 11_520_000_000;

    fn with_table(bytes: Option<u64>) -> ModelSummary {
        let mut s = ModelSummary::default();
        s.head_tensors.per_layer = bytes;
        s
    }

    fn planned(s: &ModelSummary, free: Result<u64, String>) -> (Vec<(String, Value)>, Vec<String>) {
        planned_on(s, None, free)
    }

    fn planned_on(
        s: &ModelSummary,
        lists_flag: Option<bool>,
        free: Result<u64, String>,
    ) -> (Vec<(String, Value)>, Vec<String>) {
        let mut put_ = Vec::new();
        let mut warnings = Vec::new();
        plan(
            s,
            lists_flag,
            free,
            &mut |k, v, _| put_.push((k.to_string(), v)),
            &mut warnings,
        );
        (put_, warnings)
    }

    /// Qwen4-35B-A3B UD-IQ4_XS's table (20.48 G elements at IQ4_NL, 10.73 GiB)
    /// is kept in memory; a
    /// reading below it warns with both numbers and keeps the value.
    #[test]
    fn a_table_above_auto_is_kept_in_memory() {
        let s = with_table(Some(QWEN4_TABLE));
        let (put_, warnings) = planned(&s, Ok(64 << 30));
        assert_eq!(put_, vec![("lazy_mode".to_string(), json!("off"))]);
        assert!(warnings.is_empty(), "{warnings:?}");

        let (put_, warnings) = planned(&s, Ok(8 << 30));
        assert_eq!(put_, vec![("lazy_mode".to_string(), json!("off"))]);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("(10.7 GiB)"), "{warnings:?}");
        assert!(warnings[0].contains("(8.0 GiB)"), "{warnings:?}");
        assert!(warnings[0].contains("Read from disk"), "{warnings:?}");

        let (put_, warnings) = planned(&s, Err("no meminfo".into()));
        assert_eq!(put_.len(), 1);
        assert!(warnings.is_empty());
    }

    /// A table at or below 4 GiB is resident by llama.cpp's own default, and
    /// a file without one has nothing to keep: the plan sets nothing.
    #[test]
    fn a_table_auto_keeps_resident_is_left_alone() {
        for bytes in [None, Some(0), Some(1_342_177_280), Some(AUTO_LAZY_ABOVE)] {
            let (put_, warnings) = planned(&with_table(bytes), Ok(1 << 30));
            assert!(put_.is_empty(), "{bytes:?}");
            assert!(warnings.is_empty(), "{bytes:?}");
        }
        let (put_, _) = planned(&with_table(Some(AUTO_LAZY_ABOVE + 1)), Ok(64 << 30));
        assert_eq!(put_.len(), 1);
    }

    /// An image whose llama-server has no `--lazy-mode` gets nothing, not
    /// even the warning; one that lists it, or one not read yet, gets `off`.
    #[test]
    fn an_image_without_the_flag_gets_nothing() {
        let s = with_table(Some(QWEN4_TABLE));
        let (put_, warnings) = planned_on(&s, Some(false), Ok(1 << 30));
        assert!(
            put_.is_empty() && warnings.is_empty(),
            "{put_:?} {warnings:?}"
        );
        for lists in [Some(true), None] {
            let (put_, _) = planned_on(&s, lists, Ok(64 << 30));
            assert_eq!(
                put_,
                vec![("lazy_mode".to_string(), json!("off"))],
                "{lists:?}"
            );
        }
    }

    /// A row keeps its own value where it chose one (a blank string is no
    /// choice) or where its image has no flag.
    #[test]
    fn a_row_keeps_its_own_where_it_chose_or_cannot_choose() {
        for v in ["on", "off", "auto"] {
            assert!(row_keeps_its_own(&json!(v), None), "{v}");
            assert!(row_keeps_its_own(&json!(v), Some(true)), "{v}");
        }
        for v in [Value::Null, json!(""), json!("  ")] {
            assert!(!row_keeps_its_own(&v, None), "{v}");
            assert!(!row_keeps_its_own(&v, Some(true)), "{v}");
            assert!(row_keeps_its_own(&v, Some(false)), "{v}");
        }
    }

    #[test]
    fn the_host_note_names_the_table_where_there_is_one() {
        assert_eq!(host_note(0, Some(5 << 30)), "");
        let with = host_note(6 << 30, Some(5 << 30));
        assert!(
            with.contains("6.0 GiB of this file") && with.contains("5.0 GiB of it"),
            "{with}"
        );
        assert!(with.contains("above 4.0 GiB"), "{with}");
        for table in [None, Some(0)] {
            let without = host_note(1 << 30, table);
            assert!(without.contains("(the input embeddings)"), "{without}");
        }
    }
}
