//! A message object's properties as a `.msg` file stores them ([MS-OXMSG]
//! 2.4): the fixed-size ones (numbers, flags, times) as 16-byte entries of
//! the object's `__properties_version1.0` stream, after a header whose
//! length depends on what the object is; the others (text, bytes) each in
//! a stream of their own, `__substg1.0_<id><type>`.
//!
//! Every stream is read against one [`Budget`]. A compound file's directory
//! says how long a stream is and where it starts, and nothing stops two
//! entries from naming the same sectors, so what a message's streams come
//! to is not bounded by the file's size: it is bounded here.

use std::collections::HashMap;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

/// The compound file a message is, read from the bytes in hand.
pub(super) type File<'a> = cfb::CompoundFile<Cursor<&'a [u8]>>;

/// The stream that holds an object's fixed-size properties.
pub(super) const PROPERTIES: &str = "__properties_version1.0";

/// The header of that stream in the file's own message: 32 bytes.
pub(super) const TOP_HEADER: usize = 32;
/// In a message embedded in another (an attachment's storage): 24 bytes,
/// the top one's without its last 8 reserved ones.
pub(super) const EMBEDDED_HEADER: usize = 24;
/// In a recipient or an attachment: 8 bytes.
pub(super) const PART_HEADER: usize = 8;

const INT16: u16 = 0x0002;
const INT32: u16 = 0x0003;
const BOOL: u16 = 0x000B;
const TIME: u16 = 0x0040;
/// Text as UTF-16LE.
const UNICODE: u16 = 0x001F;
/// Text in a Windows code page.
const STRING8: u16 = 0x001E;
/// Bytes.
pub(super) const BINARY: u16 = 0x0102;
/// An object in a storage of its own (an embedded message, an OLE object).
pub(super) const OBJECT: u16 = 0x000D;

/// Why a stream was not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Gap {
    /// It does not fit what is left of the budget.
    Over,
    /// The compound file does not hold what its directory says.
    Broken,
}

/// The bytes the message's streams may still come to.
#[derive(Debug)]
pub(super) struct Budget {
    left: u64,
}

impl Budget {
    pub(super) fn new(bytes: u64) -> Self {
        Self { left: bytes }
    }

    /// What is left of it.
    pub(super) fn left(&self) -> u64 {
        self.left
    }

    /// It as it was when `left` was left of it: a read that failed gives
    /// back what it took.
    pub(super) fn restore(&mut self, left: u64) {
        self.left = left;
    }

    /// `n` bytes of it, when that many are left.
    pub(super) fn take(&mut self, n: u64) -> bool {
        match self.left.checked_sub(n) {
            Some(left) => {
                self.left = left;
                true
            }
            None => false,
        }
    }
}

/// An object's fixed-size properties, by property id.
#[derive(Debug, Default)]
pub(super) struct Fixed(HashMap<u16, (u16, u64)>);

impl Fixed {
    /// The entries of a properties stream after its `header` bytes. A
    /// property named twice keeps its first value.
    pub(super) fn parse(stream: &[u8], header: usize) -> Self {
        let mut map = HashMap::new();
        let entries = stream.get(header..).unwrap_or_default();
        for e in entries.as_chunks::<16>().0 {
            let tag = u32::from_le_bytes([e[0], e[1], e[2], e[3]]);
            let (kind, id) = ((tag & 0xFFFF) as u16, (tag >> 16) as u16);
            if matches!(kind, INT16 | INT32 | BOOL | TIME) {
                let value =
                    u64::from_le_bytes([e[8], e[9], e[10], e[11], e[12], e[13], e[14], e[15]]);
                map.entry(id).or_insert((kind, value));
            }
        }
        Self(map)
    }

    /// A number (32 or 16 bits).
    pub(super) fn int(&self, id: u16) -> Option<i32> {
        match self.0.get(&id)? {
            (INT32, v) => Some(*v as u32 as i32),
            (INT16, v) => Some(i32::from(*v as u16 as i16)),
            _ => None,
        }
    }

