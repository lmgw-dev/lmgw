//! `capabilities::for_catalog` / `for_aux` / `for_audio` / `for_image` — the classes whose
//! facts come from a provider catalog or from the owner's own configuration,
//! per `docs/design/2026-09-17-model-capabilities-design.md` §4 and
//! §2.1.
//!
//! The cloud cases run the real captured catalog entries under
//! `tests/fixtures/catalogs/` through `catalog::parse_*_entry` first, so this
//! covers the whole path from provider JSON to the published object rather
//! than a hand-made `ModelInfo` that could drift from what the parsers emit.

use lmgw_core::capabilities::{
    self, ContextEditingCaps, ModelCapabilities, ProjectorStatus, StructuredOutputCaps,
};
use lmgw_core::catalog::{
    parse_anthropic_entry, parse_gemini_entry, parse_openai_entry, ModelInfo,
};
use lmgw_core::config::{AudioModel, AuxKind, AuxModel, ImageModel, Protocol};
use lmgw_core::gguf::ModelSummary;
use serde_json::{json, Value};

fn fixture(name: &str) -> Value {
    let path = format!(
        "{}/tests/fixtures/catalogs/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    let raw = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {path}: {e}"));
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("parse {path}: {e}"))
}

fn anthropic_entry(id: &str) -> Value {
    let envelope = fixture("anthropic_models_list.json");
    envelope["data"]
        .as_array()
        .expect("data array")
        .iter()
        .find(|m| m["id"] == id)
        .unwrap_or_else(|| panic!("{id} not in fixture"))
        .clone()
}

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_string()).collect()
}

const CHAT_OPENAI: [&str; 4] = [
    "/v1/chat/completions",
    "/v1/messages",
    "/v1/responses",
    "/v1/completions",
];
const CHAT_OTHER: [&str; 3] = ["/v1/chat/completions", "/v1/messages", "/v1/responses"];

// ---------------------------------------------------------------------------
// OpenAI-protocol catalogs (Kilo/OpenRouter shape)
// ---------------------------------------------------------------------------

/// A Kilo entry with a full `opencode.variants` ladder: `levels` with
/// `can_disable`, the three OpenAI-protocol controls, both structured-output
/// flags, and the catalog's own `created` / `max_completion_tokens`.
#[test]
fn kilo_variants_model() {
    let info = parse_openai_entry(&fixture("kilo_anthropic_variants.json")).expect("parses");
    let d = capabilities::for_catalog(&info, Protocol::OpenaiCompatible, "kilo");
    let caps = d.capabilities.expect("capabilities");

    assert_eq!(caps.task, "chat");
    assert_eq!(caps.endpoints, strings(&CHAT_OPENAI));
    assert_eq!(caps.source, "catalog");
    assert_eq!(
        caps.input_modalities,
        Some(strings(&["text", "image", "file", "pdf"]))
    );
    assert_eq!(caps.output_modalities, Some(strings(&["text"])));
    assert_eq!(caps.vision, Some(true));

    let r = caps.reasoning.expect("reasoning");
    assert_eq!(r.kind, "levels");
    assert_eq!(r.levels, ["low", "medium", "high", "xhigh", "max"]);
    assert_eq!(r.can_disable, Some(true));
    assert_eq!(r.enabled, None, "no catalog states a default state");
    assert_eq!(r.default, None);
    assert_eq!(r.preserve_history, None);
    assert_eq!(r.budget_tokens, None);
    assert_eq!(
        r.control,
        strings(&[
            "x-lmgw-reasoning",
            "x-lmgw-reasoning-effort",
            "reasoning_effort"
        ])
    );

    let t = caps.tool_calls.expect("tool_calls");
    assert_eq!(t.kind, "native");
    assert_eq!(t.format.as_deref(), Some("provider"));
    assert_eq!(t.parallel, None, "no catalog publishes this");

    assert_eq!(
        caps.structured_output,
        Some(StructuredOutputCaps {
            json_schema: Some(true),
            json_object: Some(true)
        })
    );
    assert_eq!(d.max_output_tokens, Some(128_000));
    assert_eq!(d.created, Some(1_784_912_544));
}

/// A Kilo entry whose `supported_parameters` name no reasoning control:
/// `reasoning` is absent (not `fixed`), and the notes say why.
#[test]
fn kilo_model_without_reasoning() {
    let info = parse_openai_entry(&fixture("kilo_no_reasoning.json")).expect("parses");
    let d = capabilities::for_catalog(&info, Protocol::OpenaiCompatible, "kilo");
    let caps = d.capabilities.expect("capabilities");

    assert_eq!(caps.reasoning, None);
    assert_eq!(caps.vision, Some(true));
    assert_eq!(caps.tool_calls.unwrap().kind, "native");
    assert_eq!(
        caps.structured_output,
        Some(StructuredOutputCaps {
            json_schema: None,
            json_object: Some(true)
        })
    );
    assert_eq!(d.max_output_tokens, Some(131_072));
    assert!(
        d.notes
            .iter()
            .any(|n| n.contains("lists no reasoning parameter")),
        "{:?}",
        d.notes
    );
}

