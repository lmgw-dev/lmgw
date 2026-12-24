//! Outlook messages (`.msg`) through the conversion: read by lmgw's reader
//! executable like an e-mail, their attachments through the table. Each
//! test runs the real reader as a child.

use std::io::Write as _;

use super::*;

/// One attachment of [`outlook_msg`].
enum MsgPart<'a> {
    /// A file, by its name.
    File(&'a str, &'a [u8]),
    /// A message attached to the message, shown by `name`: the streams
    /// [`outlook_msg_streams`] gives for it with `top` false.
    Message(&'a str, Vec<(String, Vec<u8>)>),
}

/// The streams of an Outlook message from Ann to Bob ([MS-OXMSG]), each
/// with its path in the message's storage: the properties stream (its
/// header 32 bytes in a file's own message, `top`, and 24 in an attached
/// one), the text properties as UTF-16LE, a recipient and the attachments.
fn outlook_msg_streams(
    subject: &str,
    body: &str,
    parts: &[MsgPart<'_>],
    top: bool,
) -> Vec<(String, Vec<u8>)> {
    let wide = |s: &str| -> Vec<u8> { s.encode_utf16().flat_map(u16::to_le_bytes).collect() };
    // One entry: a tag, flags, a value. PidTagClientSubmitTime as
    // 2026-11-17 09:00:00 UTC; a recipient's type (To); an attachment's
    // method (5: a message in a storage).
    let entry = |tag: u32, value: u64| -> Vec<u8> {
        let mut e = tag.to_le_bytes().to_vec();
        e.extend_from_slice(&6u32.to_le_bytes());
        e.extend_from_slice(&value.to_le_bytes());
        e
    };
    let mut head = vec![0u8; if top { 32 } else { 24 }];
    head.extend(entry(0x0039_0040, 134_393_796_000_000_000));
    let mut to = vec![0u8; 8];
    to.extend(entry(0x0C15_0003, 1));
    let mut out: Vec<(String, Vec<u8>)> = vec![
        ("__properties_version1.0".into(), head),
        ("__substg1.0_001A001F".into(), wide("IPM.Note")),
        ("__substg1.0_0037001F".into(), wide(subject)),
        ("__substg1.0_0042001F".into(), wide("Ann Example")),
        ("__substg1.0_0065001F".into(), wide("ann@example.com")),
        ("__substg1.0_1000001F".into(), wide(body)),
        (
            "__recip_version1.0_#00000000/__properties_version1.0".into(),
            to,
        ),
        (
            "__recip_version1.0_#00000000/__substg1.0_3001001F".into(),
            wide("Bob Example"),
        ),
        (
            "__recip_version1.0_#00000000/__substg1.0_39FE001F".into(),
            wide("bob@example.com"),
        ),
    ];
    for (i, part) in parts.iter().enumerate() {
        let at = format!("__attach_version1.0_#{i:08X}");
        match part {
            MsgPart::File(name, data) => {
                out.push((format!("{at}/__substg1.0_3707001F"), wide(name)));
                out.push((format!("{at}/__substg1.0_37010102"), data.to_vec()));
            }
            MsgPart::Message(name, streams) => {
                let mut props = vec![0u8; 8];
                props.extend(entry(0x3705_0003, 5));
                out.push((format!("{at}/__properties_version1.0"), props));
                out.push((format!("{at}/__substg1.0_3001001F"), wide(name)));
                for (path, data) in streams {
                    out.push((format!("{at}/__substg1.0_3701000D/{path}"), data.clone()));
                }
            }
        }
    }
    out
}

/// An OLE2 compound file of `streams` (path, content); the storages a path
/// names are made as they come.
fn compound_file(streams: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut file = cfb::CompoundFile::create(std::io::Cursor::new(Vec::new())).unwrap();
    for (path, data) in streams {
        let path = std::path::Path::new("/").join(path);
        file.create_storage_all(path.parent().unwrap()).unwrap();
        file.create_stream(&path).unwrap().write_all(data).unwrap();
    }
    file.flush().unwrap();
    file.into_inner().into_inner()
}

/// An Outlook message (`.msg`) from Ann to Bob with `parts` attached.
fn outlook_msg(subject: &str, body: &str, parts: &[MsgPart<'_>]) -> Vec<u8> {
    compound_file(&outlook_msg_streams(subject, body, parts, true))
}

fn named(name: &str, bytes: Vec<u8>) -> Input {
    Input {
        index: 0,
        name: name.into(),
        bytes: Ok(Bytes::from(bytes)),
    }
}

#[tokio::test]
async fn an_outlook_message_shows_its_fields_and_reads_its_attachments_through_the_table() {
    let none = reader_only().await;
    let docx = test_files::docx(&["Attached Word text"]);
    let eml = "From: c@example.com\r\nTo: d@example.com\r\nSubject: Inner mail\r\n\r\n\
               Forwarded as a file\r\n";
    let attached = outlook_msg_streams(
        "The plan",
        "As discussed.\r\n",
        &[MsgPart::File("steps.txt", b"step one")],
        false,
    );
    let msg = outlook_msg(
        "Example",
        "See the files.\r\n",
        &[
            MsgPart::File("notes.docx", &docx),
            MsgPart::File("blob.bin", &[0, 159, 146, 150, 0, 1]),
            MsgPart::Message("Fwd: The plan", attached),
            MsgPart::File("fwd.eml", eml.as_bytes()),
        ],
    );
    // By its bytes, whatever it is called.
    let d = convert(
        named("dragged.bin", msg.clone()),
        &plan_of(Default::default()),
        &none,
    )
    .await;
    assert_eq!(d.tool, Some(ToolId::Reader));
    let d = d.doc;
    assert_eq!(d.format.as_deref(), Some("msg"), "{d:?}");
    // The binary attachment is named, the rest read.
    assert_eq!(d.status, DocStatus::Partial, "{d:?}");
    let md = d.content.unwrap();
    assert!(
        md.starts_with(
            "# Example\n\nFrom: Ann Example <ann@example.com>\nTo: Bob Example \
             <bob@example.com>\nDate: 2026-11-17T09:00:00Z\n\nSee the files."
        ),
        "{md}"
    );
    assert!(
        md.contains("## Attachment: notes.docx") && md.contains("Attached Word text"),
        "{md}"
    );
    // The attached message is a message again, with its own attachment.
    let at = md.find("## Attachment: Fwd: The plan.msg").expect(&md);
    let inner = &md[at..];
    assert!(
        inner.contains("# The plan\n\nFrom: Ann Example") && inner.contains("As discussed."),
        "{md}"
    );
    assert!(
        inner.contains("## Attachment: steps.txt") && inner.contains("step one"),
        "{md}"
    );
    // An `.eml` in a `.msg` is read by the e-mail reader.
    assert!(
        md.contains("## Attachment: fwd.eml") && md.contains("Forwarded as a file"),
        "{md}"
    );
    let w = d
        .warnings
        .iter()
        .find(|w| w.message.contains("blob.bin"))
        .expect("the unreadable attachment is named");
    assert_eq!(w.code, WarningCode::PartFailed);
    assert_eq!(
        d.parts, 5,
        "the message, the docx, the attached message, its text file and the e-mail"
    );
    assert_eq!(d.stats.parts_by_source.native, 5);

    // json: the message's fields and text as blocks, each attachment's
    // parts under its name.
    let p = plan_of(ConvertOptions {
        output: Output::Json,
        ..Default::default()
    });
    let d = convert(named("dragged.msg", msg), &p, &none).await.doc;
    let s = serde_json::to_value(d.structure.unwrap()).unwrap();
    assert_eq!(s[0]["blocks"][0]["kind"], "heading");
    assert_eq!(s[0]["blocks"][0]["text"], "Example");
    let names: Vec<&str> = s
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["name"].as_str())
        .collect();
    assert_eq!(
        names,
        [
            "notes.docx",
            "Fwd: The plan.msg",
            "Fwd: The plan.msg",
            "fwd.eml"
        ]
    );
}

/// Messages attached to messages are read `MAX_ATTACHMENT_DEPTH` deep, a
/// `.msg`'s like an `.eml`'s; what is deeper is named.
#[tokio::test]
async fn messages_attached_deeper_than_the_bound_are_named_not_read() {
    let none = reader_only().await;
    let mut inner = outlook_msg_streams(
        "Level 5",
        "deepest",
        &[MsgPart::File("secret.txt", b"too deep")],
        false,
    );
    for level in (2..5).rev() {
        inner = outlook_msg_streams(
            &format!("Level {level}"),
            &format!("body {level}"),
            &[MsgPart::Message(&format!("Level {}", level + 1), inner)],
            false,
        );
    }
    let msg = outlook_msg("Level 1", "body 1", &[MsgPart::Message("Level 2", inner)]);
    let d = convert(
        named("nested.msg", msg),
        &plan_of(Default::default()),
        &none,
    )
    .await
    .doc;
    assert_eq!(d.status, DocStatus::Partial, "{d:?}");
    let md = d.content.unwrap();
    for read in ["body 1", "body 2", "body 3", "body 4"] {
        assert!(md.contains(read), "{read}: {md}");
    }
    assert!(!md.contains("deepest") && !md.contains("too deep"), "{md}");
    let w = d
        .warnings
        .iter()
        .find(|w| w.message.contains("MAX_ATTACHMENT_DEPTH"))
        .expect("the message too deep is named");
    assert!(w.message.contains("Level 5.msg"), "{}", w.message);
}

/// A message cut short is a compound file nothing can open: its directory
/// is gone, so it is not told apart from any other damaged OLE2 file and
/// keeps that refusal. Without the reader the format names it as missing,
/// never read in the gateway.
#[tokio::test]
async fn a_message_cut_short_and_a_missing_reader_fail_by_name() {
    let none = reader_only().await;
    let whole = outlook_msg("Example", "Text.", &[]);
    let cut = whole[..whole.len() / 2].to_vec();
    let d = convert(named("cut.msg", cut), &plan_of(Default::default()), &none)
        .await
        .doc;
    assert_eq!(d.status, DocStatus::Failed, "{d:?}");
    let e = d.error.unwrap();
    assert_eq!(e.code, ErrorCode::NoReader, "{e:?}");
    assert!(e.message.contains("legacy binary Office file"), "{e:?}");
    assert_eq!(d.format, None);

    let d = convert(
        named("mail.msg", whole),
        &plan_of(Default::default()),
        &ToolFacts::all_missing(),
    )
    .await
    .doc;
    assert_eq!(d.status, DocStatus::Failed);
    assert_eq!(d.format.as_deref(), Some("msg"));
    let e = d.error.unwrap();
    assert_eq!(e.code, ErrorCode::ToolMissing, "{e:?}");
    assert_eq!(e.tool.as_deref(), Some("reader"));
    assert!(
        e.message.contains("lmgw's document reader"),
        "{}",
        e.message
    );
}

#[test]
fn a_message_s_reader_may_take_twice_the_file_and_never_more_than_an_archive() {
    use super::super::more::{msg_budget, MSG_BUDGET_SLACK_BYTES};
    use crate::extract::office::MAX_UNCOMPRESSED_BYTES;
    assert_eq!(msg_budget(0), MSG_BUDGET_SLACK_BYTES);
    assert_eq!(msg_budget(8704), 2 * 8704 + (1 << 20));
    assert_eq!(msg_budget(64 << 20), (128 << 20) + (1 << 20));
    assert_eq!(msg_budget(1 << 30), MAX_UNCOMPRESSED_BYTES);
    assert_eq!(msg_budget(u64::MAX), MAX_UNCOMPRESSED_BYTES);
}
