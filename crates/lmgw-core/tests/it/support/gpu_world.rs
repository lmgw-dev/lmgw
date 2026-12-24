//! A small GPU world for the background-admission suite
//! (`background_admission.rs`): chat rows on sparse weight files, a fake
//! driver whose free memory follows what the fake `podman` has loaded, and
//! one killable wiremock container per start.
//!
//! The same shape as `vram_admission/fixture.rs` and its siblings, cut to what
//! background traffic needs — that fixture is not shared, and this one is not
//! meant to grow into it. Nothing here touches a GPU or podman: `run` marks a
//! model loaded at the size of the file its `-m` names, `stop` unloads it, and
//! the driver reports `total − loaded − outside` as free.
//!
//! The request gate's candidate walk (`candidate_routing.rs`) adds a little:
//! containers that refuse a prompt as llama-server does one above its context,
//! a `/tokenize` count for ladder sends, per-process attribution for §4.7's
//! outside-VRAM verdict, rows and candidate aliases stored as given, and cloud
//! aliases on a wiremock upstream. The compatibility counters
//! (`count_compat.rs`) add `/apply-template`'s refusal of media a container
//! cannot take ([`World::projectors`]). The media tools' claim tests
//! (`media_tools/claim.rs`) add image rows ([`Gpu::image`]), whose
//! containers answer sd-server's capabilities and job routes, and a tool
//! call's arguments ([`World::tool_args`]). The per-request background suite
//! (`background_header.rs`) adds sd-server's OpenAI image route, a start
//! on a container the test serves itself ([`Gpu::next_start_on`]) and audio
//! rows of a given size ([`Gpu::audio`]).

#![allow(dead_code)]

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lmgw_core::config::{AuxKind, LlamaParams, Protocol, Route, Settings, UpstreamKind};
use lmgw_core::erased::Erased;
use lmgw_core::ladder::Rung;
use lmgw_core::runtime::registry::{CmdOutput, CommandRunner, Registry, HOST_PID_FORMAT};
use lmgw_core::state::{AppState, SharedState};
use lmgw_core::store::{
    self, NewAlias, NewAuxModel, NewCandidateAlias, NewLocalModel, NewUpstream,
};
use lmgw_core::vram::nvml::DeviceProcesses;
use lmgw_core::vram::{GpuMemory, GpuProbe};
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

use super::audiocpp_options::{self, Served};
use super::fake_machine::Machine;

pub const GIB: u64 = 1024 * 1024 * 1024;

/// sd-server 0518b34's capabilities document, what every container answers
/// on its readiness route as an image container.
const SD_CAPS: &str = include_str!("../../fixtures/sdcpp/capabilities-z-image-turbo-0518b34.json");

/// What a [`World::thinking`] model reasons, and then answers.
pub const THOUGHT: &str = "Der Nutzer fragt nach dem Wetter, ich antworte kurz.";
pub const ANSWER: &str = "Es ist sonnig.";

#[derive(Default)]
pub struct World {
    /// Weights file name -> bytes it takes once loaded.
    pub files: HashMap<String, u64>,
    /// Model id -> bytes its running container holds (the file it loaded).
    pub size: HashMap<String, u64>,
    pub loaded: HashSet<String>,
    /// Container name -> model id, from `--name` and the model label.
    pub names: HashMap<String, String>,
    /// Host port -> model id, from `-p`.
    pub ports: HashMap<u16, String>,
    /// Models whose `/slots` reports a generation in progress.
    pub busy: HashSet<String>,
    /// Model ids started / stopped, in order.
    pub runs: Vec<String>,
    pub stops: Vec<String>,
    /// Bytes held by something that is not lmgw's — a game.
    pub outside: u64,
    /// Models whose container refuses every chat request the way
    /// llama-server refuses a prompt above its context, before any work
    /// (`exceed_context_size_error`).
    pub refuse_context: HashSet<String>,
    /// Models whose container refuses its next `n` chat requests as
    /// [`Self::refuse_context`] does, and answers after them.
    pub refuse_context_times: HashMap<String, usize>,
    /// Models whose container refuses every chat request the way
    /// llama-server's GBNF converter refuses a schema (`400`, `JSON schema
    /// conversion failed`), before any work; each refusal is recorded in
    /// [`Self::schema_refused`].
    pub refuse_schema: HashSet<String>,
    pub schema_refused: Vec<String>,
    /// How many tokens `/tokenize` counts for any prompt — what a ladder's
    /// count beside its send reads.
    pub prompt_tokens: u64,
    /// The bodies `/apply-template` and `/tokenize` were posted, in order —
    /// what the compatibility counters (`count_compat.rs`) sent.
    pub templated: Vec<serde_json::Value>,
    pub tokenized: Vec<serde_json::Value>,
    /// Models whose container refuses a chat request carrying
    /// `input_audio` with this status — at 500 in llama-server's own words
    /// for a server without an audio projector — before any work.
    pub refuse_audio: HashMap<String, u16>,
    /// Models whose streamed answer is a call of this tool, unless the
    /// request ends with a tool result: a tool loop's first model call.
    pub calls_tool: HashMap<String, String>,
    /// The arguments of that call, as JSON text; `{}` when not set.
    pub tool_args: HashMap<String, String>,
    /// How many calls of that tool the answer makes, `c1`, `c2`, …; one
    /// when not set.
    pub tool_calls_n: HashMap<String, usize>,
    /// The model of every image job a container was submitted, in order.
    pub images: Vec<String>,
    /// The model of every chat answer a container gave, in order.
    pub chats: Vec<String>,
    /// Models whose template reasons whatever it is told — a streamed chat
    /// answer is [`THOUGHT`] as `reasoning_content`, then [`ANSWER`] — and
    /// the body of every streamed chat request their containers got (also
    /// the ones refused for their audio or their context).
    pub thinking: HashSet<String>,
    pub streamed_bodies: Vec<serde_json::Value>,
    /// Models whose container was started with a projector (`--mmproj`).
    /// Their `/apply-template` renders an image part; every other container
    /// refuses one, and every container refuses audio — the fake projector
    /// sees but does not hear — as llama-server does, with a 500.
    pub projectors: HashSet<String>,
    /// Per-process attribution (candidate-aliases §4.7): the driver lists one
    /// process per loaded model — its container's PID, handed out at `run` and
    /// answered by `inspect … {{.State.Pid}}` — plus one for `outside`. Off,
    /// it lists none, and the outside-VRAM verdict is unavailable.
    pub attribution: bool,
    /// Model id -> the host PID of its current container.
    pub pids: HashMap<String, u32>,
    /// Models whose `podman run` fails, as a start that cannot come up does.
    /// The attempt is still recorded in [`Self::runs`].
    pub fail_run: HashSet<String>,
    /// When set, every `podman run` is recorded in [`Self::runs`] and then
    /// waits here until the value reads `true` — a start held in flight, for
    /// a test that joins it or stops it ([`Gpu::gate_runs`]).
    pub run_gate: Option<tokio::sync::watch::Receiver<bool>>,
    /// When set, every `podman stop` waits here until the value reads `true`
    /// before it unloads anything — an eviction held in flight, with the
    /// admission gate held by whoever evicts ([`Gpu::gate_stops`]).
    pub stop_gate: Option<tokio::sync::watch::Receiver<bool>>,
    /// Images `podman image exists` says are not on the machine
    /// (machine-check design §5); every other image is there.
    pub missing_images: HashSet<String>,
    /// How long every container takes to answer a chat request — a model
    /// call still running while a test does something else.
    pub chat_delay: Duration,
    /// How long a [`Self::thinking`] model's container takes to answer a
    /// streamed chat request — a turn still streaming while a test changes
    /// something under it.
    pub stream_delay: Duration,
    /// The model of every clause an audio container synthesized, in order.
    pub speeches: Vec<String>,
    /// And the body each was sent with.
    pub speech_bodies: Vec<serde_json::Value>,
    /// Model id -> what its audio container was started with (its
    /// `server.json`): the family and default request options its speech
    /// requests are judged by, as audio.cpp would ([`audiocpp_options`]).
    pub served: HashMap<String, Served>,
    /// The speech bodies an audio container refused as audio.cpp's engine
    /// would (conflicting `instruction` and `instruct`), in order — never
    /// in [`Self::speech_bodies`].
    pub refused_speech: Vec<serde_json::Value>,
    /// The model of every upload an audio container transcribed, in order
    /// (answered with [`Self::transcript`]).
    pub transcriptions: Vec<String>,
    /// What every transcription answers: empty unless a test sets words.
    pub transcript: String,
    /// And the `language` field each went up with, if any.
    pub transcription_languages: Vec<Option<String>>,
    /// Model id -> the `/props` body its container answers. A container whose
    /// model has none answers 404, as a server without the route would.
    pub props: HashMap<String, serde_json::Value>,
    /// Every `/props` read a container got, as the model it runs.
    pub props_reads: Vec<String>,
    /// Container name -> the argv of the `podman run` that made it.
    pub run_argv: HashMap<String, Vec<String>>,
    /// When set, `ps` lists every loaded container (its `--label`s, its
    /// filters honoured) and `inspect --format json` gives its command and
    /// port: what a later lmgw finds running and adopts ([`Gpu::restart`]).
    /// Off, `ps` lists nothing, as before.
    pub listed: bool,
}

