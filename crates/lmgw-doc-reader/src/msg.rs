//! Outlook messages (`.msg`: what Outlook writes when a message is dragged
//! out of it or saved; document-conversion design §4.2, §5.2), read from
//! the compound file they are ([MS-OXMSG]) through `cfb`: what Outlook
//! shows of a message, and its attachments as bytes, which the gateway
//! reads through its capability table like files of their own. The answer
//! is an e-mail's ([`Mail`]), so the gateway treats the two alike.
//!
//! **Which fields.** As for an `.eml` ([`super::email`]): the subject (as
//! the heading), From, To, Cc and the date it was sent (else received), in
//! UTC, which is how the file keeps it. From is the person the message is
//! from (the one it was sent on behalf of, where that is someone else). A
//! person is a name and an address; an address is written only when it is
//! an internet one. Inside an Exchange organisation a message carries the
//! directory's own path for a person (`/O=…/OU=…/CN=…`) instead, which
//! Outlook never shows: such a person is their name alone. Bcc, the
//! transport headers and everything else stay out.
//!
//! **The body.** The text body; without one the HTML body (through
//! [`super::html`]: nothing is fetched, pictures are placeholders); without
//! that the RTF body ([`rtf`]), which mostly wraps one of the two. Text
//! that is not Unicode is decoded by the message's code page.
//!
//! **Attachments.** Each attachment's bytes with its name. A picture the
//! body shows (Outlook marks it hidden, or as placed in the HTML, or the
//! message's HTML cites its content id) is part of the body, not an
//! attachment. A message attached to the message, and
//! an OLE object placed in it, are storages inside the file: each is
//! written out as a compound file of its own ([`embed`]), so an attached
//! message is read like a `.msg` again. An attachment that is only a link
//! to a file elsewhere is named and left. A signed message (S/MIME, clear
//! signed) holds its whole content once more as one MIME attachment: its
//! attachments are taken out of that, and the signature is left out.
//!
//! **Bounds.** Everything read out of the file's streams, and every byte
//! of an attachment handed on, counts against the request's budget
//! ([`props`]): an attachment that no longer fits is named and left, and
//! the message keeps what did fit. At most [`MAX_ATTACHMENTS`] attachments
//! are read. The RTF body unpacks to at most [`MAX_RTF_BODY_BYTES`].
//!
//! Not yet: what other Outlook items keep beside their text (an
//! appointment's time and place, a contact's numbers, a task's dates),
//! said in a note where the file is one; a message that is encrypted or
//! signed without its text in the clear (its `smime.p7m` is an attachment
//! the gateway cannot read).

use std::collections::HashSet;
use std::io::Cursor;
use std::path::Path;

use lmgw_doc_reader::wire::{Attachment, Failure, Mail, MAX_HTML_DEPTH};

use super::{email, html};

mod embed;
mod props;
mod rtf;

use props::{Fixed, Gap, Source};

/// The most a message's RTF body may unpack to: 256 MiB, far more text
/// than a message holds (the format unpacks to at most 8.5 times the
/// stream). A longer one is named and not read.
pub const MAX_RTF_BODY_BYTES: usize = 256 << 20;

/// How many attachments of one message are read: 10,000, the bound an
/// `.eml`'s parts have (mail-parser's). Each is a file the gateway reads on
/// its own; the rest are counted in a note.
pub const MAX_ATTACHMENTS: usize = 10_000;

const RECIPIENT: &str = "__recip_version1.0_#";
const ATTACHMENT: &str = "__attach_version1.0_#";

