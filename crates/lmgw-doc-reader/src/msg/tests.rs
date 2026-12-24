//! Messages built here stream by stream, as [MS-OXMSG] lays one out.

use std::io::Write;

use super::*;

/// 2026-11-17 09:00:00 UTC in the file's steps.
const SENT: u64 = 134_393_796_000_000_000;
const GIB: u64 = 1 << 30;

/// A compound file of `streams` (path, content); the storages a path
/// names are made as they come.
fn file(streams: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut f =
        cfb::CompoundFile::create_with_version(cfb::Version::V3, Cursor::new(Vec::new())).unwrap();
    for (path, data) in streams {
        let path = Path::new(path);
        f.create_storage_all(path.parent().unwrap()).unwrap();
        f.create_stream(path).unwrap().write_all(data).unwrap();
    }
    f.flush().unwrap();
    f.into_inner().into_inner()
}

fn wide(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

/// A properties stream: `header` bytes, then `(tag, value)` entries.
fn properties(header: usize, entries: &[(u32, u64)]) -> Vec<u8> {
    let mut out = vec![0; header];
    for (tag, value) in entries {
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&6u32.to_le_bytes());
        out.extend_from_slice(&value.to_le_bytes());
    }
    out
}

const TIME_SENT: u32 = 0x0039_0040;
const TYPE: u32 = 0x0C15_0003;
const METHOD: u32 = 0x3705_0003;
const FLAGS: u32 = 0x3714_0003;
const HIDDEN: u32 = 0x7FFE_000B;
const MESSAGE_PAGE: u32 = 0x3FFD_0003;
const INTERNET_PAGE: u32 = 0x3FDE_0003;

/// The streams of a plain message from Ann to Bob.
fn plain() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        (
            "/__properties_version1.0",
            properties(32, &[(TIME_SENT, SENT)]),
        ),
        ("/__substg1.0_001A001F", wide("IPM.Note")),
        ("/__substg1.0_0037001F", wide("Gr\u{FC}\u{DF}e")),
        ("/__substg1.0_0042001F", wide("Ann Example")),
        ("/__substg1.0_0065001F", wide("ann@example.com")),
        (
            "/__substg1.0_1000001F",
            wide("Hallo Bob,\r\n\r\nsiehe Anhang.\r\n"),
        ),
        (
            "/__recip_version1.0_#00000000/__properties_version1.0",
            properties(8, &[(TYPE, 1)]),
        ),
        (
            "/__recip_version1.0_#00000000/__substg1.0_3001001F",
            wide("Bob Example"),
        ),
        (
            "/__recip_version1.0_#00000000/__substg1.0_39FE001F",
            wide("bob@example.com"),
        ),
    ]
}