/// An OpenAI-protocol entry that publishes an embedding output is routable on
/// `/v1/embeddings` and nowhere else — `task` drives `endpoints` (§2.1).
#[test]
fn kilo_embedding_model_is_routed_to_embeddings_only() {
    let info = parse_openai_entry(&fixture("kilo_embedding.json")).expect("parses");
    let caps = capabilities::for_catalog(&info, Protocol::OpenaiCompatible, "kilo")
        .capabilities
        .expect("capabilities");
    assert_eq!(caps.task, "embedding");
    assert_eq!(caps.endpoints, ["/v1/embeddings"]);
}

/// A stock `api.openai.com`-shaped entry publishes none of the Kilo fields.
/// The route still gets a `capabilities` object — "this id exists and here is
/// where to send it" — with every unknown absent.
#[test]
fn a_catalog_that_says_nothing_still_publishes_the_route() {
    let info = parse_openai_entry(&json!({"id": "gpt-6", "object": "model"})).expect("parses");
    let d = capabilities::for_catalog(&info, Protocol::OpenaiCompatible, "openai");
    let caps = d.capabilities.expect("capabilities");
    assert_eq!(
        caps,
        ModelCapabilities {
            task: "chat".to_string(),
            endpoints: strings(&CHAT_OPENAI),
            source: "catalog".to_string(),
            ..Default::default()
        }
    );
    assert_eq!(d.max_output_tokens, None);
    assert_eq!(d.created, None);
}

// ---------------------------------------------------------------------------
// Gemini
// ---------------------------------------------------------------------------

#[test]
fn gemini_thinking_model() {
    let info = parse_gemini_entry(&fixture("gemini_thinking.json")).expect("parses");
    let d = capabilities::for_catalog(&info, Protocol::Gemini, "gemini");
    let caps = d.capabilities.expect("capabilities");

    assert_eq!(caps.endpoints, strings(&CHAT_OTHER), "no /v1/completions");
    assert_eq!(caps.input_modalities, None, "the catalog states none");
    assert_eq!(caps.vision, None, "absent, not false");

    let r = caps.reasoning.expect("reasoning");
    assert_eq!(r.kind, "toggle");
    assert_eq!(r.enabled, None);
    assert_eq!(r.can_disable, None);
    assert_eq!(
        r.control,
        strings(&[
            "x-lmgw-reasoning",
            "x-lmgw-reasoning-effort",
            "x-lmgw-reasoning-budget"
        ])
    );
    assert_eq!(caps.tool_calls.unwrap().kind, "native");
    // The egress translates both types, but the catalog says nothing per
    // model, so neither flag is published (structured-output design §10).
    assert_eq!(caps.structured_output, None);
    assert_eq!(d.max_output_tokens, Some(65_536));
    assert_eq!(d.created, None, "Gemini publishes no timestamp");
    assert!(
        d.notes
            .iter()
            .any(|n| n.contains("does not state this model's input modalities")),
        "{:?}",
        d.notes
    );
}

#[test]
fn gemini_embedding_model() {
    let info = parse_gemini_entry(&fixture("gemini_embedding.json")).expect("parses");
    let caps = capabilities::for_catalog(&info, Protocol::Gemini, "gemini")
        .capabilities
        .expect("capabilities");
    assert_eq!(caps.task, "embedding");
    assert_eq!(caps.endpoints, ["/v1/embeddings"]);
    assert_eq!(caps.tool_calls.unwrap().kind, "none");
    assert_eq!(caps.reasoning.unwrap().kind, "fixed");
}

/// A `bidiGenerateContent`-only entry is listed by the provider but has no
/// lmgw route; the note says so instead of the object pretending otherwise.
#[test]
fn gemini_bidi_only_model_is_noted_as_unroutable() {
    let info = parse_gemini_entry(&fixture("gemini_bidi_only.json")).expect("parses");
    let d = capabilities::for_catalog(&info, Protocol::Gemini, "gemini");
    assert!(
        d.notes
            .iter()
            .any(|n| n.contains("no generateContent method")),
        "{:?}",
        d.notes
    );
}

// ---------------------------------------------------------------------------
// Anthropic
// ---------------------------------------------------------------------------

#[test]
fn anthropic_model_with_the_full_capabilities_tree() {
    let info = parse_anthropic_entry(&anthropic_entry("claude-opus-4-8")).expect("parses");
    let d = capabilities::for_catalog(&info, Protocol::Anthropic, "anthropic");
    let caps = d.capabilities.expect("capabilities");

    assert_eq!(caps.endpoints, strings(&CHAT_OTHER));
    assert_eq!(caps.input_modalities, Some(strings(&["text", "image"])));
    assert_eq!(caps.vision, Some(true));

    let r = caps.reasoning.expect("reasoning");
    assert_eq!(r.kind, "levels");
    assert_eq!(r.levels, ["low", "medium", "high", "xhigh", "max"]);
    assert_eq!(r.enabled, None);
    assert_eq!(
        r.can_disable, None,
        "this entry publishes no types.disabled"
    );
    assert_eq!(r.thinking_types, ["adaptive"]);
    assert_eq!(
        r.control,
        strings(&[
            "x-lmgw-reasoning",
            "x-lmgw-reasoning-effort",
            "x-lmgw-reasoning-budget",
            "thinking",
            "output_config.effort"
        ])
    );
    assert_eq!(caps.tool_calls.unwrap().kind, "native");
    // json_schema from the tree's own `structured_outputs`; json_object is
    // `false`: Anthropic has no JSON-object mode (structured-output §10).
    assert_eq!(
        caps.structured_output,
        Some(StructuredOutputCaps {
            json_schema: Some(true),
            json_object: Some(false),
        })
    );
    assert_eq!(d.max_output_tokens, Some(128_000));
    assert_eq!(d.created, Some(1_769_904_000), "2026-02-01T00:00:00Z");
    assert!(
        d.notes
            .iter()
            .any(|n| n.contains("catalog says it does not take")),
        "{:?}",
        d.notes
    );
}

