//! `capabilities::for_local_row` — the GGUF+config derivation of a local
//! llama.cpp chat row, per
//! `docs/design/2026-09-17-model-capabilities-design.md` §3.2–§3.4
//! and §3.6.
//!
//! Every case is a hand-built row plus the real chat template of the model it
//! claims to be (the checked-in fixtures under `tests/fixtures/chat_templates/`,
//! the same ones `gguf::TemplateSignals` is tested against), so a rule that
//! stops matching the templates on disk fails here rather than in production.
//! The builder is pure, so none of this touches the filesystem.

use lmgw_core::capabilities::{self, ProjectorStatus};
use lmgw_core::config::{LlamaParams, LocalModel};
use lmgw_core::gguf::{ModelSummary, TemplateSignals};
use lmgw_core::ir::{Params, ReasoningControl};
use lmgw_core::llama_facts::TemplateSaid;

const QWEN38: &str = include_str!("../fixtures/chat_templates/qwen3.8.jinja");
const GEMMA4: &str = include_str!("../fixtures/chat_templates/gemma4.jinja");
const QWEN36: &str = include_str!("../fixtures/chat_templates/qwen3.6.jinja");
const MEDGEMMA: &str = include_str!("../fixtures/chat_templates/medgemma.jinja");
const COHERE_NORTH: &str = include_str!("../fixtures/chat_templates/cohere-north.jinja");
const MUSE_GLIMMER: &str = include_str!("../fixtures/chat_templates/muse-glimmer.jinja");
const INKLING2: &str = include_str!("../fixtures/chat_templates/inkling2.jinja");

fn weights(tpl: &str) -> ModelSummary {
    ModelSummary {
        architecture: Some("qwen3".into()),
        has_chat_template: true,
        chat_template: Some(tpl.to_string()),
        signals: Some(TemplateSignals::from_template(tpl)),
        ..Default::default()
    }
}

fn mmproj(vision: Option<bool>, audio: Option<bool>) -> ModelSummary {
    ModelSummary {
        general_type: Some("mmproj".into()),
        is_mmproj: true,
        has_vision_encoder: vision,
        has_audio_encoder: audio,
        ..Default::default()
    }
}

fn row(model_id: &str, params: LlamaParams, args: &[&str]) -> LocalModel {
    LocalModel {
        id: 1,
        model_id: model_id.into(),
        gguf_path: format!("{model_id}/weights.gguf"),
        params,
        args: args.iter().map(|s| s.to_string()).collect(),
        idle_seconds: 300,
        enabled: true,
        public: true,
        image: None,
        extra_run_args: None,
        warm_start: false,
        fallback: None,
        capabilities_override: None,
        ladder: vec![],
    }
}

/// The row the design's §2.1 example is written against: Qwen3.8 served with
/// `--reasoning on --reasoning-effort low --reasoning-preserve`.
fn qwen38_row() -> LocalModel {
    row(
        "qwen3.8-27b-reason",
        LlamaParams {
            reasoning: Some("on".into()),
            reasoning_effort: Some("low".into()),
            reasoning_preserve: Some(true),
            ..Default::default()
        },
        &[],
    )
}

fn derive(model: &LocalModel, tpl: &str) -> capabilities::Derived {
    capabilities::for_local_row(
        model,
        Some(&weights(tpl)),
        None,
        None,
        ProjectorStatus::None,
        None,
    )
}

// ---------------------------------------------------------------------------
// Reasoning (§3.2)
// ---------------------------------------------------------------------------

#[test]
fn qwen38_reasoning_on_at_low_is_levels() {
    let d = derive(&qwen38_row(), QWEN38);
    let caps = d.capabilities.expect("capabilities");
    assert_eq!(caps.task, "chat");
    assert_eq!(
        caps.endpoints,
        [
            "/v1/chat/completions",
            "/v1/messages",
            "/v1/responses",
            "/v1/completions"
        ]
    );
    assert_eq!(caps.source, "gguf+config");

    let r = caps.reasoning.expect("reasoning");
    assert_eq!(r.kind, "levels");
    assert_eq!(r.enabled, Some(true));
    assert_eq!(r.levels, ["low", "medium", "high", "xhigh"]);
    assert_eq!(r.default.as_deref(), Some("low"));
    assert_eq!(r.can_disable, Some(true));
    assert_eq!(r.preserve_history, Some(true));
    assert_eq!(r.budget_tokens, None);
    assert_eq!(
        r.control,
        [
            "x-lmgw-reasoning",
            "x-lmgw-reasoning-effort",
            "reasoning_effort",
            "chat_template_kwargs.enable_thinking"
        ],
        "the budget header is not listed for local rows (§5.3 rev 2)"
    );

    let t = caps.tool_calls.expect("tool_calls");
    assert_eq!(t.kind, "native");
    assert_eq!(t.parallel, Some(true));
    assert_eq!(t.format.as_deref(), Some("qwen-xml"));

    let s = caps.structured_output.expect("structured_output");
    assert_eq!(s.json_schema, Some(true));
    assert_eq!(s.json_object, Some(true));
}

/// Inkling 2 Mini as it was published on 2026-11-24 before its template was
/// read right: `toggle` without levels and `text` tool calls of an unknown
/// format, while the running llama-server took every level and returned
/// structured calls. Its levels are its template's table, its default that
/// table's 0.9, and no request switches its thinking off: the template reads
/// no `enable_thinking`, and at its lowest level the model still thought.
#[test]
fn inkling2_is_levels_with_native_tool_calls() {
    let d = derive(
        &row("inkling-2-mini", LlamaParams::default(), &[]),
        INKLING2,
    );
    let caps = d.capabilities.expect("capabilities");

    let r = caps.reasoning.expect("reasoning");
    assert_eq!(r.kind, "levels");
    assert_eq!(r.enabled, Some(true));
    assert_eq!(
        r.levels,
        ["minimal", "low", "medium", "high", "xhigh", "max"]
    );
    assert_eq!(r.default.as_deref(), Some("high"));
    assert_eq!(r.can_disable, Some(false));
    assert_eq!(r.control, ["x-lmgw-reasoning-effort", "reasoning_effort"]);

    let t = caps.tool_calls.expect("tool_calls");
    assert_eq!(t.kind, "native");
    assert_eq!(t.parallel, Some(true));
    assert_eq!(t.format.as_deref(), Some("inkling"));

    assert!(
        d.notes.iter().any(|n| n.contains(
            "Reasoning is ON by default at effort 'high'. Per request: header \
             x-lmgw-reasoning-effort: minimal|low|medium|high|xhigh|max, or body reasoning_effort."
        )),
        "{:#?}",
        d.notes
    );
    assert!(
        !d.notes.iter().any(|n| n.contains("does not recognise")),
        "{:#?}",
        d.notes
    );
}