#[test]
fn a_message_reads_as_outlook_shows_it() {
    let dn = "/O=EXAMPLE/OU=EXCHANGE ADMINISTRATIVE GROUP/CN=RECIPIENTS/CN=CARL";
    let mut streams = plain();
    streams.extend([
        // The sender's own fields say the same person by the directory's path.
        ("/__substg1.0_0C1A001F", wide("Ann Example")),
        ("/__substg1.0_0C1F001F", wide(dn)),
        // What must not come out: Bcc as shown, and the transport headers.
        ("/__substg1.0_0E02001F", wide("Hidden Person")),
        (
            "/__substg1.0_007D001F",
            wide("Received: from relay.example (192.0.2.7)\r\n"),
        ),
        // To, by number, although the file lists it last.
        (
            "/__recip_version1.0_#00000003/__properties_version1.0",
            properties(8, &[(TYPE, 1)]),
        ),
        (
            "/__recip_version1.0_#00000003/__substg1.0_3001001F",
            wide("'team@example.com'"),
        ),
        (
            "/__recip_version1.0_#00000003/__substg1.0_3003001F",
            wide("team@example.com"),
        ),
        // Cc inside the organisation: a name, and the directory's path.
        (
            "/__recip_version1.0_#00000001/__properties_version1.0",
            properties(8, &[(TYPE, 2)]),
        ),
        (
            "/__recip_version1.0_#00000001/__substg1.0_3001001F",
            wide("Carl Example"),
        ),
        (
            "/__recip_version1.0_#00000001/__substg1.0_3003001F",
            wide(dn),
        ),
        // Bcc.
        (
            "/__recip_version1.0_#00000002/__properties_version1.0",
            properties(8, &[(TYPE, 3)]),
        ),
        (
            "/__recip_version1.0_#00000002/__substg1.0_3001001F",
            wide("Hidden Person"),
        ),
        (
            "/__recip_version1.0_#00000002/__substg1.0_39FE001F",
            wide("hidden@example.com"),
        ),
        // A file, and a picture the body shows.
        (
            "/__attach_version1.0_#00000000/__properties_version1.0",
            properties(8, &[(METHOD, 1)]),
        ),
        (
            "/__attach_version1.0_#00000000/__substg1.0_3704001F",
            wide("NOTES~1.TXT"),
        ),
        (
            "/__attach_version1.0_#00000000/__substg1.0_3707001F",
            wide("notes.txt"),
        ),
        (
            "/__attach_version1.0_#00000000/__substg1.0_370E001F",
            wide("text/plain"),
        ),
        (
            "/__attach_version1.0_#00000000/__substg1.0_37010102",
            b"Hello from the attachment".to_vec(),
        ),
        (
            "/__attach_version1.0_#00000001/__properties_version1.0",
            properties(8, &[(METHOD, 1), (FLAGS, 4), (HIDDEN, 1)]),
        ),
        (
            "/__attach_version1.0_#00000001/__substg1.0_3707001F",
            wide("image001.png"),
        ),
        (
            "/__attach_version1.0_#00000001/__substg1.0_370E001F",
            wide("image/png"),
        ),
        (
            "/__attach_version1.0_#00000001/__substg1.0_37010102",
            b"\x89PNG".to_vec(),
        ),
    ]);
    let (m, blobs) = read(&file(&streams), GIB).unwrap();
    assert_eq!(m.subject.as_deref(), Some("Grüße"));
    assert_eq!(
        m.fields,
        [
            "From: Ann Example <ann@example.com>",
            "To: Bob Example <bob@example.com>, team@example.com",
            "Cc: Carl Example",
            "Date: 2026-11-17T09:00:00Z",
        ]
    );
    assert!(m.plain);
    assert_eq!(m.body, "Hallo Bob,\r\n\r\nsiehe Anhang.\r\n");
    assert_eq!(m.attachments.len(), 1, "{:?}", m.attachments);
    assert_eq!(m.attachments[0].name, "notes.txt");
    assert_eq!(m.attachments[0].content_type, "text/plain");
    assert_eq!(m.attachments[0].len, 25);
    assert_eq!(blobs, [b"Hello from the attachment".to_vec()]);
    assert!(m.notes.is_empty(), "{:?}", m.notes);
    let all = format!("{m:?}");
    for gone in ["/O=", "Hidden", "hidden@", "192.0.2.7"] {
        assert!(!all.contains(gone), "{gone}");
    }
}

#[test]
fn a_sender_inside_the_organisation_is_their_name_and_a_delegate_is_not_the_author() {
    let dn = "/O=EXAMPLE/OU=GROUP/CN=RECIPIENTS/CN=ANN";
    // No internet address anywhere: the name alone.
    let mut streams = plain();
    streams[4] = ("/__substg1.0_0065001F", wide(dn));
    let (m, _) = read(&file(&streams), GIB).unwrap();
    assert_eq!(m.fields[0], "From: Ann Example");
    // The address is kept with the sender's fields, for the same person.
    streams.extend([
        ("/__substg1.0_0C1A001F", wide("Ann Example")),
        ("/__substg1.0_5D01001F", wide("ann@example.com")),
    ]);
    let (m, _) = read(&file(&streams), GIB).unwrap();
    assert_eq!(m.fields[0], "From: Ann Example <ann@example.com>");
    // Sent by someone else on Ann's behalf: From stays Ann, without the
    // other person's address.
    let last = streams.len() - 2;
    streams[last] = ("/__substg1.0_0C1A001F", wide("Dora Delegate"));
    streams[last + 1] = ("/__substg1.0_5D01001F", wide("dora@example.com"));
    let (m, _) = read(&file(&streams), GIB).unwrap();
    assert_eq!(m.fields[0], "From: Ann Example");
    // No one it was sent for: the sender.
    let only_sender: Vec<_> = streams
        .into_iter()
        .filter(|(p, _)| !p.contains("0042") && !p.contains("0065"))
        .collect();
    let (m, _) = read(&file(&only_sender), GIB).unwrap();
    assert_eq!(m.fields[0], "From: Dora Delegate <dora@example.com>");
}

