//! `capabilities::row_switches` — the reasoning switches a local row hands
//! llama-server, read from the argv lmgw starts its container with
//! (model-capabilities design §3.2).

use lmgw_core::capabilities::row_switches::{row_switches, RowSwitches};
use lmgw_core::config::LlamaParams;
use lmgw_core::runtime::argv::{
    chat_row_argv, render_llama_args, EngineArgs, LlamaArgs, RenderSpec,
};
use lmgw_core::runtime::Class;

fn spec(params: &LlamaParams, args: &[String]) -> RenderSpec {
    RenderSpec {
        class: Class::Chat,
        model_id: "row".into(),
        image: "ghcr.io/ggml-org/llama.cpp:server-cuda".into(),
        container_name: "lmgw-chat-row-abcdef".into(),
        container_prefix: "lmgw".into(),
        host_port: 9001,
        models_dir: "/srv/models".into(),
        config_mount: None,
        extra_run_args: vec![],
        globals: vec![],
        init: false,
        entrypoint: None,
        engine: EngineArgs::Llama(LlamaArgs::Chat {
            gguf_path: "row/weights.gguf".into(),
            params: Box::new(params.clone()),
            args: args.to_vec(),
        }),
        health_path: "/health",
        fitted: None,
        charge: None,
    }
}

fn kwargs(on: bool) -> serde_json::Map<String, serde_json::Value> {
    let mut m = serde_json::Map::new();
    m.insert("enable_thinking".into(), serde_json::Value::Bool(on));
    m
}

/// What llama-server is left with: `(thinking, budget_off, no_jinja)`.
type Engine = (Option<bool>, bool, bool);

fn engine(sw: &RowSwitches) -> Engine {
    (sw.thinking, sw.budget_off, sw.no_jinja)
}

/// The argv `row_switches` reads is the one `render_llama_args` emits after
/// `-m`/`--alias`/`--host`/`--port`, token for token, for rows with typed
/// and freeform switches in several orders (a freeform flag a typed one
/// took is dropped from both); and what it reads from it is the engine's
/// last writer.
#[test]
fn row_switches_reads_the_argv_the_container_is_started_with() {
    let cases: Vec<(&str, LlamaParams, Vec<String>, Engine)> = vec![
        (
            "typed on, kwarg false after it",
            LlamaParams {
                reasoning: Some("on".into()),
                chat_template_kwargs: kwargs(false),
                ..Default::default()
            },
            s(&["-rea", "off"]),
            (Some(false), false, false),
        ),
        (
            "typed kwarg on, freeform -rea off after it",
            LlamaParams {
                chat_template_kwargs: kwargs(true),
                ..Default::default()
            },
            s(&["-rea", "off"]),
            (Some(false), false, false),
        ),
        (
            "typed off, freeform kwarg true after it",
            LlamaParams {
                reasoning: Some("off".into()),
                ..Default::default()
            },
            s(&["--chat-template-kwargs", r#"{"enable_thinking":true}"#]),
            (Some(true), false, false),
        ),
        (
            "freeform -rea off, other flags, then auto",
            LlamaParams {
                ctx_size: Some(4096),
                ..Default::default()
            },
            s(&["-rea", "off", "--threads", "8", "-rea", "auto"]),
            (Some(false), false, false),
        ),
        (
            "underscore spellings",
            LlamaParams::default(),
            s(&[
                "--chat_template_kwargs",
                r#"{"enable_thinking":false}"#,
                "--reasoning_budget",
                "0",
                "--no_jinja",
            ]),
            (Some(false), true, true),
        ),
        (
            "typed budget beside a freeform one",
            LlamaParams {
                reasoning_budget: Some(512),
                ..Default::default()
            },
            s(&["--reasoning-budget", "0", "-rea", "on"]),
            (Some(true), false, false),
        ),
        (
            "typed jinja, freeform --no-jinja then --jinja",
            LlamaParams {
                jinja: true,
                ..Default::default()
            },
            s(&["--no-jinja", "--jinja"]),
            (None, false, true),
        ),
        (
            "--no-jinja with a built-in template",
            LlamaParams::default(),
            s(&["--no-jinja", "--chat-template", "chatml"]),
            (None, false, true),
        ),
        (
            "typed template file beside a freeform one",
            LlamaParams {
                chat_template_file: Some("row/tpl.jinja".into()),
                reasoning: Some("auto".into()),
                ..Default::default()
            },
            s(&["--chat-template-file", "/models/other.jinja", "-rea", "off"]),
            (None, false, false),
        ),
    ];
    for (what, params, args, want) in cases {
        let rendered = render_llama_args(&spec(&params, &args));
        let chat = chat_row_argv(&params, &args);
        assert_eq!(rendered.len(), 8 + chat.argv.len(), "{what}: {rendered:?}");
        assert_eq!(rendered[8..], chat.argv[..], "{what}");
        let sw = row_switches(&params, &args);
        assert_eq!(engine(&sw), want, "{what}: {rendered:?}");
    }
}

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|t| t.to_string()).collect()
}

