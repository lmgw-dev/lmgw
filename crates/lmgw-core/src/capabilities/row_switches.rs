//! The reasoning switches a local row hands llama-server, as the server ends
//! up with them (model-capabilities design §3.2).
//!
//! A row sets them in two places: its typed params and its freeform args
//! (the editor's "Extra llama-server flags"). The loader hoists the long
//! spellings `--reasoning`, `--reasoning-budget`, `--chat-template-kwargs`
//! and `--chat-template-file` into the typed params; `-rea`, `--jinja`,
//! `--no-jinja`, `--chat-template` and the underscore spellings stay in the
//! args. What is read here is the argv lmgw starts the container with,
//! [`chat_row_argv`]: the same assembly as `render_llama_args`, typed flags
//! first (`--reasoning` before `--chat-template-kwargs`), then the freeform
//! args, a freeform flag whose key a typed one took dropped.
//!
//! That argv is read the way llama-server's parser reads it
//! (`common/arg.cpp`, b12648 and b12767): in order, with `_` read as `-` in a
//! `--` argument and only the spellings it knows, no `--flag=value` spelling,
//! and a flag that takes a value taking the next argument whatever it is.
//! `-rea`/`--reasoning` on and
//! off write `enable_thinking` into the default template kwargs,
//! `--chat-template-kwargs` writes the same map key by key, and a request
//! with no control of its own renders with that kwarg when it is there
//! (`server-common.cpp`). So the **last** of them on the argv decides; with
//! none, the engine's own rule does. `auto` writes nothing.
//!
//! A flag read here that llama-server will not start with (an `=` spelling,
//! no value, a word or number it does not take, kwargs that are not a JSON
//! object) is read as if it were not there and listed in
//! [`RowSwitches::refused`]. An `enable_thinking` kwarg that is not a
//! boolean starts, but the server refuses every request that does not set
//! the kwarg itself; it too is read as if it were not there
//! ([`RowSwitches::bad_kwarg`]).
//!
//! Not read yet: llama-server's environment spellings (`LLAMA_ARG_REASONING`,
//! `LLAMA_ARG_THINK_BUDGET`, `LLAMA_ARG_JINJA`, `LLAMA_ARG_CHAT_TEMPLATE`)
//! that a row's extra run args could set.

use std::borrow::Cow;

use crate::config::LlamaParams;
use crate::runtime::argv::{chat_row_argv, is_opt, ChatRowArgv};

/// What a row's flags leave llama-server with for thinking.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RowSwitches {
    /// `enable_thinking` in the server's default template kwargs: the last
    /// writer on the argv. `None` when nothing wrote it, or the last writer
    /// is a kwarg that is not a boolean (then the engine's rule decides).
    pub thinking: Option<bool>,
    /// The thinking budget in effect is 0.
    pub budget_off: bool,
    /// The thinking budget in effect, typed or freeform.
    pub budget: Option<i64>,
    /// The flag that set [`Self::budget`], as spelled, with where it sits
    /// (`--reasoning_budget 0 in the extra llama-server flags`).
    pub budget_flag: Option<String>,
    /// The freeform flags that set any of the above, verbatim
    /// (`-rea off`), for the notes: where the value came from.
    pub freeform: Vec<String>,
    /// The last of `--jinja` / `--no-jinja` on the argv is `--no-jinja`:
    /// llama-server renders no chat template at all.
    pub no_jinja: bool,
    /// A freeform `--chat-template` or `--chat-template-file` the server
    /// takes, in its dashed spelling: the template it renders is not the one
    /// lmgw read.
    pub template_flag: Option<String>,
    /// The flags of the above llama-server will not start with, each with
    /// where it sits and why: `-rea=off in the extra llama-server flags (it
    /// takes no = spelling: -rea off)`.
    pub refused: Vec<String>,
    /// The last `enable_thinking` kwarg on the argv is not a boolean, with
    /// where it sits: `enable_thinking "false" in the row's
    /// chat_template_kwargs`.
    pub bad_kwarg: Option<String>,
    /// [`Self::thinking`]'s writer overrode an earlier one that said the
    /// opposite: `chat_template_kwargs.enable_thinking false after
    /// --reasoning on`, each with where it sits.
    pub overridden: Option<String>,
}

/// The flags read here.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Flag {
    Reasoning,
    Budget,
    Kwargs,
    Jinja,
    NoJinja,
    Template,
}

impl Flag {
    /// The flag `tok` is to llama-server, with its dashed spelling:
    /// `common/arg.cpp` reads every `_` of a `--` argument as `-` and knows
    /// only the spellings it lists (`-rea` is `--reasoning`'s one short one).
    fn of(tok: &str) -> Option<(Self, Cow<'_, str>)> {
        let tok: Cow<'_, str> = if tok.starts_with("--") && tok.contains('_') {
            Cow::Owned(tok.replace('_', "-"))
        } else {
            Cow::Borrowed(tok)
        };
        let flag = match &*tok {
            "-rea" | "--reasoning" => Self::Reasoning,
            "--reasoning-budget" => Self::Budget,
            "--chat-template-kwargs" => Self::Kwargs,
            "--jinja" => Self::Jinja,
            "--no-jinja" => Self::NoJinja,
            "--chat-template" | "--chat-template-file" => Self::Template,
            _ => return None,
        };
        Some((flag, tok))
    }

    fn takes_value(self) -> bool {
        !matches!(self, Self::Jinja | Self::NoJinja)
    }
}

/// llama.cpp's `common_arg_utils::is_truthy` / `is_falsey` / `is_autoy`
/// for `--reasoning`: `Some(None)` is `auto`, `None` a word it refuses.
pub(crate) fn engine_word(v: &str) -> Option<Option<bool>> {
    match v {
        "on" | "enabled" | "true" | "1" => Some(Some(true)),
        "off" | "disabled" | "false" | "0" => Some(Some(false)),
        "auto" | "-1" => Some(None),
        _ => None,
    }
}