#[test]
fn a_name_cannot_start_a_line_of_its_own() {
    let mut streams = plain();
    streams[2] = (
        "/__substg1.0_0037001F",
        wide("Hi\r\nFrom: the boss\u{0}\u{0}"),
    );
    streams[3] = ("/__substg1.0_0042001F", wide("Ann\nTo: everyone"));
    let (m, _) = read(&file(&streams), GIB).unwrap();
    assert_eq!(m.subject.as_deref(), Some("Hi From: the boss"));
    assert_eq!(m.fields[0], "From: Ann To: everyone <ann@example.com>");
    assert_eq!(m.fields.len(), 3);
}

#[test]
fn a_message_that_is_not_unicode_is_decoded_by_its_code_page() {
    let streams = vec![
        (
            "/__properties_version1.0",
            properties(32, &[(MESSAGE_PAGE, 1251), (INTERNET_PAGE, 20866)]),
        ),
        // "Привет" and "мир" in windows-1251, NUL-terminated.
        (
            "/__substg1.0_0037001E",
            b"\xCF\xF0\xE8\xE2\xE5\xF2\0".to_vec(),
        ),
        ("/__substg1.0_1000001E", b"\xEC\xE8\xF0\0".to_vec()),
        ("/__substg1.0_0E04001E", b"Bob; \xCC\xE8\xF0".to_vec()),
    ];
    let (m, _) = read(&file(&streams), GIB).unwrap();
    assert_eq!(m.subject.as_deref(), Some("Привет"));
    assert_eq!(m.body, "мир");
    // No recipients listed: the names Outlook shows.
    assert_eq!(m.fields, ["To: Bob, Мир"]);
}

#[test]
fn the_html_body_is_read_where_there_is_no_text_body() {
    let page = b"<html><head><meta charset=\"utf-8\"></head><body><h1>Caf\xE9</h1>\
        <p>See <img src=\"cid:logo@example\"> and <img src=\"https://tracker.example/p.gif\"></p>\
        </body></html>";
    let mut streams = vec![
        // The message's own code page counts, not what the page says.
        (
            "/__properties_version1.0",
            properties(32, &[(INTERNET_PAGE, 28591)]),
        ),
        ("/__substg1.0_1000001F", wide(" \r\n")),
        ("/__substg1.0_10130102", page.to_vec()),
        // A picture the page cites, with no mark of Outlook's on it.
        (
            "/__attach_version1.0_#00000000/__properties_version1.0",
            properties(8, &[(METHOD, 1)]),
        ),
        (
            "/__attach_version1.0_#00000000/__substg1.0_3707001F",
            wide("logo.png"),
        ),
        (
            "/__attach_version1.0_#00000000/__substg1.0_3712001F",
            wide("logo@example"),
        ),
        (
            "/__attach_version1.0_#00000000/__substg1.0_37010102",
            b"\x89PNG".to_vec(),
        ),
        // A picture that is a file: attached, cited nowhere.
        (
            "/__attach_version1.0_#00000001/__substg1.0_3707001F",
            wide("scan.png"),
        ),
        (
            "/__attach_version1.0_#00000001/__substg1.0_37010102",
            b"\x89PNG scan".to_vec(),
        ),
    ];
    let (m, blobs) = read(&file(&streams), GIB).unwrap();
    assert!(!m.plain);
    assert!(m.body.starts_with("# Café"), "{}", m.body);
    assert!(m.body.contains("<!-- image -->"), "{}", m.body);
    assert!(!m.body.contains("tracker"), "{}", m.body);
    assert_eq!(m.attachments.len(), 1, "{:?}", m.attachments);
    assert_eq!(m.attachments[0].name, "scan.png");
    assert_eq!(m.attachments[0].content_type, "application/octet-stream");
    assert_eq!(blobs, [b"\x89PNG scan".to_vec()]);
    // Too deep for the markdown writer: said, not read.
    let deep = format!("<html><body>{}x</body></html>", "<div>".repeat(600));
    streams[2] = ("/__substg1.0_10130102", deep.into_bytes());
    let (m, _) = read(&file(&streams), GIB).unwrap();
    assert!(m.body.is_empty());
    assert!(m.notes[0].contains("MAX_HTML_DEPTH"), "{:?}", m.notes);
}

