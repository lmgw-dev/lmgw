//! OpenAI audio endpoints (§6): byte-level passthrough to the resolved
//! upstream. audio.cpp's `audiocpp_server` speaks `/v1/audio/*` natively, so
//! there is no IR translation here — only alias resolution, model rewrite,
//! auth, and telemetry. Upstream *errors* are still normalized through the
//! openai egress adapter, so a failed audio call carries the same error shape
//! as every other route and its provider message survives into `request_logs`.
//!
//! The live-ingest routes (`/v1/audio/transcriptions/live`, `/v1/audio/speech/live`)
//! are not proxied yet. Their model comes from a `?model=` query parameter
//! (trivial to rewrite), but the request body is an incrementally delivered PCM
//! stream whose response interleaves with the upload — that needs a
//! duplex-capable client path we don't have here, so clients use the
//! container's own port for it.

use std::time::Instant;

use axum::body::Body;
use axum::extract::FromRequest;
use axum::http::header;
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use futures::StreamExt;
use serde_json::Value;
use tokio_stream::wrappers::ReceiverStream;

use crate::audio::rates::{wav_rate, HEADER_WINDOW};
use crate::config::Route;
use crate::egress::{apply_bearer_auth, for_protocol};
use crate::error::GatewayError;
use crate::gate::{GateHeaders, RouteCheck};
use crate::ingress::ClientProto;
use crate::ir::Usage;
use crate::proxy::hand_on::{along, Ask};
use crate::runtime::registry::Origin;
use crate::state::SharedState;
use crate::telemetry::RequestClass;

use super::*;

mod alignment;
mod asr_language;
pub(super) mod measure;
mod speech;
pub use speech::{handle_audio_speech, SPEECH_HEADER};
pub(crate) use speech::{local_speech, remote_rules, rules_on, shape_on};
mod task;
pub(super) mod usage;
mod voices;
pub use voices::{handle_audio_voices, lab_voices, VoicesProbe, VOICES_SOURCE_HEADER};

/// The route check of `/v1/audio/*` and `/v1/tasks/*`
/// ([`crate::gate::RouteCheck::Audio`]).
///
/// These routes are byte-level passthroughs of OpenAI's audio shape, so the
/// upstream has to actually speak that shape. An anthropic or gemini upstream
/// has neither the path nor the auth header, and would silently receive
/// nonsense (`https://api.anthropic.com/audio/speech` with a bearer token) —
/// same guard as legacy `/v1/completions`. Real OpenAI TTS/Whisper upstreams
/// stay usable; only the protocol is constrained, not the upstream kind.
///
/// Run by the gate on the route it settled on, so under a GPU hold it judges
/// the fallback's upstream, which is the only order that keeps it honest
/// (gpu-hold design §4).
///
/// A local **aux** row — an embedder, a reranker or a decision model — is
/// refused by name too: it speaks llama_cpp, so the protocol check passes it,
/// and none of its kinds has an audio route. Refused here so its container is
/// not started for a request it cannot answer (decision-models design §2.2).
pub(crate) fn require_openai_audio(route: &Route, alias: &str) -> Result<(), GatewayError> {
    // llama-server serves /v1/audio/transcriptions on the same surface.
    if !route.upstream.protocol.speaks_openai_http() {
        return Err(GatewayError::Unsupported(format!(
            "/v1/audio/* requires an OpenAI-shaped upstream (openai, openai_compatible or llama_cpp); alias '{alias}' resolves to \
             '{}' ({})",
            route.upstream.name,
            route.upstream.protocol.as_str(),
        )));
    }
    if let Some(target) =
        crate::vram::classify(route).filter(|t| t.class == crate::runtime::Class::Aux)
    {
        return Err(GatewayError::Unsupported(format!(
            "model '{alias}' is the aux model '{}' (an embedding, rerank or decision model), \
             and /v1/audio/* and /v1/tasks/* serve audio models. (Refused here so its \
             container is not started for a request llama-server cannot answer.)",
            target.model_id
        )));
    }
    Ok(())
}

