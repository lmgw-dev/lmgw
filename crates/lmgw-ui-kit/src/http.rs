//! JSON client for the gateway's HTTP planes.
//!
//! Paths are given as the gateway serves them; [`configure`] sets, once at
//! boot, the prefix put before every request (lmgw's own dashboard is served
//! from the root, so it sets none) and the hook run on a `401 session_required`.
//!
//! Every request can go through a transport its host hands the page
//! ([`transport`]): the free functions here are the browser's `fetch`
//! ([`Http::fetch`]); a page that may run in another host (the Chat) takes
//! the [`Http`] from context ([`use_http`]) and calls the same helpers on it.

pub mod bytes;
pub mod fake;
mod fetch;
mod reach;
mod session;
pub mod sse;
pub mod transport;

pub use bytes::file_of;
pub use fetch::blob_bytes;
pub use reach::{on_reachability, Reach};
pub use session::{session_resumed, sign_in_in_place, stale as stale_session_error};
pub use transport::{
    use_http, Body, ByteStream, Http, Method, Payload, Read, Request, Response, Transport,
};

use lmgw_api_types::ApiError;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use std::fmt;
use std::sync::OnceLock;

/// What a host sets once at boot.
#[derive(Clone, Default)]
pub struct Config {
    /// Put before every path (`""` for a page served from the gateway's root).
    pub base: String,
    /// Run when the gateway answers `401 session_required`.
    pub on_unauthorized: Option<fn()>,
}

static CONFIG: OnceLock<Config> = OnceLock::new();

/// Set the client's base and unauthorized hook. Call once, before the first
/// request; a second call is ignored (the first wins).
pub fn configure(config: Config) {
    let _ = CONFIG.set(config);
}

fn config() -> &'static Config {
    CONFIG.get_or_init(Config::default)
}

fn url(path: String) -> String {
    format!("{}{path}", config().base)
}

#[derive(Debug, Clone)]
pub enum Error {
    /// Server answered non-2xx with a structured [`ApiError`] body.
    Api(ApiError),
    /// lmgw did not answer at all (the browser's words for why): shown as
    /// "lmgw did not answer (Failed to fetch)".
    Transport(String),
    /// lmgw answered, but not in the shape asked for, or the request could
    /// not be put together: the message as it is.
    Client(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Api(error) => write!(f, "{}", error.message),
            Error::Transport(msg) if msg.trim().is_empty() => write!(f, "lmgw did not answer"),
            Error::Transport(msg) => write!(f, "lmgw did not answer ({})", msg.trim()),
            Error::Client(msg) => write!(f, "{msg}"),
        }
    }
}

impl Error {
    /// The server answered `not_found`: what was asked for is not there
    /// (deleted, or never was). Any other failure is not that.
    pub fn is_not_found(&self) -> bool {
        matches!(self, Error::Api(e) if e.code == "not_found")
    }

    /// The request field a refusal is about, as the request wrote it (the
    /// body's `field`: `name`, `base_url`, a dotted settings key such as
    /// `devices.port`): what a form marks and focuses the row of, through
    /// its save pill's `error_field`. `None` for a refusal not about one
    /// field and for every failure that is no refusal.
    ///
    /// ```ignore
    /// Err(e) => { err_field.set(e.field().map(str::to_string)); err.set(Some(e.to_string())); }
    /// ```
    pub fn field(&self) -> Option<&str> {
        match self {
            Error::Api(e) => e.field.as_deref(),
            _ => None,
        }
    }