/// An Anthropic entry with no `capabilities` object and no `max_tokens`: the
/// reasoning object is absent, and the note warns that lmgw will have to
/// invent a `max_tokens` (§5.4).
#[test]
fn anthropic_model_without_a_capabilities_object() {
    let info = parse_anthropic_entry(&anthropic_entry("claude-3-haiku-20240307")).expect("parses");
    let d = capabilities::for_catalog(&info, Protocol::Anthropic, "anthropic");
    let caps = d.capabilities.expect("capabilities");
    assert_eq!(caps.reasoning, None);
    assert_eq!(caps.input_modalities, None);
    // No tree to read json_schema from; json_object is `false` regardless.
    assert_eq!(
        caps.structured_output,
        Some(StructuredOutputCaps {
            json_schema: None,
            json_object: Some(false),
        })
    );
    assert_eq!(d.max_output_tokens, None);
    assert!(
        d.notes
            .iter()
            .any(|n| n.contains("x-lmgw-max-tokens-defaulted")),
        "{:?}",
        d.notes
    );
    // The route sends `context_management` on; nothing is known per model.
    assert_eq!(caps.context_editing, Some(ContextEditingCaps::default()));
}

/// The real per-model thinking types reach lmgw's facts and, through them,
/// Anthropic's blocks: `claude-sonnet-5-5` cannot switch off, `claude-opus-5`
/// can; neither takes the budget form. Off an Anthropic route the types are
/// not published (another protocol has no Messages `thinking` field).
#[test]
fn anthropic_thinking_types_reach_the_facts_and_the_blocks() {
    use lmgw_core::capabilities::anthropic_blocks::anthropic_blocks;

    let caps = |id: &str, p: Protocol| {
        let info = parse_anthropic_entry(&anthropic_entry(id)).expect("parses");
        capabilities::for_catalog(&info, p, "anthropic")
            .capabilities
            .expect("capabilities")
    };

    let c = caps("claude-sonnet-5-5", Protocol::Anthropic);
    let r = c.reasoning.as_ref().expect("reasoning");
    assert_eq!(r.can_disable, Some(false));
    assert_eq!(r.thinking_types, ["adaptive", "between_tools"]);
    let t = anthropic_blocks(&c).thinking.types;
    assert!(t.adaptive.supported);
    assert!(!t.disabled.supported);
    assert!(!t.enabled.supported);
    assert!(t.between_tools.supported, "sent as written on this route");
    let b = anthropic_blocks(&c).context_management;
    assert!(b.supported);
    assert!(b.clear_tool_uses_20250919.supported);
    assert!(b.clear_thinking_20251015.supported);
    assert!(b.compact_20260112.supported, "the catalog names it");
    // lmgw's own half says the same about compaction: the catalog names
    // compact_20260112 for this model, and lmgw sends it on.
    assert_eq!(
        c.context_editing.as_ref().unwrap().edits,
        strings(&[
            "clear_thinking_20251015",
            "clear_tool_uses_20250919",
            "compact_20260112"
        ])
    );
    // The fixture was listed without the on-demand beta flag: no
    // `capabilities.compaction`, so the block says no.
    assert!(!anthropic_blocks(&c).compaction.supported);

    let c = caps("claude-opus-5", Protocol::Anthropic);
    assert_eq!(c.reasoning.as_ref().unwrap().can_disable, Some(true));
    let t = anthropic_blocks(&c).thinking.types;
    assert!(t.adaptive.supported && t.disabled.supported);
    assert!(!t.between_tools.supported, "its catalog says no");

    let c = caps("claude-haiku-4-5", Protocol::Anthropic);
    let t = anthropic_blocks(&c).thinking.types;
    assert!(!t.adaptive.supported, "its catalog says no adaptive");
    assert!(t.enabled.supported, "the budget form goes out as written");

    let c = caps("claude-sonnet-5-5", Protocol::OpenaiCompatible);
    assert!(c.reasoning.unwrap().thinking_types.is_empty());
}