// Property ids ([MS-OXPROPS]).
const MESSAGE_CLASS: u16 = 0x001A;
const SUBJECT: u16 = 0x0037;
const CLIENT_SUBMIT_TIME: u16 = 0x0039;
const SENT_REPRESENTING_NAME: u16 = 0x0042;
const SENT_REPRESENTING_ADDRESS: u16 = 0x0065;
const RECIPIENT_TYPE: u16 = 0x0C15;
const SENDER_NAME: u16 = 0x0C1A;
const SENDER_ADDRESS: u16 = 0x0C1F;
const DISPLAY_CC: u16 = 0x0E03;
const DISPLAY_TO: u16 = 0x0E04;
const DELIVERY_TIME: u16 = 0x0E06;
const BODY: u16 = 0x1000;
const RTF_COMPRESSED: u16 = 0x1009;
const HTML: u16 = 0x1013;
const DISPLAY_NAME: u16 = 0x3001;
const ADDRESS: u16 = 0x3003;
const ATTACH_DATA: u16 = 0x3701;
const ATTACH_FILENAME: u16 = 0x3704;
const ATTACH_METHOD: u16 = 0x3705;
const ATTACH_LONG_FILENAME: u16 = 0x3707;
const ATTACH_MIME_TAG: u16 = 0x370E;
const ATTACH_CONTENT_ID: u16 = 0x3712;
const ATTACH_FLAGS: u16 = 0x3714;
const SMTP_ADDRESS: u16 = 0x39FE;
const INTERNET_CODEPAGE: u16 = 0x3FDE;
const MESSAGE_CODEPAGE: u16 = 0x3FFD;
const SENDER_SMTP_ADDRESS: u16 = 0x5D01;
const SENT_REPRESENTING_SMTP_ADDRESS: u16 = 0x5D02;
const ATTACHMENT_HIDDEN: u16 = 0x7FFE;

/// `PidTagRecipientType`: To and Cc (3 is Bcc, which stays out).
const TO: i32 = 1;
const CC: i32 = 2;
/// `PidTagAttachMethod`: a message in a storage of the attachment's.
const EMBEDDED_MESSAGE: i32 = 5;
/// `PidTagAttachFlags`: the HTML body shows the attachment.
const SHOWN_IN_HTML: i32 = 4;

/// The content type an Outlook message is sent as.
const MSG_TYPE: &str = "application/vnd.ms-outlook";

fn unreadable(why: &str) -> Failure {
    Failure::Unreadable(why.to_string())
}

/// A gap in the message's own text: the file's failure.
fn own(gap: Gap) -> Failure {
    match gap {
        Gap::Over => Failure::OverBudget {
            what: "the Outlook message's own text".to_string(),
        },
        Gap::Broken => unreadable(
            "the file is an Outlook message whose compound file is damaged: a stream its \
             directory names could not be read",
        ),
    }
}

/// `text` on one line: every run of white space and control characters
/// one space. A name or a subject is written into a heading or a line of
/// fields, where a line break of its own would start another.
fn one_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for word in text.split(|c: char| c.is_whitespace() || c.is_control()) {
        if word.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

/// Whether `address` is an internet address, not a directory's path.
fn internet(address: &str) -> bool {
    address.contains('@') && !address.starts_with('/')
}

/// A person as a mail program writes one: `Name <address>`, or the one of
/// the two there is.
fn person(name: Option<String>, address: Option<String>) -> Option<String> {
    let address = address.filter(|a| internet(a));
    // Outlook names a person it knows by address alone `'a@example.com'`.
    let name = name
        .map(|n| n.trim_matches('\'').to_string())
        .filter(|n| !n.is_empty());
    match (name, address) {
        (Some(n), Some(a)) if !n.eq_ignore_ascii_case(&a) => Some(format!("{n} <{a}>")),
        (_, Some(a)) => Some(a),
        (Some(n), None) => Some(n),
        (None, None) => None,
    }
}

/// A time of the file (100-nanosecond steps since 1601-01-01 UTC) as an
/// RFC 3339 time in UTC; `None` outside the years 1970 to 9999.
fn time(steps: i64) -> Option<String> {
    const TO_1970_SECONDS: i64 = 11_644_473_600;
    let seconds = steps.div_euclid(10_000_000) - TO_1970_SECONDS;
    if !(0..253_402_300_800).contains(&seconds) {
        return None;
    }
    let at = chrono::DateTime::from_timestamp(seconds, 0)?;
    Some(at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
}

/// What an Outlook item that is no message keeps beside its text, which
/// is not read yet (module doc): the item in words, and what is missing.
fn other_item(class: &str) -> Option<(&'static str, &'static str)> {
    let class = class.to_ascii_uppercase();
    let is = |prefix: &str| class == prefix || class.starts_with(&format!("{prefix}."));
    Some(if is("IPM.APPOINTMENT") || is("IPM.SCHEDULE.MEETING") {
        ("an appointment or a meeting request", "its time and place")
    } else if is("IPM.CONTACT") {
        ("a contact", "its numbers and addresses")
    } else if is("IPM.DISTLIST") {
        ("a contact group", "its members")
    } else if is("IPM.TASK") || is("IPM.TASKREQUEST") {
        ("a task", "its dates and its status")
    } else if is("IPM.ACTIVITY") {
        ("a journal entry", "its time and its type")
    } else {
        return None;
    })
}

/// A message's HTML body as its markdown, or the note why not.
fn html_body(mail: &mut Mail, page: &str) {
    match html::markdown(page) {
        Ok(md) if md.too_deep.is_some() => mail.notes.push(format!(
            "the message's HTML body nests deeper than MAX_HTML_DEPTH ({MAX_HTML_DEPTH}) and \
             was not read"
        )),
        Ok(md) => mail.body = md.text,
        Err(_) => mail
            .notes
            .push("the message's HTML body could not be parsed".to_string()),
    }
}

/// The content ids `page` cites: what follows each `cid:` up to the end of
/// the address (a quote, a bracket, white space).
fn cited(page: &str) -> HashSet<String> {
    page.split("cid:")
        .skip(1)
        .filter_map(|rest| {
            let end = rest
                .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '>' | '<' | ')'))
                .unwrap_or(rest.len());
            (end > 0).then(|| rest[..end].to_string())
        })
        .collect()
}

