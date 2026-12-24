//! The way a request came in and went out, in words: what each
//! `ingress_proto` the gateway writes stands for, and each `egress_proto`.

/// What made the request, as the detail's Route names it. A value this page
/// does not know yet still shows, as "Other route (x)".
pub(super) fn ingress_words(ingress: &str) -> String {
    let w = match ingress {
        "openai" => "OpenAI API",
        "anthropic" => "Anthropic API",
        "responses" => "Responses API",
        "responses-tool" => "Responses tool call",
        "realtime" => "Realtime API",
        "realtime-tool" => "Realtime tool call",
        "systemone" => "Decision API",
        "chat" => "Chat",
        "chat-tool" => "Chat tool call",
        "chat-title" => "Chat title",
        "admin" => "Admin Chat",
        "admin-tool" => "Admin Chat tool call",
        "agent" => "Agent",
        "agent-tool" => "Agent tool call",
        "mcp" => "MCP",
        "mcp-sampling" => "MCP sampling",
        "quickdoc-ingest" => "Corpus ingest",
        "quickdoc-golden" => "Golden queries",
        "quickdoc-embed" => "Corpus embedding",
        "quickdoc-rerank" => "Corpus rerank",
        "workflow" => "Mail workflow",
        "documents" => "Document conversion",
        "documents-page" => "Document conversion (page)",
        "documents-picture" => "Document conversion (picture)",
        "documents-asr" => "Document conversion (speech)",
        "" => "Other route",
        other => return format!("Other route ({other})"),
    };
    w.to_string()
}

/// Who answered it: the upstream's protocol, or that none did.
pub(super) fn egress_words(egress: Option<&str>) -> String {
    let w = match egress.map(str::trim).filter(|e| !e.is_empty()) {
        None => "no upstream",
        Some("openai") => "OpenAI",
        Some("openai_compatible") => "OpenAI-compatible",
        Some("anthropic") => "Anthropic",
        Some("gemini") => "Gemini",
        Some("llama_cpp") => "llama.cpp",
        Some("mcp") => "MCP server",
        Some(other) => return format!("other upstream ({other})"),
    };
    w.to_string()
}

/// "OpenAI API → Anthropic", "Chat title → llama.cpp".
pub(super) fn route_words(ingress: &str, egress: Option<&str>) -> String {
    format!("{} → {}", ingress_words(ingress), egress_words(egress))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_route_the_gateway_writes_has_words() {
        for p in [
            "openai",
            "anthropic",
            "responses",
            "responses-tool",
            "realtime",
            "realtime-tool",
            "chat",
            "chat-tool",
            "chat-title",
            "admin",
            "admin-tool",
            "agent",
            "agent-tool",
            "mcp",
            "mcp-sampling",
            "quickdoc-ingest",
            "quickdoc-golden",
            "quickdoc-embed",
            "quickdoc-rerank",
            "workflow",
            "documents",
            "documents-page",
            "documents-picture",
            "documents-asr",
            "systemone",
        ] {
            let w = ingress_words(p);
            assert!(!w.starts_with("Other route"), "{p} reads {w}");
        }
        assert_eq!(
            ingress_words("carrier-pigeon"),
            "Other route (carrier-pigeon)"
        );
        assert_eq!(
            route_words("chat-title", Some("llama_cpp")),
            "Chat title → llama.cpp"
        );
        assert_eq!(route_words("openai", None), "OpenAI API → no upstream");
    }

    /// The gateway has no one list of the labels it writes into
    /// `request_logs.ingress_proto` yet, so this reads them from its
    /// sources: every `…PROTO: &str = "x"` constant, every `proto: "x"` /
    /// `ingress_proto: "x"` field outside its tests, and
    /// `ClientProto::as_str` (`lmgw-core/src/ingress/mod.rs`). A label
    /// passed as a bare argument is not found that way: those are in
    /// `INLINE`, kept in step by hand with the files it names.
    #[test]
    fn every_label_in_the_gateway_sources_has_words() {
        // `proxy::sample_once(.., "mcp-sampling", ..)` in
        // `lmgw-core/src/mcp/handler.rs`; `workflow` is the retired mail
        // workflow's, still in older logs.
        const INLINE: [&str; 2] = ["mcp-sampling", "workflow"];
        let core = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../lmgw-core/src");
        let mut found: Vec<String> = INLINE.iter().map(|s| s.to_string()).collect();
        let mut files = vec![core.clone()];
        while let Some(at) = files.pop() {
            for e in std::fs::read_dir(&at).unwrap_or_else(|e| panic!("{}: {e}", at.display())) {
                let path = e.unwrap().path();
                let name = path.file_name().unwrap().to_string_lossy().to_string();
                if path.is_dir() {
                    if name != "tests" {
                        files.push(path);
                    }
                    continue;
                }
                if !name.ends_with(".rs") || name.ends_with("tests.rs") || name == "test.rs" {
                    continue;
                }
                let text = std::fs::read_to_string(&path).unwrap();
                let as_str = path.ends_with("ingress/mod.rs");
                for line in text.lines().map(str::trim) {
                    let value = if let Some((head, tail)) = line.split_once("PROTO: &str = \"") {
                        (head.starts_with("pub const ") || head.starts_with("const "))
                            .then_some(tail)
                    } else if let Some(tail) = line
                        .strip_prefix("ingress_proto: \"")
                        .or_else(|| line.strip_prefix("proto: \""))
                    {
                        Some(tail)
                    } else if as_str && line.starts_with("Self::") {
                        line.split_once("=> \"").map(|(_, t)| t)
                    } else {
                        None
                    };
                    if let Some(v) = value.and_then(|t| t.split_once('"')).map(|(v, _)| v) {
                        found.push(v.to_string());
                    }
                }
            }
        }
        found.sort();
        found.dedup();
        // The scan still reads what it should.
        for known in [
            "openai",
            "systemone",
            "documents-asr",
            "chat-title",
            "documents",
            "mcp",
        ] {
            assert!(
                found.iter().any(|f| f == known),
                "{known} not found in {found:?}"
            );
        }
        let missing: Vec<_> = found
            .iter()
            .filter(|p| ingress_words(p).starts_with("Other route"))
            .collect();
        assert!(
            missing.is_empty(),
            "no words yet in route.rs for {missing:?}"
        );
    }
}