/// `context_editing` is the Anthropic route's: the catalog's statement
/// there, absent on every other protocol, whatever the entry carries.
#[test]
fn context_editing_only_on_an_anthropic_route() {
    let entry = json!({
        "id": "claude-test",
        "capabilities": {"context_management": {
            "supported": true,
            "clear_tool_uses_20250919": {"supported": true},
        }}
    });
    let info = parse_anthropic_entry(&entry).expect("parses");
    let on = |p: Protocol| {
        capabilities::for_catalog(&info, p, "u")
            .capabilities
            .unwrap()
            .context_editing
    };
    assert_eq!(
        on(Protocol::Anthropic),
        Some(ContextEditingCaps {
            supported: Some(true),
            edits: strings(&["clear_tool_uses_20250919"]),
            compaction: vec![],
        })
    );
    for p in [
        Protocol::Openai,
        Protocol::OpenaiCompatible,
        Protocol::Gemini,
        Protocol::LlamaCpp,
    ] {
        assert_eq!(on(p), None, "{p:?}");
    }
}

// ---------------------------------------------------------------------------
// Aux rows
// ---------------------------------------------------------------------------

fn aux(model_id: &str, kind: AuxKind, args: &[&str]) -> AuxModel {
    AuxModel {
        id: 7,
        model_id: model_id.into(),
        gguf_path: format!("{model_id}/weights.gguf"),
        kind,
        pooling: None,
        ctx_size: None,
        ubatch_size: None,
        batch_size: None,
        mmproj_path: None,
        backend: None,
        threads: None,
        args: args.iter().map(|s| s.to_string()).collect(),
        idle_seconds: 0,
        enabled: true,
        image: None,
        extra_run_args: None,
        warm_start: false,
        fallback: None,
    }
}

#[test]
fn aux_embedder() {
    let model = aux("qwen3-embedding-4b", AuxKind::Embed, &[]);
    let d = capabilities::for_aux(&model, None, ProjectorStatus::None, None);
    let caps = d.capabilities.expect("capabilities");
    assert_eq!(caps.task, "embedding");
    assert_eq!(caps.endpoints, ["/v1/embeddings"]);
    assert_eq!(caps.input_modalities, Some(strings(&["text"])));
    assert_eq!(caps.output_modalities, Some(strings(&["embedding"])));
    assert_eq!(caps.vision, Some(false));
    assert_eq!(caps.reasoning, None);
    assert_eq!(caps.tool_calls.unwrap().kind, "none");
    assert_eq!(caps.structured_output, None);
    assert_eq!(caps.source, "config");
    assert_eq!(d.max_output_tokens, None);
    assert!(
        d.notes.iter().any(|n| n.contains("could not be read")),
        "an unread GGUF is still worth a note: {:?}",
        d.notes
    );
}

#[test]
fn aux_reranker() {
    let model = aux("bge-reranker", AuxKind::Rerank, &[]);
    let caps = capabilities::for_aux(&model, None, ProjectorStatus::None, None)
        .capabilities
        .expect("capabilities");
    assert_eq!(caps.task, "rerank");
    assert_eq!(caps.endpoints, ["/v1/rerank"]);
    assert_eq!(
        caps.output_modalities, None,
        "relevance scores are none of the modality vocabulary"
    );
}

/// A projector lmgw could not read leaves the input side unknown: it is the
/// very file that would add `image`, so the list is withheld rather than
/// published as text-only.
#[test]
fn multimodal_embedder_withholds_what_its_unread_projector_would_say() {
    let model = aux(
        "jina-clip",
        AuxKind::Embed,
        &["--mmproj", "jina/mmproj.gguf"],
    );
    assert_eq!(
        capabilities::aux_projector(&model).map(|p| p.rel),
        Some(None),
        "a path outside /models is not one lmgw can read"
    );
    let d = capabilities::for_aux(
        &model,
        None,
        ProjectorStatus::Unreadable {
            path: "jina/mmproj.gguf",
            err: "not under /models",
        },
        None,
    );
    let caps = d.capabilities.expect("capabilities");
    assert_eq!(caps.input_modalities, None);
    assert_eq!(caps.vision, None);
    assert_eq!(caps.source, "config");
    assert!(d
        .notes
        .iter()
        .any(|n| n.contains("jina/mmproj.gguf") && n.contains("image_url")));
}

/// `-mm` is the projector flag's short spelling: the renderer passes it
/// through while `mmproj_path` is unset, so `/v1/models` names that
/// projector as it would a `--mmproj`.
#[test]
fn an_aux_projector_in_the_short_spelling_is_the_row_s_projector() {
    let model = aux(
        "clef",
        AuxKind::Decision,
        &["-mm", "/models/clef/mmproj.gguf"],
    );
    let p = capabilities::aux_projector(&model).expect("a projector");
    assert_eq!(
        (p.shown.as_str(), p.rel.as_deref()),
        ("/models/clef/mmproj.gguf", Some("clef/mmproj.gguf"))
    );
    let inline = aux("clef-2", AuxKind::Decision, &["-mm=/models/c2/p.gguf"]);
    assert_eq!(
        capabilities::aux_projector(&inline).and_then(|p| p.rel),
        Some("c2/p.gguf".into())
    );
}