    /// The refusal's code (`invalid_input`, `name_taken`, `not_found`, …);
    /// `None` where lmgw sent no refusal (no answer, or not its shape).
    pub fn code(&self) -> Option<&str> {
        match self {
            Error::Api(e) => Some(e.code.as_str()),
            _ => None,
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// The non-2xx branch of [`checked`].
async fn refusal(resp: gloo_net::http::Response) -> Error {
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    refused(status, &text)
}

/// A non-2xx answer's body read as the refusal it is, whatever the
/// transport.
///
/// One refusal is not about the request at all: `401 session_required` says
/// this browser holds no principal (principals §3.9). It raises the global
/// gate, and the shell asks for the sign-in (§8) — every caller still gets
/// its `Err`, so nothing has to learn about sessions to be correct. Where the
/// host asks over the page it keeps ([`sign_in_in_place`]) the refusal says
/// the host's words.
pub(crate) fn refused(status: u16, text: &str) -> Error {
    let mut error = parse_error_body(status, text);
    if status == 401 && error.code == "session_required" {
        if let Some(words) = session::words() {
            error.message = words.to_string();
        }
        session_required();
    }
    Error::Api(error)
}

/// Run the host's `401 session_required` hook ([`Config::on_unauthorized`]),
/// for a caller that reads a refusal itself rather than through the helpers
/// (the Chat's dictation upload, whose answer carries a header they drop).
pub fn session_required() {
    session::mark_ended();
    if let Some(hook) = config().on_unauthorized {
        hook();
    }
}

/// A response to a request the caller built itself with `gloo_net` (the
/// Audio lab's run, whose answer it reads as audio, JSON or a stream):
/// itself when it is a 2xx, else its refusal as every helper here reads it,
/// the `401 session_required` hook included. A request on the transport
/// reads its refusal with [`Http::ok`].
pub async fn checked(resp: gloo_net::http::Response) -> Result<gloo_net::http::Response> {
    if (200..300).contains(&resp.status()) {
        Ok(resp)
    } else {
        Err(refusal(resp).await)
    }
}

/// Best-effort parse of a non-2xx body into the house [`ApiError`] shape.
/// The `/api` admin plane always answers with the flat `{code, message}`
/// object, but the chat routes (`/chat/api/...`) are not all on the admin plane
/// yet: a refusal there can still arrive as a nested `{"error": {"code",
/// "message"}}` (proxied-upstream shapes, the code sometimes left out), a
/// bare `{"error": "text"}`, or a plain-text body. Every caller gets a
/// human message, never a bare status code (a live check showed chips
/// reading just "HTTP 413") and never the JSON itself: a JSON body none of
/// those shapes reads says the status.
pub fn parse_error_body(status: u16, text: &str) -> ApiError {
    let trimmed = text.trim();
    let plain = |message: String| ApiError {
        code: "http_error".into(),
        message,
        ..Default::default()
    };
    if trimmed.is_empty() {
        return plain(format!("HTTP {status}"));
    }
    if trimmed.starts_with('<') {
        // A web page (a proxy's "502 Bad Gateway"), not lmgw's words: the
        // status and its title, the page itself in the console only.
        leptos::logging::warn!("HTTP {status} answered with a web page:\n{trimmed}");
        return plain(match page_title(trimmed) {
            Some(t) => format!("HTTP {status}: a web page came back instead of lmgw's answer (\u{201c}{t}\u{201d})"),
            None => format!("HTTP {status}: a web page came back instead of lmgw's answer"),
        });
    }
    let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
        return plain(trimmed.to_string());
    };
    if let Ok(e) = serde_json::from_value::<ApiError>(v.clone()) {
        return e;
    }
    let inner = v.get("error").unwrap_or(&v);
    if let Ok(e) = serde_json::from_value::<ApiError>(inner.clone()) {
        return e;
    }
    let code = inner
        .get("code")
        .or_else(|| inner.get("type"))
        .and_then(Value::as_str)
        .unwrap_or("http_error");
    let message = inner
        .as_str()
        .or_else(|| inner.get("message").and_then(Value::as_str))
        .or_else(|| v.get("message").and_then(Value::as_str))
        .map(str::trim)
        .filter(|m| !m.is_empty());
    match message {
        Some(m) => ApiError {
            code: code.to_string(),
            message: m.to_string(),
            ..Default::default()
        },
        // JSON in no shape that says why: the status is all there is.
        None => plain(format!("HTTP {status}")),
    }
}

/// The `<title>` of a web page, its whitespace folded; `None` without one.
fn page_title(page: &str) -> Option<String> {
    let lower = page.to_ascii_lowercase();
    let open = lower.find("<title")?;
    let start = open + lower[open..].find('>')? + 1;
    let end = start + lower[start..].find("</title")?;
    let t = page[start..end]
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    (!t.is_empty()).then_some(t)
}

pub async fn get<T: DeserializeOwned>(path: impl Into<String>) -> Result<T> {
    Http::fetch().get(path).await
}

/// GET a plain-text body rather than JSON — `/chat/api/attachments/{id}`,
/// which serves a text attachment's bytes as `text/plain` (chat-archive-
/// pin-attachments §2), not wrapped in an envelope. Failures are still the
/// house [`ApiError`] JSON everything else uses.
pub async fn get_text(path: impl Into<String>) -> Result<String> {
    Http::fetch().get_text(path).await
}

pub async fn post<T: DeserializeOwned, B: Serialize>(
    path: impl Into<String>,
    body: &B,
) -> Result<T> {
    Http::fetch().post(path, body).await
}

/// POST whose success is a bare `204` (the dashboard session route), which
/// sets the session cookie and has nothing else to say. The failure side is
/// the same [`ApiError`] as everywhere.
pub async fn post_no_content<B: Serialize>(path: impl Into<String>, body: &B) -> Result<()> {
    Http::fetch().post_no_content(path, body).await
}

/// POST a raw browser body — a `File` picked from an `<input type=file>`,
/// a `FormData`, a string — through the browser's `fetch`
/// ([`Http::fetch`]'s, so under the same base, with the same refusals).
///
/// Exists for the docs import route, which takes a corpus **file** rather than
/// JSON: the SQLite database is the unit of portability (quickdoc §3), so it
/// goes up as itself and not wrapped in an envelope. The answer is still the
/// house JSON, so failures arrive as the same [`ApiError`] everything else uses.
/// A page that may run in another host posts [`Body`] through
/// [`Http::post_body`] instead.
pub async fn post_raw<T: DeserializeOwned>(
    path: impl Into<String>,
    body: impl Into<wasm_bindgen::JsValue>,
) -> Result<T> {
    let req = Request::post(path);
    let path = req.path.clone();
    let res = fetch::send_raw(req, body.into()).await;
    reach::report_result(&path, None, &res);
    let resp = res.map_err(Error::Transport)?;
    transport::json_of(transport::admit(resp).await?).await
}

/// POST JSON and take the answer as bytes with its content type — a route
/// whose success is audio (`/chat/api/profiles/speak`). A refusal is still
/// the house [`ApiError`] JSON.
pub async fn post_bytes<B: Serialize>(
    path: impl Into<String>,
    body: &B,
) -> Result<(Vec<u8>, String)> {
    Http::fetch().post_bytes(path, body).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_refusal_body_reads_as_its_sentence() {
        // The admin plane's flat shape.
        let e = parse_error_body(500, r#"{"code":"internal","message":"database is locked"}"#);
        assert_eq!(
            (e.code.as_str(), e.message.as_str()),
            ("internal", "database is locked")
        );
        // Nested, with and without its code.
        let e = parse_error_body(400, r#"{"error":{"code":"bad","message":"too big"}}"#);
        assert_eq!((e.code.as_str(), e.message.as_str()), ("bad", "too big"));
        let e = parse_error_body(
            400,
            r#"{"error":{"message":"too big","type":"invalid_request_error"}}"#,
        );
        assert_eq!(
            (e.code.as_str(), e.message.as_str()),
            ("invalid_request_error", "too big")
        );
        // A bare string under "error".
        let e = parse_error_body(403, r#"{"error":"blocked by ui-drive"}"#);
        assert_eq!(e.message, "blocked by ui-drive");
        // Plain text, and nothing at all.
        assert_eq!(
            parse_error_body(502, " Bad gateway \n").message,
            "Bad gateway"
        );
        assert_eq!(parse_error_body(413, "").message, "HTTP 413");
        // A web page (a proxy's error page) is never shown as markup.
        let page = "<html><head><title>502 Bad Gateway</title></head>\n<body><h1>502 Bad Gateway</h1><hr>nginx</body></html>";
        let e = parse_error_body(502, page);
        assert_eq!(
            e.message,
            "HTTP 502: a web page came back instead of lmgw's answer (\u{201c}502 Bad Gateway\u{201d})"
        );
        let e = parse_error_body(503, "<!DOCTYPE html><p>down</p>");
        assert_eq!(
            e.message,
            "HTTP 503: a web page came back instead of lmgw's answer"
        );
        // A plain-text body is the message, whole.
        let long = "x".repeat(5000);
        assert_eq!(parse_error_body(400, &long).message, long);
        // JSON that says nothing readable is never shown as JSON.
        let e = parse_error_body(500, r#"{"detail":{"x":1}}"#);
        assert_eq!(e.message, "HTTP 500");
        assert!(!e.message.contains('{'));
    }

    #[test]
    fn a_refusal_names_its_field_and_code() {
        let e = refused(
            400,
            r#"{"code":"invalid_input","message":"A name is needed","field":"name"}"#,
        );
        assert_eq!((e.code(), e.field()), (Some("invalid_input"), Some("name")));
        assert_eq!(e.to_string(), "A name is needed");
        let e = refused(
            400,
            r#"{"code":"invalid_input","message":"x","field":"devices.port"}"#,
        );
        assert_eq!(e.field(), Some("devices.port"));
        // Not about one field, and no refusal at all.
        let e = refused(409, r#"{"code":"op_failed","message":"busy"}"#);
        assert_eq!((e.code(), e.field()), (Some("op_failed"), None));
        let e = Error::Transport("Load failed".into());
        assert_eq!((e.code(), e.field()), (None, None));
    }

    #[test]
    fn no_answer_says_lmgw_did_not_answer() {
        assert_eq!(
            Error::Transport("Load failed".into()).to_string(),
            "lmgw did not answer (Load failed)"
        );
        assert_eq!(
            Error::Transport(String::new()).to_string(),
            "lmgw did not answer"
        );
        assert_eq!(
            Error::Client("bad response body: x".into()).to_string(),
            "bad response body: x"
        );
    }
}
