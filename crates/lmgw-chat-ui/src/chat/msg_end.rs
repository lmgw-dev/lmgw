//! How a reply ended, when it was not the model's whole answer: said under
//! the reply, never in its text. A failed turn is an error block with
//! "Answer again" (or its way out: Release hold, Open its settings, Pick
//! another model, which turns into "Answer again" once the conversation's
//! model is another one); a reply cut off says so with "Answer again"; a
//! reply the model ran out of room for, or that was stopped while it was
//! still thinking, gets a dim note with "Continue" where the thread can
//! continue it. A stop alone is the meta line's "Stopped" (`chat_actions`).
//!
//! The end is the stored row's (`Message.end`, `error`, `error_code`) or,
//! live, the turn's frames and the page's own Stop (`chat_turn`).

use super::failure::{failure, model_path, Act, Failure};
use super::*;
use lmgw_api_types::chat_frames::TurnErrorFacts;
use lmgw_api_types::chat_threads::TurnEnd;

/// What the transcript says under a reply about how it ended.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum EndNote {
    /// Failed before any answer, or broke part way: the block's sentence
    /// and its one button (`failure`).
    Failed(Failure),
    /// The upstream's stream ended before its finish: the model's name, and
    /// the gateway's words about it (the note's tooltip).
    Cut { model: String, why: Option<String> },
    /// The model ran out of room: the sentence.
    Length(String),
    /// Stopped while it was thinking, before any answer.
    StoppedThinking,
    /// A newer turn or a rewrite of the history took the thread over.
    Superseded,
    /// The model could not start on the graphics card: its own card says
    /// it (`chat_machine::GpuSetupCard`), this is the card's button.
    GpuSetup,
}

/// What [`end_note`] reads of a reply.
pub(super) struct EndFacts<'a> {
    pub end: Option<TurnEnd>,
    pub error: Option<&'a str>,
    pub code: Option<&'a str>,
    /// The failure's facts, which word its sentence (`failure`).
    pub facts: Option<&'a TurnErrorFacts>,
    /// The page is lmgw's dashboard: it may release the hold and open a
    /// model's settings.
    pub dashboard: bool,
    /// Whether the reply has answer text.
    pub answered: bool,
    pub reasoned: bool,
    /// Its prompt and completion tokens, and the model's context.
    /// Its context only when the reply is the thread's current model's (a
    /// reply of another model is not judged against this one's).
    pub tokens: Option<(i64, i64)>,
    pub ctx_max: Option<i64>,
    /// A newer turn took the thread over while it streamed.
    pub superseded: bool,
    /// The graphics card's setup stopped the model's start.
    pub gpu_setup: bool,
    /// The model that answered (or was asked), for the cut sentence.
    pub model: &'a str,
    /// The thread's model, for a refusal's words.
    pub alias: &'a str,
}

/// "16 384": a token count as the notes write it.
fn tokens(n: i64) -> String {
    lmgw_ui_kit::fmt::grouped(n.max(0) as u64)
}

/// The note of a reply a newer turn took the thread over from.
pub(super) const SUPERSEDED: &str = "Stopped: the conversation moved on.";

/// The note a reply's end gives, `None` for a whole answer (and for a stop
/// after some answer, which the meta line says).
pub(super) fn end_note(f: &EndFacts) -> Option<EndNote> {
    let before = if f.answered { "finished" } else { "answered" };
    if f.gpu_setup {
        return Some(EndNote::GpuSetup);
    }
    if f.superseded {
        return Some(EndNote::Superseded);
    }
    match (f.end, f.error) {
        (Some(TurnEnd::Cut), why) => Some(EndNote::Cut {
            model: f.model.to_string(),
            why: why.map(str::to_string),
        }),
        (_, Some(e)) => Some(EndNote::Failed(failure(
            f.code,
            f.facts,
            e,
            f.alias,
            f.dashboard,
        ))),
        (Some(TurnEnd::Failed), None) => Some(EndNote::Failed(Failure {
            text: "The turn failed before the model answered.".to_string(),
            act: Act::Again,
        })),
        (Some(TurnEnd::Length), None) => Some(EndNote::Length(match (f.tokens, f.ctx_max) {
            // Prompt and answer filled the context (within 1 %: engines stop
            // a token or a few short of it).
            (Some((p, c)), Some(ctx)) if ctx > 0 && (p + c) * 100 >= ctx * 99 => format!(
                "The model used its whole context ({} tokens) before it {before}.",
                tokens(ctx)
            ),
            // Otherwise the answer's own limit stopped it.
            (Some((_, c)), Some(_)) => format!(
                "The model reached its output limit ({} tokens) before it {before}.",
                tokens(c)
            ),
            // The context unknown: which limit it was is not known either.
            _ => format!("The model ran out of room before it {before}."),
        })),
        (Some(TurnEnd::Stopped), None) if !f.answered && f.reasoned => {
            Some(EndNote::StoppedThinking)
        }
        _ => None,
    }
}

