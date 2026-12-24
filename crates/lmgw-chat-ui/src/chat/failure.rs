//! A failed turn's block in one sentence, with the one way out (`msg_end`):
//! the cause in the page's words, from the gateway's code and the facts it
//! sends with it (`ErrorFrame.facts`, `Message.error_facts`), and the
//! gateway's own sentence for every code that has no words of its own here.
//!
//! The sentences hold for every kind of model: a local or a cloud one, a
//! candidate alias, a model with a fallback or none. "Paused" is the GPU
//! hold (nothing is wrong, the owner switched it on), "not answering" a
//! server that did not answer, "could not start" a local model whose start
//! failed; a refusal says why it was refused.

use lmgw_api_types::chat_frames::{ModelRowRef, TurnErrorFacts};

/// The one button under a failed turn's sentence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Act {
    /// The turn answered again (its block's "Answer again").
    Again,
    /// The GPU hold released (where the page may: the dashboard), then
    /// "Answer again".
    ReleaseHold,
    /// The model's settings on the dashboard's Models page.
    OpenModel(ModelRowRef),
    /// The conversation's model picker opened: a model that reads more.
    PickModel,
    /// A new conversation, on the same model.
    NewConversation,
}

/// A failed turn's sentence and its button.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Failure {
    pub text: String,
    pub act: Act,
}

/// "104 K": a token count the way context sizes are quoted (K = 1 024
/// tokens, rounded to a whole K); under 1 024 the count itself.
pub(super) fn k_tokens(n: u64) -> String {
    if n < 1024 {
        return n.to_string();
    }
    let k = (n as f64 / 1024.0).round() as u64;
    format!("{}\u{202F}K", lmgw_ui_kit::fmt::grouped(k))
}

/// A sentence ends with one full stop. Its first word is left as written:
/// it is a model's name more often than not.
fn sentence(s: &str) -> String {
    let s = s.trim().trim_end_matches('.');
    if s.is_empty() {
        String::new()
    } else {
        format!("{s}.")
    }
}

/// The block of a turn that failed with `code` (the gateway's sentence
/// `message`, its `facts`), the thread's model being `alias`. `dashboard`:
/// the page is lmgw's dashboard, which may release the hold and open the
/// model's settings.
pub(super) fn failure(
    code: Option<&str>,
    facts: Option<&TurnErrorFacts>,
    message: &str,
    alias: &str,
    dashboard: bool,
) -> Failure {
    let model = facts
        .map(|f| f.model.trim())
        .filter(|m| !m.is_empty())
        .or(Some(alias.trim()).filter(|a| !a.is_empty()))
        .unwrap_or("The model")
        .to_string();
    let again = |text: String| Failure {
        text,
        act: Act::Again,
    };
    match code {
        Some("context_length_exceeded") => {
            let f = facts.cloned().unwrap_or_default();
            match (f.last_message_tokens, f.limit, f.prompt_tokens) {
                (Some(last), Some(limit), _) if last > limit => Failure {
                    text: format!(
                        "Your message alone is ~{} tokens; {model} reads {} at most.",
                        k_tokens(last),
                        k_tokens(limit)
                    ),
                    act: Act::PickModel,
                },
                (_, Some(limit), Some(all)) => Failure {
                    text: format!(
                        "This conversation is ~{} tokens; {model} reads {} at most.",
                        k_tokens(all),
                        k_tokens(limit)
                    ),
                    act: Act::NewConversation,
                },
                _ => Failure {
                    text: format!("This conversation is longer than {model} can read."),
                    act: Act::NewConversation,
                },
            }
        }
        Some("gpu_hold") if dashboard => Failure {
            text: format!(
                "{model} is paused while lmgw holds the GPU, and no fallback answers in its place."
            ),
            act: Act::ReleaseHold,
        },
        Some("gpu_hold") => again(format!(
            "{model} is paused while lmgw holds the GPU, and no fallback answers in its place. \
             Release the hold in lmgw, or give the model a fallback there."
        )),
        Some("model_start_failed") => {
            let reason = facts
                .and_then(|f| f.reason.as_deref())
                .filter(|r| !r.trim().is_empty())
                .unwrap_or(message);
            let text = sentence(&format!("{model} could not start: {}", reason.trim()));
            match facts.and_then(|f| f.row.clone()).filter(|_| dashboard) {
                Some(row) => Failure {
                    text,
                    act: Act::OpenModel(row),
                },
                None => again(text),
            }
        }
        Some("upstream_unreachable") => again(format!(
            "{model} is not answering: lmgw could not reach its server."
        )),
        // The gateway leads its relayed error with "upstream error (500): ",
        // which the sentence already says: its status follows the word once.
        Some("upstream") => again(sentence(
            &match message.trim().strip_prefix("upstream error") {
                Some(rest) if rest.starts_with(" (") => {
                    format!("{model} answered with an error{rest}")
                }
                Some(rest) if rest.starts_with(':') => {
                    format!("{model} answered with an error{rest}")
                }
                _ => format!("{model} answered with an error: {}", message.trim()),
            },
        )),
        _ => again(super::chat_voice::failure_text(code, message, alias)),
    }
}