    /// A flag that is set.
    pub(super) fn flag(&self, id: u16) -> bool {
        matches!(self.0.get(&id), Some((BOOL, v)) if *v as u16 != 0)
    }

    /// A time: 100-nanosecond steps since 1601-01-01 UTC.
    pub(super) fn time(&self, id: u16) -> Option<i64> {
        match self.0.get(&id)? {
            (TIME, v) => Some(*v as i64),
            _ => None,
        }
    }
}

/// UTF-16LE text, without the NULs some writers end a value with.
pub(super) fn text16(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    String::from_utf16_lossy(&units)
        .trim_end_matches('\0')
        .to_string()
}

/// Text in a Windows code page: the first of `pages` that is one lmgw knows
/// and that decodes the bytes without a fault, else UTF-8 when the bytes
/// are that, else windows-1252 (what a message that names no code page was
/// most likely written in).
pub(super) fn text8(bytes: &[u8], pages: &[u16]) -> String {
    let end = bytes.iter().rposition(|b| *b != 0).map_or(0, |i| i + 1);
    let bytes = &bytes[..end];
    for page in pages {
        // UTF-16 is never the code page of 8-bit text.
        let Some(enc) = codepage::to_encoding(*page).filter(|e| e.is_ascii_compatible()) else {
            continue;
        };
        let (text, faulty) = enc.decode_without_bom_handling(bytes);
        if !faulty {
            return text.into_owned();
        }
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => encoding_rs::WINDOWS_1252
            .decode_without_bom_handling(bytes)
            .0
            .into_owned(),
    }
}

/// The stream of property `id` with type `kind` in the object at `at`.
pub(super) fn value_path(at: &Path, id: u16, kind: u16) -> PathBuf {
    at.join(format!("__substg1.0_{id:04X}{kind:04X}"))
}

/// One message's compound file, read against one budget.
pub(super) struct Source<'a> {
    pub(super) file: File<'a>,
    pub(super) budget: Budget,
}