/// A projector that was read speaks for the input side, as on a chat row
/// (decision-models design §2.9): a vision encoder adds `image`.
#[test]
fn a_read_projector_publishes_its_input_modalities() {
    let mut model = aux("qwen3-vl-embedding", AuxKind::Embed, &[]);
    model.mmproj_path = Some("vl/mmproj.gguf".into());
    let p = capabilities::aux_projector(&model).expect("a projector");
    assert_eq!(
        (p.shown.as_str(), p.rel.as_deref()),
        ("/models/vl/mmproj.gguf", Some("vl/mmproj.gguf"))
    );
    let projector = ModelSummary {
        has_vision_encoder: Some(true),
        ..Default::default()
    };
    let d = capabilities::for_aux(
        &model,
        Some(&ModelSummary::default()),
        ProjectorStatus::Configured { path: &p.shown },
        Some(&projector),
    );
    let caps = d.capabilities.expect("capabilities");
    assert_eq!(caps.input_modalities, Some(strings(&["text", "image"])));
    assert_eq!(caps.vision, Some(true));
    assert_eq!(caps.source, "gguf+config");
    assert!(
        d.notes.iter().any(|n| n.contains("/models/vl/mmproj.gguf")),
        "{:?}",
        d.notes
    );
}

/// A decision row (decision-models design §2.9): task `decision`, its one
/// route, and llama.cpp's and OpenRouter's output word.
#[test]
fn aux_decision_model() {
    let model = aux("laya", AuxKind::Decision, &[]);
    let caps = capabilities::for_aux(&model, None, ProjectorStatus::None, None)
        .capabilities
        .expect("capabilities");
    assert_eq!(caps.task, "decision");
    assert_eq!(caps.endpoints, ["/v1/systemone"]);
    assert_eq!(caps.input_modalities, Some(strings(&["text"])));
    assert_eq!(caps.output_modalities, Some(strings(&["decisions"])));
    assert_eq!(caps.vision, Some(false));
}

/// A catalog that states `decisions` publishes a decision model on its
/// route (OpenRouter's Jev entry, Appendix B.3), and OpenRouter's plural
/// `embeddings` an embedder.
#[test]
fn a_catalog_decision_model_and_an_openrouter_embedder() {
    let jev = parse_openai_entry(&json!({
        "id": "typesafe/jev-1.13", "context_length": 64000,
        "architecture": {"modality": "text->decisions", "input_modalities": ["text"],
                         "output_modalities": ["decisions"], "tokenizer": "Other",
                         "instruct_type": null},
        "pricing": {"prompt": "0.000000042", "completion": "0"},
    }))
    .expect("an entry");
    assert_eq!(jev.task.as_deref(), Some("decision"));
    let caps = capabilities::for_catalog(&jev, Protocol::OpenaiCompatible, "openrouter")
        .capabilities
        .expect("capabilities");
    assert_eq!(caps.task, "decision");
    assert_eq!(caps.endpoints, ["/v1/systemone"]);
    assert_eq!(caps.output_modalities, Some(strings(&["decisions"])));
    assert_eq!(
        capabilities::task::endpoints("decision", Protocol::Anthropic),
        Vec::<String>::new(),
        "only openai and llama_cpp upstreams serve the route"
    );

    let embedder = parse_openai_entry(&json!({
        "id": "openai/text-embedding-3-small",
        "architecture": {"input_modalities": ["text"], "output_modalities": ["embeddings"]},
    }))
    .expect("an entry");
    assert_eq!(embedder.task.as_deref(), Some("embedding"));
}

/// An owner's override may state the decision task and output, as §4.3's
/// TypeSafe alias needs, and the route follows the task.
#[test]
fn an_override_may_declare_a_decision_model() {
    let derived = capabilities::Derived::default();
    let d = capabilities::apply_owner_override(
        derived,
        &json!({"capabilities": {"task": "decision", "output_modalities": ["decisions"]}}),
        Protocol::OpenaiCompatible,
    )
    .expect("decision and decisions are in the vocabulary");
    let caps = d.capabilities.expect("capabilities");
    assert_eq!(caps.task, "decision");
    assert_eq!(caps.endpoints, ["/v1/systemone"]);
}

// ---------------------------------------------------------------------------
// Audio rows
// ---------------------------------------------------------------------------

fn audio(model_id: &str, task: &str) -> AudioModel {
    AudioModel {
        id: 9,
        model_id: model_id.into(),
        family: "qwen3_tts".into(),
        path: format!("audio/{model_id}"),
        task: task.into(),
        mode: "offline".into(),
        lazy: None,
        busy_timeout_ms: None,
        backend: None,
        threads: None,
        load_options: Default::default(),
        session_options: Default::default(),
        default_request_options: Default::default(),
        model_spec_override: None,
        config_id: None,
        weight_id: None,
        voice_presets: Default::default(),
        default_voice_preset: None,
        enabled: true,
        image: None,
        extra_run_args: None,
        warm_start: false,
        fallback: None,
        residency: None,
    }
}

#[test]
fn audio_tts() {
    let d = capabilities::for_audio(&audio("qwen3-tts", "tts"));
    let caps = d.capabilities.expect("capabilities");
    assert_eq!(caps.task, "tts");
    assert_eq!(caps.endpoints, ["/v1/audio/speech", "/v1/audio/voices"]);
    assert_eq!(caps.input_modalities, Some(strings(&["text"])));
    assert_eq!(caps.output_modalities, Some(strings(&["audio"])));
    assert_eq!(caps.vision, Some(false));
    assert_eq!(caps.tool_calls.unwrap().kind, "none");
    assert_eq!(caps.source, "config");
    assert!(d
        .notes
        .iter()
        .any(|n| n.contains("/v1/audio/speech") && n.contains("{model, input, voice}")));
}