/// A `PidTagRtfCompressed` value that holds `rtf` as it is.
fn stored_rtf(rtf: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(rtf.len() as u32 + 12).to_le_bytes());
    out.extend_from_slice(&(rtf.len() as u32).to_le_bytes());
    out.extend_from_slice(b"MELA");
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(rtf);
    out
}

#[test]
fn the_rtf_body_is_read_where_there_is_no_other() {
    let html = b"{\\rtf1\\ansi\\ansicpg1252\\fromhtml1 {\\*\\htmltag19 <html>}\
        {\\*\\htmltag50 <body>}{\\*\\htmltag64 <h2>}Plan{\\*\\htmltag72 </h2>}\
        {\\*\\htmltag64 <p>}\\htmlrtf {\\htmlrtf0 Gr\\'fc\\'dfe\\htmlrtf \\par}\\htmlrtf0 \
        {\\*\\htmltag72 </p>}{\\*\\htmltag58 </body>}{\\*\\htmltag27 </html>}}";
    let streams = vec![
        ("/__properties_version1.0", properties(32, &[])),
        ("/__substg1.0_10090102", stored_rtf(html)),
    ];
    let (m, _) = read(&file(&streams), GIB).unwrap();
    assert!(!m.plain);
    assert_eq!(m.body, "## Plan\n\nGrüße");
    let text = b"{\\rtf1\\ansi\\fromtext \\pard One\\par Two\\par}";
    let streams = vec![
        ("/__properties_version1.0", properties(32, &[])),
        ("/__substg1.0_10090102", stored_rtf(text)),
    ];
    let (m, _) = read(&file(&streams), GIB).unwrap();
    assert!(m.plain);
    assert_eq!(m.body, "One\nTwo\n");
    // Not such a stream: said, and the message is still read.
    let streams = vec![
        ("/__properties_version1.0", properties(32, &[])),
        ("/__substg1.0_0037001F", wide("Broken")),
        (
            "/__substg1.0_10090102",
            b"not compressed rtf at all".to_vec(),
        ),
    ];
    let (m, _) = read(&file(&streams), GIB).unwrap();
    assert_eq!(m.subject.as_deref(), Some("Broken"));
    assert!(m.body.is_empty());
    assert_eq!(m.notes, ["the message's RTF body could not be unpacked"]);
}

#[test]
fn the_html_beside_a_text_body_says_which_pictures_the_message_shows() {
    let mut streams = plain();
    streams.extend([
        (
            "/__substg1.0_10130102",
            b"<p><img src=\"cid:logo@example\"> <img src='cid:other'></p>".to_vec(),
        ),
        (
            "/__attach_version1.0_#00000000/__substg1.0_3707001F",
            wide("logo.png"),
        ),
        (
            "/__attach_version1.0_#00000000/__substg1.0_3712001F",
            wide("logo@example"),
        ),
        (
            "/__attach_version1.0_#00000000/__substg1.0_37010102",
            b"\x89PNG".to_vec(),
        ),
        // A content id that only starts like a cited one, and a file that
        // is no picture although the page cites it.
        (
            "/__attach_version1.0_#00000001/__substg1.0_3707001F",
            wide("scan.png"),
        ),
        (
            "/__attach_version1.0_#00000001/__substg1.0_3712001F",
            wide("logo"),
        ),
        (
            "/__attach_version1.0_#00000001/__substg1.0_37010102",
            b"\x89PNG scan".to_vec(),
        ),
        (
            "/__attach_version1.0_#00000002/__substg1.0_3707001F",
            wide("terms.pdf"),
        ),
        (
            "/__attach_version1.0_#00000002/__substg1.0_3712001F",
            wide("other"),
        ),
        (
            "/__attach_version1.0_#00000002/__substg1.0_37010102",
            b"%PDF-1.7".to_vec(),
        ),
    ]);
    let (m, _) = read(&file(&streams), GIB).unwrap();
    assert!(m.plain && m.body.starts_with("Hallo Bob"), "{}", m.body);
    let names: Vec<&str> = m.attachments.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, ["scan.png", "terms.pdf"]);
    let ids = cited("<img src=\"cid:a@b\"><img src='cid:c'> (cid:d) cid: cid:e");
    let mut ids: Vec<_> = ids.into_iter().collect();
    ids.sort();
    assert_eq!(ids, ["a@b", "c", "d", "e"]);
}

