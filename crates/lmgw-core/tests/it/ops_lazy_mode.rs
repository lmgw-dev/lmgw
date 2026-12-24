//! A chat row's `lazy_mode` at save (`ops::local_model_checks`), against a
//! real `--help` read through a fake launcher: an image whose llama-server
//! has no `--lazy-mode` is said once, with no complaint about the value; one
//! that has it checks the value against its own list. And a blank text
//! parameter in a patch is not given (`ops::local_model::overlay_params`),
//! so it never renders as an empty flag value.

use std::sync::Arc;

use lmgw_core::erased::Erased;
use lmgw_core::runtime::registry::{CmdOutput, CommandRunner, Registry};
use lmgw_core::state::{AppState, SharedState};
use lmgw_core::store;
use serde_json::{json, Value};

use crate::common::{serve, Gw};

const LLAMA_HELP: &str = include_str!("../fixtures/llama/llama-server-help-4b1a27fa0.txt");

/// The fixture's help with the `--lazy-mode` entry taken out, as a build
/// before bebc9350ec (or ik_llama.cpp) prints it: the entry's line and its
/// continuation lines, up to the next flag.
fn help_without_lazy_mode() -> String {
    let mut out = Vec::new();
    let mut skipping = false;
    for line in LLAMA_HELP.lines() {
        if line.contains("--lazy-mode") {
            skipping = true;
            continue;
        }
        if skipping && line.starts_with(' ') {
            continue;
        }
        skipping = false;
        out.push(line);
    }
    let help = out.join("\n");
    assert!(
        !help.contains("lazy-mode") && help.contains("--numa"),
        "{help}"
    );
    help
}

/// Answers every `--help` run with `help`; nothing starts.
struct HelpOnly(String);

impl CommandRunner for HelpOnly {
    fn run<'a>(
        &'a self,
        _program: &'a str,
        args: &'a [String],
    ) -> Erased<'a, std::io::Result<CmdOutput>> {
        Box::pin(async move {
            let help = args.iter().any(|a| a == "--help");
            Ok(CmdOutput {
                status: 0,
                stdout: if help { self.0.clone() } else { String::new() },
                stderr: String::new(),
            })
        })
    }
}

/// A gateway whose container runtime answers `--help` with `help`.
async fn gateway(help: String) -> (SharedState, Gw, tempfile::TempDir) {
    let state = AppState::init_for_tests().await.unwrap();
    state.set_runtime_for_tests(Arc::new(Registry::new(
        Arc::new(HelpOnly(help)),
        reqwest::Client::new(),
    )));
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("chat.gguf"), b"x").unwrap();
    let mut s = state.snapshot().settings.clone();
    s.router.models_dir = dir.path().display().to_string();
    store::save_settings(&state.db, &s).await.unwrap();
    state.reload_snapshot().await.unwrap();
    let gw = serve(state.clone()).await;
    (state, gw, dir)
}

/// `POST /api/op/{name}`, which has to answer 200.
async fn op(gw: &Gw, name: &str, args: Value) -> Value {
    let resp = gw
        .client()
        .post(format!("{gw}/api/op/{name}"))
        .json(&args)
        .send()
        .await
        .unwrap();
    let status = resp.status().as_u16();
    let body = resp.text().await.unwrap();
    assert_eq!(status, 200, "{name} {args}: {body}");
    serde_json::from_str(&body).unwrap_or_else(|e| panic!("{name} is not JSON ({e}): {body}"))
}

/// The save's warnings that speak of the lazy mode.
fn lazy_lines(saved: &Value) -> Vec<String> {
    saved["warnings"]
        .as_array()
        .unwrap_or_else(|| panic!("no warnings list: {saved}"))
        .iter()
        .filter_map(Value::as_str)
        .filter(|w| w.contains("lazy"))
        .map(str::to_string)
        .collect()
}

async fn create(gw: &Gw, model_id: &str, extra: Value) -> Value {
    let mut args = json!({"action": "create", "model_id": model_id, "gguf_path": "chat.gguf"});
    for (k, v) in extra.as_object().unwrap() {
        args[k] = v.clone();
    }
    op(gw, "local_model_set", args).await
}

/// A build without the flag: one line says it doesn't know `--lazy-mode`,
/// whatever the value, and none judges the value against a list it doesn't
/// have.
#[tokio::test]
async fn an_image_without_the_flag_is_said_once_and_the_value_is_not_judged() {
    let (_state, gw, _dir) = gateway(help_without_lazy_mode()).await;
    for (id, value) in [("off", "off"), ("ram", "ram")] {
        let saved = create(&gw, id, json!({"lazy_mode": value})).await;
        let lines = lazy_lines(&saved);
        assert_eq!(lines.len(), 1, "{value}: {saved}");
        assert!(lines[0].contains("does not know"), "{value}: {lines:?}");
        assert!(!lines[0].contains("is not one of"), "{value}: {lines:?}");
    }
    // A row that leaves it unset runs there: nothing to say.
    let saved = create(&gw, "unset", json!({})).await;
    assert_eq!(lazy_lines(&saved), Vec::<String>::new(), "{saved}");
}

/// A build with the flag checks the value against its own list: `ram` is
/// not on it, `off` is.
#[tokio::test]
async fn an_image_with_the_flag_checks_the_value() {
    let (_state, gw, _dir) = gateway(LLAMA_HELP.to_string()).await;
    let saved = create(&gw, "ram", json!({"lazy_mode": "ram"})).await;
    let lines = lazy_lines(&saved);
    assert_eq!(lines.len(), 1, "{saved}");
    assert!(
        lines[0].contains("`--lazy-mode ram` is not one of: on, auto, off"),
        "{lines:?}"
    );
    let saved = create(&gw, "off", json!({"lazy_mode": "off"})).await;
    assert_eq!(lazy_lines(&saved), Vec::<String>::new(), "{saved}");
}

/// A blank text parameter is not given: a create stores nothing for it and
/// renders no flag, and an update leaves the stored value alone (`clear`
/// unsets a field).
#[tokio::test]
async fn a_blank_text_parameter_is_not_given() {
    let (state, gw, _dir) = gateway(LLAMA_HELP.to_string()).await;
    let get = || async {
        let read = lmgw_core::ops::local_model_get(&state, None, Some("blank"), None)
            .await
            .unwrap();
        serde_json::to_value(read).unwrap()
    };
    let saved = create(
        &gw,
        "blank",
        json!({"lazy_mode": "", "flash_attn": "  ", "cache_type_k": ""}),
    )
    .await;
    assert_eq!(lazy_lines(&saved), Vec::<String>::new(), "{saved}");
    let got = get().await;
    for field in ["lazy_mode", "flash_attn", "cache_type_k"] {
        assert!(got["params"][field].is_null(), "{field}: {got}");
    }
    let cmd = got["command_line"].as_str().unwrap();
    assert!(
        !cmd.contains("lazy-mode") && !cmd.contains("flash-attn"),
        "{cmd}"
    );

    op(
        &gw,
        "local_model_set",
        json!({"action": "update", "model_id": "blank", "lazy_mode": " off "}),
    )
    .await;
    assert_eq!(get().await["params"]["lazy_mode"], "off");
    op(
        &gw,
        "local_model_set",
        json!({"action": "update", "model_id": "blank", "lazy_mode": "", "flash_attn": ""}),
    )
    .await;
    let got = get().await;
    assert_eq!(got["params"]["lazy_mode"], "off", "{got}");
    assert!(got["params"]["flash_attn"].is_null(), "{got}");
}