#[test]
fn audio_asr() {
    let d = capabilities::for_audio(&audio("whisper-large", "asr"));
    let caps = d.capabilities.expect("capabilities");
    assert_eq!(caps.task, "asr");
    assert_eq!(
        caps.endpoints,
        [
            "/v1/audio/transcriptions",
            "/v1/audio/transcriptions/details"
        ]
    );
    assert_eq!(caps.input_modalities, Some(strings(&["audio"])));
    assert_eq!(caps.output_modalities, Some(strings(&["text"])));
    assert!(d
        .notes
        .iter()
        .any(|n| n.contains("multipart/form-data") && n.contains("{model, audio}")));
    assert!(
        d.notes
            .iter()
            .any(|n| n.contains("/v1/audio/transcriptions/details")),
        "an ASR row says where its word timings and speaker turns come out"
    );
}

/// Forced alignment takes both halves — a clip and the transcript to align it
/// against — and has an upload route of its own since audio.cpp grew one.
#[test]
fn audio_alignment() {
    let d = capabilities::for_audio(&audio("qwen3-align", "align"));
    let caps = d.capabilities.expect("capabilities");
    assert_eq!(caps.task, "align");
    assert_eq!(
        caps.endpoints,
        ["/v1/audio/alignments", "/v1/tasks/run", "/v1/tasks/stream"]
    );
    assert_eq!(caps.input_modalities, Some(strings(&["audio", "text"])));
    assert_eq!(caps.output_modalities, Some(strings(&["text"])));
    assert!(d
        .notes
        .iter()
        .any(|n| n.contains("/v1/audio/alignments") && n.contains("text")));
}

/// The tasks with no OpenAI shape are reached through the generic task
/// route, and their modalities are audio.cpp's business — absent, not guessed.
#[test]
fn audio_generic_task() {
    let d = capabilities::for_audio(&audio("demucs", "sep"));
    let caps = d.capabilities.expect("capabilities");
    assert_eq!(caps.task, "sep");
    assert_eq!(caps.endpoints, ["/v1/tasks/run", "/v1/tasks/stream"]);
    assert_eq!(caps.input_modalities, None);
    assert_eq!(caps.output_modalities, None);
    assert_eq!(caps.vision, None);
    assert!(d.notes.iter().any(|n| n.contains("Task 'sep'")));
}

// ---------------------------------------------------------------------------
// Serialization (§2.1: absent means unknown)
// ---------------------------------------------------------------------------

/// A minimal object must serialize to exactly its three known keys: no null
/// values, no empty `levels` / `control` arrays, nothing a consumer could
/// read as "the model cannot".
#[test]
fn unknown_fields_are_omitted_entirely() {
    let info = ModelInfo {
        id: "x".into(),
        context_length: None,
        pricing: None,
        created: None,
        max_output_tokens: None,
        input_modalities: None,
        output_modalities: None,
        task: None,
        reasoning: None,
        tools: None,
        structured_output: None,
        context_management: None,
    };
    let caps = capabilities::for_catalog(&info, Protocol::OpenaiCompatible, "u")
        .capabilities
        .unwrap();
    let v = serde_json::to_value(&caps).expect("serializes");
    // serde_json orders an object's keys alphabetically; what matters is the
    // set, i.e. that nothing unknown was emitted at all.
    let keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(keys, ["endpoints", "source", "task"]);
    assert!(!v.to_string().contains("null"));
}

/// The same rule one level down: a `fixed` reasoning object carries neither an
/// empty `levels` nor an empty `control`.
#[test]
fn empty_lists_inside_reasoning_are_omitted_too() {
    let info = parse_gemini_entry(&fixture("gemini_tts_no_thinking.json")).expect("parses");
    let caps = capabilities::for_catalog(&info, Protocol::Gemini, "gemini")
        .capabilities
        .unwrap();
    let v = serde_json::to_value(&caps).expect("serializes");
    let reasoning = v["reasoning"].as_object().expect("reasoning object");
    assert_eq!(
        reasoning.keys().map(String::as_str).collect::<Vec<_>>(),
        ["enabled", "kind"]
    );
    assert!(!v.to_string().contains("null"));
}

// ---------------------------------------------------------------------------
// Image rows (stable-diffusion.cpp) — image-generation design §5
// ---------------------------------------------------------------------------

fn image(model_id: &str) -> ImageModel {
    ImageModel {
        id: 11,
        model_id: model_id.into(),
        files: serde_json::Map::new(),
        args: serde_json::Map::new(),
        modes: vec![],
        edit: false,
        enabled: true,
        image: None,
        extra_run_args: None,
        warm_start: false,
        idle_seconds: 0,
        fallback: None,
        capabilities_override: None,
        peak_extra_bytes: None,
        peak_learned_at: None,
        idle_bytes: None,
        work_bytes: None,
        learned_key: None,
        prompt_style: None,
        preview_mode: None,
    }
}