/// Send an audio request, bounding only the wait for response *headers* — the
/// body then streams unbounded (TTS and music generation legitimately take
/// minutes). A non-2xx is turned into a [`GatewayError`] carrying the
/// upstream's own message; error bodies are small, so buffering one is worth
/// it to avoid logging a bare "HTTP 500" and relaying a foreign error shape.
pub(super) async fn audio_send<F>(
    state: &SharedState,
    hold: Option<&crate::vram::LocalHold>,
    route: &Route,
    build: F,
) -> Result<reqwest::Response, GatewayError>
where
    F: Fn(&Route) -> Result<reqwest::RequestBuilder, GatewayError>,
{
    // Headers only, through the shared dead-container retry (§3.2) — the body
    // that follows is unbounded and unreplayable, and this is the moment a
    // dead container shows itself.
    let resp =
        crate::vram::send_local(hold, route, route.upstream.request_timeout(), build).await?;
    let status = resp.status();
    state.upstream_quota.answered(route, status);
    if status.is_success() {
        return Ok(resp);
    }
    let bytes = resp.bytes().await.unwrap_or_default();
    Err(for_protocol(route.upstream.protocol).map_error(status.as_u16(), &bytes))
}

/// A passthrough call that reached its upstream's response headers — the
/// audio family's and, since the image class, the `/v1/images/*` routes'.
pub(super) struct MediaOutcome {
    pub(super) resp: reqwest::Response,
    pub(super) route: Route,
    /// The gate's headers — the fallback alias, when the request was
    /// re-routed to one (gpu-hold design §4). `finish_media` stamps them.
    pub(super) headers: GateHeaders,
    pub(super) ttfb_ms: i64,
    /// The GPU claim, travelling with the response instead of dying with the
    /// function that opened it. audio.cpp streams for as long as the audio
    /// lasts — TTS and music generation legitimately take minutes — and it is
    /// holding the model for every second of that, so releasing at the headers
    /// would tell the scheduler an actively generating model is idle. Same rule
    /// as the chat path, whose guard rides into `stream_chat`'s relay task.
    pub(super) admission: Option<crate::vram::LocalHold>,
    /// The request asked for a chunked audio stream (`stream_format:
    /// audio`): a 2xx answer is streamed although it is no event stream —
    /// counted as streamed, and its model counted as having run only once
    /// the relay ends whole, as for SSE (audio-class gap 8).
    pub(super) chunked: bool,
    /// Which route answered, for the usage its row records ([`usage`]).
    pub(super) answer: usage::Answer,
    /// What lmgw measured of the request itself ([`measure`]): an upload's
    /// WAV length, a speech request's characters. Carried here because this
    /// exists only for a 2xx — a refused request has no quantities
    /// (billable-units design §4.1). What the answer reports wins over it.
    pub(super) measured: crate::pricing::Quantities,
}

/// Response headers worth carrying back from the upstream. `content-length`
/// is safe to forward: the client decodes a gzip answer, and then reqwest
/// drops its `content-length` with its `content-encoding`, so a length that
/// is here is the body's. Without it a 300 KB WAV (or a base64 PNG) arrives
/// chunked with no size for the client to show or seek against.
const MEDIA_PASSTHROUGH_HEADERS: [header::HeaderName; 3] = [
    header::CONTENT_TYPE,
    header::CONTENT_LENGTH,
    header::CONTENT_DISPOSITION,
];

/// Shared tail for the audio handlers: stream the upstream body back and write
/// the log row when the transfer *ends*, so `total_ms` covers the whole
/// response and a mid-stream failure or client disconnect is recorded (same
/// shape as the legacy-completions passthrough). Errors get an OpenAI-shaped
/// body and a log row, mirroring the chat/embedding paths.
async fn finish_audio(
    state: &SharedState,
    ctx: &RequestCtx,
    alias: String,
    started: Instant,
    result: Result<MediaOutcome, Failed>,
) -> Response {
    finish_media(state, ctx, alias, started, RequestClass::Audio, result).await
}