/// A message with a message attached, which has a file attached.
fn with_attached_message() -> Vec<u8> {
    let inner = "/__attach_version1.0_#00000000/__substg1.0_3701000D";
    let at = |rest: &str| -> &'static str { format!("{inner}/{rest}").leak() };
    let mut streams = plain();
    streams.extend([
        // The names of the file's named properties, kept once.
        ("/__nameid_version1.0/__substg1.0_00020102", vec![7; 16]),
        (
            "/__attach_version1.0_#00000000/__properties_version1.0",
            properties(8, &[(METHOD, 5)]),
        ),
        (
            "/__attach_version1.0_#00000000/__substg1.0_3001001F",
            wide("Fwd: the plan"),
        ),
        // The attached message's header is 24 bytes.
        (
            at("__properties_version1.0"),
            properties(24, &[(TIME_SENT, SENT)]),
        ),
        (at("__substg1.0_0037001F"), wide("the plan")),
        (at("__substg1.0_1000001F"), wide("As discussed.")),
        (at("__substg1.0_0042001F"), wide("Carl Example")),
        (
            at("__recip_version1.0_#00000000/__properties_version1.0"),
            properties(8, &[(TYPE, 1)]),
        ),
        (
            at("__recip_version1.0_#00000000/__substg1.0_3001001F"),
            wide("Ann Example"),
        ),
        (
            at("__attach_version1.0_#00000000/__substg1.0_3707001F"),
            wide("plan.txt"),
        ),
        (
            at("__attach_version1.0_#00000000/__substg1.0_37010102"),
            b"step one".to_vec(),
        ),
    ]);
    file(&streams)
}

#[test]
fn an_attached_message_comes_out_as_a_message_of_its_own() {
    let (m, blobs) = read(&with_attached_message(), GIB).unwrap();
    assert_eq!(m.attachments.len(), 1, "{:?}", m.attachments);
    assert_eq!(m.attachments[0].name, "Fwd: the plan.msg");
    assert_eq!(m.attachments[0].content_type, "application/vnd.ms-outlook");
    assert_eq!(m.attachments[0].len, blobs[0].len() as u64);
    assert!(m.notes.is_empty(), "{:?}", m.notes);
    // What is handed on is what was counted: a budget one byte short of
    // the message's text and the new file leaves the attachment out.
    let whole = with_attached_message();
    let budgets: Vec<u64> = (1..20_000).collect();
    let fits = 1 + budgets
        .partition_point(|b| !read(&whole, *b).is_ok_and(|(m, _)| !m.attachments.is_empty()))
        as u64;
    assert!(fits > blobs[0].len() as u64, "{fits}");
    let (short, _) = read(&whole, fits - 1).unwrap();
    assert!(short.attachments.is_empty() && short.notes.len() == 1);
    // It is a compound file with the outer file's names of named
    // properties, and reads as a message: its date is found behind a header
    // of 32 bytes.
    let standalone = cfb::CompoundFile::open(Cursor::new(&blobs[0])).unwrap();
    assert!(standalone.is_stream("/__nameid_version1.0/__substg1.0_00020102"));
    assert_eq!(standalone.version(), cfb::Version::V3);
    let (inner, inner_blobs) = read(&blobs[0], GIB).unwrap();
    assert_eq!(inner.subject.as_deref(), Some("the plan"));
    assert_eq!(
        inner.fields,
        [
            "From: Carl Example",
            "To: Ann Example",
            "Date: 2026-11-17T09:00:00Z"
        ]
    );
    assert_eq!(inner.body, "As discussed.");
    assert_eq!(inner.attachments[0].name, "plan.txt");
    assert_eq!(inner_blobs, [b"step one".to_vec()]);
}

