//! The one line of an engine's output a person can act on, without
//! llama.cpp's timestamp, level and function prefix: for a failed start
//! (`ops::failed_starts`) the first line that names an error, for a
//! container that stopped by itself while it served
//! (`registry::exit_watch`) the error line that ends its output
//! ([`last_error_line`]).
//!
//! What llama-server printed in the failing starts this rule was made
//! from (llama.cpp's official image, 2026-11-25): a missing `--lora` file,
//! a missing weights file and an address it could not bind each print the
//! cause on an `E` line first and then the lines it leads to ("failed to
//! create context", "failed to load model") and a trailer, "exiting due to
//! model loading error" or "… HTTP server error"; an unknown flag prints
//! one `error: invalid argument: …` line with no prefix. So the first error
//! line names the cause, the trailer never does, and the last line can be
//! "cleaning up before exit...". The fixtures in the tests are those logs,
//! shortened, with invented paths.

/// The words that mark a line without llama.cpp's level prefix (an
/// argument parser's, Podman's, another engine's) as an error.
const ERROR_WORDS: &[&str] = &[
    "error",
    "invalid",
    "failed",
    "fatal",
    "unknown",
    "cannot",
    "couldn't",
    "not found",
    "no such file",
];

/// The lines llama-server ends every failed load or listen with: an error
/// line, but never its cause.
const TRAILERS: &[&str] = &["exiting due to", "cleaning up before exit"];

/// The function llama-server answers a client's request with an error from
/// ("send_error: task id = 40, error: request (40001 tokens) exceeds the
/// available context size …"): an error line about one request, never about
/// the server.
const REQUEST_ERROR: &str = "send_error:";

/// The first error line of `lines` that is not a trailer, else the first
/// trailer, else `None` (nothing printed reads as an error).
pub fn first_error_line<'a>(lines: impl IntoIterator<Item = &'a str>) -> Option<String> {
    first_error_printed(lines).and_then(error_text)
}

/// The line that names why a container that had been serving ended by
/// itself: the LAST error line of its output, and only when nothing but
/// shutdown lines (a [`TRAILERS`] line of any level, a blank line) follow
/// it. `None` when the output does not end on an error.
///
/// Not [`first_error_line`]: that rule is a failed start's, whose output
/// begins with the start and whose first error is its cause. A server that
/// ran for hours has its clients' errors in its tail (a request refused for
/// its size), and a crash prints its cause last. What llama-server printed
/// in the deaths this rule was made from (official image, 2026-11-25; the
/// fixtures in the tests): a `podman kill` ends the log wherever it was, a
/// `podman stop` ends it with "cleaning up before exit...", and a request's
/// error line is always followed by its slot's `release` and `cancel task`
/// lines, so a client's error does not end the log. A request's error line
/// is never the cause, even as the very last line.
pub fn last_error_line<'a>(lines: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let lines: Vec<&str> = lines.into_iter().collect();
    let last = lines.into_iter().rev().find(|l| {
        let l = l.trim();
        !l.is_empty() && !is_trailer(l)
    })?;
    if last.contains(REQUEST_ERROR) {
        return None;
    }
    error_text(last)
}

/// The line [`first_error_line`] takes its text from, as it was printed:
/// what a log excerpt keeps so that the cause is still in it
/// (`logs::log_excerpt_of`).
pub(super) fn first_error_printed<'a>(lines: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let errors: Vec<(&str, String)> = lines
        .into_iter()
        .filter_map(|l| error_text(l).map(|text| (l, text)))
        .collect();
    errors
        .iter()
        .find(|(_, text)| !is_trailer(text))
        .or(errors.first())
        .map(|(line, _)| *line)
}

fn is_trailer(text: &str) -> bool {
    let low = text.to_ascii_lowercase();
    TRAILERS.iter().any(|t| low.contains(t))
}

/// `line`'s text when it is an error line: a llama.cpp line of level `E`
/// with its prefix taken off, or a line without that prefix that has one of
/// [`ERROR_WORDS`]. `None` for any other line (llama.cpp's `I`, `W` and `D`
/// lines, a `warn:` line, a blank one).
fn error_text(line: &str) -> Option<String> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    if let Some((level, rest)) = llama_prefixed(line) {
        return (level == 'E').then(|| without_function(rest).to_string());
    }
    let low = line.to_ascii_lowercase();
    if low.starts_with("warn") {
        return None;
    }
    ERROR_WORDS
        .iter()
        .any(|w| low.contains(w))
        .then(|| line.to_string())
}