// ---------------------------------------------------------------------------
// What the row's llama-server said about its template (§3.7)
// ---------------------------------------------------------------------------

fn said(caps: &[(&str, bool)], took: Option<&[&str]>, refused: &[&str]) -> TemplateSaid {
    let strings = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    TemplateSaid {
        caps: caps.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
        effort_levels: took.map(strings),
        effort_rejected: Some(strings(refused)),
        build_info: Some("b12648-44d50873b".into()),
    }
}

fn derive_said(model: &LocalModel, tpl: &str, said: &TemplateSaid) -> capabilities::Derived {
    capabilities::for_local_row_said(
        model,
        Some(&weights(tpl)),
        None,
        None,
        ProjectorStatus::None,
        None,
        Some(said),
    )
}

/// A template lmgw has never seen, in the shape Inkling 2's was before its
/// marker and its table were known: tools behind a marker of its own, the
/// effort looked up where no text rule finds it.
const UNSEEN: &str = "{%- if tools -%}{{ '<|declare|>' ~ (tools | tojson) }}{%- endif -%}\
    {%- for m in messages -%}{{ m.content }}\
    {%- for tc in m.tool_calls -%}{{ '<|invoke|>' ~ tc.function.name }}{%- endfor -%}\
    {%- endfor -%}\
    {{ '<|effort|>' ~ lookup(reasoning_effort) }}{{ message.reasoning_content }}";

/// The text of such a template says `text` tool calls and a toggle; its
/// server says it renders the tools and took four efforts, and the row is
/// published by that.
#[test]
fn the_servers_word_makes_an_unseen_template_native_with_levels() {
    let model = row("unseen", LlamaParams::default(), &[]);
    let text = derive(&model, UNSEEN).capabilities.unwrap();
    assert_eq!(text.source, "gguf+config");
    assert_eq!(text.tool_calls.as_ref().unwrap().kind, "text");
    assert_eq!(text.reasoning.as_ref().unwrap().kind, "toggle");

    let server = said(
        &[
            ("supports_tools", true),
            ("supports_parallel_tool_calls", true),
            ("supports_reasoning_effort", true),
        ],
        Some(&["none", "minimal", "low", "high", "max"]),
        &[],
    );
    let d = derive_said(&model, UNSEEN, &server);
    let caps = d.capabilities.unwrap();
    assert_eq!(caps.source, "gguf+props+config");
    let t = caps.tool_calls.unwrap();
    assert_eq!(
        (t.kind.as_str(), t.parallel, t.format.as_deref()),
        ("native", Some(true), Some("unknown"))
    );
    let r = caps.reasoning.unwrap();
    assert_eq!(r.kind, "levels");
    assert_eq!(r.levels, ["minimal", "low", "high", "max"]);
    assert_eq!(r.can_disable, Some(false));
    assert_eq!(r.control, ["x-lmgw-reasoning-effort", "reasoning_effort"]);
    assert!(
        d.notes.iter().any(|n| n.contains(
            "llama-server parses this model's native tool-call syntax into structured tool_calls"
        )),
        "{:#?}",
        d.notes
    );
    // It took `none` as an effort: an off reaches it as that.
    assert!(
        d.notes
            .iter()
            .any(|n| n.contains("reaches it as the effort \"none\"")),
        "{:#?}",
        d.notes
    );
}

/// The server lists two efforts that render alike once, and raises on
/// others (Qwen3.8-27B's answer at b12648): the text's `high` stays beside
/// the server's `xhigh`, nothing it refused is published, and where the two
/// agree nothing changes but the source.
#[test]
fn the_servers_levels_are_added_to_the_texts_and_its_refusals_taken_out() {
    let qwen = said(
        &[
            ("supports_tools", true),
            ("supports_reasoning_effort", true),
        ],
        Some(&["low", "medium", "xhigh"]),
        &["minimal", "max"],
    );
    let text = derive(&qwen38_row(), QWEN38).capabilities.unwrap();
    let mut with = derive_said(&qwen38_row(), QWEN38, &qwen)
        .capabilities
        .unwrap();
    assert_eq!(
        with.reasoning.as_ref().unwrap().levels,
        ["low", "medium", "high", "xhigh"]
    );
    assert_eq!(with.source, "gguf+props+config");
    with.source = text.source.clone();
    assert_eq!(with, text);

    // A level the text names and the server's template raised on.
    let refusing = said(&[], Some(&["low", "medium", "xhigh"]), &["high"]);
    let r = derive_said(&qwen38_row(), QWEN38, &refusing)
        .capabilities
        .unwrap()
        .reasoning
        .unwrap();
    assert_eq!(r.levels, ["low", "medium", "xhigh"]);
}

/// A template that falls back to an effort its server raised on: the level
/// is taken out and no default is published, where the text alone names it.
#[test]
fn a_default_the_server_refused_is_not_published() {
    const TPL: &str = "{%- set e = reasoning_effort | default('medium') -%}\
        {%- if e == 'low' -%}a{%- elif e == 'medium' -%}b{%- elif e == 'high' -%}c{%- endif -%}\
        <think>{{ messages }}";
    let model = row("defaulting", LlamaParams::default(), &[]);
    let text = derive(&model, TPL).capabilities.unwrap().reasoning.unwrap();
    assert_eq!(
        (text.kind.as_str(), text.default.as_deref()),
        ("levels", Some("medium"))
    );
    let refusing = said(
        &[("supports_reasoning_effort", true)],
        Some(&["low", "high"]),
        &["medium"],
    );
    let r = derive_said(&model, TPL, &refusing)
        .capabilities
        .unwrap()
        .reasoning
        .unwrap();
    assert_eq!(r.levels, ["low", "high"]);
    assert_eq!(r.default, None);
    // One it took stays.
    let taking = said(&[], Some(&["low", "medium", "high"]), &[]);
    let r = derive_said(&model, TPL, &taking)
        .capabilities
        .unwrap()
        .reasoning
        .unwrap();
    assert_eq!(r.default.as_deref(), Some("medium"));
}