/// The attachment's storage is found whatever case the file spells its
/// name in (a compound file's names compare without case), and it is
/// copied by the file's own spelling.
#[test]
fn an_attached_message_is_found_by_a_name_in_lower_case() {
    let inner = "/__attach_version1.0_#00000000/__substg1.0_3701000d";
    let at = |rest: &str| -> &'static str { format!("{inner}/{rest}").leak() };
    let mut streams = plain();
    streams.extend([
        (at("__properties_version1.0"), properties(24, &[])),
        (at("__substg1.0_0037001f"), wide("lower")),
        (at("__substg1.0_1000001f"), wide("Still read.")),
    ]);
    let (m, blobs) = read(&file(&streams), GIB).unwrap();
    assert_eq!(m.attachments[0].name, "lower.msg");
    let (inner, _) = read(&blobs[0], GIB).unwrap();
    assert_eq!(inner.subject.as_deref(), Some("lower"));
    assert_eq!(inner.body, "Still read.");
}

/// Storages nested deeper than the copy follows are a damaged file's: the
/// attachment is named, the budget it took is given back, and the next
/// one is read.
#[test]
fn storages_nested_past_the_copy_s_depth_are_named_and_cost_nothing() {
    let mut deep = "/__attach_version1.0_#00000000/__substg1.0_3701000D".to_string();
    for _ in 0..embed::MAX_COPY_DEPTH + 1 {
        deep.push_str("/d");
    }
    let mut streams = plain();
    streams.extend([
        (
            "/__attach_version1.0_#00000000/__substg1.0_3001001F",
            wide("Deep"),
        ),
        (
            "/__attach_version1.0_#00000000/__substg1.0_3701000D/big",
            vec![1; 9000],
        ),
        (format!("{deep}/x").leak() as &str, vec![1; 10]),
        (
            "/__attach_version1.0_#00000001/__substg1.0_3707001F",
            wide("after.bin"),
        ),
        (
            "/__attach_version1.0_#00000001/__substg1.0_37010102",
            vec![2; 9000],
        ),
    ]);
    // Room for the copy as far as it gets or for the file after it, not
    // for both.
    let (m, blobs) = read(&file(&streams), 20_000).unwrap();
    let names: Vec<&str> = m.attachments.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, ["after.bin"], "{:?}", m.notes);
    assert_eq!(blobs[0].len(), 9000);
    assert_eq!(m.notes.len(), 1, "{:?}", m.notes);
    assert!(
        m.notes[0].starts_with("1 attachment(s) could not be read") && m.notes[0].ends_with("Deep"),
        "{:?}",
        m.notes
    );
}

#[test]
fn an_embedded_object_comes_out_as_a_compound_file_and_a_link_is_named() {
    let mut streams = plain();
    streams.extend([
        (
            "/__attach_version1.0_#00000000/__properties_version1.0",
            properties(8, &[(METHOD, 6)]),
        ),
        (
            "/__attach_version1.0_#00000000/__substg1.0_3001001F",
            wide("Costs"),
        ),
        (
            "/__attach_version1.0_#00000000/__substg1.0_3701000D/Workbook",
            vec![9; 5000],
        ),
        (
            "/__attach_version1.0_#00000000/__substg1.0_3701000D/\u{5}SummaryInformation",
            vec![1; 40],
        ),
        // A file kept elsewhere: a name, no data.
        (
            "/__attach_version1.0_#00000001/__properties_version1.0",
            properties(8, &[(METHOD, 7)]),
        ),
        (
            "/__attach_version1.0_#00000001/__substg1.0_3707001F",
            wide("budget.xlsx"),
        ),
    ]);
    let (m, blobs) = read(&file(&streams), GIB).unwrap();
    assert_eq!(m.attachments.len(), 1, "{:?}", m.attachments);
    assert_eq!(m.attachments[0].name, "Costs");
    let mut object = cfb::CompoundFile::open(Cursor::new(&blobs[0])).unwrap();
    assert!(object.is_stream("/Workbook"));
    assert!(!object.exists("/__nameid_version1.0"));
    let mut book = Vec::new();
    std::io::Read::read_to_end(&mut object.open_stream("/Workbook").unwrap(), &mut book).unwrap();
    assert_eq!(book, vec![9; 5000]);
    assert_eq!(m.notes.len(), 1, "{:?}", m.notes);
    assert!(
        m.notes[0].starts_with("1 attachment(s) are links") && m.notes[0].ends_with("budget.xlsx"),
        "{:?}",
        m.notes
    );
}

