//! The headers the walk reads where size alone says no (find-a-model
//! design §4.3, D17 as revised 2026-12-11).
//!
//! A size, a listing's bytes or the hub's parameter count at 4 bits, is an
//! upper bound on what a file puts on the card: it may say "fits", and
//! never "doesn't fit" on its own, because the input embeddings llama.cpp
//! keeps off the card are in it, and a per-layer embedding table can be a
//! third of the file or more. So where size alone says an original's file
//! wouldn't fit, the walk asks the upload's headers, through the same
//! marks the file list gives (`hub_fit::marks`, §3.3), before it says so.
//! A header that can't be read leaves the size mark (D8), and the step says
//! why.
//!
//! [`Headers`] is the seam: the op reads the live hub's headers with this
//! install's card; the regression set over recorded hub answers reads none.

use std::future::Future;

use lmgw_api_types::model_find::{FileFit, FitMark};

use crate::hf::{self, fmt_bytes, HfFile};
use crate::modelinfo::hub_fit::marks::RepoMarks;
use crate::modelinfo::pick;

use super::rank::Original;
use super::walk::{self, Chosen};

/// Where the walk's header reads come from.
pub trait Headers: Sync {
    /// Why this answer reads no header, when it reads none (a metered
    /// connection, D68); `None` when it reads them. Asked once, the first
    /// time size alone says no.
    fn unread(&self) -> impl Future<Output = Option<String>> + Send;

    /// §3.3's marks of `weights` (each a weights file of `tree`, the
    /// upload `upload`'s tree at `main`) for the class `target`.
    fn marks(
        &self,
        upload: &str,
        tree: &[HfFile],
        weights: &[String],
        target: &str,
    ) -> impl Future<Output = RepoMarks> + Send;
}

/// A walk that reads no header, `0` saying why: every mark is by size.
pub struct NoHeaders(pub String);

impl Headers for NoHeaders {
    async fn unread(&self) -> Option<String> {
        Some(self.0.clone())
    }

    async fn marks(&self, _: &str, _: &[HfFile], _: &[String], _: &str) -> RepoMarks {
        RepoMarks::default()
    }
}

/// The upload's marks, read because size alone said no.
#[derive(Debug, Clone)]
pub struct Exact {
    pub marks: RepoMarks,
}

/// Whether `fit` fits by a header (its own, or an estimate from another
/// file's, which is never below it): not a mark by size.
pub fn fits_by_header(fit: &FileFit) -> bool {
    matches!(fit.mark, FitMark::Fits | FitMark::FitsShorter)
}

/// Whether `file`'s whole-card mark in `marks` fits by a header.
pub fn fits_whole(marks: &RepoMarks, file: &str) -> bool {
    marks
        .of(file)
        .is_some_and(|m| fits_by_header(&m.fit.whole_card))
}

/// The walk's question to [`Headers`], with the answer to
/// [`Headers::unread`] kept once asked, and the hub's own trouble or its
/// rate limit kept once met.
pub(super) struct Asker<'k, K: Headers> {
    headers: &'k K,
    unread: Option<Option<String>>,
    /// The hub's rate limit met on a header read, with its reset: the rest
    /// of the walk reads no header, and stops where an original needs one
    /// (D76).
    limited: Option<Option<u64>>,
}

impl<'k, K: Headers> Asker<'k, K> {
    pub(super) fn new(headers: &'k K) -> Self {
        Self {
            headers,
            unread: None,
            limited: None,
        }
    }

    /// The reset of the hub's rate limit, when a header read met it.
    pub(super) fn limited(&self) -> Option<Option<u64>> {
        self.limited
    }

    /// Why no header is read, asked the first time.
    pub(super) async fn unread(&mut self) -> Option<String> {
        if self.unread.is_none() {
            self.unread = Some(self.headers.unread().await);
        }
        self.unread.clone().flatten()
    }

    /// The reason, when it was asked and no header is read.
    pub(super) fn said_unread(&self) -> Option<String> {
        self.unread.clone().flatten()
    }