/// `supports_tools` decides what llama-server does with a request's tools,
/// so its no stands against a text that names them; a no about effort takes
/// nothing away, and a server that said nothing of either changes nothing.
#[test]
fn the_servers_no_stands_for_tools_and_not_for_effort() {
    let no = said(
        &[
            ("supports_tools", false),
            ("supports_reasoning_effort", false),
        ],
        Some(&[]),
        &[],
    );
    let caps = derive_said(&qwen38_row(), QWEN38, &no)
        .capabilities
        .unwrap();
    let t = caps.tool_calls.unwrap();
    assert_eq!(
        (t.kind.as_str(), t.parallel, t.format),
        ("none", None, None)
    );
    let r = caps.reasoning.unwrap();
    assert_eq!(r.kind, "levels");
    assert_eq!(r.levels, ["low", "medium", "high", "xhigh"]);

    let silent = said(&[("supports_system_role", true)], None, &[]);
    let text = derive(&qwen38_row(), QWEN38).capabilities.unwrap();
    let mut with = derive_said(&qwen38_row(), QWEN38, &silent)
        .capabilities
        .unwrap();
    with.source = text.source.clone();
    assert_eq!(with, text);
}

/// `--reasoning off` on a `levels` template stays `levels`: the request can
/// turn it back on, which is exactly what the kind is meant to convey (§3.2).
#[test]
fn qwen38_reasoning_off_keeps_levels_and_reports_disabled() {
    let model = row(
        "qwen3.8-27b",
        LlamaParams {
            reasoning: Some("off".into()),
            ..Default::default()
        },
        &[],
    );
    let r = derive(&model, QWEN38)
        .capabilities
        .unwrap()
        .reasoning
        .unwrap();
    assert_eq!(r.kind, "levels");
    assert_eq!(r.enabled, Some(false));
    assert_eq!(r.levels, ["low", "medium", "high", "xhigh"]);
    assert_eq!(
        r.default.as_deref(),
        Some("xhigh"),
        "no --reasoning-effort on the row ⇒ the template's own default"
    );
}

/// A zero budget is reported as `enabled: false`, never as a budget (§3.2).
#[test]
fn reasoning_budget_zero_is_disabled_not_a_budget() {
    let model = row(
        "qwen3.8-27b",
        LlamaParams {
            reasoning: Some("on".into()),
            reasoning_budget: Some(0),
            ..Default::default()
        },
        &[],
    );
    let r = derive(&model, QWEN38)
        .capabilities
        .unwrap()
        .reasoning
        .unwrap();
    assert_eq!(r.enabled, Some(false), "budget 0 beats --reasoning on");
    assert_eq!(r.budget_tokens, None);
}

#[test]
fn positive_reasoning_budget_is_published() {
    let model = row(
        "qwen3.8-27b",
        LlamaParams {
            reasoning_budget: Some(8192),
            ..Default::default()
        },
        &[],
    );
    let r = derive(&model, QWEN38)
        .capabilities
        .unwrap()
        .reasoning
        .unwrap();
    assert_eq!(r.budget_tokens, Some(8192));
    assert_eq!(
        r.enabled,
        Some(true),
        "nothing configured ⇒ on, as llama-server renders a template that can think"
    );
}

#[test]
fn chat_template_kwargs_enable_thinking_false_disables() {
    let mut kwargs = serde_json::Map::new();
    kwargs.insert("enable_thinking".into(), serde_json::Value::Bool(false));
    let model = row(
        "qwen3.8-27b",
        LlamaParams {
            chat_template_kwargs: kwargs,
            ..Default::default()
        },
        &[],
    );
    let r = derive(&model, QWEN38)
        .capabilities
        .unwrap()
        .reasoning
        .unwrap();
    assert_eq!(r.enabled, Some(false));
}

/// `reasoning_effort` written into the freeform kwargs is the same template
/// variable as `--reasoning-effort` (`LlamaParams::fold_reasoning_effort`), so
/// it is the published default even on a row that never went through the
/// loader's fold.
#[test]
fn reasoning_effort_from_chat_template_kwargs_is_the_default() {
    let mut kwargs = serde_json::Map::new();
    kwargs.insert("reasoning_effort".into(), "medium".into());
    let model = row(
        "qwen3.8-27b",
        LlamaParams {
            chat_template_kwargs: kwargs,
            ..Default::default()
        },
        &[],
    );
    let r = derive(&model, QWEN38)
        .capabilities
        .unwrap()
        .reasoning
        .unwrap();
    assert_eq!(r.default.as_deref(), Some("medium"));
}

/// gemma4 reads `enable_thinking` but no effort variable ⇒ `toggle`. Its
/// template's own `| default(false)` never applies: llama-server hands every
/// render `enable_thinking` true where the template can think and the row
/// says nothing (design §3.2; b12767, 12 of 13 answers carried a trace), so
/// that row is on.
#[test]
fn gemma4_unconfigured_is_a_toggle_defaulting_on() {
    let model = row("gemma4-e4b", LlamaParams::default(), &[]);
    let caps = derive(&model, GEMMA4).capabilities.unwrap();
    let r = caps.reasoning.unwrap();
    assert_eq!(r.kind, "toggle");
    assert_eq!(r.enabled, Some(true));
    assert!(r.levels.is_empty());
    assert_eq!(r.default, None, "a toggle template reads no effort level");
    assert_eq!(r.can_disable, Some(true));
    // Only the switch pair: nothing this template reads is filled from a
    // request's `reasoning_effort`, so advertising the effort controls would
    // point a client at a header that changes nothing.
    assert_eq!(
        r.control,
        ["x-lmgw-reasoning", "chat_template_kwargs.enable_thinking"]
    );
    assert_eq!(caps.tool_calls.unwrap().format.as_deref(), Some("gemma"));
}

#[test]
fn gemma4_with_reasoning_on_is_enabled() {
    let model = row(
        "gemma4-e4b-reason",
        LlamaParams {
            reasoning: Some("on".into()),
            ..Default::default()
        },
        &[],
    );
    let r = derive(&model, GEMMA4)
        .capabilities
        .unwrap()
        .reasoning
        .unwrap();
    assert_eq!(r.kind, "toggle");
    assert_eq!(r.enabled, Some(true));
}