/// Whether the conversation's model is `now` another one than the model a
/// message too long for it failed on (`failed_on`): its block's "Pick
/// another model" then becomes "Answer again", on the model picked.
pub(super) fn picked_another(failed_on: &str, now: &str) -> bool {
    !now.is_empty() && now != failed_on
}

/// The dashboard path of a model row's page: the gateway's class `chat` is
/// the Models page's `local`; the other classes are named alike.
pub(super) fn model_path(row: &ModelRowRef) -> String {
    let class = match row.class.as_str() {
        "chat" => "local",
        other => other,
    };
    format!("/models/{class}/{}", row.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> TurnErrorFacts {
        TurnErrorFacts {
            model: "qwen3.5-0.8b".into(),
            ..Default::default()
        }
    }

    #[test]
    fn tokens_are_quoted_in_whole_k() {
        assert_eq!(k_tokens(900), "900");
        assert_eq!(k_tokens(16_384), "16\u{202F}K");
        assert_eq!(k_tokens(106_221), "104\u{202F}K");
        assert_eq!(k_tokens(1_048_576), "1\u{202F}024\u{202F}K");
    }

    #[test]
    fn a_context_too_small_names_the_message_or_the_conversation() {
        let alone = TurnErrorFacts {
            prompt_tokens: Some(106_300),
            limit: Some(16_384),
            last_message_tokens: Some(106_221),
            ..facts()
        };
        assert_eq!(
            failure(
                Some("context_length_exceeded"),
                Some(&alone),
                "m",
                "x",
                true
            ),
            Failure {
                text: "Your message alone is ~104\u{202F}K tokens; qwen3.5-0.8b reads \
                       16\u{202F}K at most."
                    .into(),
                act: Act::PickModel
            }
        );
        let whole = TurnErrorFacts {
            prompt_tokens: Some(20_480),
            limit: Some(16_384),
            last_message_tokens: Some(300),
            ..facts()
        };
        assert_eq!(
            failure(
                Some("context_length_exceeded"),
                Some(&whole),
                "m",
                "x",
                false
            ),
            Failure {
                text: "This conversation is ~20\u{202F}K tokens; qwen3.5-0.8b reads \
                       16\u{202F}K at most."
                    .into(),
                act: Act::NewConversation
            }
        );
        // The message not counted (a cold local model): the conversation.
        let uncounted = TurnErrorFacts {
            last_message_tokens: None,
            ..whole.clone()
        };
        assert_eq!(
            failure(
                Some("context_length_exceeded"),
                Some(&uncounted),
                "m",
                "x",
                true
            )
            .act,
            Act::NewConversation
        );
        // The upstream's own words, no numbers.
        assert_eq!(
            failure(
                Some("context_length_exceeded"),
                Some(&facts()),
                "m",
                "x",
                true
            )
            .text,
            "This conversation is longer than qwen3.5-0.8b can read."
        );
    }

    #[test]
    fn a_message_too_long_answers_again_once_another_model_is_picked() {
        assert!(
            !picked_another("qwen3.5-0.8b", "qwen3.5-0.8b"),
            "same model"
        );
        assert!(picked_another("qwen3.5-0.8b", "qwen3.6-27b"), "picked");
        assert!(!picked_another("qwen3.5-0.8b", ""), "no model read yet");
    }

    #[test]
    fn the_hold_is_a_pause_released_only_where_the_page_may() {
        let here = failure(Some("gpu_hold"), Some(&facts()), "m", "x", true);
        assert_eq!(here.act, Act::ReleaseHold);
        assert!(here
            .text
            .starts_with("qwen3.5-0.8b is paused while lmgw holds the GPU"));
        assert!(!here.text.contains("chat"), "{}", here.text);
        let elsewhere = failure(Some("gpu_hold"), Some(&facts()), "m", "x", false);
        assert_eq!(elsewhere.act, Act::Again);
        assert!(elsewhere
            .text
            .ends_with("Release the hold in lmgw, or give the model a fallback there."));
    }

    #[test]
    fn a_failed_start_names_its_reason_and_the_row() {
        let f = TurnErrorFacts {
            row: Some(ModelRowRef {
                class: "chat".into(),
                id: 11,
            }),
            reason: Some("invalid value for --rope-scaling".into()),
            ..facts()
        };
        let got = failure(Some("model_start_failed"), Some(&f), "m", "x", true);
        assert_eq!(
            got.text,
            "qwen3.5-0.8b could not start: invalid value for --rope-scaling."
        );
        assert_eq!(
            model_path(match &got.act {
                Act::OpenModel(r) => r,
                other => panic!("{other:?}"),
            }),
            "/models/local/11"
        );
        assert_eq!(
            failure(Some("model_start_failed"), Some(&f), "m", "x", false).act,
            Act::Again
        );
    }

    #[test]
    fn a_server_not_reached_and_an_upstream_error_are_answered_again() {
        let down = failure(
            Some("upstream_unreachable"),
            Some(&facts()),
            "Upstream unreachable: error sending request for url (http://127.0.0.1:9/v1)",
            "x",
            true,
        );
        assert_eq!(
            down,
            Failure {
                text: "qwen3.5-0.8b is not answering: lmgw could not reach its server.".into(),
                act: Act::Again
            }
        );
        let err = failure(
            Some("upstream"),
            None,
            "upstream error (500): proxy error",
            "fake",
            true,
        );
        assert_eq!(err.text, "fake answered with an error (500): proxy error.");
        let bare = failure(
            Some("upstream"),
            None,
            "upstream error: no body",
            "fake",
            true,
        );
        assert_eq!(bare.text, "fake answered with an error: no body.");
        let other = failure(Some("upstream"), None, "bad gateway", "fake", true);
        assert_eq!(other.text, "fake answered with an error: bad gateway.");
        // Any other code: the gateway's words (in the page's casing).
        assert_eq!(
            failure(Some("key_rate"), None, "rate limit reached", "fake", true),
            Failure {
                text: "Rate limit reached".into(),
                act: Act::Again
            }
        );
        // A name keeps its case: lmgw, the model's id, an id of another.
        assert_eq!(
            failure(None, None, "lmgw is stopping or restarting", "fake", true).text,
            "lmgw is stopping or restarting"
        );
        assert_eq!(
            failure(None, None, "qwen3.5-0.8b went away", "other", true).text,
            "qwen3.5-0.8b went away"
        );
        assert_eq!(
            failure(None, None, "fake: no route", "fake", true).text,
            "fake: no route"
        );
    }
}
