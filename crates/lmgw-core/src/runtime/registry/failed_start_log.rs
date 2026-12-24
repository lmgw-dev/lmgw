//! A start that failed is written to the gateway's log once, by the task
//! that ran it: the start's own error and everything its container printed
//! during this start, so the cause is in the log after the container's
//! output is gone (its next start replaces it). The error a caller gets
//! carries only the lines that read as a diagnosis
//! ([`crate::runtime::launcher::log_excerpt_of`]).

use super::{Registry, RuntimeError};

/// `podman logs --tail` for "every line": Podman reads the count as a
/// signed 64-bit number.
const WHOLE_LOG: usize = i64::MAX as usize;

impl Registry {
    /// Log `err`, the failed start of `name`. A start whose container never
    /// ran (its launch failed, or it failed before one) has no output of
    /// its own, and only its error is written; a stop that took the start
    /// is not a failure.
    pub(super) async fn log_failed_start(&self, name: &str, err: &RuntimeError) {
        let RuntimeError::Start {
            class,
            model_id,
            message,
            logs,
            ..
        } = err
        else {
            return;
        };
        if logs.is_empty() {
            tracing::warn!(container = %name, "{class} model '{model_id}' did not start: {message}");
            return;
        }
        match self.launcher.logs_tail(name, WHOLE_LOG).await {
            Ok(text) => {
                let text = text.trim_end();
                tracing::warn!(
                    container = %name,
                    "{class} model '{model_id}' did not start: {message}. Its container's whole \
                     output of this start, {} lines:\n{text}",
                    text.lines().count()
                );
            }
            Err(e) => tracing::warn!(
                container = %name,
                "{class} model '{model_id}' did not start: {message}. Its container's output \
                 could not be read again ({e}); the lines the start kept:\n{}",
                logs.join("\n")
            ),
        }
    }
}
