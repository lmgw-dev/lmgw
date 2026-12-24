//! What the answer says when no file of the model is the card's
//! (find-a-model design D17 as revised 2026-12-11, D71): `NothingFits`'
//! sentence, the "why" of a model passed over by its count, and
//! `NoFileInBand`'s sentence.
//!
//! A size, the listing's count at 4 bits or a file's bytes, only bounds from
//! above what a model puts on the card. So "doesn't fit" is said only where
//! a header measured it; where none was read the sentence says what the
//! size comes to if all of it went on the card, that lmgw couldn't check,
//! and why.

use lmgw_api_types::model_find::{FitMark, ModelCard};

use crate::find::headers::read_words;
use crate::find::walk;
use crate::find::Found;
use crate::hf::fmt_bytes;
use crate::modelinfo::pick::{self, CAP_BITS, FLOOR_BITS};

use super::parameters_words;

/// Whether `mark` is a header's (the file's own, or an estimate from
/// another file's): not a mark by size, unknown or without a card.
fn by_a_header(mark: FitMark) -> bool {
    matches!(
        mark,
        FitMark::DoesNotFit | FitMark::Fits | FitMark::FitsShorter
    )
}

/// " (why)" for the reason no header of the card's model was read, when the
/// walk has one: the upload's own, or the walk's for a model passed over by
/// its count.
fn unread_words(found: &Found, c: &ModelCard) -> String {
    let why = match c.file.is_empty() {
        true => found.header_unread.clone(),
        false => found.chosen.as_ref().and_then(|ch| ch.unread.clone()),
    };
    why.map(|w| format!(" ({w})")).unwrap_or_default()
}

/// `NothingFits`' sentence: the model closest to fitting, what it needs or
/// comes to, and the card's room (D17, refined in the review round).
pub(super) fn nothing_fits(found: &Found, card: Option<&ModelCard>, name: &str) -> String {
    let Some(c) = card.filter(|c| c.fit.capacity_bytes > 0 && c.fit.uses_bytes > 0) else {
        return match card.filter(|c| !by_a_header(c.fit.mark)) {
            Some(c) => format!(
                "lmgw couldn't check whether {name} fits your graphics card{}.",
                unread_words(found, c)
            ),
            None => format!("{name} doesn't fit your graphics card."),
        };
    };
    let needs = fmt_bytes(c.fit.uses_bytes.saturating_add(c.fit.headroom_bytes));
    let room = fmt_bytes(c.fit.capacity_bytes);
    let file = c.quant.as_deref().unwrap_or(&c.file);
    if !by_a_header(c.fit.mark) {
        let lead = match (found.stopped.is_some(), found.walk_len) {
            (false, n) if n <= 1 => {
                format!("lmgw couldn't check whether {name} fits your graphics card: ")
            }
            _ => format!(
                "lmgw couldn't check whether the models by {} with this name fit your graphics \
                 card. The one closest by its size is {name}: ",
                c.by
            ),
        };
        let why = unread_words(found, c);
        let what = match c.file.is_empty() {
            true => format!(
                "at {FLOOR_BITS} bits per weight, the {} parameters Hugging Face lists come to \
                 {needs} with the headroom if all of them went on the card, and the card has \
                 {room}; only a file's header says how much of it stays off the card, and lmgw \
                 read none{why}",
                c.parameters.map(parameters_words).unwrap_or_default()
            ),
            false => format!(
                "its smallest file, {file}, comes to {needs} with the headroom if all of it went \
                 on the card, and the card has {room}; only its header says how much of it stays \
                 off the card, and lmgw couldn't read it{why}"
            ),
        };
        return format!("{lead}{what}.");
    }
    let lead = match (found.stopped.is_some(), found.walk_len, found.unchecked) {
        (true, ..) => format!(
            "Of the models by {} with this name that lmgw could check, {name} comes closest \
             to fitting your graphics card, and it doesn't fit: ",
            c.by
        ),
        (false, n, 0) if n > 1 => format!(
            "None of the {n} models by {} with this name fits your graphics card. The one \
             closest to fitting is {name}: ",
            c.by
        ),
        (false, n, k) if n > 1 => format!(
            "None of the {n} models by {} with this name was found to fit your graphics card \
             (lmgw couldn't read a header of {k} of them). The one closest to fitting is \
             {name}: ",
            c.by
        ),
        _ => format!("{name} doesn't fit your graphics card: "),
    };
    let what = match c.fit.mark {
        // What the file puts on the card, its host-kept embeddings left
        // out (D17 revised).
        FitMark::DoesNotFit => format!(
            "its smallest file, {file}, needs {needs} on the graphics card with the headroom by \
             the header lmgw read"
        ),
        _ => format!(
            "by the headers lmgw read, no file of {FLOOR_BITS} to {CAP_BITS} bits per weight fits \
             a conversation of at least {} tokens",
            pick::tokens(pick::shorter_target(c.fit.trained_ctx))
        ),
    };
    format!("{lead}{what}, and the card has {room}.")
}

/// "Why" of a model passed over by its count with no call (no header read
/// now: a metered connection, or the hub's trouble met earlier).
pub(super) fn passed_over_why(found: &Found) -> String {
    format!(
        "lmgw didn't ask for this model's files: at {FLOOR_BITS} bits per weight its parameters \
         come to more than your graphics card holds if all of them went on it, and only a \
         file's header says how much of it stays off the card, which lmgw doesn't read now{}.",
        found
            .header_unread
            .as_deref()
            .map(|w| format!(" ({w})"))
            .unwrap_or_default()
    )
}

/// `NoFileInBand`'s sentence (D71): by the files' sizes, or by the headers
/// the walk read when it read them.
pub(super) fn outside_band(found: &Found, name: &str) -> String {
    let Some(c) = &found.outside_band else {
        return format!(
            "lmgw found {name} on Hugging Face, but none of its files is one lmgw picks by \
             itself. {}",
            walk::band_words()
        );
    };
    let upload = c.upload.id.as_str();
    let what = match (&c.exact, &c.unread) {
        // Every file outside the band by its size, and the headers recommend
        // none either: both said, the size first (D71).
        (Some(ex), _) if walk::smallest(&c.files).is_none() => format!(
            ": every file is {} by its size. {}: {}",
            walk::outside_band(&c.files),
            read_words(&ex.marks, upload),
            ex.marks.whole_card.why
        ),
        (Some(ex), _) => format!(
            ". {}: {}",
            read_words(&ex.marks, upload),
            ex.marks.whole_card.why
        ),
        (None, Some(why)) => format!(
            ": every file is {} by its size. Only a header says how much of a file stays off \
             the graphics card, and lmgw couldn't read the headers ({why}).",
            walk::outside_band(&c.files)
        ),
        (None, None) => format!(": every file is {}.", walk::outside_band(&c.files)),
    };
    format!(
        "lmgw found {name} on Hugging Face, but none of its files is one lmgw picks by \
         itself{what} {} The files are listed at huggingface.co/{upload}.",
        walk::band_words()
    )
}