/// Flags llama-server will not start with are read as if they were not
/// there, and listed with where they sit and why: it has no `=` spelling
/// (the loader splits it for the long spellings it hoists, not for `-rea` or
/// an underscore spelling), a value flag takes the next argument whatever it
/// is, and the words and numbers are its own.
#[test]
fn flags_the_server_refuses_are_read_as_absent() {
    let at = " in the extra llama-server flags";
    for (args, refused) in [
        (
            s(&["-rea=off"]),
            format!("-rea=off{at} (it takes no = spelling: -rea off)"),
        ),
        (
            s(&["--reasoning_budget=0"]),
            format!("--reasoning_budget=0{at} (it takes no = spelling: --reasoning_budget 0)"),
        ),
        (s(&["-rea"]), format!("-rea{at} (it needs a value)")),
        (
            s(&["-rea", "maybe"]),
            format!("-rea maybe{at} (it takes on, off or auto)"),
        ),
        (
            s(&["-rea", "--no-jinja"]),
            format!("-rea --no-jinja{at} (it takes on, off or auto)"),
        ),
        (
            s(&["--reasoning-budget", "none"]),
            format!("--reasoning-budget none{at} (it takes a number of tokens)"),
        ),
        (
            s(&["--chat-template-kwargs", "enable_thinking=false"]),
            format!(
                "--chat-template-kwargs enable_thinking=false{at} (its value is not a JSON object)"
            ),
        ),
    ] {
        let sw = row_switches(&LlamaParams::default(), &args);
        assert_eq!(sw.refused, [refused], "{args:?}");
        assert_eq!(engine(&sw), (None, false, false), "{args:?}");
        assert!(sw.freeform.is_empty(), "{args:?}");
    }
    let typed = row_switches(
        &LlamaParams {
            reasoning: Some("maybe".into()),
            ..Default::default()
        },
        &[],
    );
    assert_eq!(
        typed.refused,
        ["--reasoning maybe (it takes on, off or auto)"]
    );
    assert_eq!(typed.thinking, None);
}

/// `std::stoi` reads the leading number: `--reasoning-budget 0tokens` is 0.
#[test]
fn a_budget_is_read_as_the_server_reads_it() {
    let sw = row_switches(
        &LlamaParams::default(),
        &s(&["--reasoning-budget", "0tokens"]),
    );
    assert!(sw.budget_off && sw.refused.is_empty(), "{sw:?}");
}

/// An `enable_thinking` kwarg that is not a boolean is the last writer only
/// until a later switch writes the key again.
#[test]
fn a_kwarg_that_is_not_a_boolean_is_read_as_absent() {
    let mut m = serde_json::Map::new();
    m.insert(
        "enable_thinking".into(),
        serde_json::Value::String("false".into()),
    );
    let typed = LlamaParams {
        chat_template_kwargs: m,
        ..Default::default()
    };
    let sw = row_switches(&typed, &[]);
    assert_eq!(sw.thinking, None);
    assert_eq!(
        sw.bad_kwarg.as_deref(),
        Some(r#"enable_thinking "false" in the row's chat_template_kwargs"#)
    );
    let sw = row_switches(&typed, &s(&["-rea", "off"]));
    assert_eq!((sw.thinking, sw.bad_kwarg), (Some(false), None));
    let sw = row_switches(
        &LlamaParams::default(),
        &s(&["--chat-template-kwargs", r#"{"enable_thinking":0}"#]),
    );
    assert_eq!(
        sw.bad_kwarg.as_deref(),
        Some("enable_thinking 0 in --chat-template-kwargs in the extra llama-server flags")
    );
}

/// Writers that disagree: the later one, named after the earlier.
#[test]
fn an_overridden_switch_is_named() {
    let sw = row_switches(
        &LlamaParams {
            reasoning: Some("on".into()),
            chat_template_kwargs: kwargs(false),
            ..Default::default()
        },
        &[],
    );
    assert_eq!(
        sw.overridden.as_deref(),
        Some("chat_template_kwargs.enable_thinking false after --reasoning on")
    );
    let sw = row_switches(&LlamaParams::default(), &s(&["-rea", "off", "-rea", "on"]));
    assert_eq!(
        sw.overridden.as_deref(),
        Some("-rea on after -rea off in the extra llama-server flags")
    );
    let sw = row_switches(
        &LlamaParams {
            chat_template_kwargs: kwargs(true),
            ..Default::default()
        },
        &s(&["-rea", "off"]),
    );
    assert_eq!(
        sw.overridden.as_deref(),
        Some("-rea off in the extra llama-server flags after chat_template_kwargs.enable_thinking true")
    );
    let agree = row_switches(&LlamaParams::default(), &s(&["-rea", "off", "-rea", "0"]));
    assert_eq!(agree.overridden, None);
}