impl Source<'_> {
    /// The stream at `path`, whole; `None` when there is no such stream.
    pub(super) fn stream(&mut self, path: &Path) -> Result<Option<Vec<u8>>, Gap> {
        if !self.file.is_stream(path) {
            return Ok(None);
        }
        let stream = self.file.open_stream(path).map_err(|_| Gap::Broken)?;
        let len = stream.len();
        let before = self.budget.left();
        if !self.budget.take(len) {
            return Err(Gap::Over);
        }
        // Not reserved up front: the length is the directory's claim.
        let mut out = Vec::new();
        if stream.take(len).read_to_end(&mut out).is_err() {
            self.budget.restore(before);
            return Err(Gap::Broken);
        }
        Ok(Some(out))
    }

    /// The fixed-size properties of the object at `at`, whose properties
    /// stream starts with `header` bytes; `None` when it has no such stream.
    pub(super) fn fixed(&mut self, at: &Path, header: usize) -> Result<Option<Fixed>, Gap> {
        Ok(self
            .stream(&at.join(PROPERTIES))?
            .map(|s| Fixed::parse(&s, header)))
    }

    /// A bytes property of the object at `at`.
    pub(super) fn binary(&mut self, at: &Path, id: u16) -> Result<Option<Vec<u8>>, Gap> {
        self.stream(&value_path(at, id, BINARY))
    }

    /// A text property of the object at `at`, Unicode or in one of `pages`
    /// ([`text8`]); `None` when it is not there or empty.
    pub(super) fn text(
        &mut self,
        at: &Path,
        id: u16,
        pages: &[u16],
    ) -> Result<Option<String>, Gap> {
        let text = match self.stream(&value_path(at, id, UNICODE))? {
            Some(wide) => Some(text16(&wide)),
            None => self
                .stream(&value_path(at, id, STRING8))?
                .map(|narrow| text8(&narrow, pages)),
        };
        Ok(text.filter(|t| !t.is_empty()))
    }

    /// The storages in the one at `at` named `prefix` and a number in hex
    /// (`__recip_version1.0_#00000002`), in the order of their numbers.
    pub(super) fn numbered(&self, at: &Path, prefix: &str) -> Vec<PathBuf> {
        let Ok(entries) = self.file.read_storage(at) else {
            return Vec::new();
        };
        let mut found: Vec<(u32, PathBuf)> = entries
            .filter(|e| e.is_storage())
            .filter_map(|e| {
                let number = u32::from_str_radix(e.name().strip_prefix(prefix)?, 16).ok()?;
                Some((number, e.path().to_path_buf()))
            })
            .collect();
        found.sort();
        found.into_iter().map(|(_, path)| path).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_properties_are_read_after_the_header_by_their_type() {
        let mut stream = vec![0xEE; 8];
        let mut entry = |tag: u32, value: u64| {
            stream.extend_from_slice(&tag.to_le_bytes());
            stream.extend_from_slice(&6u32.to_le_bytes());
            stream.extend_from_slice(&value.to_le_bytes());
        };
        entry(0x3705_0003, 5);
        entry(0x370B_0003, 0xFFFF_FFFF);
        entry(0x7FFE_000B, 1);
        entry(0x7FFF_000B, 0);
        entry(0x0039_0040, 134_237_466_000_000_000);
        // A size and four reserved bytes of a text property: not a value.
        entry(0x0037_001F, 42);
        // Named twice: the first counts.
        entry(0x3705_0003, 1);
        // A cut entry at the end is not read.
        stream.extend_from_slice(&[1, 2, 3]);
        let f = Fixed::parse(&stream, 8);
        assert_eq!(f.int(0x3705), Some(5));
        assert_eq!(f.int(0x370B), Some(-1));
        assert!(f.flag(0x7FFE));
        assert!(!f.flag(0x7FFF));
        assert!(!f.flag(0x3705));
        assert_eq!(f.time(0x0039), Some(134_237_466_000_000_000));
        assert_eq!(f.int(0x0037), None);
        assert_eq!(f.int(0x0039), None);
        // A header longer than the stream holds nothing.
        assert_eq!(Fixed::parse(&stream[..4], 8).int(0x3705), None);
    }

    #[test]
    fn text_is_decoded_by_its_type_and_the_message_s_code_page() {
        let wide: Vec<u8> = "Grüße\0"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(text16(&wide), "Grüße");
        // A cut last unit is dropped.
        assert_eq!(text16(&wide[..5]), "Gr");
        // Big5 (code page 950), then padded with NULs.
        assert_eq!(text8(b"\xA4\xA4\xA4\xE5\0\0", &[950]), "中文");
        assert_eq!(text8(b"Gr\xFC\xDFe", &[1252]), "Grüße");
        assert_eq!(text8(b"\xCF\xF0\xE8\xE2\xE5\xF2", &[1251]), "Привет");
        // A page the bytes are not in gives way to the next one.
        assert_eq!(text8(b"\xA4\xA4\xA4", &[950, 1252]), "¤¤¤");
        // No page named: UTF-8 when it is that, else windows-1252.
        assert_eq!(text8("Grüße".as_bytes(), &[]), "Grüße");
        assert_eq!(text8(b"Gr\xFC\xDFe", &[]), "Grüße");
        // UTF-16 named as the page of 8-bit text is passed over.
        assert_eq!(text8(b"plain", &[1200]), "plain");
        assert_eq!(text8(b"\0\0", &[1252]), "");
    }

    #[test]
    fn the_budget_is_spent_only_by_what_fits() {
        let mut b = Budget::new(10);
        assert!(b.take(4));
        assert!(!b.take(7));
        assert!(b.take(6));
        assert!(!b.take(1));
        assert!(b.take(0));
    }
}