/// The body of both, parameterised by the class the row is logged under. One
/// implementation on purpose: "the guard lives until the last byte" is the
/// rule that keeps the GPU ledger honest on every long synchronous route, and
/// a second copy of it is a second place for it to rot.
pub(super) async fn finish_media(
    state: &SharedState,
    ctx: &RequestCtx,
    alias: String,
    started: Instant,
    class: RequestClass,
    result: Result<MediaOutcome, Failed>,
) -> Response {
    const PROTO: ClientProto = ClientProto::OpenaiChat;
    let MediaOutcome {
        resp,
        route,
        headers,
        ttfb_ms,
        admission,
        chunked,
        answer,
        measured,
    } = match result {
        Ok(o) => o,
        Err((route, headers, e)) => {
            // Attributed even though it failed — see [`Failed`]. An audio
            // request the hold sent to a cloud TTS that then refused it is
            // still a request the fallback answered.
            let out = headers.stamp(error_response(PROTO, &e));
            record(
                LogParams {
                    state,
                    proto: PROTO,
                    ctx,
                    alias,
                    route: route.as_deref(),
                    started,
                    streamed: false,
                    class,
                    timings: None,
                    max_tokens_clamped: None,
                    fallback: headers.fallback_reason(),
                    rung: None,
                    degraded: None,
                    quantities: Default::default(),
                    service_tier: Default::default(),
                },
                e.http_status().as_u16(),
                None,
                Usage::default(),
                Some((e.kind(), e.log_text())),
            )
            .await;
            return out;
        }
    };

    let status = resp.status();
    // Streaming-mode audio models answer with SSE, or with chunked PCM when
    // the request asked for `stream_format: audio`; everything else
    // (audio/wav, a JSON transcript) is one buffered body.
    let streamed = is_event_stream(&resp) || (chunked && status.is_success());
    // A local audio row's WAV teaches lmgw the row's sample rate, which a
    // streamed answer of it then states (`crate::audio::rates`).
    let learns_rate = crate::vram::classify(&route)
        .filter(|t| t.class == crate::runtime::Class::Audio && is_wav(&resp))
        .map(|t| t.model_id);
    let mut builder = Response::builder().status(status);
    for name in MEDIA_PASSTHROUGH_HEADERS {
        if let Some(value) = resp.headers().get(&name) {
            builder = builder.header(name, value.clone());
        }
    }

    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(64);
    let state2 = state.clone();
    let ctx2 = ctx.clone();
    let fallback = headers.fallback_reason();
    // What a cloud answer says it used, and an image answer's images, read
    // as they pass (`usage`).
    let mut tap = usage::UsageTap::new(state, &route, &resp, answer);
    // The length the answer declares, which the client's response states
    // too: once that much went out, hyper drops the body — the channel
    // closing then is the answer's end, not the client's going.
    let mut left = resp
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok()?.parse::<u64>().ok());
    tokio::spawn(async move {
        let mut upstream = resp.bytes_stream();
        let mut error: Option<(String, String)> = None;
        let mut head: Option<(String, Vec<u8>)> = learns_rate.map(|m| (m, Vec::new()));
        loop {
            let next = tokio::select! {
                biased;
                // The client's end is gone (hyper read the connection's EOF):
                // heard here, not only at the next chunk that fails to send,
                // which an engine still synthesizing or transcribing puts
                // far away — with the model's claim held all the while.
                () = tx.closed(), if left != Some(0) => {
                    error = Some(("canceled".into(), "client disconnected".into()));
                    break;
                }
                next = upstream.next() => next,
            };
            let Some(chunk) = next else { break };
            match chunk {
                Ok(b) => {
                    tap.feed(&b);
                    // The header is in the first bytes: read once they
                    // name the rate, or the window is full.
                    if let Some((model, buf)) = head.as_mut() {
                        let room = HEADER_WINDOW.saturating_sub(buf.len());
                        buf.extend_from_slice(&b[..b.len().min(room)]);
                        if wav_rate(buf).is_some() || b.len() >= room {
                            state2.audio_rates.learn(model, buf);
                            head = None;
                        }
                    }
                    left = left.map(|l| l.saturating_sub(b.len() as u64));
                    if tx.send(Ok(b)).await.is_err() {
                        error = Some(("canceled".into(), "client disconnected".into()));
                        break;
                    }
                }
                Err(e) => {
                    error = Some(("transport".into(), e.to_string()));
                    break;
                }
            }
        }
        if let Some((model, buf)) = head {
            state2.audio_rates.learn(&model, &buf);
        }
        let reported = tap.finish(error.is_none());
        // Reported over measured, and one answered request: the 2xx headers
        // arrived, a client gone mid-relay included (§4.5).
        let quantities = crate::pricing::Quantities {
            requests: Some(1),
            ..reported.quantities().over(measured)
        };
        record(
            LogParams {
                state: &state2,
                proto: PROTO,
                ctx: &ctx2,
                alias,
                route: Some(&route),
                started,
                streamed,
                class,
                timings: None,
                max_tokens_clamped: None,
                fallback,
                rung: None,
                degraded: None,
                quantities,
                service_tier: Default::default(),
            },
            status.as_u16(),
            Some(ttfb_ms),
            reported.usage,
            error.as_ref().map(|(k, m)| (k.as_str(), m.clone())),
        )
        .await;
        // A streamed answer has run only once its relay ends whole (WP7
        // review M1): at its headers audio.cpp may still be loading the
        // weights, and a reading then would be a partial figure. A buffered
        // one was noted at its headers ([`note_buffered_answer`]).
        if streamed && error.is_none() {
            if let Some(hold) = admission.as_ref() {
                hold.note_inference();
            }
        }
        // The model stops counting as in use when the last byte of audio has
        // been relayed, not when its headers arrived.
        drop(admission);
    });

    headers.stamp(
        builder
            .body(Body::from_stream(ReceiverStream::new(rx)))
            .unwrap_or_else(|e| error_response(PROTO, &GatewayError::Internal(e.to_string()))),
    )
}

