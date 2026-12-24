//! "Copy as curl" for a request in the log: a stand-in lmgw writes, a small
//! request to the same model through the same API, built by the API
//! reference's curl builder. lmgw does not keep request bodies, so the body
//! is the API's smallest request, and the key is the builder's `$LMGW_KEY`,
//! never a real one. The command's first line says so.

use lmgw_api_types::RequestRow;
use serde_json::{json, Value};

use crate::pages::api_ref::curl::{curl_command, Body, Prepared};
use crate::pages::api_ref::identity::Identity;

/// The button's tooltip: what the command is, and why it is not the request
/// itself.
pub(super) const TITLE: &str = "Copies a small request to the same model through the same API, \
     written by lmgw: lmgw does not keep request bodies, so it is not the request that was sent";

/// The toast after the copy.
pub(super) const COPIED: &str =
    "Copied a stand-in lmgw wrote for this request; it reads the key from $LMGW_KEY";

/// The `/v1` route the command calls for a row, where the row says its API:
/// a chat request through the OpenAI, Anthropic or Responses API. Its words
/// name the API, never the route: `/v1/completions` logs `openai` and class
/// `chat` like `/v1/chat/completions`, so an `openai` row may have come by
/// either, and the row has no label of its own for the legacy route yet
/// (the command then is a chat completions request). A row of another
/// class does not say which of its routes it came by (an `openai` audio row
/// is a transcription or speech, an aux row an embedding, rerank or
/// decision), and the gateway's own callers have no client route: those
/// have none yet.
pub(super) fn client_path(ingress: &str, class: &str) -> Option<&'static str> {
    if !(class.is_empty() || class == "chat") {
        return None;
    }
    match ingress {
        "openai" => Some("/v1/chat/completions"),
        "anthropic" => Some("/v1/messages"),
        "responses" => Some("/v1/responses"),
        _ => None,
    }
}

/// The smallest request to `path` with the row's model: a "Hello", streamed
/// when the row was, with the row's clamped `max_tokens`. Anthropic's
/// Messages API requires `max_tokens`: the row's clamped value, else 1024.
fn body_for(path: &str, r: &RequestRow) -> Value {
    let hello = json!([{ "role": "user", "content": "Hello" }]);
    let mut body = match path {
        "/v1/responses" => json!({ "model": r.requested_alias, "input": "Hello" }),
        "/v1/messages" => json!({
            "model": r.requested_alias,
            "max_tokens": r.max_tokens_clamped.unwrap_or(1024),
            "messages": hello,
        }),
        _ => json!({ "model": r.requested_alias, "messages": hello }),
    };
    if let Some(n) = r.max_tokens_clamped {
        match path {
            "/v1/chat/completions" => body["max_tokens"] = json!(n),
            "/v1/responses" => body["max_output_tokens"] = json!(n),
            _ => {}
        }
    }
    if r.streamed {
        body["stream"] = json!(true);
    }
    body
}