    /// A read the hub stopped: its own trouble (a 5xx, a stall, no
    /// connection) or its rate limit. Every later read would meet it too, so
    /// the rest of the walk reads no header and says this; after the limit
    /// the walk also stops where an original needs a read (D76). A refusal
    /// of access is one repo's.
    fn hub_failed(&mut self, e: &hf::ReadError) {
        if e.limited {
            self.limited = Some(e.reset_s);
            self.unread = Some(Some(format!(
                "Hugging Face's limit on requests ran out on a header read earlier in this \
                 search: {}",
                e.message
            )));
        } else if e.hub_trouble() {
            self.unread = Some(Some(format!(
                "Hugging Face failed a header read earlier in this search: {}",
                e.message
            )));
        }
    }
}

/// What the headers said of one original.
pub(super) enum ByHeader {
    /// A file fits the whole card by its header: `chosen.exact` holds the
    /// marks, and the card shows the pick (or the address's file).
    Fits(Chosen),
    /// No file fits by the headers either: `needs` is what the band's
    /// smallest file needs on the whole card, the step says it.
    TooBig { chosen: Chosen, needs: u64 },
    /// The headers were read and recommend no file, while a file fits by
    /// its header (its width by the header is outside the pick's), or no
    /// file was in the band by its size: none is one lmgw picks by itself
    /// (D71). `chosen.exact` holds the marks, the step says the pick's line.
    Outside(Chosen),
    /// No header could be read, `why` says why: the size mark stands (D8).
    /// `limited` holds the reset when the hub's rate limit was why.
    Unread {
        chosen: Chosen,
        why: String,
        limited: Option<Option<u64>>,
    },
}

/// The file that stands for an original nothing fits: the band's smallest
/// by size, else the address's file.
fn standing(chosen: &Chosen) -> Option<String> {
    walk::smallest(&chosen.files)
        .map(|(f, _)| f.file.clone())
        .or_else(|| chosen.asked_file.clone())
}

/// "lmgw read 230.4 MiB of the headers of fan/Demo-GGUF's files", or that
/// they were read before.
pub fn read_words(marks: &RepoMarks, upload: &str) -> String {
    match marks.header_bytes_read {
        0 => format!("lmgw checked the headers of {upload}'s files, read earlier"),
        n => format!(
            "lmgw read {} of the headers of {upload}'s files",
            fmt_bytes(n)
        ),
    }
}

/// Whether a file of `marks` fits the whole card by its header with the
/// whole conversation, or at least rule 2's: one the pick would take but
/// for its width.
fn fits_but_width(marks: &RepoMarks) -> bool {
    let trained = marks
        .files
        .iter()
        .find_map(|m| m.fit.whole_card.trained_ctx);
    let target = pick::shorter_target(trained);
    marks.files.iter().any(|m| {
        let f = &m.fit.whole_card;
        f.mark == FitMark::Fits || (f.mark == FitMark::FitsShorter && f.ctx >= Some(target))
    })
}

/// The picks of the files read before the hub stopped the reads, taken as
/// what was found (D76): each line says a file not read could be better.
fn take_provisional(marks: &mut RepoMarks) -> bool {
    let (Some(p), Some(e)) = (marks.provisional.clone(), marks.stopped.as_ref()) else {
        return false;
    };
    if p.whole_card.file.is_none() {
        return false;
    }
    let after = format!(
        " Hugging Face stopped the header reads before every file was read ({}), so a file \
         not read could still be a better one.",
        e.message
    );
    marks.whole_card = p.whole_card;
    marks.beside = p.beside;
    for pick in [&mut marks.whole_card, &mut marks.beside] {
        if pick.file.is_some() {
            pick.why.push_str(&after);
        }
    }
    marks.recommended = marks
        .beside
        .file
        .clone()
        .or_else(|| marks.whole_card.file.clone());
    true
}