/// Whether an upstream answers with server-sent events rather than one
/// buffered body.
fn is_event_stream(resp: &reqwest::Response) -> bool {
    resp.headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.starts_with("text/event-stream"))
}

/// Whether an upstream answers with a WAV.
fn is_wav(resp: &reqwest::Response) -> bool {
    resp.headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| {
            let ct = ct.to_ascii_lowercase();
            ct.starts_with("audio/wav")
                || ct.starts_with("audio/x-wav")
                || ct.starts_with("audio/wave")
        })
}

/// A 2xx from an audio container whose body is one buffered answer (a WAV,
/// a JSON transcript): audio.cpp sends its headers once the work is done, so
/// its model is loaded and has run (realtime design §9.4). A streamed answer
/// — SSE, or the chunked PCM a `chunked` request asked for — is noted when
/// its relay ends instead ([`finish_media`], WP7 review M1).
fn note_buffered_answer(
    hold: Option<&crate::vram::LocalHold>,
    resp: &reqwest::Response,
    chunked: bool,
) {
    if let Some(hold) = hold.filter(|_| !chunked && !is_event_stream(resp)) {
        hold.note_inference();
    }
}

/// Resolve the alias, rewrite `model` to the concrete upstream id, and send —
/// the shared JSON path behind both audio endpoints — on the route the gate
/// opens and on each fallback the send hands the request to ([`along`]).
/// `ask` says whose traffic the request is (`RequestCtx::origin`,
/// per-request background design §3).
async fn audio_json_call(
    state: &SharedState,
    ask: &Ask<'_>,
    endpoint: &str,
    body: &Value,
) -> Result<MediaOutcome, Failed> {
    let alias = body.get("model").and_then(Value::as_str).ok_or((
        None,
        GateHeaders::default(),
        GatewayError::BadRequest("missing 'model'".into()),
    ))?;
    // The gate's per-request half: the hold swap, the protocol check
    // ([`crate::gate::RouteCheck::Audio`]), then admission — audio.cpp shares
    // the GPU with both llama routers and cannot unload a model on request, so
    // its share is arbitrated on the way in like theirs. The guard travels out
    // with the outcome (see [`MediaOutcome::admission`]), and a local route
    // comes back on the port its container answers on (§5).
    let opened = crate::gate::open(state, alias, ask.check, ask.origin)
        .await
        .map_err(|f| (f.route, f.headers, f.error))?;
    along(state, ask, opened, |o| {
        json_once(state, endpoint, body, o, ask.started)
    })
    .await
}

/// `body` with `model` the route's own id, sent to `endpoint` on `opened`.
async fn json_once(
    state: &SharedState,
    endpoint: &str,
    body: &Value,
    opened: crate::gate::Opened,
    started: Instant,
) -> Result<MediaOutcome, Failed> {
    let crate::gate::Opened {
        route,
        hold,
        headers,
    } = opened;
    let mut out = body.clone();
    out["model"] = Value::String(route.upstream_model.clone());
    send_json(state, endpoint, (route, hold, headers), &out, started).await
}

/// Send `out` to `endpoint` on the route the gate opened, with its claim
/// and headers: the shared send of [`audio_json_call`] and the task routes
/// ([`task`]).
async fn send_json(
    state: &SharedState,
    endpoint: &str,
    (route, admission, headers): (Route, Option<crate::vram::LocalHold>, GateHeaders),
    out: &Value,
    started: Instant,
) -> Result<MediaOutcome, Failed> {
    if let Some(hold) = admission.as_ref() {
        hold.note_sending();
    }
    let sent = audio_send(state, admission.as_ref(), &route, |r| {
        let url = format!("{}{endpoint}", r.upstream.base());
        Ok(apply_bearer_auth(
            state.http.post(url).json(out),
            &r.upstream,
        ))
    })
    .await;
    match sent {
        Ok(resp) => {
            note_buffered_answer(admission.as_ref(), &resp, false);
            Ok(MediaOutcome {
                ttfb_ms: started.elapsed().as_millis() as i64,
                resp,
                route,
                headers,
                admission,
                chunked: false,
                answer: usage::Answer::of_path(endpoint),
                // Nothing to measure: a JSON transcription names a file on
                // the container, which lmgw never holds (§4.2), and a task's
                // request is relayed unread but for its text's characters
                // ([`task`]).
                measured: Default::default(),
            })
        }
        Err(e) => Err((Some(Box::new(route)), headers, e)),
    }
}