/// Whether a content type (in lower case) is a picture's, or, where it
/// says nothing (none, or `application/octet-stream`), a name is.
fn picture(content_type: Option<&str>, name: Option<&str>) -> bool {
    match content_type {
        Some(t) if t.starts_with("image/") => return true,
        Some(t) if t != "application/octet-stream" => return false,
        _ => {}
    }
    let ext = name
        .and_then(|n| n.rsplit_once('.'))
        .map(|(_, e)| e.to_ascii_lowercase());
    matches!(
        ext.as_deref(),
        Some("png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "tif" | "tiff" | "emf" | "wmf")
    )
}

/// A signature of a signed message: left out of its attachments.
fn signature(content_type: &str) -> bool {
    let t = content_type.to_ascii_lowercase();
    t == "application/pkcs7-signature" || t == "application/x-pkcs7-signature"
}

/// The message being read, and what is collected of it.
struct Reading<'a> {
    src: Source<'a>,
    /// The code pages of text that is not Unicode, most likely first.
    pages: Vec<u16>,
    mail: Mail,
    blobs: Vec<Vec<u8>>,
    /// The content ids the message's HTML cites (`cid:…`): the pictures it
    /// shows.
    cited: HashSet<String>,
    /// Attachments past the budget, damaged, and that are links.
    over: Vec<String>,
    damaged: Vec<String>,
    links: Vec<String>,
}