/// The fake host PID of the process outside lmgw.
const OUTSIDE_PID: u32 = 7_000_000;

impl World {
    fn is_loaded(&self, name: &str) -> bool {
        self.names
            .get(name)
            .is_some_and(|m| self.loaded.contains(m))
    }

    /// `podman ps --format json` over the loaded containers, `--filter
    /// label=k[=v]` honoured; `[]` unless [`Self::listed`].
    fn ps(&self, args: &[String]) -> serde_json::Value {
        if !self.listed {
            return json!([]);
        }
        let filters: Vec<&str> = args
            .windows(2)
            .filter(|w| w[0] == "--filter")
            .filter_map(|w| w[1].strip_prefix("label="))
            .collect();
        let mut rows: Vec<serde_json::Value> = Vec::new();
        for (name, argv) in &self.run_argv {
            if !self.is_loaded(name) {
                continue;
            }
            let labels: HashMap<&str, &str> = argv
                .windows(2)
                .filter(|w| w[0] == "--label")
                .filter_map(|w| w[1].split_once('='))
                .collect();
            let wanted = filters.iter().all(|f| match f.split_once('=') {
                Some((k, v)) => labels.get(k) == Some(&v),
                None => labels.contains_key(f),
            });
            if wanted {
                rows.push(json!({"Names": [name], "Labels": labels, "State": "running"}));
            }
        }
        json!(rows)
    }

    /// What is on the card now, as the shared fake machine holds it: each
    /// loaded container's process at its size (one without a PID as memory
    /// in use no list shows), and the program outside lmgw.
    fn machine(&self, total: u64) -> Machine {
        let mut m = Machine::one_card("FakeGPU", total);
        for id in &self.loaded {
            let size = self.size.get(id).copied();
            match self.pids.get(id) {
                Some(&pid) => m.hold(0, pid, size),
                None => m.unlisted(0, size.unwrap_or(0)),
            };
        }
        if self.outside > 0 {
            m.hold(0, OUTSIDE_PID, Some(self.outside));
        }
        m
    }
}

struct FakeGpu {
    total: u64,
    world: Arc<Mutex<World>>,
}

impl GpuProbe for FakeGpu {
    fn devices(&self) -> Result<Vec<GpuMemory>, String> {
        Ok(self.world.lock().unwrap().machine(self.total).devices())
    }

    fn source(&self) -> String {
        "FakeGPU".into()
    }

    fn process_support(&self) -> Result<(), String> {
        if self.world.lock().unwrap().attribution {
            Ok(())
        } else {
            Err("FakeGPU lists no processes".into())
        }
    }

    fn processes(&self, _own: &[u32], _retired: &[u32]) -> Result<Vec<DeviceProcesses>, String> {
        let w = self.world.lock().unwrap();
        if !w.attribution {
            return Err("FakeGPU lists no processes".into());
        }
        Ok(w.machine(self.total).processes())
    }
}