/// The requested alias for logging, before anything is resolved.
pub(super) fn body_alias(body: &Value) -> String {
    body.get("model")
        .and_then(Value::as_str)
        .unwrap_or("?")
        .to_string()
}

/// `POST /v1/tasks/run` — audio.cpp's generic task route, the only way to
/// reach the tasks with no OpenAI-shaped equivalent (separation, VAD,
/// diarization, voice/singing conversion, speech-to-speech, music generation,
/// music transcription, voice description, speaker embedding, cloning).
///
/// The body is `{"model": <alias>, "request": {...}}`: `model` sits at the top
/// level exactly like the speech route, so alias rewriting is the shared path,
/// and the nested `request` object is relayed untouched — its fields are the
/// CLI's request-sequence format, which the gateway has no reason to model —
/// but for its `text` on a row whose engine refuses a character its package
/// lacks (Supertonic): that is fitted to the vocabulary as speech's `input`
/// is, and `x-lmgw-speech` says what changed ([`task`]).
/// Answers are one JSON document (base64 audio, named tracks, segments,
/// speaker turns, word timings — whatever the task produced).
pub async fn handle_task_run(state: SharedState, ctx: RequestCtx, body: Value) -> Response {
    let started = Instant::now();
    state.telemetry.request_started();
    let alias = body_alias(&body);
    if let Some(r) = policy_or_refuse(
        &state,
        ClientProto::OpenaiChat,
        &ctx,
        &alias,
        started,
        RequestClass::Audio,
    )
    .await
    {
        return r;
    }
    let ask = Ask::public(
        &ctx,
        &alias,
        RouteCheck::Audio,
        RequestClass::Audio,
        started,
    );
    let tasked = task::task_call(&state, &ask, "/tasks/run", &body).await;
    let mut resp = finish_audio(&state, &ctx, alias, started, tasked.result).await;
    if let Some(v) = tasked.report.header_value() {
        resp.headers_mut().insert(SPEECH_HEADER, v);
    }
    resp
}

/// `POST /v1/tasks/stream` — the streaming-mode sibling of [`handle_task_run`].
/// Despite the name it is not an SSE route: audio.cpp buffers the run's stream
/// events and answers `{"events": [...], "result": {...}}` in one document, so
/// this is the same byte-level passthrough.
pub async fn handle_task_stream(state: SharedState, ctx: RequestCtx, body: Value) -> Response {
    let started = Instant::now();
    state.telemetry.request_started();
    let alias = body_alias(&body);
    if let Some(r) = policy_or_refuse(
        &state,
        ClientProto::OpenaiChat,
        &ctx,
        &alias,
        started,
        RequestClass::Audio,
    )
    .await
    {
        return r;
    }
    let ask = Ask::public(
        &ctx,
        &alias,
        RouteCheck::Audio,
        RequestClass::Audio,
        started,
    );
    let tasked = task::task_call(&state, &ask, "/tasks/stream", &body).await;
    let mut resp = finish_audio(&state, &ctx, alias, started, tasked.result).await;
    if let Some(v) = tasked.report.header_value() {
        resp.headers_mut().insert(SPEECH_HEADER, v);
    }
    resp
}