/// Every setting on the row that switches the engine's thinking off is off
/// on gemma4 too, whatever its template's default says: `--reasoning off`,
/// `--reasoning-budget 0` and the kwarg.
#[test]
fn gemma4_switched_off_on_the_row_is_off() {
    let mut kwargs = serde_json::Map::new();
    kwargs.insert("enable_thinking".into(), serde_json::Value::Bool(false));
    for (what, params) in [
        (
            "--reasoning off",
            LlamaParams {
                reasoning: Some("off".into()),
                ..Default::default()
            },
        ),
        (
            "--reasoning-budget 0",
            LlamaParams {
                reasoning_budget: Some(0),
                ..Default::default()
            },
        ),
        (
            "chat_template_kwargs.enable_thinking false",
            LlamaParams {
                chat_template_kwargs: kwargs.clone(),
                ..Default::default()
            },
        ),
    ] {
        let model = row("gemma4-e4b", params, &[]);
        let r = derive(&model, GEMMA4)
            .capabilities
            .unwrap()
            .reasoning
            .unwrap();
        assert_eq!(r.kind, "toggle", "{what}");
        assert_eq!(r.enabled, Some(false), "{what}");
    }
}

/// `--reasoning auto` is llama-server's own default, so it is the
/// unconfigured row: on.
#[test]
fn gemma4_with_reasoning_auto_is_on() {
    let model = row(
        "gemma4-e4b",
        LlamaParams {
            reasoning: Some("auto".into()),
            ..Default::default()
        },
        &[],
    );
    let r = derive(&model, GEMMA4)
        .capabilities
        .unwrap()
        .reasoning
        .unwrap();
    assert_eq!(r.enabled, Some(true));
}

/// A typed `jinja: true` (`--jinja`) changes nothing: the official server
/// renders the template either way, and the builder does not know a row's
/// engine yet, so an ik row is not told apart (design §3.2, gap 3).
#[test]
fn gemma4_with_jinja_on_the_row_is_on() {
    let model = row(
        "gemma4-e4b-ik",
        LlamaParams {
            jinja: true,
            ..Default::default()
        },
        &[],
    );
    let r = derive(&model, GEMMA4)
        .capabilities
        .unwrap()
        .reasoning
        .unwrap();
    assert_eq!(r.enabled, Some(true));
}

/// A remembered `/props` answer states no thinking default (design §3.7): the
/// row stays on, with the server's word on its tools.
#[test]
fn gemma4_with_a_remembered_props_answer_stays_on() {
    let model = row("gemma4-e4b", LlamaParams::default(), &[]);
    let d = derive_said(
        &model,
        GEMMA4,
        &said(
            &[
                ("supports_tools", true),
                ("supports_reasoning_effort", false),
            ],
            Some(&[]),
            &[],
        ),
    );
    let caps = d.capabilities.unwrap();
    assert_eq!(caps.source, "gguf+props+config");
    let r = caps.reasoning.unwrap();
    assert_eq!(r.kind, "toggle");
    assert_eq!(r.enabled, Some(true));
}

fn gemma4_enabled(params: LlamaParams, args: &[&str]) -> Option<bool> {
    let model = row("gemma4-e4b", params, args);
    derive(&model, GEMMA4)
        .capabilities
        .unwrap()
        .reasoning
        .unwrap()
        .enabled
}