/// `podman inspect --format json` of the container `argv` ran: its command
/// (everything after the image, which follows the models mount and any config
/// mount or entrypoint) and its published port.
fn inspected(argv: &[String]) -> serde_json::Value {
    let mut at = argv
        .iter()
        .position(|a| a.ends_with(":/models:ro"))
        .expect("every managed container mounts its models dir")
        + 1;
    while matches!(argv[at].as_str(), "-v" | "--entrypoint") {
        at += 2;
    }
    let port = flag(argv, "-p")
        .and_then(|p| p.rsplit(':').nth(1))
        .unwrap_or_default();
    json!([{
        "Config": {"Cmd": &argv[at + 1..]},
        "NetworkSettings": {"Ports": {"8080/tcp": [{"HostIp": "127.0.0.1", "HostPort": port}]}},
    }])
}

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .map(String::as_str)
}

struct Podman {
    world: Arc<Mutex<World>>,
}

impl CommandRunner for Podman {
    fn run<'a>(
        &'a self,
        program: &'a str,
        args: &'a [String],
    ) -> Erased<'a, std::io::Result<CmdOutput>> {
        Box::pin(async move {
            assert_eq!(program, "podman");
            // lmgw's own spec dir before the subcommand, when a test gives
            // the gateway a managed spec (`cdi_machine`): Podman's global
            // option, nothing this fake reads.
            let mut args = args;
            while args.first().map(String::as_str) == Some("--cdi-spec-dir") && args.len() > 1 {
                args = &args[2..];
            }
            // What the machine check asks a podman that works (a test that
            // states a machine, `machine_world::Machine`).
            if let Some(out) = super::machine_world::working_podman(args) {
                return Ok(out);
            }
            let ok = CmdOutput {
                status: 0,
                stdout: "c0ffee\n".into(),
                stderr: String::new(),
            };
            match args[0].as_str() {
                "ps" => Ok(CmdOutput {
                    status: 0,
                    stdout: self.world.lock().unwrap().ps(args).to_string(),
                    stderr: String::new(),
                }),
                "inspect"
                    if args.get(2).map(String::as_str) == Some("json")
                        && self.world.lock().unwrap().listed =>
                {
                    let w = self.world.lock().unwrap();
                    let name = args.last().cloned().unwrap_or_default();
                    match w.run_argv.get(&name).filter(|_| w.is_loaded(&name)) {
                        Some(argv) => Ok(CmdOutput {
                            status: 0,
                            stdout: inspected(argv).to_string(),
                            stderr: String::new(),
                        }),
                        None => Ok(CmdOutput {
                            status: 125,
                            stdout: String::new(),
                            stderr: format!("Error: no such container {name}\n"),
                        }),
                    }
                }
                // A throwaway run with no model label: sd-server's `--help`
                // probe, which reads nothing here (the embedded vocabulary).
                "run" if !args.iter().any(|a| a.starts_with("lmgw.model=")) => Ok(CmdOutput {
                    status: 0,
                    stdout: String::new(),
                    stderr: String::new(),
                }),
                "run" => {
                    let name = flag(args, "--name").unwrap_or_default().to_string();
                    let model = args
                        .iter()
                        .find_map(|a| a.strip_prefix("lmgw.model="))
                        .expect("every managed container is labelled with its model")
                        .to_string();
                    let port: u16 = flag(args, "-p")
                        .and_then(|p| p.rsplit(':').nth(1))
                        .and_then(|p| p.parse().ok())
                        .expect("every managed container publishes a host port");
                    let file = flag(args, "-m")
                        .or_else(|| flag(args, "--diffusion-model"))
                        .and_then(|m| m.rsplit('/').next())
                        .unwrap_or_default()
                        .to_string();
                    let gate = {
                        let mut w = self.world.lock().unwrap();
                        w.runs.push(model.clone());
                        w.run_gate.clone()
                    };
                    if let Some(mut gate) = gate {
                        let _ = gate.wait_for(|open| *open).await;
                    }
                    let mut w = self.world.lock().unwrap();
                    if w.fail_run.contains(&model) {
                        return Ok(CmdOutput {
                            status: 125,
                            stdout: String::new(),
                            stderr: format!("Error: {model} failed to start (test)\n"),
                        });
                    }
                    let bytes = w.files.get(&file).copied().unwrap_or(0);
                    // Above any real `pid_max`, so the real `/proc` walk under it
                    // finds nothing.
                    let pid = 5_000_000 + w.runs.len() as u32;
                    w.pids.insert(model.clone(), pid);
                    w.size.insert(model.clone(), bytes);
                    w.run_argv.insert(name.clone(), args.to_vec());
                    w.names.insert(name, model.clone());
                    w.ports.insert(port, model.clone());
                    if let Some(served) = audiocpp_options::served(args) {
                        w.served.insert(model.clone(), served);
                    }
                    if args
                        .iter()
                        .any(|a| a == "--mmproj" || a.starts_with("--mmproj="))
                    {
                        w.projectors.insert(model.clone());
                    }
                    w.loaded.insert(model);
                    Ok(ok)
                }
                // Whether an engine image is here (machine-check design
                // §5): podman's exit 1 for one that is not.
                "image" if args.get(1).map(String::as_str) == Some("exists") => {
                    let image = args.last().cloned().unwrap_or_default();
                    let missing = self.world.lock().unwrap().missing_images.contains(&image);
                    Ok(CmdOutput {
                        status: if missing { 1 } else { 0 },
                        stdout: String::new(),
                        stderr: String::new(),
                    })
                }
                // Per-process attribution's `State.Pid` read (§4.7).
                "inspect" if args.get(2).map(String::as_str) == Some(HOST_PID_FORMAT) => {
                    let w = self.world.lock().unwrap();
                    let (mut stdout, mut stderr) = (String::new(), String::new());
                    for n in &args[3..] {
                        let pid = w
                            .names
                            .get(n)
                            .filter(|m| w.loaded.contains(*m))
                            .and_then(|m| w.pids.get(m));
                        match pid {
                            Some(pid) => stdout.push_str(&format!("{n} {pid}\n")),
                            None => stderr.push_str(&format!("Error: no such object: \"{n}\"\n")),
                        }
                    }
                    Ok(CmdOutput {
                        status: if stderr.is_empty() { 0 } else { 125 },
                        stdout,
                        stderr,
                    })
                }
                "stop" => {
                    let gate = self.world.lock().unwrap().stop_gate.clone();
                    if let Some(mut gate) = gate {
                        let _ = gate.wait_for(|open| *open).await;
                    }
                    let name = args.last().cloned().unwrap_or_default();
                    let mut w = self.world.lock().unwrap();
                    if let Some(model) = w.names.get(&name).cloned() {
                        w.loaded.remove(&model);
                        w.stops.push(model);
                    }
                    Ok(ok)
                }
                _ => Ok(ok),
            }
        })
    }
}