/// The model's own server's voice list, for a reader that must not start
/// anything — the Audio lab ([`lab_voices`]), where opening the page is not
/// asking for the model. `None` when the alias lands on a local model with no
/// live container: none in the registry as `ready`, or one that is `ready`
/// there and does not answer. The second case is real: a container that dies
/// outside lmgw (an OOM kill, audio.cpp crashing, a `podman stop` from a
/// shell) stays `ready` until something tries to start it, because nothing
/// sweeps ready entries.
///
/// So this bypasses admission entirely rather than going through it with a
/// flag: an admitted read takes a claim (which stamps `last_used`, so a look
/// at the lab would reset the model's idle timer), and a dead container
/// behind the claim triggers the recovery that stops it and admits it afresh
/// — a `podman run`, possibly evicting other residents to fit it. Here it is
/// one GET to the entry's port, and a refused connection is the answer "not
/// running". Otherwise the gate's headers and the body or why there is none.
pub(crate) async fn voices_if_running(
    state: &SharedState,
    alias: &str,
) -> Option<(GateHeaders, Result<Bytes, GatewayError>)> {
    // The gate's routing stages only — never admission, which is the point
    // (so whose traffic it is changes nothing).
    let routed = match crate::gate::resolve(
        state,
        alias,
        crate::gate::RouteCheck::AudioVoices,
        Origin::Owner,
    )
    .await
    {
        Ok(r) => r,
        Err(f) => return Some((f.headers, Err(f.error))),
    };
    let mut route = routed.resolved().clone();
    let local = crate::vram::classify(&route);
    if let Some(target) = &local {
        // `starting` counts as not running: a read would park on it, and the
        // panel refetches once the runtime frame says it is up.
        let port = state.runtime().list().into_iter().find_map(|e| {
            (e.class == target.class
                && e.model_id == target.model_id
                && e.state == crate::runtime::registry::RuntimeState::Ready)
                .then_some(e.port)
        })?;
        crate::vram::LocalHold::point_at(&mut route, port);
    }
    match voices_body(state, None, &route).await {
        Err(GatewayError::Transport(_)) if local.is_some() => None,
        read => Some((routed.headers().clone(), read)),
    }
}

/// A voice list is an audio model's to give. A chat or image model resolves
/// here too (llama-server speaks the OpenAI protocol `resolve_audio` checks
/// for), and admitting it started its container for a question it answers
/// with a 404 — before admission, like [`refuse_media_route`] the other way.
pub(crate) fn refuse_non_audio_voices(route: &Route, alias: &str) -> Result<(), GatewayError> {
    use crate::config::UpstreamKind;
    let what = match route.upstream.kind {
        UpstreamKind::LlamaServer => "a llama-server (chat, embedding, rerank or decision)",
        UpstreamKind::SdCpp => "an image",
        UpstreamKind::AudioCpp | UpstreamKind::Generic => return Ok(()),
    };
    Err(GatewayError::Unsupported(format!(
        "model '{alias}' is {what} model; /v1/audio/voices lists the voices of an audio model"
    )))
}

/// The one GET every voice reader sends: the upstream's JSON body.
pub(super) async fn voices_body(
    state: &SharedState,
    hold: Option<&crate::vram::LocalHold>,
    route: &Route,
) -> Result<Bytes, GatewayError> {
    let resp = audio_send(state, hold, route, |r| {
        // `RequestBuilder::query` is behind a reqwest feature this build does
        // not enable, so the concrete model id is encoded with the shared
        // helper.
        let url = format!(
            "{}/audio/voices?model={}",
            r.upstream.base(),
            crate::web::urlencode(&r.upstream_model)
        );
        Ok(apply_bearer_auth(state.http.get(url), &r.upstream))
    })
    .await?;
    resp.bytes()
        .await
        .map_err(|e| GatewayError::Transport(e.to_string()))
}

/// A voice list relayed as the upstream's JSON.
fn voices_response(bytes: Bytes) -> Response {
    (
        [(header::CONTENT_TYPE, "application/json")],
        Body::from(bytes),
    )
        .into_response()
}

/// The three audio routes whose request is an *upload* rather than a JSON
/// document: one relay, three paths.
///
/// They differ in exactly two ways — the upstream path, and whether the JSON
/// variant exists at all — so they are one handler parameterised by this
/// rather than three copies of the multipart buffering, the admission guard
/// and the "held until the last byte" bookkeeping.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AudioUpload {
    /// `/v1/audio/transcriptions` — text and timing.
    Transcription,
    /// `/v1/audio/transcriptions/details` — the same request, with the word
    /// timings, segments and speaker turns the plain route drops on the way
    /// out. audio.cpp added it so a model that aligned every word or
    /// separated speakers does not have that work discarded.
    TranscriptionDetails,
    /// `/v1/audio/alignments` — forced alignment of a known transcript
    /// against uploaded audio (a `task: "align"` row). Multipart only, which
    /// is the point of it: the client's audio need not exist on the
    /// container's filesystem.
    Alignment,
}

