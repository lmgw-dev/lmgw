//! Outlook messages (`.msg`, document-conversion design §14 "Outlook
//! .msg") over HTTP: on the native route, on the docling-serve route as its
//! clients send a file, and dragged into the Chat and a knowledge base. The
//! message is built here stream by stream ([MS-OXMSG]); lmgw's reader, found
//! beside the tests, reads it.

use std::io::Write as _;

use serde_json::{json, Value};

use crate::chat_attach_kinds::{chat_mock, docx, setup, stt_mock};
use crate::common::Gw;
use crate::documents_media::path_with_reader;

/// An Outlook message from Ann to Bob, sent 2026-11-17 09:00 UTC, with
/// `files` attached by name.
fn outlook_msg(subject: &str, body: &str, files: &[(&str, &[u8])]) -> Vec<u8> {
    let wide = |s: &str| -> Vec<u8> { s.encode_utf16().flat_map(u16::to_le_bytes).collect() };
    // A properties stream: its header, then one entry (tag, flags, value).
    let properties = |header: usize, tag: u32, value: u64| -> Vec<u8> {
        let mut p = vec![0u8; header];
        p.extend_from_slice(&tag.to_le_bytes());
        p.extend_from_slice(&6u32.to_le_bytes());
        p.extend_from_slice(&value.to_le_bytes());
        p
    };
    let mut streams: Vec<(String, Vec<u8>)> = vec![
        (
            "__properties_version1.0".into(),
            properties(32, 0x0039_0040, 134_393_796_000_000_000),
        ),
        ("__substg1.0_001A001F".into(), wide("IPM.Note")),
        ("__substg1.0_0037001F".into(), wide(subject)),
        ("__substg1.0_0042001F".into(), wide("Ann Example")),
        ("__substg1.0_0065001F".into(), wide("ann@example.com")),
        ("__substg1.0_1000001F".into(), wide(body)),
        (
            "__recip_version1.0_#00000000/__properties_version1.0".into(),
            properties(8, 0x0C15_0003, 1),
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
    for (i, (name, data)) in files.iter().enumerate() {
        let at = format!("__attach_version1.0_#{i:08X}");
        streams.push((format!("{at}/__substg1.0_3707001F"), wide(name)));
        streams.push((format!("{at}/__substg1.0_37010102"), data.to_vec()));
    }
    let mut file = cfb::CompoundFile::create(std::io::Cursor::new(Vec::new())).unwrap();
    for (path, data) in &streams {
        let path = std::path::Path::new("/").join(path);
        file.create_storage_all(path.parent().unwrap()).unwrap();
        file.create_stream(&path).unwrap().write_all(data).unwrap();
    }
    file.flush().unwrap();
    file.into_inner().into_inner()
}

fn part(name: &str, bytes: Vec<u8>) -> reqwest::multipart::Part {
    reqwest::multipart::Part::bytes(bytes).file_name(name.to_string())
}

/// A gateway that finds lmgw's reader beside the tests.
async fn gateway() -> Gw {
    let (chat, stt) = (chat_mock().await, stt_mock("never used").await);
    let (state, gw) = setup(&chat, &stt).await;
    state.doc_tools.set_search_path(path_with_reader());
    gw
}

fn example() -> Vec<u8> {
    outlook_msg(
        "Quarterly numbers",
        "Hello Bob,\r\n\r\nthe numbers are attached.\r\n",
        &[
            ("numbers.docx", &docx("Revenue rose by a tenth")),
            ("notes.txt", b"A short note."),
        ],
    )
}

#[tokio::test]
async fn the_native_route_reads_an_outlook_message_with_its_attachments() {
    let gw = gateway().await;
    // Its name says nothing: it is told by its bytes.
    let form = reqwest::multipart::Form::new().part("file", part("dragged", example()));
    let r = gw
        .client()
        .post(format!("{gw}/v1/documents/convert"))
        .multipart(form)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let v: Value = r.json().await.unwrap();
    let d = &v["documents"][0];
    assert_eq!(d["status"], "converted", "{v}");
    assert_eq!(d["format"], "msg", "{v}");
    assert_eq!(d["parts"], 3, "{v}");
    let md = d["content"].as_str().unwrap();
    assert!(
        md.starts_with(
            "# Quarterly numbers\n\nFrom: Ann Example <ann@example.com>\nTo: Bob Example \
             <bob@example.com>\nDate: 2026-11-17T09:00:00Z\n\nHello Bob,"
        ),
        "{md}"
    );
    assert!(
        md.contains("## Attachment: numbers.docx") && md.contains("Revenue rose by a tenth"),
        "{md}"
    );
    assert!(
        md.contains("## Attachment: notes.txt") && md.contains("A short note."),
        "{md}"
    );
    let tools: Vec<&str> = v["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["id"].as_str())
        .collect();
    assert!(tools.contains(&"reader"), "{v}");
}

#[tokio::test]
async fn a_docling_client_gets_the_message_and_from_formats_names_it_email() {
    let gw = gateway().await;
    let post = |from: Option<&'static str>| {
        let mut form = reqwest::multipart::Form::new()
            .part("files", part("Quarterly numbers.msg", example()))
            .text("to_formats", "md");
        if let Some(from) = from {
            form = form.text("from_formats", from);
        }
        gw.client()
            .post(format!("{gw}/v1/convert/file"))
            .multipart(form)
            .send()
    };
    // As docling-serve's clients send a file, no format named.
    let r = post(None).await.unwrap();
    assert_eq!(r.status().as_u16(), 200);
    assert_eq!(
        r.headers()["x-lmgw-documents"],
        "converted=1, partial=0, failed=0, skipped=0"
    );
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["status"], "success", "{v}");
    assert_eq!(v["document"]["filename"], "Quarterly numbers.msg");
    let md = v["document"]["md_content"].as_str().unwrap();
    assert!(
        md.starts_with("# Quarterly numbers\n\nFrom: Ann Example"),
        "{md}"
    );
    assert!(md.contains("Revenue rose by a tenth"), "{md}");
    // docling's name for it is `email`, as for an .eml.
    let r = post(Some("email")).await.unwrap();
    assert_eq!(
        r.headers()["x-lmgw-documents"],
        "converted=1, partial=0, failed=0, skipped=0"
    );
    // A list without it skips the file, as docling does.
    let r = post(Some("pdf")).await.unwrap();
    assert_eq!(
        r.headers()["x-lmgw-documents"],
        "converted=0, partial=0, failed=0, skipped=1"
    );
}

/// Dragged out of Outlook into the Chat, and uploaded to a knowledge base:
/// read through the conversion's table, where both refused it as an old
/// Office file before.
#[tokio::test]
async fn chat_and_knowledge_bases_read_an_outlook_message_through_the_table() {
    let (chat, stt) = (chat_mock().await, stt_mock("never used").await);
    let (state, gw) = setup(&chat, &stt).await;
    state.doc_tools.set_search_path(path_with_reader());
    let msg = example();
    let tid = crate::chat_attach_kinds::new_thread(&gw, "plain", false).await;
    let r = crate::chat_attach_kinds::upload(&gw, tid, "Quarterly numbers.msg", msg.clone()).await;
    assert_eq!(r.status(), 200);
    let a: Value = r.json().await.unwrap();
    assert_eq!(a["kind"], "office", "{a}");
    assert_eq!(a["meta"]["format"], "msg", "{a}");
    let text = gw
        .client()
        .get(format!("{gw}/chat/api/attachments/{}/text", a["id"]))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(text.contains("# Quarterly numbers"), "{text}");
    assert!(text.contains("Revenue rose by a tenth"), "{text}");
    // The model gets it as the file's text.
    let sent = crate::chat_attach_kinds::send(&gw, tid, &[a["id"].as_i64().unwrap()]).await;
    assert_eq!(sent.0, 200, "{sent:?}");
    let t = crate::chat_attach_kinds::texts(&crate::chat_attach_kinds::last_parts(&chat).await);
    assert!(t.contains("the numbers are attached."), "{t}");

    let mock = wiremock::MockServer::start().await;
    crate::knowledge::mount(&mock).await;
    let state = crate::knowledge::setup(&mock).await;
    state.doc_tools.set_search_path(path_with_reader());
    let gw = crate::common::serve(state.clone()).await;
    let id = crate::knowledge::ingested(
        &state,
        &gw,
        json!({"name": "Mail", "embed_alias": "embed-model"}),
        &[("Quarterly numbers.msg", msg)],
    )
    .await;
    let (_, d) = crate::knowledge::get(&gw, &format!("/api/knowledge/bases/{id}")).await;
    let f = &d["files"][0];
    assert_eq!(f["status"], "ready", "{d}");
    assert_eq!(f["kind"], "office", "{f}");
    assert!(f["chunk_count"].as_i64().unwrap() > 0, "{f}");
    crate::knowledge::cleanup(&state);
}