/// One container: `/health`, `/slots` about whichever model runs on this
/// port, a chat answer naming that model (or llama-server's context refusal,
/// for a model in [`World::refuse_context`]), and the count's
/// `/apply-template` and `/tokenize`. A bare listener, not the pooled one, so
/// dropping the server really closes the port — a dead container.
async fn container(world: Arc<Mutex<World>>) -> MockServer {
    let server = MockServer::builder()
        .listener(std::net::TcpListener::bind("127.0.0.1:0").unwrap())
        .start()
        .await;
    let port = server.address().port();
    Mock::given(method("GET"))
        .and(path("/health"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"status":"ok"}"#))
        .mount(&server)
        .await;
    let props_world = world.clone();
    Mock::given(method("GET"))
        .and(path("/props"))
        .respond_with(move |_: &Request| {
            let mut w = props_world.lock().unwrap();
            let model = w.ports.get(&port).cloned().unwrap_or_default();
            w.props_reads.push(model.clone());
            match w.props.get(&model) {
                Some(body) => ResponseTemplate::new(200).set_body_json(body),
                None => ResponseTemplate::new(404).set_body_string("Not Found"),
            }
        })
        .mount(&server)
        .await;
    let slots_world = world.clone();
    Mock::given(method("GET"))
        .and(path("/slots"))
        .respond_with(move |_: &Request| {
            let w = slots_world.lock().unwrap();
            let busy = w.ports.get(&port).is_some_and(|m| w.busy.contains(m));
            ResponseTemplate::new(200).set_body_json(json!([{
                "id": 0, "is_processing": busy, "id_task": 0,
            }]))
        })
        .mount(&server)
        .await;
    let chat_world = world.clone();
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(move |req: &Request| {
            let mut w = chat_world.lock().unwrap();
            let model = w.ports.get(&port).cloned().unwrap_or_default();
            let body: serde_json::Value = serde_json::from_slice(&req.body).unwrap_or_default();
            let hears = body["messages"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|m| m["content"].as_array())
                .flatten()
                .any(|p| p["type"] == "input_audio");
            if let Some(status) = w.refuse_audio.get(&model).copied().filter(|_| hears) {
                w.streamed_bodies.push(body);
                let message = match status {
                    500 => {
                        "audio input is not supported - hint: if this is unexpected, you may need \
                         to provide the mmproj"
                    }
                    _ => "Loading model",
                };
                return ResponseTemplate::new(status).set_body_json(json!({"error": {
                    "code": status, "message": message, "type": "server_error",
                }}));
            }
            let once = match w.refuse_context_times.get_mut(&model) {
                Some(n) if *n > 0 => {
                    *n -= 1;
                    true
                }
                _ => false,
            };
            if once || w.refuse_context.contains(&model) {
                if body["stream"] == true {
                    w.streamed_bodies.push(body);
                }
                return ResponseTemplate::new(400).set_body_json(json!({"error": {
                    "code": 400, "type": "exceed_context_size_error",
                    "message": "request (5000 tokens) exceeds the available context size",
                    "n_prompt_tokens": 5000, "n_ctx": 4096,
                }}));
            }
            if w.refuse_schema.contains(&model) {
                w.schema_refused.push(model.clone());
                return ResponseTemplate::new(400).set_body_json(json!({"error": {
                    "code": 400, "type": "invalid_request_error",
                    "message": "JSON schema conversion failed:\nUnrecognized schema: \
                                {\"type\":\"nonsense\"}",
                }}));
            }
            let after_tool = body["messages"]
                .as_array()
                .and_then(|m| m.last())
                .is_some_and(|m| m["role"] == "tool");
            if let Some(tool) = w.calls_tool.get(&model).cloned().filter(|_| !after_tool) {
                let arguments = w.tool_args.get(&model).cloned().unwrap_or("{}".into());
                w.streamed_bodies.push(body);
                w.chats.push(model.clone());
                let chunk = |d: serde_json::Value, finish: serde_json::Value| {
                    let c = json!({"id": "c", "object": "chat.completion.chunk", "model": model,
                        "choices": [{"index": 0, "delta": d, "finish_reason": finish}]});
                    format!("data: {c}\n\n")
                };
                let n = w.tool_calls_n.get(&model).copied().unwrap_or(1);
                let tool_calls: Vec<_> = (0..n)
                    .map(|i| {
                        json!({"index": i, "id": format!("c{}", i + 1), "type": "function",
                            "function": {"name": tool, "arguments": arguments}})
                    })
                    .collect();
                let sse = [
                    chunk(json!({ "tool_calls": tool_calls }), json!(null)),
                    chunk(json!({}), json!("tool_calls")),
                    "data: [DONE]\n\n".to_string(),
                ]
                .concat();
                return ResponseTemplate::new(200).set_body_raw(sse, "text/event-stream");
            }
            if body["stream"] == true && w.thinking.contains(&model) {
                w.streamed_bodies.push(body);
                w.chats.push(model.clone());
                let delta = |d: serde_json::Value, finish: serde_json::Value| {
                    let chunk = json!({"id": "c", "object": "chat.completion.chunk", "model": model,
                        "choices": [{"index": 0, "delta": d, "finish_reason": finish}]});
                    format!("data: {chunk}\n\n")
                };
                let sse = [
                    delta(json!({"reasoning_content": THOUGHT}), json!(null)),
                    delta(json!({"content": ANSWER}), json!(null)),
                    delta(json!({}), json!("stop")),
                    "data: [DONE]\n\n".to_string(),
                ]
                .concat();
                return ResponseTemplate::new(200)
                    .set_body_raw(sse, "text/event-stream")
                    .set_delay(w.stream_delay);
            }
            w.chats.push(model.clone());
            ResponseTemplate::new(200)
                .set_body_json(json!({
                    "id": "c", "object": "chat.completion", "created": 0, "model": model,
                    "choices": [{"index": 0, "finish_reason": "stop",
                                 "message": {"role": "assistant", "content": format!("ok from {model}")}}],
                    "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2},
                }))
                .set_delay(w.chat_delay)
        })
        .mount(&server)
        .await;
    let template_world = world.clone();
    Mock::given(method("POST"))
        .and(path("/apply-template"))
        .respond_with(move |req: &Request| {
            let body: serde_json::Value = serde_json::from_slice(&req.body).unwrap_or_default();
            let has = |kind: &str| {
                body["messages"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|m| m["content"].as_array())
                    .flatten()
                    .any(|p| p["type"] == kind)
            };
            let (image, audio) = (has("image_url"), has("input_audio"));
            let mut w = template_world.lock().unwrap();
            let model = w.ports.get(&port).cloned().unwrap_or_default();
            let seeing = w.projectors.contains(&model);
            w.templated.push(body);
            // llama-server's own words (`oaicompat_chat_params_parse`), thrown
            // before anything is rendered and answered as a server error.
            let refused = if image && !seeing {
                Some(
                    "image input is not supported - hint: if this is unexpected, you may need \
                      to provide the mmproj",
                )
            } else if audio {
                Some(
                    "audio input is not supported - hint: if this is unexpected, you may need \
                      to provide the mmproj",
                )
            } else {
                None
            };
            match refused {
                Some(message) => ResponseTemplate::new(500).set_body_json(json!({"error": {
                    "code": 500, "message": message, "type": "server_error",
                }})),
                None => ResponseTemplate::new(200).set_body_json(json!({"prompt": "p"})),
            }
        })
        .mount(&server)
        .await;
    // An sd-server container: its capabilities route (its readiness probe
    // too), a job submit, and the job done at its first poll.
    Mock::given(method("GET"))
        .and(path("/sdcpp/v1/capabilities"))
        .respond_with(ResponseTemplate::new(200).set_body_string(SD_CAPS))
        .mount(&server)
        .await;
    let image_world = world.clone();
    Mock::given(method("POST"))
        .and(path("/sdcpp/v1/img_gen"))
        .respond_with(move |_: &Request| {
            let mut w = image_world.lock().unwrap();
            let model = w.ports.get(&port).cloned().unwrap_or_default();
            w.images.push(model);
            ResponseTemplate::new(202).set_body_json(json!({
                "id": "job_1", "kind": "img_gen", "status": "queued", "created": 1000,
                "poll_url": "/sdcpp/v1/jobs/job_1",
            }))
        })
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/sdcpp/v1/jobs/job_1"))
        .respond_with(move |_: &Request| {
            use base64::Engine as _;
            let png = base64::engine::general_purpose::STANDARD
                .encode(lmgw_core::bench::png::solid_red());
            ResponseTemplate::new(200).set_body_json(json!({
                "id": "job_1", "kind": "img_gen", "status": "completed", "created": 1000,
                "started": 1000, "completed": 1500, "queue_position": 0, "error": null,
                "result": {"images": [{"index": 0, "b64_json": png}], "output_format": "png"},
            }))
        })
        .mount(&server)
        .await;
    // And sd-server's OpenAI image route, what `/v1/images/generations`
    // relays to a local row: one picture, recorded like a job's.
    let openai_image_world = world.clone();
    Mock::given(method("POST"))
        .and(path("/v1/images/generations"))
        .respond_with(move |_: &Request| {
            use base64::Engine as _;
            let mut w = openai_image_world.lock().unwrap();
            let model = w.ports.get(&port).cloned().unwrap_or_default();
            w.images.push(model);
            let png = base64::engine::general_purpose::STANDARD
                .encode(lmgw_core::bench::png::solid_red());
            ResponseTemplate::new(200).set_body_json(json!({
                "created": 1000, "data": [{"b64_json": png}],
            }))
        })
        .mount(&server)
        .await;
    // An audio.cpp container (`local_tts`): its health route, its voice
    // list, and one second of speech for every clause — or the engine's
    // refusal of options it would refuse (`audiocpp_options`).
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": []})))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/audio/voices"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"voices": ["alba"]})))
        .mount(&server)
        .await;
    let speech_world = world.clone();
    Mock::given(method("POST"))
        .and(path("/v1/audio/speech"))
        .respond_with(move |req: &Request| {
            let mut w = speech_world.lock().unwrap();
            let model = w.ports.get(&port).cloned().unwrap_or_default();
            let body: serde_json::Value = serde_json::from_slice(&req.body).unwrap_or_default();
            let refused = w
                .served
                .get(&model)
                .and_then(|s| audiocpp_options::refusal(s, &body));
            if let Some(refused) = refused {
                w.refused_speech.push(body);
                return refused;
            }
            w.speeches.push(model);
            w.speech_bodies.push(body);
            ResponseTemplate::new(200)
                .insert_header("content-type", "audio/wav")
                .set_body_bytes(super::realtime_tts::wav(
                    &super::realtime_tts::speech(1000),
                    24_000,
                ))
        })
        .mount(&server)
        .await;
    let asr_world = world.clone();
    Mock::given(method("POST"))
        .and(path("/v1/audio/transcriptions"))
        .respond_with(move |req: &Request| {
            let mut w = asr_world.lock().unwrap();
            let model = w.ports.get(&port).cloned().unwrap_or_default();
            w.transcriptions.push(model);
            w.transcription_languages
                .push(multipart_text(&req.body, "language"));
            ResponseTemplate::new(200).set_body_json(json!({"text": w.transcript}))
        })
        .mount(&server)
        .await;
    // The aux routes and legacy completions (the egress route corpus,
    // `route_golden.rs`): one vector per input, a descending score per
    // document, and a text completion — or the context refusal, as the chat
    // route gives it, for a model in [`World::refuse_context`].
    Mock::given(method("POST"))
        .and(path("/v1/embeddings"))
        .respond_with(|req: &Request| {
            let body: serde_json::Value = serde_json::from_slice(&req.body).unwrap_or_default();
            let n = body["input"].as_array().map_or(1, Vec::len);
            let data: Vec<serde_json::Value> = (0..n)
                .map(
                    |i| json!({"object": "embedding", "index": i, "embedding": [0.5, 0.25, 0.125]}),
                )
                .collect();
            ResponseTemplate::new(200).set_body_json(json!({
                "object": "list", "data": data,
                "usage": {"prompt_tokens": 2, "total_tokens": 2},
            }))
        })
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/rerank"))
        .respond_with(|req: &Request| {
            let body: serde_json::Value = serde_json::from_slice(&req.body).unwrap_or_default();
            let n = body["documents"].as_array().map_or(0, Vec::len);
            let results: Vec<serde_json::Value> = (0..n)
                .map(|i| json!({"index": i, "relevance_score": 1.0 / (i as f64 + 1.0)}))
                .collect();
            ResponseTemplate::new(200).set_body_json(json!({"results": results}))
        })
        .mount(&server)
        .await;
    let completion_world = world.clone();
    Mock::given(method("POST"))
        .and(path("/v1/completions"))
        .respond_with(move |_: &Request| {
            let w = completion_world.lock().unwrap();
            let model = w.ports.get(&port).cloned().unwrap_or_default();
            if w.refuse_context.contains(&model) {
                return ResponseTemplate::new(400).set_body_json(json!({"error": {
                    "code": 400, "type": "exceed_context_size_error",
                    "message": "request (5000 tokens) exceeds the available context size",
                    "n_prompt_tokens": 5000, "n_ctx": 4096,
                }}));
            }
            ResponseTemplate::new(200).set_body_json(json!({
                "id": "c", "object": "text_completion", "created": 0, "model": model,
                "choices": [{"index": 0, "text": " ok", "finish_reason": "stop"}],
                "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2},
            }))
        })
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/tokenize"))
        .respond_with(move |req: &Request| {
            let mut w = world.lock().unwrap();
            w.tokenized
                .push(serde_json::from_slice(&req.body).unwrap_or_default());
            let n = w.prompt_tokens as usize;
            ResponseTemplate::new(200).set_body_json(json!({"tokens": vec![1; n]}))
        })
        .mount(&server)
        .await;
    server
}