impl Reading<'_> {
    /// A text property of the object at `at`, on one line.
    fn line(&mut self, at: &Path, id: u16) -> Result<Option<String>, Gap> {
        let pages = self.pages.clone();
        Ok(self
            .src
            .text(at, id, &pages)?
            .map(|t| one_line(&t))
            .filter(|t| !t.is_empty()))
    }

    /// The first of the properties `ids` of the object at `at` that is an
    /// internet address.
    fn address(&mut self, at: &Path, ids: &[u16]) -> Result<Option<String>, Gap> {
        for id in ids {
            if let Some(a) = self.line(at, *id)?.filter(|a| internet(a)) {
                return Ok(Some(a));
            }
        }
        Ok(None)
    }

    /// Who the message is from (module doc).
    fn from(&mut self, root: &Path) -> Result<Option<String>, Gap> {
        let for_name = self.line(root, SENT_REPRESENTING_NAME)?;
        let for_address = self.address(
            root,
            &[SENT_REPRESENTING_SMTP_ADDRESS, SENT_REPRESENTING_ADDRESS],
        )?;
        let by_name = self.line(root, SENDER_NAME)?;
        let by_address = self.address(root, &[SENDER_SMTP_ADDRESS, SENDER_ADDRESS])?;
        Ok(match (for_name, for_address) {
            (None, None) => person(by_name, by_address),
            // One person, whose address is kept with the sender's fields.
            (name, None) if name == by_name => person(name, by_address),
            (name, address) => person(name, address),
        })
    }

    /// The To and the Cc lines, from the recipients the file lists, else
    /// from the names Outlook shows.
    fn recipients(&mut self, root: &Path) -> Result<(Option<String>, Option<String>), Gap> {
        let (mut to, mut cc) = (Vec::new(), Vec::new());
        let listed = self.src.numbered(root, RECIPIENT);
        for r in &listed {
            let kind = self
                .src
                .fixed(r, props::PART_HEADER)?
                .and_then(|f| f.int(RECIPIENT_TYPE))
                .map(|k| k & 0xF);
            let list = match kind {
                Some(TO) => &mut to,
                Some(CC) => &mut cc,
                _ => continue,
            };
            let name = self.line(r, DISPLAY_NAME)?;
            let address = self.address(r, &[SMTP_ADDRESS, ADDRESS])?;
            list.extend(person(name, address));
        }
        let joined = |list: Vec<String>| (!list.is_empty()).then(|| list.join(", "));
        if !listed.is_empty() {
            return Ok((joined(to), joined(cc)));
        }
        let mut shown = |id: u16| -> Result<Option<String>, Gap> {
            Ok(self.line(root, id)?.map(|names| {
                let names: Vec<&str> = names
                    .split(';')
                    .map(str::trim)
                    .filter(|n| !n.is_empty())
                    .collect();
                names.join(", ")
            }))
        };
        Ok((shown(DISPLAY_TO)?, shown(DISPLAY_CC)?))
    }

    /// The HTML body as text: bytes in the message's internet code page
    /// (else as a web page declares its own), or a text property.
    fn page(&mut self, root: &Path, top: &Fixed) -> Result<Option<String>, Gap> {
        if let Some(bytes) = self.src.binary(root, HTML)? {
            let declared = top
                .int(INTERNET_CODEPAGE)
                .and_then(|p| u16::try_from(p).ok())
                .and_then(codepage::to_encoding);
            let page = match declared {
                Some(enc) => enc.decode(&bytes).0.into_owned(),
                None => lmgw_doc_reader::charset::decode(&bytes),
            };
            return Ok(Some(page));
        }
        let pages = self.pages.clone();
        self.src.text(root, HTML, &pages)
    }

    /// The body (module doc).
    fn body(&mut self, root: &Path, top: &Fixed) -> Result<(), Gap> {
        let pages = self.pages.clone();
        if let Some(text) = self
            .src
            .text(root, BODY, &pages)?
            .filter(|t| !t.trim().is_empty())
        {
            self.mail.body = text;
            self.mail.plain = true;
            // The HTML beside it still says which pictures the message
            // shows; one that cannot be read says nothing.
            if let Ok(Some(page)) = self.page(root, top) {
                self.cited = cited(&page);
            }
            return Ok(());
        }
        if let Some(page) = self.page(root, top)?.filter(|p| !p.trim().is_empty()) {
            html_body(&mut self.mail, &page);
            self.cited = cited(&page);
            return Ok(());
        }
        let packed = self.src.binary(root, RTF_COMPRESSED)?;
        let Some(packed) = packed.filter(|p| !p.is_empty()) else {
            return Ok(());
        };
        let unpacked = match rtf::decompress(&packed, MAX_RTF_BODY_BYTES) {
            Ok(unpacked) => unpacked,
            Err(why) => {
                self.mail.notes.push(match why {
                    rtf::Packed::NotRtf => {
                        "the message's RTF body could not be unpacked".to_string()
                    }
                    rtf::Packed::TooLong => format!(
                        "the message's RTF body unpacks to more than MAX_RTF_BODY_BYTES ({}) \
                         and was not read",
                        MAX_RTF_BODY_BYTES
                    ),
                });
                return Ok(());
            }
        };
        match rtf::body(&unpacked) {
            rtf::Body::Html(page) => {
                html_body(&mut self.mail, &page);
                self.cited = cited(&page);
            }
            rtf::Body::Text(text) => {
                self.mail.body = text;
                self.mail.plain = true;
            }
        }
        Ok(())
    }

    fn keep(&mut self, name: String, content_type: String, data: Vec<u8>) {
        self.mail.attachments.push(Attachment {
            name,
            content_type,
            len: data.len() as u64,
        });
        self.blobs.push(data);
    }

    /// A signed message's content (one MIME entity): its attachments, and
    /// its body when the message has none of its own. `false` when `data`
    /// is no such entity.
    fn signed(&mut self, data: &[u8]) -> bool {
        let Ok((inner, blobs)) = email::read(data) else {
            return false;
        };
        if inner.body.trim().is_empty() && inner.attachments.is_empty() {
            return false;
        }
        if self.mail.body.trim().is_empty() {
            self.mail.body = inner.body;
            self.mail.plain = inner.plain;
        }
        self.mail.notes.extend(inner.notes);
        for (a, data) in inner.attachments.into_iter().zip(blobs) {
            if signature(&a.content_type) {
                continue;
            }
            // Taken out of bytes already counted, and held beside them.
            if self.src.budget.take(a.len) {
                self.keep(a.name, a.content_type, data);
            } else {
                self.over.push(a.name);
            }
        }
        true
    }

    /// The attachment in the storage `at`, the `count`th.
    fn attachment(&mut self, at: &Path, count: usize, signed: bool) {
        let mut name = format!("attachment {count}");
        match self.attachment_named(at, count, signed, &mut name) {
            Ok(()) => {}
            Err(Gap::Over) => self.over.push(name),
            Err(Gap::Broken) => self.damaged.push(name),
        }
    }

    /// [`Self::attachment`]; `name` is the attachment's as far as it was
    /// read when a gap ends it.
    fn attachment_named(
        &mut self,
        at: &Path,
        count: usize,
        signed: bool,
        name: &mut String,
    ) -> Result<(), Gap> {
        let fixed = self.src.fixed(at, props::PART_HEADER)?.unwrap_or_default();
        let file_name = match self.line(at, ATTACH_LONG_FILENAME)? {
            Some(n) => Some(n),
            None => self.line(at, ATTACH_FILENAME)?,
        };
        let shown_name = self.line(at, DISPLAY_NAME)?;
        let declared = self
            .line(at, ATTACH_MIME_TAG)?
            .map(|t| t.to_ascii_lowercase());
        let content_type = declared
            .clone()
            .unwrap_or_else(|| "application/octet-stream".to_string());
        if let Some(n) = file_name.clone().or_else(|| shown_name.clone()) {
            *name = n;
        } else {
            *name = format!("attachment {count} ({content_type})");
        }
        // A picture the body shows is part of the body.
        if picture(declared.as_deref(), file_name.as_deref()) {
            let placed = fixed.flag(ATTACHMENT_HIDDEN)
                || fixed
                    .int(ATTACH_FLAGS)
                    .is_some_and(|f| f & SHOWN_IN_HTML != 0);
            let id = self.line(at, ATTACH_CONTENT_ID)?;
            if placed || id.is_some_and(|id| self.cited.contains(&id)) {
                return Ok(());
            }
        }
        if let Some(data) = self.src.binary(at, ATTACH_DATA)? {
            if signed && content_type.starts_with("multipart/signed") && self.signed(&data) {
                return Ok(());
            }
            self.keep(name.clone(), content_type, data);
            return Ok(());
        }
        let storage = props::value_path(at, ATTACH_DATA, props::OBJECT);
        if !self.src.file.is_storage(&storage) {
            self.links.push(name.clone());
            return Ok(());
        }
        let message = fixed.int(ATTACH_METHOD) == Some(EMBEDDED_MESSAGE)
            || self.src.file.is_stream(storage.join(props::PROPERTIES));
        if message {
            // Named after its subject, as Outlook shows it.
            let subject = match shown_name {
                Some(n) => Some(n),
                None => self.line(&storage, SUBJECT)?,
            };
            *name = subject.unwrap_or_else(|| format!("attached message {count}"));
            if !name.to_ascii_lowercase().ends_with(".msg") {
                name.push_str(".msg");
            }
        }
        let data = embed::standalone(&mut self.src, &storage, message)?;
        let content_type = if message {
            MSG_TYPE.to_string()
        } else {
            content_type
        };
        self.keep(name.clone(), content_type, data);
        Ok(())
    }
}

