//! The card from an upload's headers (find-a-model design D17 as revised
//! 2026-12-11): the walk read them because size alone said no file of the
//! original fits, so the card shows what the headers say, exactly, the way
//! the file list marks the same files (§3.3).

use lmgw_api_types::model_find::{CardFile, FileFit, FitMark, FitMeasure};

use crate::find::headers::{self, fits_by_header};
use crate::find::walk::{self, Chosen, WeightsFile};
use crate::hf::{self, fmt_bytes};
use crate::modelinfo::fit::CardNow;
use crate::modelinfo::hub_fit::marks::RepoMarks;

use super::Shown;

/// `file`'s fit by `measure` in `marks`, with the card's own notes the
/// file list says once (the hold, admission off) put back first.
fn fit_of(marks: &RepoMarks, file: &str, measure: FitMeasure, card: Option<&CardNow>) -> FileFit {
    let Some(m) = marks.of(file) else {
        return FileFit {
            measure,
            ..FileFit::default()
        };
    };
    let mut fit = match measure {
        FitMeasure::WholeCard => m.fit.whole_card.clone(),
        FitMeasure::Beside => m.fit.beside.clone(),
    };
    let mut notes: Vec<String> = card.map(|c| c.notes(measure)).unwrap_or_default();
    for n in std::mem::take(&mut fit.notes) {
        if !notes.contains(&n) {
            notes.push(n);
        }
    }
    if let Some(r) = &m.estimated_from {
        notes.push(format!(
            "estimated from the header of {r}, the same model, with this file's own bytes \
             counted whole on the card: it needs at most this, and its own header is read when \
             it is chosen"
        ));
    }
    fit.notes = notes;
    fit
}

fn weights<'a>(chosen: &'a Chosen, file: &str) -> Option<&'a WeightsFile> {
    chosen.files.iter().find(|f| f.file == file)
}

/// The card's file, its fit and the whole card's other file, by the
/// headers' marks, with the "Why this file" line.
pub(super) fn shown(chosen: &Chosen, marks: &RepoMarks, card: Option<&CardNow>) -> (Shown, String) {
    let upload = &chosen.upload.id;
    let read = headers::read_words(marks, upload);
    let label = |f: &str| hf::quant_label(f).unwrap_or_else(|| f.to_string());
    let named = chosen
        .asked_file
        .clone()
        .filter(|a| headers::fits_whole(marks, a));
    let [beside, whole] = match &named {
        Some(a) => {
            let beside = marks
                .of(a)
                .is_some_and(|m| fits_by_header(&m.fit.beside))
                .then(|| a.clone());
            [beside, Some(a.clone())]
        }
        None => [marks.beside.file.clone(), marks.whole_card.file.clone()],
    };
    let why = |file: &str, measure: FitMeasure| {
        let rule = match &named {
            Some(_) => "the file the address names, which fits by its header".to_string(),
            None => match measure {
                FitMeasure::Beside => marks.beside.why.clone(),
                FitMeasure::WholeCard => marks.whole_card.why.clone(),
            },
        };
        let since = match (&chosen.asked_file, walk::smallest(&chosen.files)) {
            (Some(_), _) => "the file the address names wouldn't fit",
            (None, Some(_)) => "no file of it would fit",
            // Every file was outside the band by its size (D71).
            (None, None) => "every file of it is outside 4 to 8.5 bits per weight",
        };
        format!(
            "{} from {upload}: {rule} {read}, since by its size alone {since}.",
            label(file)
        )
    };
    let mut out = match (beside, whole) {
        (Some(b), w) => {
            let other = w.filter(|w| *w != b).map(|w| CardFile {
                quant: hf::quant_label(&w),
                bytes: weights(chosen, &w).and_then(|f| f.bytes).unwrap_or(0),
                fit: fit_of(marks, &w, FitMeasure::WholeCard, card),
                file: w,
            });
            let s = Shown {
                fit: fit_of(marks, &b, FitMeasure::Beside, card),
                file: weights(chosen, &b).cloned(),
                whole_card: other,
            };
            (s, why(&b, FitMeasure::Beside))
        }
        (None, Some(w)) => {
            let mut fit = fit_of(marks, &w, FitMeasure::WholeCard, card);
            fit.notes.push(
                "It fits once what else is on the graphics card now is closed or unloaded.".into(),
            );
            let s = Shown {
                fit,
                file: weights(chosen, &w).cloned(),
                whole_card: None,
            };
            (s, why(&w, FitMeasure::WholeCard))
        }
        (None, None) => {
            // Nothing fits by the headers either: the band's smallest
            // file, as the walk said it. Its mark is "doesn't fit", or a
            // fit too short for rule 2's conversation; a file that fits
            // whole while the pick refuses its width makes the answer
            // `NoFileInBand` instead (`headers::check`), so the card never
            // shows a fit under `NothingFits`.
            let file = walk::smallest(&chosen.files)
                .map(|(f, _)| f.clone())
                .or_else(|| chosen.asked().cloned());
            let fit = match &file {
                Some(f) => fit_of(marks, &f.file, FitMeasure::WholeCard, card),
                None => FileFit::default(),
            };
            let s = Shown {
                fit,
                file,
                whole_card: None,
            };
            (s, format!("{read}: {}", marks.whole_card.why))
        }
    };
    // The address's file that doesn't fit (D77): said, and the pick shown
    // instead.
    let shows_a_fit = marks.whole_card.file.is_some();
    if let Some(a) = chosen
        .asked_file
        .as_deref()
        .filter(|_| named.is_none() && shows_a_fit)
    {
        out.0.fit.notes.push(named_note(marks, a));
    }
    out
}