#[test]
fn what_passes_the_budget_is_named_and_left_or_fails_the_message() {
    let mut streams = plain();
    for (i, size) in [(0, 2_000), (1, 60_000), (2, 3_000)] {
        streams.push((
            format!("/__attach_version1.0_#0000000{i}/__substg1.0_3707001F").leak(),
            wide(&format!("file{i}.bin")),
        ));
        streams.push((
            format!("/__attach_version1.0_#0000000{i}/__substg1.0_37010102").leak(),
            vec![i; size],
        ));
    }
    let bytes = file(&streams);
    let (m, blobs) = read(&bytes, 20_000).unwrap();
    let names: Vec<&str> = m.attachments.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, ["file0.bin", "file2.bin"]);
    assert_eq!(
        blobs.iter().map(Vec::len).collect::<Vec<_>>(),
        [2_000, 3_000]
    );
    assert_eq!(m.notes.len(), 1, "{:?}", m.notes);
    assert!(
        m.notes[0].starts_with("1 attachment(s) were not read")
            && m.notes[0].ends_with("file1.bin"),
        "{:?}",
        m.notes
    );
    // An attached message is counted like a file.
    let (m, blobs) = read(&with_attached_message(), 700).unwrap();
    assert!(m.attachments.is_empty() && blobs.is_empty());
    assert!(m.notes[0].ends_with("Fwd: the plan.msg"), "{:?}", m.notes);
    // Not even the message's own text fits: its failure.
    assert_eq!(
        read(&bytes, 50),
        Err(Failure::OverBudget {
            what: "the Outlook message's own text".to_string()
        })
    );
}

#[test]
fn a_signed_message_gives_its_attachments_without_its_signature() {
    let mime = "Content-Type: multipart/signed; protocol=\"application/pkcs7-signature\"; \
        micalg=sha-256; boundary=\"s\"\r\n\r\n\
        --s\r\nContent-Type: multipart/mixed; boundary=\"m\"\r\n\r\n\
        --m\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nSigned text.\r\n\
        --m\r\nContent-Type: text/plain; name=\"notes.txt\"\r\n\
        Content-Disposition: attachment; filename=\"notes.txt\"\r\n\r\nthe notes\r\n\
        --m--\r\n\
        --s\r\nContent-Type: application/pkcs7-signature; name=\"smime.p7s\"\r\n\
        Content-Transfer-Encoding: base64\r\n\
        Content-Disposition: attachment; filename=\"smime.p7s\"\r\n\r\nMIIB\r\n\
        --s--\r\n";
    let mut streams = plain();
    streams[1] = (
        "/__substg1.0_001A001F",
        wide("IPM.Note.SMIME.MultipartSigned"),
    );
    streams.extend([
        (
            "/__attach_version1.0_#00000000/__substg1.0_3707001F",
            wide("smime.p7m"),
        ),
        (
            "/__attach_version1.0_#00000000/__substg1.0_370E001F",
            wide("multipart/signed"),
        ),
        (
            "/__attach_version1.0_#00000000/__substg1.0_37010102",
            mime.as_bytes().to_vec(),
        ),
    ]);
    let (m, blobs) = read(&file(&streams), GIB).unwrap();
    // The message's own text body stays.
    assert!(m.body.starts_with("Hallo Bob"), "{}", m.body);
    let names: Vec<&str> = m.attachments.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, ["notes.txt"]);
    assert_eq!(blobs, [b"the notes".to_vec()]);
    // Without a text body of its own, the signed one.
    let without: Vec<_> = streams
        .iter()
        .filter(|(p, _)| !p.contains("1000"))
        .cloned()
        .collect();
    let (m, _) = read(&file(&without), GIB).unwrap();
    assert_eq!(m.body.trim(), "Signed text.");
    assert!(m.plain);
    // In a message that is not signed, such a part is a file like another.
    streams[1] = ("/__substg1.0_001A001F", wide("IPM.Note"));
    let (m, _) = read(&file(&streams), GIB).unwrap();
    assert_eq!(m.attachments[0].name, "smime.p7m");
}

#[test]
fn another_outlook_item_says_what_of_it_is_not_read() {
    let mut streams = plain();
    streams[1] = (
        "/__substg1.0_001A001F",
        wide("IPM.Schedule.Meeting.Request"),
    );
    let (m, _) = read(&file(&streams), GIB).unwrap();
    assert_eq!(m.subject.as_deref(), Some("Grüße"));
    assert_eq!(
        m.notes,
        [
            "the file is an appointment or a meeting request saved from Outlook \
          (IPM.Schedule.Meeting.Request): its subject, people and text were read; its time and \
          place are not read yet"
        ]
    );
    assert_eq!(other_item("IPM.Note"), None);
    assert_eq!(other_item("IPM.Contacts"), None);
    assert_eq!(other_item("ipm.contact").map(|i| i.0), Some("a contact"));
}