/// The loader hoists only the long `--reasoning`; `-rea` stays in the
/// freeform args, and llama-server takes either spelling (`common/arg.cpp`),
/// with its own words for on and off.
#[test]
fn a_freeform_reasoning_switch_is_what_the_engine_does() {
    for (args, want) in [
        (&["-rea", "off"][..], false),
        (&["-rea", "on"][..], true),
        (&["--reasoning", "off"][..], false),
        (&["-rea", "0"][..], false),
        (&["-rea", "disabled"][..], false),
        (&["-rea", "auto"][..], true),
        (&["--reasoning-budget", "0"][..], false),
        (
            &["--chat-template-kwargs", r#"{"enable_thinking":false}"#][..],
            false,
        ),
    ] {
        assert_eq!(
            gemma4_enabled(LlamaParams::default(), args),
            Some(want),
            "{args:?}"
        );
    }
}

/// llama-server's parser lets a repeated `-rea` overwrite the earlier one,
/// and `auto` writes nothing, so an earlier off stands; the underscore
/// spellings it maps to dashes count as the dashed ones; the typed
/// `reasoning` takes all of its words, not only `on` and `off`.
#[test]
fn repeated_underscored_and_typed_engine_words() {
    for (args, want) in [
        (&["-rea", "off", "-rea", "on"][..], true),
        (&["-rea", "on", "-rea", "off"][..], false),
        (&["-rea", "off", "-rea", "auto"][..], false),
        (
            &["--chat_template_kwargs", r#"{"enable_thinking":false}"#][..],
            false,
        ),
        (&["--reasoning_budget", "0"][..], false),
    ] {
        assert_eq!(
            gemma4_enabled(LlamaParams::default(), args),
            Some(want),
            "{args:?}"
        );
    }
    let r = derive(
        &row("gemma4-e4b", LlamaParams::default(), &["--no_jinja"]),
        GEMMA4,
    )
    .capabilities
    .unwrap()
    .reasoning
    .unwrap();
    assert_eq!((r.kind.as_str(), r.enabled), ("fixed", Some(false)));
    for (word, want) in [
        ("enabled", true),
        ("1", true),
        ("0", false),
        ("disabled", false),
    ] {
        let typed = LlamaParams {
            reasoning: Some(word.into()),
            ..Default::default()
        };
        assert_eq!(gemma4_enabled(typed, &[]), Some(want), "{word}");
    }
}

/// A freeform flag whose key a typed one took is dropped from the argv
/// (`runtime::argv::push_freeform_args`), so the typed value is the one the
/// engine sees.
#[test]
fn a_freeform_switch_beside_the_typed_one_is_dropped() {
    let typed_on = LlamaParams {
        reasoning: Some("on".into()),
        ..Default::default()
    };
    assert_eq!(
        gemma4_enabled(typed_on.clone(), &["-rea", "off"]),
        Some(true)
    );
    assert_eq!(
        gemma4_enabled(typed_on, &["--reasoning-budget", "0"]),
        Some(false),
        "the budget is a key of its own"
    );
}

/// `--chat-template-kwargs` is rendered after `--reasoning`, and llama-server
/// lets the later of the two write `enable_thinking`: the kwarg decides when
/// both are set and disagree, and a freeform `-rea` after both decides over
/// a typed kwarg alone.
#[test]
fn the_later_switch_on_the_argv_wins() {
    let kwarg = |on: bool| {
        let mut m = serde_json::Map::new();
        m.insert("enable_thinking".into(), serde_json::Value::Bool(on));
        m
    };
    let both = |reasoning: &str, on: bool| LlamaParams {
        reasoning: Some(reasoning.into()),
        chat_template_kwargs: kwarg(on),
        ..Default::default()
    };
    assert_eq!(gemma4_enabled(both("on", false), &[]), Some(false));
    assert_eq!(gemma4_enabled(both("off", true), &[]), Some(true));
    let kwarg_on = LlamaParams {
        chat_template_kwargs: kwarg(true),
        ..Default::default()
    };
    assert_eq!(gemma4_enabled(kwarg_on, &["-rea", "off"]), Some(false));
}

/// `--no-jinja` in the freeform args: llama-server renders no chat template,
/// so nothing switches thinking and the row is `fixed` off. The last of
/// `--jinja` / `--no-jinja` counts, and the typed `jinja` is rendered first.
#[test]
fn a_freeform_no_jinja_is_fixed_off() {
    let caps = |params: LlamaParams, args: &[&str]| {
        derive(&row("gemma4-e4b", params, args), GEMMA4)
            .capabilities
            .unwrap()
            .reasoning
            .unwrap()
    };
    for (params, args) in [
        (LlamaParams::default(), &["--no-jinja"][..]),
        (
            LlamaParams {
                jinja: true,
                ..Default::default()
            },
            &["--no-jinja"][..],
        ),
        (
            LlamaParams {
                reasoning: Some("on".into()),
                ..Default::default()
            },
            &["--no-jinja"][..],
        ),
    ] {
        let r = caps(params, args);
        assert_eq!(r.kind, "fixed", "{args:?}");
        assert_eq!(r.enabled, Some(false), "{args:?}");
        assert!(r.control.is_empty());
    }
    let r = caps(LlamaParams::default(), &["--no-jinja", "--jinja"]);
    assert_eq!((r.kind.as_str(), r.enabled), ("toggle", Some(true)));
}

/// A freeform `--chat-template` makes the server render a template lmgw
/// does not read: the published value stays the model file's, and the notes
/// say where it was read.
#[test]
fn a_freeform_chat_template_keeps_the_model_files_reading() {
    let d = derive(
        &row(
            "gemma4-e4b",
            LlamaParams::default(),
            &["--chat-template", "chatml"],
        ),
        GEMMA4,
    );
    let r = d.capabilities.unwrap().reasoning.unwrap();
    assert_eq!((r.kind.as_str(), r.enabled), ("toggle", Some(true)));
    assert!(
        d.notes.iter().any(|n| n
            == "This row's extra llama-server flags set --chat-template, so llama-server \
                renders that template; lmgw does not read it yet, and the reasoning and tool \
                calls published here are read from the chat template in the model file."),
        "{:#?}",
        d.notes
    );
}

/// An alias' own off sits over the row's engine default (§3.6).
#[test]
fn an_alias_off_over_an_unconfigured_gemma4_row_is_off() {
    let model = row("gemma4-e4b", LlamaParams::default(), &[]);
    let overrides = Params {
        reasoning: Some(ReasoningControl {
            enabled: Some(false),
            ..Default::default()
        }),
        ..Default::default()
    };
    let r = capabilities::for_local_row(
        &model,
        Some(&weights(GEMMA4)),
        None,
        None,
        ProjectorStatus::None,
        Some(&overrides),
    )
    .capabilities
    .unwrap()
    .reasoning
    .unwrap();
    assert_eq!(r.enabled, Some(false));
}

/// Qwen3.6 states no default of its own (`enable_thinking is defined and …
/// is false` only): on, as before.
#[test]
fn qwen36_unconfigured_is_on() {
    let model = row("qwen3.6-35b", LlamaParams::default(), &[]);
    let r = derive(&model, QWEN36)
        .capabilities
        .unwrap()
        .reasoning
        .unwrap();
    assert_eq!(r.kind, "toggle");
    assert_eq!(r.enabled, Some(true));
}

/// Cohere North compares `reasoning_effort` against `"none"` only ⇒ `toggle`
/// with an empty level list, and no `enable_thinking` to switch it off with.
#[test]
fn cohere_north_is_a_toggle_that_cannot_be_disabled() {
    let model = row("north", LlamaParams::default(), &[]);
    let r = derive(&model, COHERE_NORTH)
        .capabilities
        .unwrap()
        .reasoning
        .unwrap();
    assert_eq!(r.kind, "toggle");
    assert!(r.levels.is_empty());
    assert_eq!(r.can_disable, Some(false));
    // It *does* read `reasoning_effort`, which llama-server fills from a
    // request — so the effort pair is published and the `enable_thinking`
    // pair, which this template never reads, is not.
    assert_eq!(r.control, ["x-lmgw-reasoning-effort", "reasoning_effort"]);
}

/// Muse-Glimmer's template reads only its own `reasoning_strength`, a name
/// llama-server never fills from a request. Nothing a client sends can change
/// how it thinks, so it is `fixed` — the old answer, `toggle`, advertised a
/// switch wired to nothing.
#[test]
fn a_template_whose_only_effort_var_is_unreachable_is_fixed() {
    let model = row("muse-glimmer-30b", LlamaParams::default(), &[]);
    let d = derive(&model, MUSE_GLIMMER);
    let caps = d.capabilities.unwrap();
    let r = caps.reasoning.unwrap();
    assert_eq!(r.kind, "fixed");
    assert_eq!(r.enabled, Some(true), "its markers say it thinks");
    assert!(r.control.is_empty());
    assert!(r.levels.is_empty());
    assert_eq!(r.can_disable, None);
    assert!(
        d.notes
            .iter()
            .any(|n| n.contains("reads reasoning_strength, which lmgw does not set")),
        "the note must name the variable lmgw cannot reach: {:?}",
        d.notes
    );
}

/// A fixed thinker switched off by a zero budget in the freeform args, in the
/// underscore spelling llama-server maps to `--reasoning-budget` and the
/// loader does not hoist: off, and the note names that flag rather than
/// saying the model does not reason. Typed and freeform budgets alike are
/// what `budget_tokens` publishes.
#[test]
fn a_freeform_zero_budget_on_a_fixed_thinker_is_named() {
    let model = row(
        "muse-glimmer-30b",
        LlamaParams::default(),
        &["--reasoning_budget", "0"],
    );
    let d = derive(&model, MUSE_GLIMMER);
    let r = d.capabilities.unwrap().reasoning.unwrap();
    assert_eq!((r.kind.as_str(), r.enabled), ("fixed", Some(false)));
    assert_eq!(
        d.notes[0],
        "Thinking is switched off on this row by --reasoning_budget 0 in the extra \
         llama-server flags, and this chat template offers no per-request switch to turn it \
         back on."
    );
    assert!(
        !d.notes.iter().any(|n| n.contains("does not reason")),
        "{:#?}",
        d.notes
    );

    let typed = row(
        "muse-glimmer-30b",
        LlamaParams {
            reasoning_budget: Some(0),
            ..Default::default()
        },
        &[],
    );
    assert_eq!(
        derive(&typed, MUSE_GLIMMER).notes[0],
        "Thinking is switched off on this row by --reasoning-budget 0, and this chat template \
         offers no per-request switch to turn it back on."
    );

    let freeform_budget = row(
        "muse-glimmer-30b",
        LlamaParams::default(),
        &["--reasoning_budget", "512"],
    );
    let r = derive(&freeform_budget, MUSE_GLIMMER)
        .capabilities
        .unwrap()
        .reasoning
        .unwrap();
    assert_eq!((r.enabled, r.budget_tokens), (Some(true), Some(512)));
}

/// …and a row that reads a reachable effort variable gets no such note.
#[test]
fn a_reachable_effort_variable_earns_no_unreachable_note() {
    let d = derive(&qwen38_row(), QWEN38);
    assert!(
        !d.notes.iter().any(|n| n.contains("lmgw does not set")),
        "{:?}",
        d.notes
    );
}

/// A template that renders tools in a syntax matching none of the known
/// markers is `text`: llama-server has no parser for it, so the calls may come
/// back as prose. Calling it `native` would promise structured `tool_calls`
/// that never arrive.
#[test]
fn tools_in_an_unrecognised_syntax_are_text_not_native() {
    let model = row("muse-glimmer-30b", LlamaParams::default(), &[]);
    let t = derive(&model, MUSE_GLIMMER)
        .capabilities
        .unwrap()
        .tool_calls
        .unwrap();
    assert_eq!(t.kind, "text");
    assert_eq!(t.format.as_deref(), Some("unknown"));
    assert_eq!(t.parallel, Some(true));
}

/// `chat_template_kwargs.preserve_thinking` reaches the same template variable
/// as `--reasoning-preserve`, so it is a stated fact and beats the template's
/// mere mention of it.
#[test]
fn preserve_thinking_kwarg_beats_the_template_default() {
    let mut kwargs = serde_json::Map::new();
    kwargs.insert("preserve_thinking".into(), serde_json::Value::Bool(false));
    let model = row(
        "qwen3.8-27b",
        LlamaParams {
            chat_template_kwargs: kwargs.clone(),
            ..Default::default()
        },
        &[],
    );
    let r = derive(&model, QWEN38)
        .capabilities
        .unwrap()
        .reasoning
        .unwrap();
    assert_eq!(
        r.preserve_history,
        Some(false),
        "the template reads preserve_thinking, but the row turned it off"
    );

    // The flag still wins over the kwarg — one is a CLI argument llama-server
    // parses itself, the other a template variable.
    let model = row(
        "qwen3.8-27b",
        LlamaParams {
            chat_template_kwargs: kwargs,
            reasoning_preserve: Some(true),
            ..Default::default()
        },
        &[],
    );
    let r = derive(&model, QWEN38)
        .capabilities
        .unwrap()
        .reasoning
        .unwrap();
    assert_eq!(r.preserve_history, Some(true));
}

/// medgemma's template says nothing at all about thinking or tools.
#[test]
fn medgemma_is_fixed_off_with_no_tools() {
    let model = row("medgemma-27b", LlamaParams::default(), &[]);
    let caps = derive(&model, MEDGEMMA).capabilities.unwrap();
    let r = caps.reasoning.unwrap();
    assert_eq!(r.kind, "fixed");
    assert_eq!(r.enabled, Some(false));
    assert!(r.control.is_empty(), "nothing to control on a fixed model");
    assert!(r.levels.is_empty());
    assert_eq!(r.can_disable, None);

    let t = caps.tool_calls.unwrap();
    assert_eq!(t.kind, "none");
    assert_eq!(t.parallel, None);
    assert_eq!(t.format, None);
}

/// Thinking markers but no variable to switch them: the template always
/// thinks (§3.2's last branch).
#[test]
fn always_thinking_template_is_fixed_on() {
    let tpl = "{% for m in messages %}<think>{{ m.content }}</think>{% endfor %}";
    let model = row("always-thinks", LlamaParams::default(), &[]);
    let r = derive(&model, tpl).capabilities.unwrap().reasoning.unwrap();
    assert_eq!(r.kind, "fixed");
    assert_eq!(r.enabled, Some(true));
    assert!(r.control.is_empty());
}

/// …and §3.2's gloss that a zero budget is its only brake is applied, not just
/// noted: the object must not claim such a row thinks.
#[test]
fn always_thinking_template_with_budget_zero_is_fixed_off() {
    let tpl = "{% for m in messages %}<think>{{ m.content }}</think>{% endfor %}";
    let model = row(
        "always-thinks",
        LlamaParams {
            reasoning_budget: Some(0),
            ..Default::default()
        },
        &[],
    );
    let r = derive(&model, tpl).capabilities.unwrap().reasoning.unwrap();
    assert_eq!(r.kind, "fixed");
    assert_eq!(r.enabled, Some(false));
    assert_eq!(r.budget_tokens, None);
}

/// `--no-reasoning-preserve` is a stated fact and beats the template's
/// `preserve_thinking` reference.
#[test]
fn preserve_history_prefers_the_configured_value() {
    let model = row(
        "qwen3.8-27b",
        LlamaParams {
            reasoning_preserve: Some(false),
            ..Default::default()
        },
        &[],
    );
    let r = derive(&model, QWEN38)
        .capabilities
        .unwrap()
        .reasoning
        .unwrap();
    assert_eq!(r.preserve_history, Some(false));

    // medgemma's template reads no `preserve_thinking` and the row sets
    // nothing ⇒ absent, not `false`.
    let plain = row("medgemma-27b", LlamaParams::default(), &[]);
    let r = derive(&plain, MEDGEMMA)
        .capabilities
        .unwrap()
        .reasoning
        .unwrap();
    assert_eq!(r.preserve_history, None);
}

// ---------------------------------------------------------------------------
// The chat-template override (§3.1)
// ---------------------------------------------------------------------------

/// `--chat-template-file` is what llama-server renders, so its signals win
/// over the ones embedded in the weights.
#[test]
fn chat_template_file_overrides_the_embedded_template() {
    let model = row(
        "qwen3.8-27b",
        LlamaParams {
            chat_template_file: Some("templates/medgemma.jinja".into()),
            ..Default::default()
        },
        &[],
    );
    let d = capabilities::for_local_row(
        &model,
        Some(&weights(QWEN38)),
        None,
        Some(MEDGEMMA),
        ProjectorStatus::None,
        None,
    );
    let caps = d.capabilities.unwrap();
    assert_eq!(caps.reasoning.unwrap().kind, "fixed");
    assert_eq!(caps.tool_calls.unwrap().kind, "none");
}

// ---------------------------------------------------------------------------
// Modalities (§3.3)
// ---------------------------------------------------------------------------

#[test]
fn no_projector_is_text_only() {
    let caps = derive(&qwen38_row(), QWEN38).capabilities.unwrap();
    assert_eq!(caps.input_modalities, Some(vec!["text".to_string()]));
    assert_eq!(caps.output_modalities, Some(vec!["text".to_string()]));
    assert_eq!(caps.vision, Some(false));
}

#[test]
fn configured_projector_with_both_encoders_adds_image_and_audio() {
    let model = row(
        "gemma4-e4b-mm",
        LlamaParams {
            mmproj_path: Some("gemma4/mmproj.gguf".into()),
            ..Default::default()
        },
        &[],
    );
    let d = capabilities::for_local_row(
        &model,
        Some(&weights(GEMMA4)),
        Some(&mmproj(Some(true), Some(true))),
        None,
        ProjectorStatus::Configured {
            path: "gemma4/mmproj.gguf",
        },
        None,
    );
    let caps = d.capabilities.unwrap();
    assert_eq!(
        caps.input_modalities,
        Some(vec![
            "text".to_string(),
            "image".to_string(),
            "audio".to_string()
        ])
    );
    assert_eq!(caps.vision, Some(true));
    assert!(
        d.notes.iter().any(|n| n.contains("input_audio")),
        "the audio note must appear when the projector has an audio encoder: {:?}",
        d.notes
    );
}

#[test]
fn vision_only_projector_does_not_claim_audio() {
    let model = row(
        "qwen3vl",
        LlamaParams {
            mmproj_path: Some("qwen3vl/mmproj.gguf".into()),
            ..Default::default()
        },
        &[],
    );
    let d = capabilities::for_local_row(
        &model,
        Some(&weights(QWEN38)),
        Some(&mmproj(Some(true), None)),
        None,
        ProjectorStatus::Configured {
            path: "qwen3vl/mmproj.gguf",
        },
        None,
    );
    let caps = d.capabilities.unwrap();
    assert_eq!(
        caps.input_modalities,
        Some(vec!["text".to_string(), "image".to_string()])
    );
    assert_eq!(caps.vision, Some(true));
}

#[test]
fn unreadable_projector_leaves_modalities_unknown() {
    let model = row(
        "qwen3vl",
        LlamaParams {
            mmproj_path: Some("qwen3vl/mmproj.gguf".into()),
            ..Default::default()
        },
        &[],
    );
    let d = capabilities::for_local_row(
        &model,
        Some(&weights(QWEN38)),
        None,
        None,
        ProjectorStatus::Unreadable {
            path: "qwen3vl/mmproj.gguf",
            err: "unexpected EOF",
        },
        None,
    );
    let caps = d.capabilities.unwrap();
    assert_eq!(caps.input_modalities, None, "unknown, not text-only");
    assert_eq!(caps.vision, None);
    assert!(d
        .notes
        .iter()
        .any(|n| n.contains("qwen3vl/mmproj.gguf") && n.contains("unexpected EOF")));
}

#[test]
fn sibling_projector_that_is_not_configured_is_text_only_plus_a_note() {
    let model = row("qwen3vl-text", LlamaParams::default(), &[]);
    let d = capabilities::for_local_row(
        &model,
        Some(&weights(QWEN38)),
        None,
        None,
        ProjectorStatus::SiblingPresentNotConfigured {
            path: "qwen3vl/mmproj-BF16.gguf",
        },
        None,
    );
    let caps = d.capabilities.unwrap();
    assert_eq!(caps.input_modalities, Some(vec!["text".to_string()]));
    assert_eq!(caps.vision, Some(false));
    assert!(d
        .notes
        .iter()
        .any(|n| n.contains("qwen3vl/mmproj-BF16.gguf") && n.contains("text-only")));
}

/// §3.3: the projector in use is the configured one — the typed field, else a
/// `--mmproj` left in the freeform args. `no_mmproj` does not unset it,
/// because the argv renderer emits `--mmproj` whenever the field is set.
#[test]
fn configured_projector_reads_the_field_then_the_args() {
    let field = row(
        "a",
        LlamaParams {
            mmproj_path: Some("a/mmproj.gguf".into()),
            no_mmproj: true,
            ..Default::default()
        },
        &[],
    );
    assert_eq!(
        capabilities::configured_projector(&field),
        Some("a/mmproj.gguf")
    );

    let spaced = row("b", LlamaParams::default(), &["--mmproj", "b/mmproj.gguf"]);
    assert_eq!(
        capabilities::configured_projector(&spaced),
        Some("b/mmproj.gguf")
    );

    let inline = row("c", LlamaParams::default(), &["--mmproj=c/mmproj.gguf"]);
    assert_eq!(
        capabilities::configured_projector(&inline),
        Some("c/mmproj.gguf")
    );

    // The short spelling renders the same projector, and a later flag
    // overwrites an earlier one in llama-server's parser.
    let short = row("s", LlamaParams::default(), &["-mm", "s/mmproj.gguf"]);
    assert_eq!(
        capabilities::configured_projector(&short),
        Some("s/mmproj.gguf")
    );
    let twice = row(
        "t",
        LlamaParams::default(),
        &["--mmproj", "t/old.gguf", "-mm", "t/new.gguf"],
    );
    assert_eq!(
        capabilities::configured_projector(&twice),
        Some("t/new.gguf")
    );

    let none = row("d", LlamaParams::default(), &["--no-mmproj"]);
    assert_eq!(capabilities::configured_projector(&none), None);

    // `--no-mmproj` claims the flag in the argv renderer, so a `--mmproj` left
    // in the freeform args never reaches the command line — publishing image
    // input for this row would describe a process that does not start.
    let suppressed = row(
        "e",
        LlamaParams {
            no_mmproj: true,
            ..Default::default()
        },
        &["--mmproj", "e/mmproj.gguf"],
    );
    assert_eq!(capabilities::configured_projector(&suppressed), None);
}

// ---------------------------------------------------------------------------
// max_output_tokens, unreadable weights
// ---------------------------------------------------------------------------

#[test]
fn n_predict_is_the_published_output_cap() {
    let model = row(
        "qwen3.8-27b",
        LlamaParams {
            n_predict: Some(4096),
            ..Default::default()
        },
        &[],
    );
    let d = derive(&model, QWEN38);
    assert_eq!(d.max_output_tokens, Some(4096));
    assert!(d
        .notes
        .iter()
        .any(|n| n.contains("4096") && n.contains("--n-predict")));
}

#[test]
fn unbounded_n_predict_publishes_no_cap() {
    for n in [None, Some(-1), Some(0)] {
        let model = row(
            "qwen3.8-27b",
            LlamaParams {
                n_predict: n,
                ..Default::default()
            },
            &[],
        );
        let d = derive(&model, QWEN38);
        assert_eq!(d.max_output_tokens, None, "n_predict = {n:?}");
        assert!(d.notes.iter().any(|note| note.contains("No output cap")));
    }
}

// ---------------------------------------------------------------------------
// Ladder note (ladder design §4.4)
// ---------------------------------------------------------------------------

#[test]
fn a_ladder_row_gets_the_rung_count_note() {
    let mut model = row(
        "qwen3.8-27b",
        LlamaParams {
            n_predict: Some(4096),
            ..Default::default()
        },
        &[],
    );
    model.ladder = vec![
        lmgw_core::ladder::Rung {
            gguf_path: "mid.gguf".into(),
            ctx_size: 65536,
        },
        lmgw_core::ladder::Rung {
            gguf_path: "top.gguf".into(),
            ctx_size: 131072,
        },
    ];
    let d = derive(&model, QWEN38);
    assert!(
        d.notes
            .iter()
            .any(|n| n.contains("ladder, 3 rungs") && n.contains("switchover")),
        "{:?}",
        d.notes
    );
}

#[test]
fn a_row_without_a_ladder_gets_no_ladder_note() {
    let model = row(
        "qwen3.8-27b",
        LlamaParams {
            n_predict: Some(4096),
            ..Default::default()
        },
        &[],
    );
    assert!(!model.is_ladder());
    let d = derive(&model, QWEN38);
    assert!(
        !d.notes.iter().any(|n| n.contains("ladder,")),
        "{:?}",
        d.notes
    );
}

/// The ladder note fires even when the weights could not be read — it is a
/// fact about the row's own config, not about the GGUF (§4.4).
#[test]
fn the_ladder_note_survives_an_unreadable_gguf() {
    let mut model = row(
        "qwen3.8-27b",
        LlamaParams {
            n_predict: Some(4096),
            ..Default::default()
        },
        &[],
    );
    model.ladder = vec![lmgw_core::ladder::Rung {
        gguf_path: "top.gguf".into(),
        ctx_size: 131072,
    }];
    let d = capabilities::for_local_row(&model, None, None, None, ProjectorStatus::None, None);
    assert!(
        d.notes.iter().any(|n| n.contains("ladder, 2 rungs")),
        "{:?}",
        d.notes
    );
}

#[test]
fn unreadable_weights_yield_no_capabilities_but_name_the_file() {
    let model = row(
        "broken",
        LlamaParams {
            n_predict: Some(2048),
            ..Default::default()
        },
        &[],
    );
    let d = capabilities::for_local_row(&model, None, None, None, ProjectorStatus::None, None);
    assert!(d.capabilities.is_none());
    assert_eq!(
        d.max_output_tokens,
        Some(2048),
        "n_predict comes from the row, not the file"
    );
    assert!(d.notes.iter().any(|n| n.contains("broken/weights.gguf")));
}

#[test]
fn created_is_left_to_the_caller() {
    assert_eq!(derive(&qwen38_row(), QWEN38).created, None);
}

// ---------------------------------------------------------------------------
// Aliases onto a local row (§3.6)
// ---------------------------------------------------------------------------

fn alias_derive(overrides: &Params) -> capabilities::Derived {
    capabilities::for_local_row(
        &qwen38_row(),
        Some(&weights(QWEN38)),
        None,
        None,
        ProjectorStatus::None,
        Some(overrides),
    )
}

#[test]
fn alias_reasoning_overrides_replace_the_rows_defaults() {
    let d = alias_derive(&Params {
        reasoning: Some(ReasoningControl {
            enabled: Some(true),
            effort: Some("high".into()),
            budget_tokens: None,
            ..Default::default()
        }),
        ..Default::default()
    });
    let r = d.capabilities.unwrap().reasoning.unwrap();
    assert_eq!(r.enabled, Some(true));
    assert_eq!(r.default.as_deref(), Some("high"));
}

/// The alias' control is normalised first (§5.1), so an alias that sets effort
/// `none` publishes `enabled: false` rather than an effort level nothing
/// accepts.
#[test]
fn alias_effort_none_disables_rather_than_becoming_a_level() {
    let d = alias_derive(&Params {
        reasoning: Some(ReasoningControl {
            effort: Some("none".into()),
            ..Default::default()
        }),
        ..Default::default()
    });
    let r = d.capabilities.unwrap().reasoning.unwrap();
    assert_eq!(r.enabled, Some(false));
    assert_eq!(
        r.default.as_deref(),
        Some("low"),
        "the row's configured level still describes what 'on' would use"
    );
    assert_eq!(r.budget_tokens, None);
}

/// An alias' `max_tokens` is a per-request default, not a cap llama-server
/// enforces — `max_output_tokens` stays the row's `--n-predict` (absent here).
#[test]
fn alias_max_tokens_is_not_the_published_output_cap() {
    let d = alias_derive(&Params {
        max_tokens: Some(512),
        ..Default::default()
    });
    assert_eq!(d.max_output_tokens, None);
}

/// A `fixed` row has nothing an alias can change per request, so an override
/// must not invent a switch on it.
#[test]
fn alias_overrides_do_not_touch_a_fixed_row() {
    let model = row("medgemma-27b", LlamaParams::default(), &[]);
    let d = capabilities::for_local_row(
        &model,
        Some(&weights(MEDGEMMA)),
        None,
        None,
        ProjectorStatus::None,
        Some(&Params {
            reasoning: Some(ReasoningControl {
                enabled: Some(true),
                ..Default::default()
            }),
            ..Default::default()
        }),
    );
    let r = d.capabilities.unwrap().reasoning.unwrap();
    assert_eq!(r.kind, "fixed");
    assert_eq!(r.enabled, Some(false));
}
