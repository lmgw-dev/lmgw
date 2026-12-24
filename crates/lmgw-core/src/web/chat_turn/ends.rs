//! How a turn's reply ended when it was not the model's whole answer
//! (`chat_threads::TurnEnd`): what the reply's row keeps, and what the
//! `done` frame says, so a page knows without reading the thread again.
//!
//! - `Stopped`: its reader stopped it (the page's Stop, a reload, a closed
//!   page, or its caller's own stop);
//! - `Length`: the model's finish reason was `length` (its output limit or
//!   its context ran out);
//! - `Failed`: refused, or the stream failed, before any of the answer came;
//!   a row is saved for it all the same ([`super::Turn::fail`]), and later
//!   turns leave it out of what they send the model;
//! - `Cut`: the stream broke part way, or ended without its finish.

use lmgw_api_types::chat_threads::TurnEnd;

use crate::ir::FinishReason;

/// The sentence a reply cut without an error of its own keeps.
pub(crate) const NO_FINISH: &str =
    "The model's answer stopped before it finished: its stream ended without the model's last \
     word, as when its server stops part way.";

/// A stream's failure (`kind`, `message`, as `proxy::StreamOutcome::error`
/// holds it) as the sentence a reply keeps: a broken connection says what
/// broke, every other failure is its own sentence already (a silence's, an
/// upstream's error event).
pub(crate) fn stream_error(kind: &str, message: &str) -> String {
    match kind {
        "transport" => format!("The connection to the model broke: {message}"),
        _ => message.to_string(),
    }
}

/// The end of a reply whose stream was read: `stopped` (its reader stopped
/// it), `error` (the stream's failure, as its `error` frame said it),
/// `produced` (any text, reasoning or tool call came) and `finish` (the
/// model's finish reason, when it sent one). `(None, None)` for a whole
/// answer.
pub(crate) fn of(
    stopped: bool,
    error: Option<&str>,
    produced: bool,
    finish: Option<&FinishReason>,
) -> (Option<TurnEnd>, Option<String>) {
    if stopped {
        return (Some(TurnEnd::Stopped), None);
    }
    if let Some(e) = error {
        let end = if produced {
            TurnEnd::Cut
        } else {
            TurnEnd::Failed
        };
        return (Some(end), Some(e.to_string()));
    }
    match finish {
        Some(FinishReason::Length) => (Some(TurnEnd::Length), None),
        Some(_) => (None, None),
        None => (Some(TurnEnd::Cut), Some(NO_FINISH.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_end_is_told_apart() {
        assert_eq!(
            of(true, Some("x"), true, None),
            (Some(TurnEnd::Stopped), None)
        );
        assert_eq!(
            of(false, Some("broke"), false, None),
            (Some(TurnEnd::Failed), Some("broke".into()))
        );
        assert_eq!(
            of(false, Some("broke"), true, Some(&FinishReason::Stop)),
            (Some(TurnEnd::Cut), Some("broke".into()))
        );
        assert_eq!(
            of(false, None, true, Some(&FinishReason::Length)),
            (Some(TurnEnd::Length), None)
        );
        assert_eq!(
            of(false, None, true, Some(&FinishReason::Stop)),
            (None, None)
        );
        assert_eq!(
            of(false, None, true, Some(&FinishReason::ToolUse)),
            (None, None)
        );
        assert_eq!(
            of(false, None, true, None),
            (Some(TurnEnd::Cut), Some(NO_FINISH.into()))
        );
    }
}