/// A llama.cpp log line, `0.01.065.196 E <rest>`: its level and the rest.
fn llama_prefixed(line: &str) -> Option<(char, &str)> {
    let (stamp, rest) = line.split_once(' ')?;
    let parts: Vec<&str> = stamp.split('.').collect();
    if parts.len() != 4
        || !parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let mut chars = rest.chars();
    let level = chars.next()?;
    if !level.is_ascii_uppercase() || chars.next() != Some(' ') {
        return None;
    }
    Some((level, rest[2..].trim_start()))
}

/// The rest of a llama.cpp line without its module (`srv`, `cmn`) and the
/// function it names (`load_model:`), cut to twelve characters as it often
/// is: "failed to open …" from "srv  load_model: failed to open …".
fn without_function(rest: &str) -> &str {
    let mut rest = rest;
    if let Some((module, after)) = rest.split_once(' ') {
        if module.len() <= 4
            && module.bytes().all(|b| b.is_ascii_lowercase())
            && !module.ends_with(':')
        {
            rest = after.trim_start();
        }
    }
    match rest.split_once(' ') {
        Some((function, after)) if function.ends_with(':') && function.len() > 1 => {
            after.trim_start()
        }
        _ => rest,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn first(log: &str) -> Option<String> {
        first_error_line(log.lines())
    }

    const LORA: &str = "\
warn: LLAMA_ARG_HOST environment variable is set, but will be overwritten by command line argument --host
0.00.275.316 I srv  llama_server: initializing ...
0.00.279.831 I srv    load_model: loading model '/models/m.gguf'
0.01.065.196 E llama_adapter_lora_init: failed to open '/models/none-such-lora.gguf': No such file or directory
0.01.065.201 E cmn  common_init_: failed to load lora adapter '/models/none-such-lora.gguf'
0.01.065.205 E cmn  common_init_: failed to create context with model '/models/m.gguf'
0.01.065.209 E srv    load_model: failed to create_context with model '/models/m.gguf'
0.01.065.210 I srv    operator(): operator(): cleaning up before exit...
0.01.066.129 E srv  server_run_i: exiting due to model loading error";

    const WEIGHTS: &str = "\
0.00.117.373 I srv    load_model: loading model '/models/gone.gguf'
0.00.249.129 E gguf_init_from_file: failed to open GGUF file '/models/gone.gguf' (No such file or directory)
0.00.249.237 E llama_model_load: error loading model: llama_model_loader: failed to load model from /models/gone.gguf
0.00.249.247 E llama_model_load_from_file_impl: failed to load model
0.00.249.277 E common_fit_params: encountered an error while trying to fit params to free device memory: failed to load model
0.00.249.301 E srv    load_model: failed to load model, '/models/gone.gguf'
0.00.249.302 I srv    operator(): operator(): cleaning up before exit...
0.00.250.050 E srv  server_run_i: exiting due to model loading error";

    const FLAG: &str = "\
warn: LLAMA_ARG_HOST environment variable is set, but will be overwritten by command line argument --host
warn: LLAMA_ARG_PORT environment variable is set, but will be overwritten by command line argument --port
error: invalid argument: --no-such-flag";

    const BIND: &str = "\
0.00.016.200 I srv  server_run_i: model loaded
0.00.016.447 E srv         start: couldn't bind HTTP server socket, hostname: 192.0.2.7, port: 8080
0.00.016.450 I srv    operator(): operator(): cleaning up before exit...
0.00.016.507 E srv  server_run_i: exiting due to HTTP server error";

    #[test]
    fn the_first_error_line_names_the_cause() {
        assert_eq!(
            first(LORA).as_deref(),
            Some("failed to open '/models/none-such-lora.gguf': No such file or directory")
        );
        assert_eq!(
            first(WEIGHTS).as_deref(),
            Some("failed to open GGUF file '/models/gone.gguf' (No such file or directory)")
        );
        assert_eq!(
            first(FLAG).as_deref(),
            Some("error: invalid argument: --no-such-flag")
        );
        assert_eq!(
            first(BIND).as_deref(),
            Some("couldn't bind HTTP server socket, hostname: 192.0.2.7, port: 8080")
        );
    }

    #[test]
    fn a_trailer_is_the_line_only_when_nothing_else_erred() {
        let only = "0.01.066.129 E srv  server_run_i: exiting due to model loading error";
        assert_eq!(
            first(only).as_deref(),
            Some("exiting due to model loading error")
        );
        let quiet = "0.01.142.068 I srv  server_run_i: model loaded\n\
                     3.08.706.391 I srv    operator(): operator(): cleaning up before exit...";
        assert_eq!(first(quiet), None);
    }

    /// A served container's last lines before `podman kill` (official image,
    /// 2026-11-25, shortened): a request refused for its size, the lines that
    /// follow every such refusal, then nothing (SIGKILL).
    const KILLED: &str = "\
0.15.183.020 I slot      release: id  0 | task 26 | stop processing: n_tokens = 25, truncated = 0
0.22.331.290 I slot       select: id  0 | task -1 | selected slot by LRU, n_tokens = 25, t_last = 32971945039
0.22.341.065 I slot launch_slot_: id  0 | task 40 | processing task, is_child = 0
0.22.341.077 E srv    send_error: task id = 40, error: request (40001 tokens) exceeds the available context size (16384 tokens), try increasing it
0.22.341.080 I slot      release: id  0 | task 40 | stop processing: n_tokens = 25, truncated = 0
0.22.341.095 W srv          stop: cancel task, id_task = 40";

    /// The same after `podman stop` from a shell (exit code 0): SIGTERM ends
    /// it with llama-server's own shutdown line.
    const STOPPED: &str = "\
0.00.836.027 E srv    send_error: task id = 0, error: request (40001 tokens) exceeds the available context size (16384 tokens), try increasing it
0.00.836.034 I slot      release: id  0 | task 0 | stop processing: n_tokens = 0, truncated = 0
0.00.836.043 W srv          stop: cancel task, id_task = 0
0.00.932.392 I srv    operator(): operator(): cleaning up before exit...
";

    /// Invented in the shape of ggml's abort line (no crash could be
    /// provoked in llama-server from outside): a request refused long before,
    /// then the assertion the process died of.
    const ASSERTED: &str = "\
0.00.836.027 E srv    send_error: task id = 0, error: request (40001 tokens) exceeds the available context size (16384 tokens), try increasing it
0.00.836.034 I slot      release: id  0 | task 0 | stop processing: n_tokens = 0, truncated = 0
0.09.100.000 I slot launch_slot_: id  0 | task 9 | processing task, is_child = 0
/src/ggml/ggml-cuda/ggml-cuda.cu:88: GGML_ASSERT(ne00 % 2 == 0) failed
";

    /// Invented: a CUDA error as the last error, after a client's, then the
    /// shutdown line.
    const CUDA: &str = "\
0.00.836.027 E srv    send_error: task id = 0, error: request (40001 tokens) exceeds the available context size (16384 tokens), try increasing it
0.00.836.034 I slot      release: id  0 | task 0 | stop processing: n_tokens = 0, truncated = 0
0.09.000.000 E ggml_cuda_error: CUDA error: an illegal memory access was encountered
0.09.000.001 I srv    operator(): operator(): cleaning up before exit...";

    #[test]
    fn a_death_is_named_by_the_error_that_ends_the_log_never_an_earlier_one() {
        let last = |log: &str| last_error_line(log.lines());
        assert_eq!(last(KILLED), None, "a client's error is no cause");
        assert_eq!(last(STOPPED), None, "nor before a shutdown line");
        assert_eq!(
            last(ASSERTED).as_deref(),
            Some("/src/ggml/ggml-cuda/ggml-cuda.cu:88: GGML_ASSERT(ne00 % 2 == 0) failed")
        );
        assert_eq!(
            last(CUDA).as_deref(),
            Some("CUDA error: an illegal memory access was encountered")
        );
        let refused_last = "0.22.341.077 E srv    send_error: task id = 40, error: request too big";
        assert_eq!(last(refused_last), None, "even as the very last line");
        assert_eq!(last(""), None);
        // A failed start's rule reads the same log differently: its first
        // error, the client's.
        assert!(first(KILLED).unwrap().starts_with("task id = 40"));
    }
}
