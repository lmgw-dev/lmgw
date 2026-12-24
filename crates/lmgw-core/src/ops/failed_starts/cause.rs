//! A failed start's line for a person: the first error line of what this
//! start's container printed ([`first_error_line`]), else the start's own
//! message.

use crate::runtime::launcher::first_error_line;
use crate::runtime::registry::RuntimeError;

/// `e`'s line for a person: the first error line of this start's output
/// ([`first_error_line`]), else the start's own message (an exit with no
/// error printed, a start that failed before its container wrote
/// anything).
///
/// "This start's output" is the excerpt the start read from its own
/// container ([`RuntimeError::logs`]); a waiter's copy of the error carries
/// it inside its message, after the first line.
pub(crate) fn cause_line(e: &RuntimeError) -> String {
    let (message, logs) = match e {
        RuntimeError::Start { message, logs, .. } => (message.as_str(), logs.as_slice()),
        other => return other.to_string(),
    };
    let lines: Vec<&str> = if logs.is_empty() {
        message.lines().skip(1).collect()
    } else {
        logs.iter().flat_map(|l| l.lines()).collect()
    };
    first_error_line(lines).unwrap_or_else(|| own_message(message))
}

/// The first line of a start's message, without the "starting … failed: "
/// a waiter's copy of the error repeats.
fn own_message(message: &str) -> String {
    let first = message.lines().next().unwrap_or("").trim();
    match first
        .strip_prefix("starting ")
        .and_then(|r| r.split_once(" failed: "))
    {
        Some((_, rest)) => rest.to_string(),
        None => first.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::Class;

    fn start(message: &str, log: &str) -> RuntimeError {
        RuntimeError::Start {
            class: Class::Chat,
            model_id: "m".into(),
            container_name: "c".into(),
            message: message.into(),
            logs: log.lines().map(str::to_string).collect(),
        }
    }

    /// The launcher's own messages for a start whose engine printed no
    /// error line (Podman's exit report, the registry's load timeout), as
    /// they are sent.
    const EXITED: &str = "the container exited with code 137 while the model was loading";

    fn timed_out() -> String {
        crate::runtime::registry::not_answered_message(std::time::Duration::from_secs(300))
    }

    const LORA: &str = "\
0.00.279.831 I srv    load_model: loading model '/models/m.gguf'
0.01.065.196 E llama_adapter_lora_init: failed to open '/models/x-lora.gguf': No such file or directory
0.01.065.209 E srv    load_model: failed to create_context with model '/models/m.gguf'
0.01.066.129 E srv  server_run_i: exiting due to model loading error";

    #[test]
    fn the_line_is_the_cause_else_the_start_says_why() {
        let cause = "failed to open '/models/x-lora.gguf': No such file or directory";
        assert_eq!(cause_line(&start(EXITED, LORA)), cause);
        let quiet = "0.01.142.068 I srv  server_run_i: model loaded";
        assert_eq!(cause_line(&start(EXITED, quiet)), EXITED);
        assert_eq!(cause_line(&start(EXITED, "")), EXITED);
        assert_eq!(cause_line(&start(&timed_out(), quiet)), timed_out());
        assert!(!timed_out().contains("127.0.0.1") && !timed_out().contains("/health"));
    }

    #[test]
    fn a_waiters_copy_reads_the_excerpt_inside_its_message() {
        let claimant = start(EXITED, LORA);
        let waiter = start(&claimant.to_string(), "");
        assert_eq!(cause_line(&waiter), cause_line(&claimant));
        let bare = start(&start(EXITED, "").to_string(), "");
        assert_eq!(cause_line(&bare), EXITED);
    }
}
