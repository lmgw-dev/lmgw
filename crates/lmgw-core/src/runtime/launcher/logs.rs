//! Reading a failed start's log tail — shared by every launcher, and by the
//! benchmark's own container.

/// How many log lines a failed start reads back. Same shape (and same
/// reason) as [`crate::modelinfo`]'s post-mortem tail: with one process per
/// model this excerpt is often the only place the actual failure is visible.
pub const LOG_TAIL: usize = 60;

/// How many of [`LOG_TAIL`]'s lines a failed start's error carries.
pub const LOG_EXCERPT_LINES: usize = 12;

/// A log tail read for a failed start: the last [`LOG_EXCERPT_LINES`] lines
/// that look like a diagnosis, else the last lines as they are — an empty
/// excerpt would leave the error saying nothing at all — with the line that
/// names the cause first, where the tail had cut it.
pub fn log_excerpt_of(text: &str) -> Vec<String> {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let tail = |it: Vec<&str>| -> Vec<String> {
        it.into_iter()
            .rev()
            .take(LOG_EXCERPT_LINES)
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect()
    };
    let interesting: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|l| {
            let low = l.to_ascii_lowercase();
            ["error", "failed", "unknown model", "exiting", "cannot"]
                .iter()
                .any(|needle| low.contains(needle))
        })
        .collect();
    let mut excerpt = if interesting.is_empty() {
        tail(lines.clone())
    } else {
        tail(interesting)
    };
    // The line that names the cause is the first error a start printed
    // (`cause::first_error_line`), and a tail cuts it: llama-server prints
    // what it leads to after it ("failed to load model" five times over), and
    // a cause such as "couldn't bind HTTP server socket" has none of the
    // words above. It goes first, in the place of the oldest line.
    if let Some(cause) = super::cause::first_error_printed(lines.iter().copied()) {
        if !excerpt.iter().any(|l| l == cause) {
            if excerpt.len() >= LOG_EXCERPT_LINES {
                excerpt.remove(0);
            }
            excerpt.insert(0, cause.to_string());
        }
    }
    excerpt
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::launcher::first_error_line;

    /// What llama-server printed for a row whose projector and weights it
    /// could not open (official image, 2026-11-25), shortened, with invented
    /// paths: eighteen lines that read as errors, the cause the first.
    const UNREADABLE: &str = "\
warn: LLAMA_ARG_HOST environment variable is set, but will be overwritten by command line argument --host
0.00.010.378 I srv  llama_server: initializing ...
0.00.013.874 E gguf_init_from_file: failed to open GGUF file '/models/p.gguf' (Permission denied)
0.00.013.929 E mtmd_get_cap_from_file: failed to get capabilities from file '/models/p.gguf': mtmd_model_loader: failed to load mmproj model from /models/p.gguf. Does this file exist?

0.00.013.946 I srv    load_model: loading model '/models/m.gguf'
0.00.013.978 E gguf_init_from_file: failed to open GGUF file '/models/p.gguf' (Permission denied)
0.00.013.991 E mtmd_get_memory_usage: error: mtmd_model_loader: failed to load mmproj model from /models/p.gguf. Does this file exist?

0.00.013.993 E srv    load_model: [mtmd] failed to get memory usage of mmproj
0.00.014.073 E gguf_init_from_file: failed to open GGUF file '/models/m.gguf' (Permission denied)
0.00.014.111 E llama_model_load: error loading model: llama_model_loader: failed to load model from /models/m.gguf
0.00.014.116 E llama_model_load_from_file_impl: failed to load model
0.00.014.142 E common_fit_params: encountered an error while trying to fit params to free device memory: failed to load model
0.00.014.149 E gguf_init_from_file: failed to open GGUF file '/models/m.gguf' (Permission denied)
0.00.014.152 E llama_model_load: error loading model: llama_model_loader: failed to load model from /models/m.gguf
0.00.014.152 E llama_model_load_from_file_impl: failed to load model
0.00.014.154 E cmn  common_init_: failed to load model '/models/m.gguf'
0.00.014.155 E srv    load_model: failed to load model, '/models/m.gguf'
0.00.014.156 I srv    operator(): operator(): cleaning up before exit...
0.00.014.731 E srv  server_run_i: exiting due to model loading error";

    /// An address llama-server could not bind (official image, 2026-11-25).
    const BIND: &str = "\
warn: LLAMA_ARG_PORT environment variable is set, but will be overwritten by command line argument --port
0.00.011.785 W srv  server_setup: security: no API key is set and CORS allows all origins
0.00.011.800 I srv  server_run_i: model loaded
0.00.011.902 E srv         start: couldn't bind HTTP server socket, hostname: 0.0.0.0, port: 8080
0.00.011.957 E srv  server_run_i: exiting due to HTTP server error";

    fn cause(log: &str) -> Option<String> {
        let excerpt = log_excerpt_of(log);
        assert!(excerpt.len() <= LOG_EXCERPT_LINES, "{excerpt:?}");
        first_error_line(excerpt.iter().map(String::as_str))
    }

    #[test]
    fn the_excerpt_keeps_the_line_that_names_the_cause() {
        assert_eq!(
            cause(UNREADABLE).as_deref(),
            Some("failed to open GGUF file '/models/p.gguf' (Permission denied)")
        );
        assert_eq!(
            cause(BIND).as_deref(),
            Some("couldn't bind HTTP server socket, hostname: 0.0.0.0, port: 8080")
        );
        let excerpt = log_excerpt_of(UNREADABLE);
        assert_eq!(
            excerpt.last().map(String::as_str),
            Some("0.00.014.731 E srv  server_run_i: exiting due to model loading error"),
            "the newest lines stay"
        );
    }
}