impl AudioUpload {
    /// The upstream path, without the `/v1` the base URL already carries.
    fn path(self) -> &'static str {
        match self {
            Self::Transcription => "/audio/transcriptions",
            Self::TranscriptionDetails => "/audio/transcriptions/details",
            Self::Alignment => "/audio/alignments",
        }
    }

    /// Whether the route also takes the JSON variant (`{"model", "audio":
    /// path}`). audio.cpp answers a JSON alignment request with a 400, so
    /// lmgw says the same thing here instead of starting a container to be
    /// told it.
    fn accepts_json(self) -> bool {
        !matches!(self, Self::Alignment)
    }

    /// When upstream added this route, for the message below.
    fn added_upstream(self) -> Option<&'static str> {
        match self {
            Self::Transcription => None,
            Self::TranscriptionDetails => Some("2026-09-04"),
            Self::Alignment => Some("2026-09-02"),
        }
    }
}

/// A `404 unknown endpoint` from audiocpp_server means one thing here: the
/// container image is older than the route.
///
/// The container image is pinned by tag and an install can sit on one for
/// months, so this is the *likely* outcome of using a route lmgw grew
/// before the image did — and relayed verbatim it reads as a gateway bug
/// ("lmgw sent it somewhere that does not exist"). The upstream message stays
/// in the text; what is added is what to do about it.
fn explain_missing_route(which: AudioUpload, e: GatewayError) -> GatewayError {
    let Some(added) = which.added_upstream() else {
        return e;
    };
    match &e {
        GatewayError::Upstream {
            status: 404,
            message,
            ..
        } if message.contains("unknown endpoint") => GatewayError::Unsupported(format!(
            "this audio.cpp image has no handler for /v1{} — the route landed upstream on \
                 {added}, so the image predates it. Pull a newer one (the image under Settings → \
                 Model containers → Audio) and restart the model's container. Upstream said: {message}",
            which.path()
        )),
        _ => e,
    }
}

/// `POST /v1/audio/transcriptions` and its two siblings — OpenAI Whisper
/// shape. Accepts both the JSON variant (`{"model", "audio": path}`) and
/// `multipart/form-data` uploads; multipart fields are re-encoded with
/// `model` rewritten.
pub async fn handle_audio_upload(
    state: SharedState,
    ctx: RequestCtx,
    req: axum::extract::Request,
    which: AudioUpload,
) -> Response {
    let started = Instant::now();
    state.telemetry.request_started();
    let is_multipart = is_multipart_content_type(req.headers());

    if !is_multipart && !which.accepts_json() {
        let err = GatewayError::BadRequest(
            "/v1/audio/alignments takes multipart/form-data only — the fields file, model and \
             text (language optional)"
                .into(),
        );
        return finish_audio(
            &state,
            &ctx,
            "?".into(),
            started,
            Err((None, GateHeaders::default(), err)),
        )
        .await;
    }

    if !is_multipart {
        let body = match axum::Json::<Value>::from_request(req, &state).await {
            Ok(axum::Json(v)) => v,
            Err(e) => {
                let err = GatewayError::BadRequest(e.to_string());
                return finish_audio(
                    &state,
                    &ctx,
                    "?".into(),
                    started,
                    Err((None, GateHeaders::default(), err)),
                )
                .await;
            }
        };
        let alias = body_alias(&body);
        if let Some(r) = policy_or_refuse(
            &state,
            ClientProto::OpenaiChat,
            &ctx,
            &alias,
            started,
            RequestClass::Audio,
        )
        .await
        {
            return r;
        }
        let ask = Ask::public(
            &ctx,
            &alias,
            RouteCheck::Audio,
            RequestClass::Audio,
            started,
        );
        let result = audio_json_call(&state, &ask, which.path(), &body)
            .await
            .map_err(|(r, f, e)| (r, f, explain_missing_route(which, e)));
        return finish_audio(&state, &ctx, alias, started, result).await;
    }

    let (fields, alias) = match buffer_multipart(&state, req).await {
        Ok(v) => v,
        Err((alias, err)) => {
            return finish_audio(
                &state,
                &ctx,
                alias,
                started,
                Err((None, GateHeaders::default(), err)),
            )
            .await
        }
    };
    if let Some(r) = policy_or_refuse(
        &state,
        ClientProto::OpenaiChat,
        &ctx,
        &alias,
        started,
        RequestClass::Audio,
    )
    .await
    {
        return r;
    }
    let ask = Ask::public(
        &ctx,
        &alias,
        RouteCheck::Audio,
        RequestClass::Audio,
        started,
    );
    let result = multipart_call(&state, &ask, &fields, which).await;
    finish_audio(&state, &ctx, alias, started, result).await
}