/// The note under reply `m`, with its one button.
#[component]
pub(super) fn MsgEnd(m: Msg, ops: MsgOps) -> impl IntoView {
    let key = m.key;
    let (content, reasoning, streaming) = (m.content, m.reasoning, m.streaming);
    let (end, error, code, tokens, model) = (m.end, m.error, m.error_code, m.tokens, m.model);
    let (superseded, gpu_setup, facts) = (m.superseded, m.gpu_setup, m.error_facts);
    let place = crate::host::use_place();
    let dashboard = place.href("/").is_some();
    // The hold as the live updates say it, and a release this block made.
    let hold = crate::chat_live::use_chat_updates().hold;
    let released = RwSignal::new(false);
    let releasing = RwSignal::new(false);
    let http = lmgw_ui_kit::http::use_http();
    let toasts = use_toasts();
    let is_last = Memo::new(move |_| ops.msgs.with(|v| v.last().is_some_and(|l| l.key == key)));
    let note = Memo::new(move |_| {
        if streaming.get() {
            return None;
        }
        let alias = ops.thread_model.get();
        let model = model.get().unwrap_or_else(|| alias.clone());
        let ctx_max = ops.ctx_max.get().filter(|_| model == alias);
        let facts = facts.get();
        end_note(&EndFacts {
            end: end.get(),
            error: error.get().as_deref(),
            code: code.get().as_deref(),
            facts: facts.as_ref(),
            dashboard,
            answered: content.with(|c| !c.trim().is_empty()),
            reasoned: reasoning.with(|r| !r.trim().is_empty()),
            tokens: tokens.get(),
            ctx_max,
            superseded: superseded.get(),
            gpu_setup: gpu_setup.with(Option::is_some),
            model: &model,
            alias: &alias,
        })
    });
    // One button: the turn answered again (a failure, a cut), or carried on
    // (out of room, stopped while thinking), on the last reply only, never
    // while a reply streams.
    let again = move || {
        (is_last.get() && !ops.busy.get()).then(|| {
            view! {
                <button
                    type="button"
                    class="btn sm msg-end-btn"
                    title="Answer again — this reply stays as an earlier version"
                    on:click=move |_| ops.regenerate.run(key)
                >
                    "Answer again"
                </button>
            }
        })
    };
    let carry_on = move || {
        let ok =
            is_last.get() && !ops.busy.get() && ops.cont.with(|c| c.as_ref().is_some_and(|c| c.ok));
        ok.then(|| {
            view! {
                <button
                    type="button"
                    class="btn sm msg-end-btn"
                    title="Let the model carry on from where this reply ends"
                    on:click=move |_| ops.resume.run(())
                >
                    "Continue"
                </button>
            }
        })
    };
    move || {
        note.get().map(|n| match n {
            EndNote::Failed(Failure { text, act }) => {
                let way_out = move || -> AnyView {
                    if !is_last.get() || ops.busy.get() {
                        return ().into_any();
                    }
                    match &act {
                        Act::Again => again().into_any(),
                        Act::ReleaseHold => {
                            let off = released.get() || hold.with(|h| h.as_ref().is_some_and(|h| !h.active));
                            if off {
                                return again().into_any();
                            }
                            let busy = lmgw_ui_kit::widgets::Busy::new(releasing);
                            view! {
                                <button
                                    type="button"
                                    class="btn sm msg-end-btn"
                                    title="Release the GPU hold: local models start again"
                                    aria-disabled=busy.aria_disabled()
                                    aria-busy=busy.aria_busy()
                                    on:click=move |_| {
                                        if releasing.get_untracked() {
                                            return;
                                        }
                                        releasing.set(true);
                                        leptos::task::spawn_local(async move {
                                            let res = http
                                                .post::<serde_json::Value, _>(
                                                    "/api/op/hold_set",
                                                    &json!({ "active": false }),
                                                )
                                                .await;
                                            releasing.try_set(false);
                                            match res {
                                                Ok(_) => {
                                                    released.try_set(true);
                                                    // Its place goes to "Answer again".
                                                    lmgw_ui_kit::widgets::focus_selector_later(
                                                        format!("#chat-scroll .msg-item[data-key=\"{key}\"] .msg-end-btn"),
                                                    );
                                                }
                                                Err(e) => toasts.err_for("Releasing the hold", e),
                                            }
                                        });
                                    }
                                >
                                    "Release hold"
                                </button>
                            }
                            .into_any()
                        }
                        Act::OpenModel(row) => match place.href(&model_path(row)) {
                            Some(href) => view! {
                                <a class="btn sm msg-end-btn" href=href>"Open its settings"</a>
                            }
                            .into_any(),
                            None => again().into_any(),
                        },
                        Act::PickModel => {
                            // Another model picked since: the turn answered
                            // again on it.
                            let failed_on = facts
                                .with(|f| f.as_ref().map(|f| f.model.trim().to_string()))
                                .filter(|m| !m.is_empty())
                                .or_else(|| model.get())
                                .unwrap_or_default();
                            if super::failure::picked_another(&failed_on, &ops.thread_model.get()) {
                                return again().into_any();
                            }
                            // The picker shows each model's context.
                            view! {
                                <button
                                    type="button"
                                    class="btn sm msg-end-btn"
                                    title="A model that reads more can take this message"
                                    on:click=move |_| super::composer::open_model_picker()
                                >
                                    "Pick another model"
                                </button>
                            }
                            .into_any()
                        }
                        Act::NewConversation => view! {
                            <button
                                type="button"
                                class="btn sm msg-end-btn"
                                title="A new conversation on the same model"
                                on:click=move |_| ops.new_conversation.run(())
                            >
                                "Start a new conversation"
                            </button>
                        }
                        .into_any(),
                    }
                };
                view! {
                    <div class="notice err msg-failed">
                        <span class="msg-end-text">{text}</span>
                        {way_out}
                    </div>
                }
                .into_any()
            }
            EndNote::Cut { model, why } => view! {
                <div class="mini-note msg-end-note" title=why>
                    <span class="msg-end-text">
                        {format!("The reply stopped: {model} stopped answering.")}
                    </span>
                    {again}
                </div>
            }
            .into_any(),
            EndNote::Length(text) => view! {
                <div class="mini-note msg-end-note">
                    <span class="msg-end-text">{text}</span>
                    {carry_on}
                </div>
            }
            .into_any(),
            EndNote::StoppedThinking => view! {
                <div class="mini-note msg-end-note">
                    <span class="msg-end-text">"Stopped while thinking, before an answer."</span>
                    {carry_on}
                </div>
            }
            .into_any(),
            EndNote::Superseded => view! {
                <div class="mini-note msg-end-note">
                    <span class="msg-end-text">{SUPERSEDED}</span>
                </div>
            }
            .into_any(),
            EndNote::GpuSetup => view! { <div class="msg-end-row">{again}</div> }.into_any(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(end: Option<TurnEnd>) -> EndFacts<'static> {
        EndFacts {
            end,
            error: None,
            code: None,
            facts: None,
            dashboard: true,
            answered: false,
            reasoned: false,
            tokens: None,
            ctx_max: None,
            superseded: false,
            gpu_setup: false,
            model: "qwen3.5-0.8b",
            alias: "qwen3.5-0.8b",
        }
    }

    #[test]
    fn a_whole_answer_and_a_stop_after_some_answer_say_nothing_here() {
        assert_eq!(end_note(&facts(None)), None);
        let f = EndFacts {
            answered: true,
            reasoned: true,
            ..facts(Some(TurnEnd::Stopped))
        };
        assert_eq!(end_note(&f), None);
        // Stopped before anything at all: the meta line's "Stopped" alone.
        assert_eq!(end_note(&facts(Some(TurnEnd::Stopped))), None);
        // A turn of tool calls only has no text and no end: nothing.
        assert_eq!(
            end_note(&EndFacts {
                reasoned: true,
                ..facts(None)
            }),
            None
        );
    }

    #[test]
    fn a_stop_while_thinking_says_so() {
        let f = EndFacts {
            reasoned: true,
            ..facts(Some(TurnEnd::Stopped))
        };
        assert_eq!(end_note(&f), Some(EndNote::StoppedThinking));
    }

    #[test]
    fn out_of_room_names_the_context_or_the_output_limit() {
        let full = EndFacts {
            tokens: Some((352, 16_032)),
            ctx_max: Some(16_384),
            reasoned: true,
            ..facts(Some(TurnEnd::Length))
        };
        assert_eq!(
            end_note(&full),
            Some(EndNote::Length(
                "The model used its whole context (16\u{202F}384 tokens) before it answered."
                    .into()
            ))
        );
        let capped = EndFacts {
            tokens: Some((300, 512)),
            ctx_max: Some(16_384),
            answered: true,
            ..facts(Some(TurnEnd::Length))
        };
        assert_eq!(
            end_note(&capped),
            Some(EndNote::Length(
                "The model reached its output limit (512 tokens) before it finished.".into()
            ))
        );
        assert_eq!(
            end_note(&facts(Some(TurnEnd::Length))),
            Some(EndNote::Length(
                "The model ran out of room before it answered.".into()
            ))
        );
        // The context unknown (a cloud model, or a reply of another model
        // than the thread's now): neither limit is claimed.
        let unknown = EndFacts {
            tokens: Some((352, 16_032)),
            reasoned: true,
            ..facts(Some(TurnEnd::Length))
        };
        assert_eq!(
            end_note(&unknown),
            Some(EndNote::Length(
                "The model ran out of room before it answered.".into()
            ))
        );
    }

    #[test]
    fn a_superseded_reply_and_a_gpu_setup_failure_say_it_once() {
        let s = EndFacts {
            superseded: true,
            answered: true,
            ..facts(None)
        };
        assert_eq!(end_note(&s), Some(EndNote::Superseded));
        // The card says the failure: no second block.
        let g = EndFacts {
            gpu_setup: true,
            ..facts(Some(TurnEnd::Failed))
        };
        assert_eq!(end_note(&g), Some(EndNote::GpuSetup));
    }

    #[test]
    fn a_failure_is_worded_by_its_code_and_a_cut_names_the_model() {
        let held = EndFacts {
            error: Some("'qwen3.5-0.8b' is a local model and lmgw is holding the GPU"),
            code: Some("gpu_hold"),
            ..facts(Some(TurnEnd::Failed))
        };
        match end_note(&held) {
            Some(EndNote::Failed(f)) => {
                assert!(
                    f.text
                        .starts_with("qwen3.5-0.8b is paused while lmgw holds the GPU"),
                    "{}",
                    f.text
                );
                assert_eq!(f.act, Act::ReleaseHold);
            }
            other => panic!("{other:?}"),
        }
        let other = EndFacts {
            error: Some("upstream error (500): proxy error"),
            ..facts(Some(TurnEnd::Failed))
        };
        assert_eq!(
            end_note(&other),
            Some(EndNote::Failed(Failure {
                text: "Upstream error (500): proxy error".into(),
                act: Act::Again
            }))
        );
        // A stream that broke part way, live: the block too.
        let broke = EndFacts {
            error: Some("lmgw did not answer (network)"),
            answered: true,
            ..facts(None)
        };
        assert!(matches!(end_note(&broke), Some(EndNote::Failed(_))));
        let cut = EndFacts {
            error: Some("The connection to the model broke: eof"),
            answered: true,
            ..facts(Some(TurnEnd::Cut))
        };
        assert_eq!(
            end_note(&cut),
            Some(EndNote::Cut {
                model: "qwen3.5-0.8b".into(),
                why: Some("The connection to the model broke: eof".into())
            })
        );
    }
}
