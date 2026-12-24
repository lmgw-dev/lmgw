//! A message's RTF body: the last place its text is looked for, when the
//! message has neither a text body nor an HTML one of its own.
//!
//! Outlook stores the RTF compressed ([MS-OXRTFCP], [`decompress`]), and
//! what it wraps in it is most often not rich text at all: the HTML or the
//! plain text the message arrived as, encapsulated ([MS-OXRTFEX]) so that
//! it can be taken out again unchanged ([`body`]). RTF that encapsulates
//! nothing (a message written as rich text) is read for its text alone:
//! paragraphs and tabs, no fonts, no tables, no pictures.
//!
//! The RTF is read in one pass with a stack of group states and no
//! recursion. The stack holds at most [`MAX_GROUP_DEPTH`] states: groups
//! nested deeper are read with the state of the deepest one kept, so a
//! stream of nothing but `{` costs no memory.

/// What a compressed stream starts its dictionary with ([MS-OXRTFCP]
/// 2.1.3.1.4): 207 bytes of RTF every message is likely to hold.
const DICTIONARY_START: &[u8] =
    b"{\\rtf1\\ansi\\mac\\deff0\\deftab720{\\fonttbl;}{\\f0\\fnil \\froman \
\\fswiss \\fmodern \\fscript \\fdecor MS Sans SerifSymbolArialTimes New RomanCourier{\\colortbl\
\\red0\\green0\\blue0\r\n\\par \\pard\\plain\\f0\\fs20\\b\\i\\u\\tab\\tx";

const DICTIONARY_BYTES: usize = 4096;
/// `LZFu`: the stream is compressed.
const COMPRESSED: u32 = 0x7546_5A4C;
/// `MELA`: the stream holds the RTF as it is.
const UNCOMPRESSED: u32 = 0x414C_454D;
const HEADER_BYTES: usize = 16;

/// How deep groups nest with a state of their own: 1,024. Outlook's RTF
/// nests a dozen deep.
pub(super) const MAX_GROUP_DEPTH: usize = 1024;

/// Why a `PidTagRtfCompressed` value gave no RTF.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Packed {
    /// It is not such a stream.
    NotRtf,
    /// It holds more than the bound.
    TooLong,
}

/// The RTF in a `PidTagRtfCompressed` value, at most `max` bytes of it.
/// The checksum is not checked: a stream that decompresses is read.
pub(super) fn decompress(data: &[u8], max: usize) -> Result<Vec<u8>, Packed> {
    let kind = data
        .get(8..12)
        .and_then(|k| k.try_into().ok())
        .map(u32::from_le_bytes);
    let (Some(kind), Some(body)) = (kind, data.get(HEADER_BYTES..)) else {
        return Err(Packed::NotRtf);
    };
    if kind == UNCOMPRESSED {
        return if body.len() <= max {
            Ok(body.to_vec())
        } else {
            Err(Packed::TooLong)
        };
    }
    if kind != COMPRESSED {
        return Err(Packed::NotRtf);
    }
    let mut dict = [0u8; DICTIONARY_BYTES];
    dict[..DICTIONARY_START.len()].copy_from_slice(DICTIONARY_START);
    let mut at = DICTIONARY_START.len();
    let mut out = Vec::new();
    let mut input = body.iter().copied();
    'runs: while let Some(control) = input.next() {
        for bit in 0..8 {
            if control & (1 << bit) == 0 {
                let Some(byte) = input.next() else {
                    break 'runs;
                };
                out.push(byte);
                dict[at] = byte;
                at = (at + 1) % DICTIONARY_BYTES;
            } else {
                let (Some(high), Some(low)) = (input.next(), input.next()) else {
                    break 'runs;
                };
                let reference = usize::from(u16::from_be_bytes([high, low]));
                let (from, len) = (reference >> 4, (reference & 0xF) + 2);
                // A reference to where the next byte would go ends the stream.
                if from == at {
                    break 'runs;
                }
                for i in 0..len {
                    let byte = dict[(from + i) % DICTIONARY_BYTES];
                    out.push(byte);
                    dict[at] = byte;
                    at = (at + 1) % DICTIONARY_BYTES;
                }
            }
            if out.len() > max {
                return Err(Packed::TooLong);
            }
        }
    }
    Ok(out)
}