/// The world, the gateway state, and the containers still alive.
pub struct Gpu {
    pub state: SharedState,
    pub world: Arc<Mutex<World>>,
    containers: Arc<Mutex<Vec<MockServer>>>,
    /// The host ports the next starts get, in order ([`Self::next_start_on`]).
    ports: Arc<Mutex<VecDeque<u16>>>,
    /// The cloud upstreams [`Self::cloud`] made, kept alive with the world.
    clouds: Mutex<Vec<MockServer>>,
    dir: tempfile::TempDir,
}

impl Gpu {
    /// A card of `total` bytes and `containers` ports for starts, one per
    /// start. Admission on, no headroom, a queue timeout of `queue_seconds`.
    pub async fn new(total: u64, containers: usize, queue_seconds: u64) -> Self {
        let state = AppState::init_for_tests().await.unwrap();
        let world = Arc::new(Mutex::new(World::default()));
        let dir = tempfile::tempdir().unwrap();
        let mut servers = Vec::with_capacity(containers);
        for _ in 0..containers {
            servers.push(container(world.clone()).await);
        }
        let ports = Arc::new(Mutex::new(
            servers
                .iter()
                .map(|c| c.address().port())
                .collect::<VecDeque<u16>>(),
        ));
        let allocator = Arc::clone(&ports);
        state.set_runtime_for_tests(Arc::new(Registry::with_ports(
            Arc::new(Podman {
                world: world.clone(),
            }),
            reqwest::Client::new(),
            Arc::new(move || {
                allocator.lock().unwrap().pop_front().ok_or_else(|| {
                    std::io::Error::new(
                        std::io::ErrorKind::AddrNotAvailable,
                        "test allocator ran out of ports — an unexpected extra start",
                    )
                })
            }),
        )));
        let mut s = Settings::default();
        s.router.models_dir = dir.path().display().to_string();
        s.vram.enabled = true;
        s.vram.headroom_mb = 0;
        s.vram.queue_timeout_seconds = queue_seconds;
        store::save_settings(&state.db, &s).await.unwrap();
        state.reload_snapshot().await.unwrap();
        state.vram.set_probe(Arc::new(FakeGpu {
            total,
            world: world.clone(),
        }));
        Self {
            state,
            world,
            containers: Arc::new(Mutex::new(servers)),
            ports,
            clouds: Mutex::new(Vec::new()),
            dir,
        }
    }