/// `std::stoi`, which `--reasoning-budget` is read with: leading blanks, a
/// sign and the digits after it, the rest ignored; no digit, or a number
/// past `int`, is refused.
fn stoi(v: &str) -> Option<i64> {
    let v = v.trim_start();
    let (neg, rest) = match v.as_bytes().first() {
        Some(b'-') => (true, &v[1..]),
        Some(b'+') => (false, &v[1..]),
        _ => (false, v),
    };
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let n: i64 = rest[..digits].parse().ok()?;
    let n = if neg { -n } else { n };
    i32::try_from(n).ok().map(i64::from)
}

/// `later after earlier`, each with where it sits, said once where both
/// sit in the extra flags. Typed flags come first on the argv, so a typed
/// one is never the later of a typed and a freeform one.
fn after(later: &str, later_free: bool, earlier: &str, earlier_free: bool) -> String {
    const AT: &str = " in the extra llama-server flags";
    match (later_free, earlier_free) {
        (true, true) => format!("{later} after {earlier}{AT}"),
        (true, false) => format!("{later}{AT} after {earlier}"),
        _ => format!("{later} after {earlier}"),
    }
}

/// The row's switches in llama-server's argv order (module doc).
pub fn row_switches(p: &LlamaParams, args: &[String]) -> RowSwitches {
    read_argv(&chat_row_argv(p, args))
}

/// [`row_switches`] over an argv already assembled.
pub fn read_argv(row: &ChatRowArgv) -> RowSwitches {
    let ChatRowArgv {
        argv,
        freeform_from,
    } = row;
    let mut out = RowSwitches::default();
    // The last writer of `enable_thinking`: its value (or, for a kwarg that
    // is not a boolean, what it says), as named in the notes, and whether it
    // is freeform.
    let mut last: Option<(Result<bool, String>, String, bool)> = None;
    let mut i = 0;
    while i < argv.len() {
        let tok = argv[i].as_str();
        let freeform = i >= *freeform_from;
        i += 1;
        let at = match freeform {
            true => " in the extra llama-server flags",
            false => "",
        };
        if !is_opt(tok) {
            continue;
        }
        if let Some((name, v)) = tok.split_once('=') {
            if Flag::of(name).is_some() {
                out.refused
                    .push(format!("{tok}{at} (it takes no = spelling: {name} {v})"));
            }
            continue;
        }
        let Some((flag, dashed)) = Flag::of(tok) else {
            // A flag not read here: its value, paired as the renderer pairs
            // them.
            if argv.get(i).is_some_and(|v| !is_opt(v)) {
                i += 1;
            }
            continue;
        };
        let value = match (flag.takes_value(), argv.get(i)) {
            (false, _) => None,
            (true, Some(v)) => {
                i += 1;
                Some(v.as_str())
            }
            (true, None) => {
                out.refused.push(format!("{tok}{at} (it needs a value)"));
                continue;
            }
        };
        let spelled = match value {
            Some(v) => format!("{tok} {v}"),
            None => tok.to_string(),
        };
        let v = value.unwrap_or_default();
        let mut write = |out: &mut RowSwitches, said: Result<bool, String>, label: String| {
            if let (Ok(on), Some((Ok(was), was_label, was_free))) = (&said, &last) {
                if on != was {
                    out.overridden = Some(after(&label, freeform, was_label, *was_free));
                }
            }
            last = Some((said, label, freeform));
        };
        match flag {
            Flag::Reasoning => match engine_word(v) {
                Some(on) => {
                    if let Some(on) = on {
                        write(&mut out, Ok(on), spelled.clone());
                    }
                    if freeform {
                        out.freeform.push(spelled);
                    }
                }
                None => out
                    .refused
                    .push(format!("{spelled}{at} (it takes on, off or auto)")),
            },
            Flag::Kwargs => match serde_json::from_str::<serde_json::Value>(v) {
                Ok(serde_json::Value::Object(map)) => match map.get("enable_thinking") {
                    Some(serde_json::Value::Bool(on)) => {
                        let label = match freeform {
                            true => spelled.clone(),
                            false => format!("chat_template_kwargs.enable_thinking {on}"),
                        };
                        write(&mut out, Ok(*on), label);
                        if freeform {
                            out.freeform.push(spelled);
                        }
                    }
                    Some(other) => {
                        let bad = match freeform {
                            true => {
                                format!("enable_thinking {other} in --chat-template-kwargs{at}")
                            }
                            false => {
                                format!("enable_thinking {other} in the row's chat_template_kwargs")
                            }
                        };
                        write(&mut out, Err(bad), String::new());
                    }
                    None => {}
                },
                _ => out
                    .refused
                    .push(format!("{spelled}{at} (its value is not a JSON object)")),
            },
            Flag::Budget => match stoi(v) {
                Some(n) => {
                    out.budget = Some(n);
                    out.budget_flag = Some(format!("{spelled}{at}"));
                    if freeform {
                        out.freeform.push(spelled);
                    }
                }
                None => out
                    .refused
                    .push(format!("{spelled}{at} (it takes a number of tokens)")),
            },
            Flag::Jinja => out.no_jinja = false,
            Flag::NoJinja => out.no_jinja = true,
            Flag::Template => {
                if freeform {
                    out.template_flag = Some(dashed.into_owned());
                }
            }
        }
    }
    match last {
        Some((Ok(on), ..)) => out.thinking = Some(on),
        Some((Err(bad), ..)) => {
            out.bad_kwarg = Some(bad);
            out.overridden = None;
        }
        None => {}
    }
    out.budget_off = out.budget == Some(0);
    out
}