/// What a message's RTF holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Body {
    /// The HTML it encapsulates (`\fromhtml`).
    Html(String),
    /// The plain text it encapsulates (`\fromtext`), or its own text.
    Text(String),
}

/// The destinations whose content is not the message's text: tables of
/// fonts, colours and styles, document information, pictures and objects,
/// headers and footers, and a field's instruction (its result is kept).
const SKIPPED: &[&str] = &[
    "fonttbl",
    "colortbl",
    "stylesheet",
    "info",
    "pict",
    "object",
    "header",
    "headerl",
    "headerr",
    "headerf",
    "footer",
    "footerl",
    "footerr",
    "footerf",
    "footnote",
    "fldinst",
    "listtable",
    "listoverridetable",
    "rsidtbl",
    "generator",
    "themedata",
    "colorschememapping",
    "latentstyles",
    "datastore",
    "xmlnstbl",
];

/// What holds inside one group, inherited by the groups in it.
#[derive(Debug, Clone, Copy)]
struct Group {
    /// Its content is not text ([`SKIPPED`], or a `\*` destination that is
    /// not an HTML tag).
    skip: bool,
    /// It is an `\htmltag` destination: its content is HTML as it was.
    tag: bool,
    /// `\htmlrtf` is on: what follows is RTF's own rendering of the HTML
    /// beside it, not part of the HTML.
    rendering: bool,
    /// `\*` came and the destination it marks has not been named yet.
    starred: bool,
    /// How many characters follow a `\u` as its stand-in (`\uc`).
    stand_ins: u8,
}

/// The text taken out of the RTF as it is read.
struct Out {
    html: bool,
    text: String,
    /// Bytes of the document's code page not decoded yet (`\'hh`): a
    /// character of a multi-byte page comes as several.
    bytes: Vec<u8>,
    /// UTF-16 units not decoded yet (`\u`): a character outside the basic
    /// plane comes as two.
    units: Vec<u16>,
    encoding: &'static encoding_rs::Encoding,
}

impl Out {
    fn flush(&mut self) {
        if !self.bytes.is_empty() {
            let (text, _) = self.encoding.decode_without_bom_handling(&self.bytes);
            self.text.push_str(&text);
            self.bytes.clear();
        }
        if !self.units.is_empty() {
            self.text.push_str(&String::from_utf16_lossy(&self.units));
            self.units.clear();
        }
    }

    fn push(&mut self, c: char) {
        self.flush();
        self.text.push(c);
    }

    fn byte(&mut self, b: u8) {
        if !self.units.is_empty() {
            self.flush();
        }
        self.bytes.push(b);
    }

    fn unit(&mut self, u: u16) {
        if !self.bytes.is_empty() {
            self.flush();
        }
        self.units.push(u);
    }

    fn line_break(&mut self) {
        self.flush();
        self.text.push_str(if self.html { "\r\n" } else { "\n" });
    }
}

/// A control word's character, where it stands for one.
fn character(word: &str) -> Option<char> {
    Some(match word {
        "tab" | "cell" => '\t',
        "lquote" => '\u{2018}',
        "rquote" => '\u{2019}',
        "ldblquote" => '\u{201C}',
        "rdblquote" => '\u{201D}',
        "bullet" => '\u{2022}',
        "endash" => '\u{2013}',
        "emdash" => '\u{2014}',
        _ => return None,
    })
}