    pub fn world(&self) -> std::sync::MutexGuard<'_, World> {
        self.world.lock().unwrap()
    }

    /// The card holds `total` bytes from now on, as the driver reports at
    /// its next read — nothing reads it here.
    pub fn card(&self, total: u64) {
        self.state.vram.set_probe(Arc::new(FakeGpu {
            total,
            world: self.world.clone(),
        }));
    }

    /// Give the next start `port` — a container the test serves itself
    /// (a model that streams until its client goes away) — instead of the
    /// next of this world's own.
    pub fn next_start_on(&self, port: u16) {
        self.ports.lock().unwrap().push_front(port);
    }

    /// What a new lmgw finds: a fresh registry that holds nothing, on a
    /// podman that lists what runs ([`World::listed`]) and has no port to
    /// start anything on. `lifecycle::boot` then adopts.
    pub fn restart(&self) {
        self.world().listed = true;
        self.state
            .set_runtime_for_tests(Arc::new(Registry::with_ports(
                Arc::new(Podman {
                    world: self.world.clone(),
                }),
                reqwest::Client::new(),
                Arc::new(|| {
                    Err(std::io::Error::new(
                        std::io::ErrorKind::AddrNotAvailable,
                        "an adopting registry starts nothing",
                    ))
                }),
            )));
    }

    /// The chat models dir the rows' files live in.
    pub fn models_dir(&self) -> &std::path::Path {
        self.dir.path()
    }

    /// Overwrite `name` in the models dir with a header-only GGUF (no
    /// tensors, no chat template) — a readable file, where the rows' sparse
    /// weights are not GGUFs at all.
    pub fn write_gguf(&self, name: &str) {
        fn put_str(buf: &mut Vec<u8>, s: &str) {
            buf.extend_from_slice(&(s.len() as u64).to_le_bytes());
            buf.extend_from_slice(s.as_bytes());
        }
        const VT_STRING: u32 = 8;
        let mut out = Vec::new();
        out.extend_from_slice(b"GGUF");
        out.extend_from_slice(&3u32.to_le_bytes());
        out.extend_from_slice(&0u64.to_le_bytes());
        out.extend_from_slice(&1u64.to_le_bytes());
        put_str(&mut out, "general.architecture");
        out.extend_from_slice(&VT_STRING.to_le_bytes());
        put_str(&mut out, "qwen3");
        std::fs::write(self.dir.path().join(name), out).unwrap();
    }

    /// Hold every `podman run` from now on until the returned sender says
    /// `true` ([`World::run_gate`]).
    pub fn gate_runs(&self) -> tokio::sync::watch::Sender<bool> {
        let (tx, rx) = tokio::sync::watch::channel(false);
        self.world().run_gate = Some(rx);
        tx
    }

    /// Hold every `podman stop` from now on until the returned sender says
    /// `true` ([`World::stop_gate`]).
    pub fn gate_stops(&self) -> tokio::sync::watch::Sender<bool> {
        let (tx, rx) = tokio::sync::watch::channel(false);
        self.world().stop_gate = Some(rx);
        tx
    }

    pub fn file(&self, name: &str, bytes: u64) {
        super::sparse::create(self.dir.path().join(name), bytes);
        self.world().files.insert(name.into(), bytes);
    }

    /// A public local chat row on a weights file of `bytes`.
    pub async fn model(&self, id: &str, bytes: u64) {
        self.ladder(id, bytes, &[]).await;
    }

    /// A chat row whose base is `bytes` and whose higher rungs are
    /// `(bytes, ctx)` each — one slot, a max output of 16, the base at
    /// `-c 64`.
    pub async fn ladder(&self, id: &str, bytes: u64, rungs: &[(u64, i64)]) {
        let base = format!("{id}.gguf");
        self.file(&base, bytes);
        let mut ladder = Vec::new();
        for (i, (b, ctx)) in rungs.iter().enumerate() {
            let f = format!("{id}-{}.gguf", i + 2);
            self.file(&f, *b);
            ladder.push(Rung {
                gguf_path: f,
                ctx_size: *ctx,
            });
        }
        let params = if rungs.is_empty() {
            LlamaParams::default()
        } else {
            LlamaParams {
                ctx_size: Some(64),
                parallel: Some(1),
                n_predict: Some(16),
                ..Default::default()
            }
        };
        store::insert_local_model(
            &self.state.db,
            &NewLocalModel {
                model_id: id.into(),
                gguf_path: base,
                params,
                args: vec![],
                idle_seconds: 0,
                enabled: true,
                public: true,
                image: None,
                extra_run_args: None,
                warm_start: false,
                fallback: None,
                capabilities_override: None,
                ladder,
            },
        )
        .await
        .unwrap();
        self.state.reload_snapshot().await.unwrap();
    }

    /// An image row `id` on a diffusion model file of `bytes`, kept in the
    /// chat rows' models dir — which becomes the image class's too.
    pub async fn image(&self, id: &str, bytes: u64) {
        let file = format!("{id}.gguf");
        self.file(&file, bytes);
        let mut s = self.state.snapshot().settings.clone();
        s.image.models_dir = self.dir.path().display().to_string();
        store::save_settings(&self.state.db, &s).await.unwrap();
        let mut files = serde_json::Map::new();
        files.insert("diffusion_model".into(), json!(file));
        store::insert_image_model(
            &self.state.db,
            &store::NewImageModel {
                model_id: id.into(),
                files,
                enabled: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        self.state.reload_snapshot().await.unwrap();
    }

    /// An aux row of `kind` (an embedder or a reranker) on a weights file of
    /// `bytes`, kept in the chat rows' models dir — which becomes the aux
    /// class's too.
    pub async fn aux(&self, id: &str, kind: AuxKind, bytes: u64) {
        let file = format!("{id}.gguf");
        self.file(&file, bytes);
        let mut s = self.state.snapshot().settings.clone();
        s.aux_router.models_dir = self.dir.path().display().to_string();
        store::save_settings(&self.state.db, &s).await.unwrap();
        store::insert_aux_model(
            &self.state.db,
            &NewAuxModel {
                model_id: id.into(),
                gguf_path: file,
                kind,
                pooling: None,
                ctx_size: None,
                ubatch_size: None,
                batch_size: None,
                mmproj_path: None,
                backend: None,
                threads: None,
                args: vec![],
                idle_seconds: 0,
                enabled: true,
                image: None,
                extra_run_args: None,
                warm_start: false,
                fallback: None,
            },
        )
        .await
        .unwrap();
        self.state.reload_snapshot().await.unwrap();
    }

    /// An audio row `id` doing `task` (`tts`: Pocket TTS, whose built-in
    /// voice `alba` is a file of its root; `asr`: Qwen3 ASR) on a directory
    /// of `bytes` — what an unlearned row is charged — in the chat rows'
    /// models dir, which becomes the audio class's too.
    pub async fn audio(&self, id: &str, task: &str, bytes: u64) {
        let root = self.dir.path().join(id);
        std::fs::create_dir_all(&root).unwrap();
        super::sparse::create(root.join("model.gguf"), bytes);
        let family = if task == "tts" {
            std::fs::create_dir_all(root.join("embeddings")).unwrap();
            std::fs::write(root.join("embeddings/alba.safetensors"), b"").unwrap();
            "pocket_tts"
        } else {
            "qwen3_asr"
        };
        let mut s = self.state.snapshot().settings.clone();
        s.audio.models_dir = self.dir.path().display().to_string();
        store::save_settings(&self.state.db, &s).await.unwrap();
        let mut row = super::audio_world::tts_row(id, family);
        row.task = task.into();
        store::insert_audio_model(&self.state.db, &row)
            .await
            .unwrap();
        self.state.reload_snapshot().await.unwrap();
    }

    /// Every POST the live containers got: container by container, in the
    /// order they were made, each in arrival order. Health and slot reads
    /// are GETs and not in it.
    pub async fn posted(&self) -> Vec<Request> {
        // Taken out and put back: no lock is held across the reads.
        let servers = std::mem::take(&mut *self.containers.lock().unwrap());
        let mut out = Vec::new();
        for s in &servers {
            for r in s.received_requests().await.unwrap_or_default() {
                if r.method.as_str() == "POST" {
                    out.push(r);
                }
            }
        }
        let mut cs = self.containers.lock().unwrap();
        let added = std::mem::take(&mut *cs);
        cs.extend(servers);
        cs.extend(added);
        out
    }

    /// A background candidate alias, stored directly (the save-time rules are
    /// `candidate_aliases.rs`'s), with no fallback.
    pub async fn background_alias(&self, alias: &str, candidates: &[&str]) {
        store::insert_candidate_alias(
            &self.state.db,
            &NewCandidateAlias {
                alias: alias.into(),
                candidates: candidates.iter().map(|c| c.to_string()).collect(),
                background: true,
                fallback: None,
                capabilities_disabled: vec![],
                capabilities_enabled: vec![],
                enabled: true,
                notes: String::new(),
            },
        )
        .await
        .unwrap();
        self.state.reload_snapshot().await.unwrap();
    }

    /// A chat row stored as given, on a weights file of `bytes` named by its
    /// `gguf_path` — for a test that sets fields [`Self::ladder`] does not
    /// (capabilities, a row fallback).
    pub async fn row(&self, m: NewLocalModel, bytes: u64) {
        self.file(&m.gguf_path, bytes);
        store::insert_local_model(&self.state.db, &m).await.unwrap();
        self.state.reload_snapshot().await.unwrap();
    }

    /// A candidate alias stored as given (the save-time rules are
    /// `candidate_aliases.rs`'s).
    pub async fn candidate(&self, a: NewCandidateAlias) {
        store::insert_candidate_alias(&self.state.db, &a)
            .await
            .unwrap();
        self.state.reload_snapshot().await.unwrap();
    }

    /// A plain alias `name` on a cloud upstream of its own (a wiremock that
    /// answers every chat request with "from the cloud"), with the owner's
    /// `capabilities_override` when given.
    pub async fn cloud(&self, name: &str, capabilities_override: Option<serde_json::Value>) {
        let mock = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": "c", "object": "chat.completion", "created": 0, "model": "gpt",
                "choices": [{"index": 0, "finish_reason": "stop",
                             "message": {"role": "assistant", "content": "from the cloud"}}],
                "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2},
            })))
            .mount(&mock)
            .await;
        let up = store::insert_upstream(
            &self.state.db,
            &NewUpstream {
                name: format!("cloud-{name}"),
                protocol: Protocol::OpenaiCompatible,
                kind: UpstreamKind::Generic,
                base_url: format!("{}/v1", mock.uri()),
                api_key: None,
                extra_headers: vec![],
                timeout_ms: 5_000,
                enabled: true,
                expose_all: false,
                expose_prefix: String::new(),
                supports_responses: false,
                catalog_all_modalities: true,
            },
        )
        .await
        .unwrap();
        store::insert_alias(
            &self.state.db,
            &NewAlias {
                alias: name.into(),
                upstream_id: up,
                upstream_model_id: "gpt".into(),
                param_overrides: Default::default(),
                enabled: true,
                capabilities_override,
                fallback: None,
            },
        )
        .await
        .unwrap();
        self.state.reload_snapshot().await.unwrap();
        self.clouds.lock().unwrap().push(mock);
    }

    /// The chat bodies every cloud alias's upstream got, in order.
    pub async fn cloud_bodies(&self) -> Vec<serde_json::Value> {
        // Taken out and put back: no lock is held across the reads.
        let mocks = std::mem::take(&mut *self.clouds.lock().unwrap());
        let mut out = Vec::new();
        for m in &mocks {
            for r in m.received_requests().await.unwrap_or_default() {
                if r.url.path() == "/v1/chat/completions" {
                    out.push(serde_json::from_slice(&r.body).unwrap_or_default());
                }
            }
        }
        self.clouds.lock().unwrap().extend(mocks);
        out
    }

    /// Every request every cloud alias's upstream got, as `METHOD path` —
    /// a catalog read as well as a chat call.
    pub async fn cloud_requests(&self) -> Vec<String> {
        let mocks = std::mem::take(&mut *self.clouds.lock().unwrap());
        let mut out = Vec::new();
        for m in &mocks {
            for r in m.received_requests().await.unwrap_or_default() {
                out.push(format!("{} {}", r.method, r.url.path()));
            }
        }
        self.clouds.lock().unwrap().extend(mocks);
        out
    }

    /// The route a local model's own name resolves to.
    pub fn route(&self, id: &str) -> Route {
        self.state.snapshot().resolve(id).unwrap()
    }

    pub fn runs(&self) -> Vec<String> {
        self.world().runs.clone()
    }

    pub fn stops(&self) -> Vec<String> {
        self.world().stops.clone()
    }

    /// Kill the container on `port`: its server is dropped, so the port
    /// refuses connections while the registry still believes it is up.
    pub async fn kill(&self, port: u16) {
        let dead = {
            let mut cs = self.containers.lock().unwrap();
            let i = cs
                .iter()
                .position(|c| c.address().port() == port)
                .expect("a container this world made");
            cs.remove(i)
        };
        drop(dead);
        for _ in 0..500 {
            if reqwest::Client::new()
                .get(format!("http://127.0.0.1:{port}/health"))
                .timeout(Duration::from_millis(50))
                .send()
                .await
                .is_err()
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the killed container is still answering on {port}");
    }
}

/// The value of the multipart text field `name` in `body`, if it has one.
fn multipart_text(body: &[u8], name: &str) -> Option<String> {
    let body = String::from_utf8_lossy(body);
    let at = body.find(&format!("name=\"{name}\""))?;
    let rest = &body[at..];
    let start = rest.find("\r\n\r\n")? + 4;
    let end = rest[start..].find("\r\n")?;
    Some(rest[start..start + end].to_string())
}