/// `names` as a note's list.
fn listed(count: usize, what: &str, names: &[String]) -> String {
    format!("{count} attachment(s) {what}: {}", names.join(", "))
}

/// The message in `bytes` (module doc) and its attachments' bytes, in the
/// order of [`Mail::attachments`]; `budget` bounds what is read out of its
/// streams.
pub fn read(bytes: &[u8], budget: u64) -> Result<(Mail, Vec<Vec<u8>>), Failure> {
    let file = cfb::CompoundFile::open(Cursor::new(bytes)).map_err(|_| {
        unreadable(
            "the file is not a readable Outlook message: its compound file could not be opened",
        )
    })?;
    let mut r = Reading {
        src: Source {
            file,
            budget: props::Budget::new(budget),
        },
        pages: Vec::new(),
        mail: Mail::default(),
        blobs: Vec::new(),
        cited: HashSet::new(),
        over: Vec::new(),
        damaged: Vec::new(),
        links: Vec::new(),
    };
    let root = Path::new("/");
    let Some(top) = r.src.fixed(root, props::TOP_HEADER).map_err(own)? else {
        return Err(unreadable(
            "the file is not an Outlook message: it has no message properties",
        ));
    };
    r.pages = [MESSAGE_CODEPAGE, INTERNET_CODEPAGE]
        .into_iter()
        .filter_map(|id| u16::try_from(top.int(id)?).ok())
        .collect();
    r.mail.subject = r.line(root, SUBJECT).map_err(own)?;
    let from = r.from(root).map_err(own)?;
    let (to, cc) = r.recipients(root).map_err(own)?;
    let date = top
        .time(CLIENT_SUBMIT_TIME)
        .and_then(time)
        .or_else(|| top.time(DELIVERY_TIME).and_then(time));
    for (label, value) in [("From", from), ("To", to), ("Cc", cc), ("Date", date)] {
        if let Some(v) = value {
            r.mail.fields.push(format!("{label}: {v}"));
        }
    }
    r.body(root, &top).map_err(own)?;
    let class = r
        .line(root, MESSAGE_CLASS)
        .map_err(own)?
        .unwrap_or_default();
    if let Some((item, missing)) = other_item(&class) {
        r.mail.notes.push(format!(
            "the file is {item} saved from Outlook ({class}): its subject, people and text \
             were read; {missing} are not read yet"
        ));
    }
    let signed = class.to_ascii_uppercase().contains(".SMIME");
    let attachments = r.src.numbered(root, ATTACHMENT);
    for (i, at) in attachments.iter().take(MAX_ATTACHMENTS).enumerate() {
        r.attachment(at, i + 1, signed);
    }
    if attachments.len() > MAX_ATTACHMENTS {
        r.mail.notes.push(format!(
            "the message has more than MAX_ATTACHMENTS ({MAX_ATTACHMENTS}) attachments; the \
             other {} were not read",
            attachments.len() - MAX_ATTACHMENTS
        ));
    }
    if !r.over.is_empty() {
        r.mail.notes.push(listed(
            r.over.len(),
            "were not read, because the message's attachments together pass the bound on \
             what one file may unpack to",
            &r.over,
        ));
    }
    if !r.damaged.is_empty() {
        r.mail.notes.push(listed(
            r.damaged.len(),
            "could not be read out of the file, which is damaged there",
            &r.damaged,
        ));
    }
    if !r.links.is_empty() {
        r.mail.notes.push(listed(
            r.links.len(),
            "are links to files kept elsewhere, not files in the message, and were not read",
            &r.links,
        ));
    }
    Ok((r.mail, r.blobs))
}

#[cfg(test)]
mod tests;