/// The HTML or text `rtf` encapsulates, or its own text (module doc).
pub(super) fn body(rtf: &[u8]) -> Body {
    let mut out = Out {
        html: false,
        text: String::new(),
        bytes: Vec::new(),
        units: Vec::new(),
        encoding: encoding_rs::WINDOWS_1252,
    };
    let mut group = Group {
        skip: false,
        tag: false,
        rendering: false,
        starred: false,
        stand_ins: 1,
    };
    let mut outer: Vec<Group> = Vec::new();
    // Groups open past `MAX_GROUP_DEPTH`, which have no state of their own.
    let mut deeper = 0usize;
    // Stand-in characters of the last `\u` still to pass over.
    let mut pass = 0u8;
    let mut i = 0;
    while let Some(&b) = rtf.get(i) {
        i += 1;
        match b {
            b'{' => {
                pass = 0;
                if outer.len() < MAX_GROUP_DEPTH {
                    outer.push(group);
                } else {
                    deeper += 1;
                }
                group.starred = false;
            }
            b'}' => {
                pass = 0;
                if deeper > 0 {
                    deeper -= 1;
                } else if let Some(up) = outer.pop() {
                    // (A `}` too many ends nothing.)
                    group = up;
                }
            }
            b'\r' | b'\n' => {}
            b'\\' => {
                let Some(&next) = rtf.get(i) else {
                    break;
                };
                if next.is_ascii_alphabetic() {
                    let start = i;
                    while rtf.get(i).is_some_and(u8::is_ascii_alphabetic) {
                        i += 1;
                    }
                    let word = std::str::from_utf8(&rtf[start..i]).unwrap_or_default();
                    let digits = i;
                    if rtf.get(i) == Some(&b'-') {
                        i += 1;
                    }
                    while rtf.get(i).is_some_and(u8::is_ascii_digit) {
                        i += 1;
                    }
                    let number = std::str::from_utf8(&rtf[digits..i])
                        .ok()
                        .and_then(|n| n.parse::<i64>().ok());
                    // One space after a control word belongs to it.
                    if rtf.get(i) == Some(&b' ') {
                        i += 1;
                    }
                    let starred = std::mem::take(&mut group.starred);
                    match word {
                        "bin" => {
                            let n = number.and_then(|n| usize::try_from(n).ok());
                            i = i.saturating_add(n.unwrap_or(0));
                        }
                        "fromhtml" => out.html = number != Some(0),
                        "ansicpg" => {
                            let page = number.and_then(|n| u16::try_from(n).ok());
                            if let Some(enc) = page
                                .and_then(codepage::to_encoding)
                                .filter(|e| e.is_ascii_compatible())
                            {
                                out.flush();
                                out.encoding = enc;
                            }
                        }
                        "uc" => {
                            group.stand_ins =
                                number.and_then(|n| u8::try_from(n).ok()).unwrap_or(1);
                        }
                        "htmlrtf" => group.rendering = number != Some(0),
                        "htmltag" if starred => group.tag = true,
                        _ if starred => group.skip = true,
                        _ if SKIPPED.contains(&word) => group.skip = true,
                        _ if group.skip || (group.rendering && !group.tag) => {}
                        "u" => {
                            // A negative number is the unit above 32,767.
                            let unit = number.map(|n| n.rem_euclid(65_536) as u16);
                            out.unit(unit.unwrap_or(0xFFFD));
                            pass = group.stand_ins;
                        }
                        "par" | "line" => out.line_break(),
                        "sect" | "page" | "row" if !out.html => out.line_break(),
                        "cell" if out.html => {}
                        _ => {
                            if let Some(c) = character(word) {
                                out.push(c);
                            }
                        }
                    }
                } else {
                    i += 1;
                    let shown = !(group.skip || (group.rendering && !group.tag));
                    match next {
                        b'*' => group.starred = true,
                        b'\'' => {
                            let hex = rtf.get(i..i + 2).and_then(|h| std::str::from_utf8(h).ok());
                            let byte = hex.and_then(|h| u8::from_str_radix(h, 16).ok());
                            i = (i + 2).min(rtf.len());
                            if pass > 0 {
                                pass -= 1;
                            } else if let (Some(byte), true) = (byte, shown) {
                                out.byte(byte);
                            }
                        }
                        b'\\' | b'{' | b'}' if pass > 0 => pass -= 1,
                        b'\\' | b'{' | b'}' if shown => out.push(char::from(next)),
                        b'~' if shown => out.push('\u{A0}'),
                        b'_' if shown => out.push('\u{2011}'),
                        // A line end after a backslash is a paragraph's end.
                        b'\r' | b'\n' if shown => out.line_break(),
                        _ => {}
                    }
                }
            }
            _ if pass > 0 => pass -= 1,
            _ if group.skip || (group.rendering && !group.tag) => {}
            // RTF is 7-bit; a byte above that is one of the code page's.
            _ if b >= 0x80 => out.byte(b),
            _ => out.push(char::from(b)),
        }
    }
    out.flush();
    if out.html {
        Body::Html(out.text)
    } else {
        Body::Text(out.text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dictionary_starts_with_the_207_bytes_the_format_names() {
        assert_eq!(DICTIONARY_START.len(), 207);
        assert!(DICTIONARY_START.ends_with(b"\\tab\\tx"));
    }

    /// [MS-OXRTFCP] 4.1's two examples: a short text, and one whose
    /// reference runs across the end of the dictionary's own writing.
    #[test]
    fn the_format_s_own_examples_decompress() {
        let simple: &[u8] = &[
            0x2d, 0x00, 0x00, 0x00, 0x2b, 0x00, 0x00, 0x00, 0x4c, 0x5a, 0x46, 0x75, 0xf1, 0xc5,
            0xc7, 0xa7, 0x03, 0x00, 0x0a, 0x00, 0x72, 0x63, 0x70, 0x67, 0x31, 0x32, 0x35, 0x42,
            0x32, 0x0a, 0xf3, 0x20, 0x68, 0x65, 0x6c, 0x09, 0x00, 0x20, 0x62, 0x77, 0x05, 0xb0,
            0x6c, 0x64, 0x7d, 0x0a, 0x80, 0x0f, 0xa0,
        ];
        assert_eq!(
            decompress(simple, 1 << 20).as_deref(),
            Ok(&b"{\\rtf1\\ansi\\ansicpg1252\\pard hello world}\r\n"[..])
        );
        let crossing: &[u8] = &[
            0x1a, 0x00, 0x00, 0x00, 0x1c, 0x00, 0x00, 0x00, 0x4c, 0x5a, 0x46, 0x75, 0xe2, 0xd4,
            0x4b, 0x51, 0x41, 0x00, 0x04, 0x20, 0x57, 0x58, 0x59, 0x5a, 0x0d, 0x6e, 0x7d, 0x01,
            0x0e, 0xb0,
        ];
        assert_eq!(
            decompress(crossing, 1 << 20).as_deref(),
            Ok(&b"{\\rtf1 WXYZWXYZWXYZWXYZWXYZ}"[..])
        );
        // The bound is on what comes out.
        assert_eq!(decompress(simple, 42), Err(Packed::TooLong));
        assert!(decompress(simple, 43).is_ok());
    }

    #[test]
    fn a_stream_that_is_not_one_is_refused_and_a_stored_one_is_returned() {
        assert_eq!(decompress(b"short", 100), Err(Packed::NotRtf));
        assert_eq!(decompress(&[0; 32], 100), Err(Packed::NotRtf));
        let mut stored = Vec::new();
        stored.extend_from_slice(&14u32.to_le_bytes());
        stored.extend_from_slice(&6u32.to_le_bytes());
        stored.extend_from_slice(&UNCOMPRESSED.to_le_bytes());
        stored.extend_from_slice(&0u32.to_le_bytes());
        stored.extend_from_slice(b"{\\rtf}");
        assert_eq!(decompress(&stored, 100).as_deref(), Ok(&b"{\\rtf}"[..]));
        assert_eq!(decompress(&stored, 5), Err(Packed::TooLong));
        // Cut in the middle of a run: what came before it is the answer.
        let mut cut = Vec::new();
        cut.extend_from_slice(&[0; 8]);
        cut.extend_from_slice(&COMPRESSED.to_le_bytes());
        cut.extend_from_slice(&[0; 4]);
        cut.extend_from_slice(&[0x00, b'a', b'b']);
        assert_eq!(decompress(&cut, 100).as_deref(), Ok(&b"ab"[..]));
    }

    #[test]
    fn encapsulated_html_comes_out_as_it_went_in() {
        // As Outlook writes it: the tags in \htmltag destinations, the text
        // between them as RTF text, and RTF's own rendering under \htmlrtf.
        let rtf = b"{\\rtf1\\ansi\\ansicpg1252\\fromhtml1 \\fbidis \\deff0{\\fonttbl\r\n\
            {\\f0\\fswiss Arial;}}\r\n{\\colortbl\\red0\\green0\\blue0;}\r\n\
            {\\*\\generator Riched20;}\r\n\
            {\\*\\htmltag19 <html>}\r\n{\\*\\htmltag50 <body>}\r\n\
            {\\*\\htmltag64 <p>}\\htmlrtf {\\htmlrtf0 Gr\\'fc\\'dfe, \
            {\\*\\htmltag84 <b>}\\htmlrtf {\\b \\htmlrtf0 Bob\\htmlrtf }\\htmlrtf0 \
            {\\*\\htmltag92 </b>} \\{a\\} \\u8364?\\u-10179?\\u-8704? \
            {\\*\\htmltag84 &amp;}\\htmlrtf &\\htmlrtf0 \\htmlrtf \\par}\\htmlrtf0\r\n\
            {\\*\\htmltag72 </p>}{\\*\\htmltag0 \\par }\
            {\\*\\htmltag58 </body>}{\\*\\htmltag27 </html>}}";
        let Body::Html(html) = body(rtf) else {
            panic!("not html");
        };
        assert_eq!(
            html,
            "<html><body><p>Gr\u{FC}\u{DF}e, <b>Bob</b> {a} \u{20AC}\u{1F600} &amp;</p>\r\n\
             </body></html>"
        );
    }

    #[test]
    fn encapsulated_text_and_plain_rich_text_come_out_as_text() {
        let rtf =
            b"{\\rtf1\\ansi\\ansicpg1251\\fromtext \\deff0{\\fonttbl{\\f0\\fswiss Arial;}}\r\n\
            \\uc1\\pard\\plain\\deftab360 \\f0\\fs20 \\'cf\\'f0\\'e8\\'e2\\'e5\\'f2\\par\r\n\
            a\\tab b\\line c\\par\r\n}";
        assert_eq!(body(rtf), Body::Text("Привет\na\tb\nc\n".to_string()));
        // Rich text of its own: the text, a table's cells and rows, no
        // picture data, no field instruction, and a group left open.
        let rich = b"{\\rtf1\\ansi{\\fonttbl{\\f0 Arial;}}{\\info{\\title Secret}}\
            \\pard One\\par {\\pict\\wmetafile8 0100090000}\
            {\\field{\\*\\fldinst HYPERLINK \"http://example.com\"}{\\fldrslt link}}\\par \
            A\\cell B\\cell\\row \\bin3 {}}after \\~\\_ {\\b bold";
        assert_eq!(
            body(rich),
            Body::Text("One\nlink\nA\tB\t\nafter \u{A0}\u{2011} bold".to_string())
        );
        // Shift_JIS: a character in two \'hh.
        let sjis = b"{\\rtf1\\ansi\\ansicpg932 \\'93\\'fa\\'96\\'7b}";
        assert_eq!(body(sjis), Body::Text("日本".to_string()));
        assert_eq!(body(b""), Body::Text(String::new()));
        assert_eq!(body(b"}}}{\\"), Body::Text(String::new()));
        // Nested past the depth that has states of its own: the text is
        // read, and what a group past it sets lasts until that depth closes.
        let mut deep = b"{\\rtf1 a".to_vec();
        deep.extend(std::iter::repeat_n(b'{', MAX_GROUP_DEPTH + 50));
        deep.extend_from_slice(b"b{\\fonttbl x}c");
        deep.extend(std::iter::repeat_n(b'}', MAX_GROUP_DEPTH + 50));
        deep.extend_from_slice(b"d}");
        assert_eq!(body(&deep), Body::Text("abd".to_string()));
    }
}