/// The gate, the re-encode and the send of one buffered multipart upload —
/// what `/v1/audio/transcriptions` (and its two siblings) do once the body is
/// in memory, and what [`transcribe`](super::transcribe) does for an
/// in-process caller. The claim is held until the response has finished
/// streaming back, not just until the upload has been sent — see
/// [`MediaOutcome::admission`].
///
/// `ask` says whose request it is and carries an in-process caller's stop
/// (`None` for a client's request), which ends the call at the gate or at
/// the send, as a `canceled` error. Raced here rather than around the whole
/// call, so a stop once the gate opened still names the route it opened on
/// the row, as the chat path's does. Its origin is
/// whose traffic the call is (per-request background design §3).
pub(super) async fn multipart_call(
    state: &SharedState,
    ask: &Ask<'_>,
    fields: &[MultipartField],
    which: AudioUpload,
) -> Result<MediaOutcome, Failed> {
    let before_answer = || canceled("stopped by the caller before the upstream answered");
    // The gate, as in `audio_json_call`.
    let alias = ask.rows.alias();
    let opened = tokio::select! {
        biased;
        () = stopped(ask.stop) => return Err((None, GateHeaders::default(), before_answer())),
        o = crate::gate::open(state, alias, ask.check, ask.origin) => o,
    };
    let opened = opened.map_err(|f| (f.route, f.headers, f.error))?;
    multipart_send(state, ask, opened, fields, which).await
}

/// [`multipart_call`] past its gate: the re-encode and the send on the
/// route `opened` holds, and on each fallback a hop that could not be
/// reached or is out of quota hands the upload to ([`along`]) — the fields
/// are in memory, so each route gets its own encoding and no route gets one
/// twice. Also what a caller that opened the gate its own way sends with
/// ([`super::transcribe`]'s voice-clip transcription).
pub(super) async fn multipart_send(
    state: &SharedState,
    ask: &Ask<'_>,
    opened: crate::gate::Opened,
    fields: &[MultipartField],
    which: AudioUpload,
) -> Result<MediaOutcome, Failed> {
    along(state, ask, opened, |o| {
        multipart_once(state, o, fields, which, ask.started, ask.stop)
    })
    .await
}

/// One route's send of [`multipart_send`]. A transcription's `language`
/// goes up in the answering row's spelling ([`asr_language`]).
pub(super) async fn multipart_once(
    state: &SharedState,
    opened: crate::gate::Opened,
    fields: &[MultipartField],
    which: AudioUpload,
    started: Instant,
    stop: Option<&StopSignal>,
) -> Result<MediaOutcome, Failed> {
    let before_answer = || canceled("stopped by the caller before the upstream answered");
    let crate::gate::Opened {
        route,
        hold: admission,
        headers,
    } = opened;
    // A transcription's language in the answering row's spelling.
    let respelled = asr_language::respelled(state, &route, which, fields).await;
    let fields = respelled.as_deref().unwrap_or(fields);
    let encode = |r: &Route| {
        let url = format!("{}{}", r.upstream.base(), which.path());
        Ok(apply_bearer_auth(
            state
                .http
                .post(url)
                .multipart(reencode_multipart(fields, r)),
            &r.upstream,
        ))
    };
    if let Some(hold) = admission.as_ref() {
        hold.note_sending();
    }
    let sent = tokio::select! {
        biased;
        () = stopped(stop) => None,
        s = audio_send(state, admission.as_ref(), &route, encode) => Some(s),
    };
    let Some(sent) = sent else {
        return Err((Some(Box::new(route)), headers, before_answer()));
    };
    match sent {
        Ok(resp) => {
            // The alignment route answers one typed shape, whatever family
            // aligned ([`alignment`]); a refusal is relayed like any other.
            let resp = if which == AudioUpload::Alignment && resp.status().is_success() {
                match alignment::typed(state, &route, fields, resp).await {
                    Ok(typed) => typed,
                    Err(e) => return Err((Some(Box::new(route)), headers, e)),
                }
            } else {
                resp
            };
            note_buffered_answer(admission.as_ref(), &resp, false);
            Ok(MediaOutcome {
                ttfb_ms: started.elapsed().as_millis() as i64,
                resp,
                route,
                headers,
                admission,
                chunked: false,
                answer: usage::Answer::of_path(which.path()),
                measured: measure::upload(fields),
            })
        }
        Err(e) => Err((
            Some(Box::new(route)),
            headers,
            explain_missing_route(which, e),
        )),
    }
}