#[test]
fn a_picture_is_told_by_its_type_or_where_that_says_nothing_by_its_name() {
    assert!(picture(Some("image/png"), None));
    assert!(picture(Some("application/octet-stream"), Some("Logo.PNG")));
    assert!(picture(None, Some("scan.tiff")));
    assert!(!picture(Some("application/pdf"), Some("scan.png")));
    assert!(!picture(None, Some("notes.txt")) && !picture(None, None));
}

#[test]
fn a_file_that_is_no_message_is_refused_by_name() {
    for (bytes, why) in [
        (b"not a compound file".to_vec(), "could not be opened"),
        (
            file(&[("/Workbook", vec![1; 10])]),
            "it has no message properties",
        ),
    ] {
        let Err(Failure::Unreadable(said)) = read(&bytes, GIB) else {
            panic!("read");
        };
        assert!(said.contains(why), "{said}");
    }
}

#[test]
fn times_outside_what_a_date_can_be_are_left_out() {
    assert_eq!(time(SENT as i64).as_deref(), Some("2026-11-17T09:00:00Z"));
    assert_eq!(time(0), None);
    assert_eq!(time(-5), None);
    assert_eq!(time(i64::MAX), None);
    // Sent is missing or no date: received.
    let mut streams = plain();
    streams[0] = (
        "/__properties_version1.0",
        properties(32, &[(TIME_SENT, 0), (0x0E06_0040, SENT + 600_000_000)]),
    );
    let (m, _) = read(&file(&streams), GIB).unwrap();
    assert_eq!(m.fields[2], "Date: 2026-11-17T09:01:00Z");
}

/// A compound file's directory says where a stream starts and how long it
/// is, and nothing stops several entries from naming the same sectors:
/// here three attachments are one stream's bytes. Each is counted as it is
/// read, so what a message's attachments come to is bounded by the budget
/// where the file's size does not bound it.
#[test]
fn bytes_the_directory_names_more_than_once_count_each_time() {
    let mut streams = plain();
    for i in 0..3u8 {
        streams.push((
            format!("/__attach_version1.0_#0000000{i}/__substg1.0_3707001F").leak(),
            wide(&format!("file{i}.bin")),
        ));
        // Long enough to lie in sectors of its own.
        streams.push((
            format!("/__attach_version1.0_#0000000{i}/__substg1.0_37010102").leak(),
            vec![i + 1; 8192],
        ));
    }
    let mut bytes = file(&streams);
    // The directory's entries are 128 bytes each: a name in UTF-16, its
    // length at 64, the type at 66 (2: a stream), where the stream starts
    // at 116 and its length at 120.
    let name = wide("__substg1.0_37010102");
    let entries: Vec<usize> = (0..bytes.len() / 128)
        .map(|i| i * 128)
        .filter(|at| bytes[*at..].starts_with(&name) && bytes[at + 66] == 2)
        .filter(|at| bytes[at + 120..at + 128] == 8192u64.to_le_bytes())
        .collect();
    assert_eq!(entries.len(), 3, "the three attachments' data streams");
    let first: Vec<u8> = bytes[entries[0] + 116..entries[0] + 120].to_vec();
    for at in &entries[1..] {
        bytes[at + 116..at + 120].copy_from_slice(&first);
    }
    let (m, blobs) = read(&bytes, GIB).unwrap();
    assert_eq!(m.attachments.len(), 3, "{:?}", m.notes);
    assert!(blobs.iter().all(|b| b.len() == 8192 && b == &blobs[0]));
    // Two of them fit 20,000 bytes with the message's own text; the third
    // is named and left.
    let (m, blobs) = read(&bytes, 20_000).unwrap();
    assert_eq!(blobs.len(), 2);
    assert_eq!(m.notes.len(), 1, "{:?}", m.notes);
    assert!(
        m.notes[0].starts_with("1 attachment(s) were not read"),
        "{:?}",
        m.notes
    );
}