/// The plain case: text in, one image out, one route, and none of the four
/// fields a diffusion pipeline has no answer for.
#[test]
fn image_generation_row() {
    let d = capabilities::for_image(&image("z-image-turbo"), None);
    let caps = d.capabilities.expect("capabilities");
    assert_eq!(caps.task, "image_generation");
    assert_eq!(caps.endpoints, ["/v1/images/generations"]);
    assert_eq!(caps.input_modalities, Some(strings(&["text"])));
    assert_eq!(caps.output_modalities, Some(strings(&["image"])));
    assert_eq!(caps.vision, Some(false));
    assert_eq!(caps.source, "config");
    // Absent stays absent: nothing here is published as a negative.
    assert_eq!(caps.reasoning, None);
    assert_eq!(caps.tool_calls, None);
    assert_eq!(caps.structured_output, None);
    assert_eq!(d.max_output_tokens, None);
    // And the serialized object carries no context window / token cap either.
    let v = serde_json::to_value(&caps).expect("serializes");
    for absent in [
        "reasoning",
        "tool_calls",
        "structured_output",
        "context_length",
        "max_output_tokens",
    ] {
        assert!(v.get(absent).is_none(), "{absent} must stay absent: {v}");
    }
}

/// An edit row gains the second route and the image input modality — and with
/// it `vision`, which is the boolean a client actually reads.
#[test]
fn image_edit_row_advertises_the_edits_route() {
    let mut row = image("flux-kontext");
    row.edit = true;
    let caps = capabilities::for_image(&row, None)
        .capabilities
        .expect("capabilities");
    assert_eq!(caps.task, "image_edit");
    assert_eq!(
        caps.endpoints,
        ["/v1/images/generations", "/v1/images/edits"]
    );
    assert_eq!(caps.input_modalities, Some(strings(&["text", "image"])));
    assert_eq!(caps.output_modalities, Some(strings(&["image"])));
    assert_eq!(caps.vision, Some(true));
}

/// A row that only does video says so, and its output modality is `video` —
/// the one place the class publishes something other than an image.
#[test]
fn video_only_row_is_published_as_video_generation() {
    let mut row = image("wan-2.2");
    row.modes = vec!["vid_gen".into()];
    let caps = capabilities::for_image(&row, None)
        .capabilities
        .expect("capabilities");
    assert_eq!(caps.task, "video_generation");
    assert_eq!(caps.output_modalities, Some(strings(&["video"])));
    // No /v1 route serves a clip, and the images routes refuse a pipeline
    // that draws no still (video-generation design §3).
    assert!(caps.endpoints.is_empty(), "{:?}", caps.endpoints);

    // A row that does both is an image generator that can also do video: the
    // published task is what the routes can serve.
    let mut both = image("wan-2.2");
    both.modes = vec!["img_gen".into(), "vid_gen".into()];
    let caps = capabilities::for_image(&both, None)
        .capabilities
        .expect("capabilities");
    assert_eq!(caps.task, "image_generation");
    assert_eq!(caps.endpoints, ["/v1/images/generations"]);
    assert_eq!(caps.output_modalities, Some(strings(&["image", "video"])));

    // `modes` is not checked when a row is saved. A row whose modes name
    // neither word is the image row it always was, not a video row.
    let mut other = image("old-row");
    other.modes = vec!["txt2img".into()];
    let derived = capabilities::for_image(&other, None);
    let caps = derived.capabilities.expect("capabilities");
    assert_eq!(caps.task, "image_generation");
    assert_eq!(caps.endpoints, ["/v1/images/generations"]);
    assert_eq!(caps.output_modalities, Some(strings(&["image"])));
    assert!(
        !derived.notes.iter().any(|n| n.contains("Video lab")),
        "{:?}",
        derived.notes
    );
}

/// The owner's override deep-merges over the derived object exactly as it does
/// for every other class, and the result is attributed to them.
#[test]
fn an_image_rows_override_merges_over_the_derived_object() {
    let row = image("z-image-turbo");
    let derived = capabilities::for_image(&row, None);
    let applied = capabilities::apply_owner_override(
        derived,
        &json!({
            "capabilities": {"output_modalities": ["image", "video"]},
            "notes": ["This box renders 512x512 in half a second."],
        }),
        Protocol::OpenaiCompatible,
    )
    .expect("a well-formed override applies");
    let caps = applied.capabilities.expect("capabilities");
    assert_eq!(caps.output_modalities, Some(strings(&["image", "video"])));
    // Untouched keys survive the merge, and the source names the owner.
    assert_eq!(caps.task, "image_generation");
    assert_eq!(caps.endpoints, ["/v1/images/generations"]);
    assert_eq!(caps.source, "owner");
    assert!(applied
        .notes
        .iter()
        .any(|n| n.contains("renders 512x512 in half a second")));
}