/// Why the address's file `a` isn't the card's while another file of its
/// upload fits: "needs … by its header" only where its own header was read
/// whole (no estimate from another file's, no part unread); otherwise what
/// lmgw couldn't check of it, and why.
fn named_note(marks: &RepoMarks, a: &str) -> String {
    const SHOWN: &str = "so the card shows the file of the same upload that fits";
    let Some(m) = marks.of(a).filter(|m| {
        matches!(
            m.fit.whole_card.mark,
            FitMark::DoesNotFit | FitMark::DoesNotFitBySize
        )
    }) else {
        return format!(
            "{a}, the file the address names, doesn't fit by what lmgw could read of it (its mark \
             in the file list says why), {SHOWN}"
        );
    };
    let fit = &m.fit.whole_card;
    let needs = fmt_bytes(fit.uses_bytes.saturating_add(fit.headroom_bytes));
    let room = fmt_bytes(fit.capacity_bytes);
    match (&m.estimated_from, &m.unread) {
        (None, None) if fit.mark == FitMark::DoesNotFit => format!(
            "{a}, the file the address names, needs {needs} on the graphics card with the \
             headroom by its header, and the card has {room}, {SHOWN}"
        ),
        (_, Some(why)) => format!(
            "{a}, the file the address names, comes to {needs} with the headroom if all of it \
             went on the graphics card, and the card has {room}; lmgw couldn't check it by its \
             header ({why}), {SHOWN}"
        ),
        (Some(r), None) => {
            let stopped = marks
                .stopped
                .as_ref()
                .map(|e| format!(": Hugging Face stopped the header reads ({})", e.message))
                .unwrap_or_default();
            format!(
                "{a}, the file the address names, comes to {needs} on the graphics card with the \
                 headroom by an estimate from the header of {r} that counts all of its own bytes \
                 on the card, and the card has {room}; lmgw couldn't check it by its own header, \
                 which wasn't read{stopped}, {SHOWN}"
            )
        }
        (None, None) => format!(
            "{a}, the file the address names, comes to {needs} with the headroom if all of it \
             went on the graphics card, and the card has {room}; lmgw couldn't check it by its \
             header, {SHOWN}"
        ),
    }
}