/// The headers' word on `chosen`, an upload of `o` whose files size alone
/// says don't fit the whole card, or are all outside the band (module
/// doc). The step it adds says what was read and found when nothing fits.
pub(super) async fn check<K: Headers>(
    asker: &mut Asker<'_, K>,
    o: &Original,
    mut chosen: Chosen,
    steps: &mut Vec<String>,
) -> ByHeader {
    if let Some(why) = asker.unread().await {
        return ByHeader::Unread {
            chosen,
            why,
            limited: asker.limited(),
        };
    }
    let weights: Vec<String> = chosen.files.iter().map(|f| f.file.clone()).collect();
    // Boxed: the file list's reads are a large future, and the walk's chain
    // of awaits above it runs on the caller's stack.
    let mut marks = Box::pin(asker.headers.marks(
        &chosen.upload.id,
        &chosen.tree,
        &weights,
        o.kind.target(),
    ))
    .await;
    let named = chosen
        .asked_file
        .as_deref()
        .is_some_and(|a| fits_whole(&marks, a));
    if named || marks.whole_card.file.is_some() || take_provisional(&mut marks) {
        chosen.exact = Some(Exact { marks });
        return ByHeader::Fits(chosen);
    }
    if let Some(e) = &marks.stopped {
        asker.hub_failed(e);
        return ByHeader::Unread {
            why: e.message.clone(),
            limited: e.limited.then_some(e.reset_s),
            chosen,
        };
    }
    let unread = marks
        .unread
        .clone()
        .or_else(|| marks.metered.clone())
        .or_else(|| {
            marks
                .card
                .is_none()
                .then(|| marks.notes.first().cloned().unwrap_or_default())
        });
    if let Some(why) = unread {
        return ByHeader::Unread {
            chosen,
            why,
            limited: None,
        };
    }
    let read = read_words(&marks, &chosen.upload.id);
    let standing = standing(&chosen);
    if fits_but_width(&marks) || standing.is_none() {
        steps.push(format!("{}: {read}: {}", o.id(), marks.whole_card.why));
        chosen.exact = Some(Exact { marks });
        return ByHeader::Outside(chosen);
    }
    let file = standing.unwrap_or_default();
    let Some(m) = marks.of(&file) else {
        return ByHeader::Unread {
            chosen,
            why: format!("lmgw has no mark of {file}"),
            limited: None,
        };
    };
    // A mark that isn't wholly a header's (its read failed, no read of its
    // set did, a later part couldn't be read) never passes a model over.
    let fit = &m.fit.whole_card;
    let by_header = matches!(
        fit.mark,
        FitMark::DoesNotFit | FitMark::Fits | FitMark::FitsShorter
    );
    if let Some(why) = m
        .unread
        .clone()
        .or_else(|| (!by_header).then(|| fit.notes.last().cloned().unwrap_or_default()))
    {
        return ByHeader::Unread {
            chosen,
            why,
            limited: None,
        };
    }
    let label = hf::quant_label(&file).unwrap_or_else(|| file.clone());
    let (needs, step) = match fit.mark {
        FitMark::DoesNotFit => {
            let by = match &m.estimated_from {
                None => "its own header".to_string(),
                Some(r) => format!("the header of {r}, its own bytes counted whole"),
            };
            let off = m
                .off_card
                .zip(
                    chosen
                        .files
                        .iter()
                        .find(|f| f.file == file)
                        .and_then(|f| f.bytes),
                )
                .map(|(off, all)| {
                    format!(
                        "; {} of its {} stay in the computer's memory or on disk, which its \
                         size counted",
                        fmt_bytes(off),
                        fmt_bytes(all)
                    )
                })
                .unwrap_or_default();
            (
                fit.uses_bytes,
                format!(
                    "{}: its smallest file, {label} from {}, needs {} on the graphics card with \
                     the headroom by {by}, and the card has {}{off} ({read}, since by its size \
                     alone it wouldn't fit)",
                    o.id(),
                    chosen.upload.id,
                    fmt_bytes(fit.uses_bytes.saturating_add(fit.headroom_bytes)),
                    fmt_bytes(fit.capacity_bytes)
                ),
            )
        }
        // It fits only a conversation shorter than rule 2's: the pick's
        // line says what no file met.
        _ => (
            Some(fit.uses_bytes)
                .filter(|b| *b > 0)
                .or_else(|| chosen.files.iter().find(|f| f.file == file)?.bytes)
                .unwrap_or(u64::MAX),
            format!("{}: {read}: {}", o.id(), marks.whole_card.why),
        ),
    };
    steps.push(step);
    chosen.exact = Some(Exact { marks });
    ByHeader::TooBig { chosen, needs }
}