/// A cloud entry whose catalog says its output is an image (or a video) gets
/// the image task and publishes no route, with a note saying why
/// (decision-models design §6.2, revising image-generation §5): lmgw's image
/// routes post to the upstream's `/images/generations` and `/images/edits`,
/// which OpenRouter, whose catalog shape this is, does not document. An
/// owner's override states the routes of a provider that serves them.
#[test]
fn a_cloud_catalog_image_model_publishes_no_route_until_the_owner_states_one() {
    for (outputs, task) in [("image", "image_generation"), ("video", "video_generation")] {
        let entry = json!({
            "id": "black-forest-labs/flux-1.1-pro",
            "architecture": {"input_modalities": ["text", "image"], "output_modalities": [outputs]},
        });
        let info = parse_openai_entry(&entry).expect("parses");
        assert_eq!(info.task.as_deref(), Some(task));
        let d = capabilities::for_catalog(&info, Protocol::OpenaiCompatible, "bfl");
        let caps = d.capabilities.clone().expect("capabilities");
        assert_eq!(caps.task, task);
        assert!(caps.endpoints.is_empty(), "{task}: {:?}", caps.endpoints);
        assert_eq!(caps.output_modalities, Some(strings(&[outputs])));
        assert_eq!(caps.vision, Some(true));
        assert_eq!(caps.source, "catalog");
        assert!(
            d.notes[0].contains("No lmgw route is verified") && d.notes[0].contains("POST /images"),
            "{:?}",
            d.notes
        );

        let owned = capabilities::apply_owner_override(
            d,
            &json!({"capabilities": {"endpoints": ["/v1/images/generations"]}}),
            Protocol::OpenaiCompatible,
        )
        .expect("an override may state the routes");
        let caps = owned.capabilities.expect("capabilities");
        assert_eq!(caps.endpoints, ["/v1/images/generations"]);
        assert_eq!(caps.source, "owner");
    }
}

/// A chat model that can *also* draw (`[text, image]` out, which is how the
/// Gemini image models appear in an OpenRouter-shaped catalog) keeps its chat
/// routes. `task` picks the endpoints, so calling it an image generator would
/// take `/v1/chat/completions` — the route it is actually used through — away
/// from it.
#[test]
fn a_chat_model_that_also_outputs_images_stays_chat() {
    let entry = json!({
        "id": "google/gemini-3-flash-image",
        "architecture": {
            "input_modalities": ["text", "image"],
            "output_modalities": ["text", "image"],
        },
    });
    let info = parse_openai_entry(&entry).expect("parses");
    assert_eq!(info.task.as_deref(), Some("chat"));
    let caps = capabilities::for_catalog(&info, Protocol::OpenaiCompatible, "kilo")
        .capabilities
        .expect("capabilities");
    assert_eq!(caps.task, "chat");
    assert!(caps.endpoints.iter().any(|e| e == "/v1/chat/completions"));
}

// ---------------------------------------------------------------------------
// A silent OpenAI catalog: the name says the task (realtime live run 3, D1)
// ---------------------------------------------------------------------------

/// `api.openai.com/v1/models` lists `{id, object, created, owned_by}` and
/// nothing else. Taking every such entry for a chat model published the
/// chat routes (and `/v1/realtime`) on OpenAI's speech models, and refused
/// them as a session's TTS and ASR. The name says what they are.
#[test]
fn a_silent_openai_catalog_entry_takes_its_task_from_its_name() {
    let entry = |id: &str| json!({"id": id, "object": "model", "created": 1, "owned_by": "openai"});
    for (id, task, endpoints) in [
        ("gpt-4o-mini-tts", "tts", vec!["/v1/audio/speech"]),
        ("tts-1-hd", "tts", vec!["/v1/audio/speech"]),
        (
            "gpt-4o-mini-transcribe",
            "asr",
            vec!["/v1/audio/transcriptions"],
        ),
        ("whisper-1", "asr", vec!["/v1/audio/transcriptions"]),
        ("gpt-realtime", "realtime", vec![]),
        ("gpt-4o-mini", "chat", CHAT_OPENAI.to_vec()),
    ] {
        let info = parse_openai_entry(&entry(id)).expect("parses");
        assert_eq!(info.task, None, "the catalog states none for {id}");
        let d = capabilities::for_catalog(&info, Protocol::OpenaiCompatible, "openai");
        let caps = d.capabilities.expect("capabilities");
        assert_eq!(caps.task, task, "{id}");
        assert_eq!(caps.endpoints, strings(&endpoints), "{id}");
        assert_eq!(caps.source, "catalog");
        assert_eq!(
            d.notes[0].contains("by OpenAI's naming"),
            task != "chat",
            "{id}: {:?}",
            d.notes
        );
    }
    // A catalog that states its modalities is not second-guessed.
    let stated = json!({"id": "vendor/some-tts", "architecture": {"output_modalities": ["text"]}});
    let info = parse_openai_entry(&stated).expect("parses");
    let caps = capabilities::for_catalog(&info, Protocol::OpenaiCompatible, "kilo")
        .capabilities
        .unwrap();
    assert_eq!(caps.task, "chat");
    // Nor is another protocol's catalog read by OpenAI's naming.
    let info = ModelInfo {
        id: "gemini-2.5-flash-preview-tts".into(),
        ..Default::default()
    };
    let caps = capabilities::for_catalog(&info, Protocol::Gemini, "gemini")
        .capabilities
        .unwrap();
    assert_eq!(caps.task, "chat");
}
