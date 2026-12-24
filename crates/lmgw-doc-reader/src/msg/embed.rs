//! An attachment that is not bytes but a storage inside the message's
//! compound file, written out as a compound file of its own: a message
//! attached to the message ([MS-OXMSG] 2.2.2.1, attach method 5), which the
//! gateway then reads like any other `.msg`, or an embedded OLE object
//! (method 6: a workbook or a document placed in a rich-text message),
//! which the gateway reads when it is a file it knows.
//!
//! A message in a storage differs from one in a file of its own in two
//! places, and both are put right here:
//! - its properties stream has a header of 24 bytes where the file's own
//!   message has 32 ([`props::EMBEDDED_HEADER`], [`props::TOP_HEADER`]): the
//!   8 reserved bytes are added;
//! - the names of its named properties are kept once for the whole file,
//!   in the outer message's `__nameid_version1.0`: that storage is copied
//!   beside it.
//!
//! Everything copied is read against the message's budget, entry by entry
//! as the storage is walked, and so is what the new file takes beyond its
//! content (its sectors are filled up, its directory and tables come on
//! top): the bytes handed to the gateway are the bytes counted. A copy that
//! fails gives back what it took. Storages are copied [`MAX_COPY_DEPTH`]
//! deep and never by a path longer than that, whatever the file nests.

use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};

use super::props::{Gap, Source, EMBEDDED_HEADER, PROPERTIES, TOP_HEADER};

/// The storage the file's own message keeps its named properties' names in.
const NAMED: &str = "__nameid_version1.0";

/// What a directory entry of the new file is counted at: its 128 bytes.
const ENTRY_BYTES: u64 = 128;

/// How deep the storages in a copied storage are followed: 32. A message
/// attached to a message is two storages down (the attachment, its
/// object), so this is a message attached 16 deep, where the gateway reads
/// 3 (`MAX_ATTACHMENT_DEPTH`); an OLE object's own storages nest a few
/// deep. A storage nested deeper is a damaged file's.
pub(super) const MAX_COPY_DEPTH: usize = 32;

type New = cfb::CompoundFile<Cursor<Vec<u8>>>;

/// The storage at `at` as a compound file of its own; `message`: it holds
/// a message (module doc).
pub(super) fn standalone(src: &mut Source<'_>, at: &Path, message: bool) -> Result<Vec<u8>, Gap> {
    let before = src.budget.left();
    let done = write(src, at, message);
    if done.is_err() {
        src.budget.restore(before);
    }
    done
}

fn write(src: &mut Source<'_>, at: &Path, message: bool) -> Result<Vec<u8>, Gap> {
    // Version 3 (512-byte sectors), what Outlook writes.
    let mut new = cfb::CompoundFile::create_with_version(cfb::Version::V3, Cursor::new(Vec::new()))
        .map_err(|_| Gap::Broken)?;
    let mut counted = copy(src, at, Path::new("/"), message, &mut new)?;
    let named = Path::new("/").join(NAMED);
    if message && src.file.is_storage(&named) && !new.is_storage(&named) {
        new.create_storage(&named).map_err(|_| Gap::Broken)?;
        counted = counted.saturating_add(copy(src, &named, &named, false, &mut new)?);
    }
    new.flush().map_err(|_| Gap::Broken)?;
    let bytes = new.into_inner().into_inner();
    // What the file takes beyond its streams and entries.
    if !src
        .budget
        .take((bytes.len() as u64).saturating_sub(counted))
    {
        return Err(Gap::Over);
    }
    Ok(bytes)
}

/// Everything in the storage `from` of the message's file, into the
/// storage `to` of `new`, which exists; what was taken of the budget for
/// it.
fn copy(
    src: &mut Source<'_>,
    from: &Path,
    to: &Path,
    message: bool,
    new: &mut New,
) -> Result<u64, Gap> {
    let mut counted = 0u64;
    // The storages still to copy: where each is in the message's file,
    // where in the new one, and how deep.
    let mut todo: Vec<(PathBuf, PathBuf, usize)> = vec![(from.to_path_buf(), to.to_path_buf(), 0)];
    while let Some((from, to, depth)) = todo.pop() {
        if let Ok(storage) = src.file.entry(&from) {
            new.set_storage_clsid(&to, *storage.clsid())
                .map_err(|_| Gap::Broken)?;
        }
        let entries: Vec<cfb::Entry> = src
            .file
            .read_storage(&from)
            .map_err(|_| Gap::Broken)?
            .collect();
        for entry in entries {
            let len = if entry.is_stream() { entry.len() } else { 0 };
            let cost = ENTRY_BYTES.saturating_add(len);
            if !src.budget.take(cost) {
                return Err(Gap::Over);
            }
            counted = counted.saturating_add(cost);
            // By the entry's own name: the file's spelling of it.
            let target = to.join(entry.name());
            if !entry.is_stream() {
                if depth >= MAX_COPY_DEPTH {
                    return Err(Gap::Broken);
                }
                new.create_storage(&target).map_err(|_| Gap::Broken)?;
                todo.push((entry.path().to_path_buf(), target, depth + 1));
                continue;
            }
            let mut data = Vec::new();
            src.file
                .open_stream(entry.path())
                .map_err(|_| Gap::Broken)?
                .take(len)
                .read_to_end(&mut data)
                .map_err(|_| Gap::Broken)?;
            let own_properties =
                message && depth == 0 && entry.name().eq_ignore_ascii_case(PROPERTIES);
            if own_properties && data.len() >= EMBEDDED_HEADER {
                let reserved = [0u8; TOP_HEADER - EMBEDDED_HEADER];
                data.splice(EMBEDDED_HEADER..EMBEDDED_HEADER, reserved);
            }
            new.create_stream(&target)
                .and_then(|mut s| s.write_all(&data))
                .map_err(|_| Gap::Broken)?;
        }
    }
    Ok(counted)
}
