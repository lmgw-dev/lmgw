//! Where size alone says no (find-a-model design §4.3, D17 as revised
//! 2026-12-11): the walk's turn to the upload's headers ([`headers::check`])
//! and the steps it says when it can't read them. A size only bounds from
//! above what a file puts on the card, so these sentences never call it
//! what a file needs.

use crate::find::headers::{self, Asker, ByHeader, Headers};
use crate::find::rank::Original;
use crate::hf::fmt_bytes;
use crate::modelinfo::pick::FLOOR_BITS;

use super::{Chosen, Room, Tried};

/// The step for an original over the card by its listed count, passed over
/// with no call because no header is read now (`why`, D68 or the hub's
/// trouble met earlier). `at_floor` is the count at 4 bits per weight.
pub(super) fn passed_over(o: &Original, total: u64, at_floor: u64, r: Room, why: &str) -> String {
    format!(
        "{}: at {FLOOR_BITS} bits per weight, the {} parameters Hugging Face lists come to {} \
         with the headroom if all of them went on the graphics card, more than the card's {}; \
         only a file's header says how much of it stays off the card, and lmgw reads none now \
         ({why}), so it passed the model over without asking for its files",
        o.id(),
        super::super::card::parameters_words(total),
        fmt_bytes(at_floor.saturating_add(r.headroom)),
        fmt_bytes(r.capacity)
    )
}

/// The headers' word on `chosen`, whose address's file or every file in
/// the band is over the card by its size: `small` is the band's smallest
/// file and its bytes, `small_fits` whether that one fits by its size (only
/// the address's file didn't).
pub(super) async fn sized_out<K: Headers>(
    asker: &mut Asker<'_, K>,
    o: &Original,
    chosen: Chosen,
    room: Option<Room>,
    small_fits: bool,
    small: (String, u64),
    steps: &mut Vec<String>,
) -> Tried {
    let upload = chosen.upload.id.clone();
    match headers::check(asker, o, chosen, steps).await {
        ByHeader::Fits(chosen) => Tried::Fits(chosen),
        ByHeader::TooBig { chosen, needs } => Tried::TooBig {
            chosen,
            needs,
            limited: None,
            by_header: true,
        },
        ByHeader::Outside(chosen) => Tried::Outside(chosen),
        ByHeader::Unread {
            mut chosen,
            why,
            limited,
        } => {
            chosen.unread = Some(why.clone());
            if small_fits {
                // Only the address's file didn't fit by its size: the card
                // shows the size pick, and says why (card.rs).
                return Tried::Fits(chosen);
            }
            let (file, bytes) = small;
            steps.push(format!(
                "{}: its smallest file, {file} from {upload}, comes to {} with the headroom if \
                 all of it went on the graphics card, more than the card's {}; only a header \
                 says how much of a file stays off the card, and lmgw couldn't read the headers \
                 of its files ({why})",
                o.id(),
                fmt_bytes(bytes.saturating_add(room.map_or(0, |r| r.headroom))),
                fmt_bytes(room.map_or(0, |r| r.capacity))
            ));
            Tried::TooBig {
                chosen,
                needs: bytes,
                limited,
                by_header: false,
            }
        }
    }
}

/// The step for an upload none of whose files is in the band by its size,
/// passed over without a header read because `next`, a later upload of the
/// same original, has files in the band (D17 revised: the uploads by size
/// first).
pub(super) fn outside_unread(o: &Original, chosen: &Chosen, next: &str) -> String {
    format!(
        "{}: lmgw picks no file of {} by itself: every file is {} by its size, and lmgw read \
         none of its headers, since {next} has files of {FLOOR_BITS} to 8 bits per weight",
        o.id(),
        chosen.upload.id,
        super::outside_band(&chosen.files)
    )
}

/// An upload none of whose files is in the band by its size (D71), when no
/// upload of the original has one: the band's width is the listing's count
/// over the file's bytes, and a per-layer table llama.cpp keeps off the
/// card counts in both, so a file can read outside the band by its size and
/// inside it by its header. With a card and a size to read a header
/// against, the headers decide; it stays outside when they recommend no
/// file. `step` says the upload's files are outside the band by size: it is
/// said, before what the headers found, when the upload stays outside, and
/// with why when they couldn't be read (the hub's limit among the reasons:
/// it doesn't stop the walk here, `headers::Asker` keeps it).
pub(super) async fn outside<K: Headers>(
    asker: &mut Asker<'_, K>,
    o: &Original,
    chosen: Chosen,
    room: Option<Room>,
    step: String,
    steps: &mut Vec<String>,
) -> Tried {
    let at = steps.len();
    if room.is_none() || chosen.files.iter().all(|f| f.bytes.is_none()) {
        steps.push(step);
        return Tried::Outside(chosen);
    }
    match headers::check(asker, o, chosen, steps).await {
        ByHeader::Fits(chosen) => Tried::Fits(chosen),
        ByHeader::TooBig { chosen, .. } | ByHeader::Outside(chosen) => {
            steps.insert(at, step);
            Tried::Outside(chosen)
        }
        ByHeader::Unread {
            mut chosen, why, ..
        } => {
            steps.insert(
                at,
                format!(
                    "{step}; only a header says how much of a file stays off the graphics card, \
                     and lmgw couldn't read the headers ({why})"
                ),
            );
            chosen.unread = Some(why);
            Tried::Outside(chosen)
        }
    }
}