/// The curl command for `r` against `origin`, when its route is known. A
/// row that named no model has none: it may not have been a chat request at
/// all (a refused `/v1/models` writes such a row too).
pub(super) fn curl_for(r: &RequestRow, origin: &str) -> Option<String> {
    if super::list::names_no_model(r) {
        return None;
    }
    let path = client_path(&r.ingress_proto, &r.class)?;
    let p = Prepared {
        method: "POST".into(),
        path: path.into(),
        headers: Vec::new(),
        identity: Identity::Key,
        stream: r.streamed,
        body: Body::Json {
            value: body_for(path, r),
            secret_props: Vec::new(),
        },
    };
    let cmd = curl_command(&p, origin);
    // The builder's key line says to replace placeholders, which this
    // command has none of: the line below says what it needs instead.
    let cmd = match cmd.split_once('\n') {
        Some((first, rest)) if first.starts_with('#') => rest.to_string(),
        _ => cmd,
    };
    let api = super::route::ingress_words(&r.ingress_proto);
    // A shell that does not take `#` for a comment when it is pasted (zsh
    // without INTERACTIVE_COMMENTS) runs the line as the command `#`, which
    // does not exist: no `;`, `&`, `|`, `(`, `<`, `>` or backtick in it, so
    // nothing in it can start a command or a glob of its own.
    Some(format!(
        "# A stand-in lmgw wrote for request {}: a small request to the same model through \
         the {api}, not the request that was sent, as lmgw does not keep request bodies. It \
         reads the key from $LMGW_KEY: export LMGW_KEY=… first.\n{cmd}",
        r.log_id
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(ingress: &str, class: &str) -> RequestRow {
        RequestRow {
            log_id: 1,
            ts: String::new(),
            client_key: Some("sk-lmgw-real-key".into()),
            ingress_proto: ingress.into(),
            requested_alias: "gpt-x".into(),
            upstream_name: None,
            upstream_model: None,
            egress_proto: None,
            status: 200,
            ttfb_ms: None,
            total_ms: None,
            prompt_tokens: None,
            completion_tokens: None,
            cached_in_tokens: None,
            cache_write_tokens: None,
            streamed: false,
            error_kind: None,
            error_msg: None,
            mcp_tool: None,
            cost_micro: None,
            class: class.into(),
            key_id: None,
            max_tokens_clamped: None,
            fallback_reason: None,
            rung: None,
            degraded: None,
            audio_in_ms: None,
            chars_in: None,
            images_out: None,
            service_tier: None,
            price_note: None,
            pricing: None,
            chat_thread_id: None,
        }
    }

    #[test]
    fn only_a_chat_request_through_a_client_api_has_a_path() {
        assert_eq!(client_path("openai", "chat"), Some("/v1/chat/completions"));
        assert_eq!(client_path("openai", ""), Some("/v1/chat/completions"));
        assert_eq!(client_path("anthropic", "chat"), Some("/v1/messages"));
        assert_eq!(client_path("responses", "chat"), Some("/v1/responses"));
        assert_eq!(client_path("openai", "audio"), None);
        assert_eq!(client_path("openai", "aux"), None);
        assert_eq!(client_path("chat", "chat"), None);
        assert_eq!(client_path("chat-title", "chat"), None);
        assert_eq!(client_path("mcp", "tool"), None);
        assert!(curl_for(&row("chat", "chat"), "x").is_none());
        let mut nameless = row("openai", "chat");
        nameless.requested_alias = "?".into();
        assert!(curl_for(&nameless, "x").is_none());
    }

    #[test]
    fn the_command_asks_the_same_model_with_the_key_variable_never_a_key() {
        let mut r = row("anthropic", "chat");
        r.streamed = true;
        let c = curl_for(&r, "http://127.0.0.1:8001").unwrap();
        assert!(c.contains("\"http://127.0.0.1:8001/v1/messages\""), "{c}");
        assert!(c.contains(" -N "), "{c}");
        assert!(c.contains("Bearer $LMGW_KEY"), "{c}");
        assert!(!c.contains("sk-lmgw-real-key"), "{c}");
        assert!(c.contains("\"model\": \"gpt-x\""), "{c}");
        assert!(c.contains("\"max_tokens\": 1024"), "{c}");
        assert!(c.contains("\"stream\": true"), "{c}");
    }

    #[test]
    fn the_command_starts_with_one_line_that_says_it_is_a_stand_in() {
        for (ingress, api) in [
            ("openai", "OpenAI API"),
            ("anthropic", "Anthropic API"),
            ("responses", "Responses API"),
        ] {
            let c = curl_for(&row(ingress, "chat"), "x").unwrap();
            let (first, rest) = c.split_once('\n').unwrap();
            assert!(
                first.starts_with("# A stand-in lmgw wrote for request 1:"),
                "{c}"
            );
            assert!(first.contains(&format!("through the {api},")), "{c}");
            assert!(first.contains("lmgw does not keep request bodies"), "{c}");
            assert!(first.contains("$LMGW_KEY"), "{c}");
            assert!(!first.contains("route"), "{c}");
            assert!(rest.starts_with("curl "), "{c}");
            assert!(!c.contains("placeholders"), "{c}");
            assert!(
                !first.contains([';', '&', '|', '(', ')', '<', '>', '`', '*', '?', '[']),
                "{first}"
            );
        }
    }

    #[test]
    fn a_plain_request_sends_only_what_the_route_needs() {
        let plain = curl_for(&row("openai", "chat"), "x").unwrap();
        assert!(plain.contains("\"x/v1/chat/completions\""), "{plain}");
        assert!(
            !plain.contains("max_tokens") && !plain.contains("stream") && !plain.contains(" -N "),
            "{plain}"
        );
        let mut clamped = row("openai", "chat");
        clamped.max_tokens_clamped = Some(512);
        let c = curl_for(&clamped, "x").unwrap();
        assert!(c.contains("\"max_tokens\": 512"), "{c}");
        let mut a = row("anthropic", "chat");
        a.max_tokens_clamped = Some(300);
        let c = curl_for(&a, "x").unwrap();
        assert!(
            c.contains("\"max_tokens\": 300") && !c.contains("1024"),
            "{c}"
        );
        let mut resp = row("responses", "chat");
        resp.max_tokens_clamped = Some(200);
        let c = curl_for(&resp, "x").unwrap();
        assert!(
            c.contains("\"input\": \"Hello\"") && !c.contains("messages"),
            "{c}"
        );
        assert!(c.contains("\"max_output_tokens\": 200"), "{c}");
    }
}
