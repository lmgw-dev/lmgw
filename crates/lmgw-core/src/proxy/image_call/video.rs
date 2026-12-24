//! A video call made inside the gateway, returning the clip's bytes
//! (video-generation design §4): what the Video lab and the image class's
//! load test run on a row whose `modes` name `vid_gen`.
//!
//! It is an image call's local half with another job: the caller's key
//! policy for the alias, the gate's resolve (the GPU hold's swap, the route
//! check [`RouteCheck::Video`]), the caller's [`Hooks::before_admit`],
//! admission, then sd-server's native job API — submit
//! `POST /sdcpp/v1/vid_gen`, poll `GET /sdcpp/v1/jobs/{id}` until the job
//! ends, decode its one clip. The stages of bringing the row in, the job's
//! queue place, steps, stage and previews go to [`Hooks::progress`]; a stop,
//! the route's timeout, a dropped future or a stalled job cancel the job
//! through the same guard, by the same rule ([`cancel`](super::cancel)); a
//! container that dies or restarts under the job gets the same one resubmit
//! ([`job`](super::job)).
//!
//! **Only a local row.** The request is the image server's own, so there is
//! no cloud half: a route that is no local image row whose modes name
//! `vid_gen` — a fallback under the GPU hold among them — is refused by the
//! route check before anything is admitted.
//!
//! **The body is the caller's** ([`VideoCall::body`]): sd-server's native
//! `vid_gen` document, which the caller builds (the Video lab's is
//! `lmgw_api_types::video_lab::VideoGenForm::native_body`). The call adds
//! only what following the job needs, and says what it added
//! ([`VideoCall::added`]): `preview` and `preview_interval`, by the rule an
//! image job's are chosen with ([`job::preview_for`]), unless the body
//! names a `preview` of its own.
//!
//! **Bounded by the class's ceiling** (`image.request_timeout_seconds`,
//! 30 minutes unless the owner changed it; 0 = none), submit to end, as an
//! image call is. A clip takes minutes where a picture takes seconds, and a
//! long one on a small card can need the ceiling raised: the call's timeout
//! error names the setting and says so.
//!
//! One `request_logs` row of class `image` per call, zero tokens, one
//! answered request and no `images_out`.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use base64::Engine as _;
use serde_json::{json, Map, Value};

use crate::config::Route;
use crate::error::GatewayError;
use crate::gate::{FallbackReason, GateHeaders, RouteCheck};
use crate::ingress::ClientProto;
use crate::pricing::Quantities;
use crate::state::SharedState;
use crate::telemetry::RequestClass;

use super::super::hand_on::{along, Ask};
use super::super::{RequestCtx, StopSignal};
use super::job::{self, JobKind};
use super::{answer, cancel, log, native_root, observe, ClaimHook, Hooks};

/// What the call added to the caller's body, for the caller's record of the
/// request as it was sent. Empty until a job is submitted.
pub(crate) type Added = Arc<Mutex<Map<String, Value>>>;

/// One video call.
#[derive(Debug, Clone)]
pub(crate) struct VideoCall<'a> {
    /// The public name asked for (`image/wan2.1-t2v-1.3b`).
    pub alias: &'a str,
    /// sd-server's native `vid_gen` body (module doc).
    pub body: Map<String, Value>,
    /// Filled with what the call added to `body` when it submits a job.
    pub added: Added,
}

/// The clip a job made: one encoded container file.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Clip {
    /// `video/webm`, `image/webp` (animated), `video/x-msvideo`,
    /// `video/mp4`: the image server's `result.mime_type`.
    pub mime: String,
    /// `webm`, `webp`, `avi`, `mp4`: its `result.output_format`.
    pub format: String,
    pub bytes: Vec<u8>,
    /// The playback rate the server encoded with; `None` when it said none.
    pub fps: Option<f64>,
    /// The frames in the container: what the model made of the request's
    /// `video_frames` after its own alignment (`4n + 1` for Wan).
    pub frames: Option<u64>,
}

impl Clip {
    /// A file extension for the clip's format, `bin` for one lmgw does not
    /// know.
    pub fn extension(&self) -> &'static str {
        extension_of(&self.format, &self.mime)
    }

    /// How long the clip plays, from its frames and rate.
    pub fn seconds(&self) -> Option<f64> {
        let fps = self.fps.filter(|f| *f > 0.0)?;
        Some(self.frames? as f64 / fps)
    }
}

/// The extension of a clip of `format` (the server's word), else by its
/// media type.
pub(crate) fn extension_of(format: &str, mime: &str) -> &'static str {
    match (format, mime) {
        ("webm", _) | (_, "video/webm") => "webm",
        ("webp", _) | (_, "image/webp") => "webp",
        ("avi", _) | (_, "video/x-msvideo") => "avi",
        ("mp4", _) | (_, "video/mp4") => "mp4",
        _ => "bin",
    }
}

/// What a call came to.
#[derive(Debug, Clone)]
pub(crate) struct VideoOutput {
    pub clip: Clip,
    /// The job's own time, `completed − started`: generation and encoding,
    /// without the queue.
    pub job_ms: Option<u64>,
    /// The call's whole time, admission and loading included.
    pub wall_ms: u64,
    /// The alias that answered instead of the one asked for.
    pub answered_by: Option<String>,
    pub fallback: Option<FallbackReason>,
}

/// A clip job (`POST /sdcpp/v1/vid_gen`).
const VID_GEN: JobKind<Made> = JobKind {
    mode: "vid_gen",
    noun: "clip",
    completed,
};

/// A completed job's clip and time.
#[derive(Debug)]
struct Made {
    clip: Clip,
    job_ms: Option<u64>,
}

/// What a finished call hands its row writer.
type Ended = (Option<Box<Route>>, GateHeaders, Result<Made, GatewayError>);

/// Run one video call for `ctx`, its row labelled `proto`. `stop` ends the
/// call at its next await and cancels its job (module doc); the row says
/// `canceled`.
pub(crate) async fn run(
    state: &SharedState,
    ctx: &RequestCtx,
    proto: ClientProto,
    call: VideoCall<'_>,
    hooks: &dyn Hooks,
    stop: Option<&StopSignal>,
) -> Result<VideoOutput, GatewayError> {
    let started = Instant::now();
    super::super::policy_checked_call(state, proto, ctx, call.alias, RequestClass::Image).await?;
    let in_flight = super::super::count::InFlight::start(&state.telemetry);
    let taken: cancel::Taken = Arc::new(Mutex::new(None));
    let claim = ClaimHook(hooks);
    let ask = Ask::public(
        ctx,
        call.alias,
        RouteCheck::Video,
        RequestClass::Image,
        started,
    )
    .labelled(proto)
    .before_local(&claim);
    let mut send = Box::pin(open_and_send(state, &ask, &call, hooks, taken.clone()));
    let ended: Option<Ended> = tokio::select! {
        biased;
        () = super::super::stopped(stop) => None,
        e = &mut send => Some(e),
    };
    let ended: Ended = match ended {
        Some(e) => e,
        None => {
            // Dropped here, so a running job's guard has cancelled it and
            // said how before the error is worded.
            drop(send);
            let how = *taken.lock().unwrap_or_else(|e| e.into_inner());
            (
                None,
                GateHeaders::default(),
                Err(super::super::canceled(&cancel::cancelled_message_of(
                    call.alias,
                    how,
                    cancel::Work::Clip,
                ))),
            )
        }
    };
    let (route, headers, result) = ended;
    log::write_measured(
        state,
        (ctx, proto, call.alias),
        started,
        (route.as_deref(), &headers),
        result.as_ref().map(|_| Quantities::answered()),
    )
    .await;
    in_flight.finished();
    let made = result?;
    Ok(VideoOutput {
        clip: made.clip,
        job_ms: made.job_ms,
        wall_ms: started.elapsed().as_millis() as u64,
        answered_by: headers.fallback().map(str::to_string),
        fallback: headers.fallback_reason(),
    })
}

/// The gate, the claim hook, admission and the send, and the send again on
/// a fallback the walk hands the call to: an image call's
/// [`open_and_send`](super::open_and_send), on the video check.
async fn open_and_send(
    state: &SharedState,
    ask: &Ask<'_>,
    call: &VideoCall<'_>,
    hooks: &dyn Hooks,
    taken: cancel::Taken,
) -> Ended {
    let routed = match crate::gate::resolve(state, call.alias, RouteCheck::Video, ask.origin).await
    {
        Ok(r) => r,
        Err(f) => return (f.route, f.headers, Err(f.error)),
    };
    hooks.before_admit(routed.resolved()).await;
    let target = crate::vram::classify(routed.resolved());
    let admit = routed.admit(state);
    let opened = match observe::admit_followed(state, target, call.alias, hooks, admit).await {
        Ok(o) => o,
        Err(f) => return (f.route, f.headers, Err(f.error)),
    };
    let sent = along(state, ask, opened, |o| async {
        match send_on(state, call, hooks, taken.clone(), o).await {
            (route, headers, Ok(made)) => Ok((route, headers, made)),
            (route, headers, Err(e)) => Err((route, headers, e)),
        }
    })
    .await;
    match sent {
        Ok((route, headers, made)) => (route, headers, Ok(made)),
        Err((route, headers, e)) => (route, headers, Err(e)),
    }
}

/// One route's send of [`open_and_send`].
async fn send_on(
    state: &SharedState,
    call: &VideoCall<'_>,
    hooks: &dyn Hooks,
    taken: cancel::Taken,
    opened: crate::gate::Opened,
) -> Ended {
    let crate::gate::Opened {
        route,
        hold,
        headers,
    } = opened;
    let local = crate::vram::classify(&route)
        .filter(|t| t.class == crate::runtime::Class::Image)
        .map(|t| t.model_id);
    let ceiling = route.upstream.request_timeout();
    let result = match (&local, hold) {
        (Some(model_id), Some(hold)) => {
            let guard =
                cancel::JobGuard::new(state, hold, &route, model_id, taken.clone(), ceiling)
                    .reading(super::pace::Reads::Progress);
            let made = local_job(state, (&guard, &route, model_id), call, hooks, ceiling).await;
            let why = guard.let_go_why();
            // Dropped here, so a job let go running is cancelled, and its
            // guard says how before the error is worded.
            drop(guard);
            match why {
                Some(why) => {
                    let how = *taken.lock().unwrap_or_else(|e| e.into_inner());
                    Err(cancel::let_go_error(
                        call.alias,
                        why,
                        how,
                        cancel::Work::Clip,
                    ))
                }
                None => made,
            }
        }
        // The route check lets only a local image row through; a route
        // without a claim on one has nothing to submit a job to.
        _ => Err(GatewayError::Unsupported(format!(
            "model '{}' resolves to no local image row: lmgw makes video only on its own \
             stable-diffusion.cpp rows",
            call.alias
        ))),
    };
    (Some(Box::new(route)), headers, result)
}

/// A local row's job under `guard`, within `ceiling`: an image call's
/// [`local_job`](super::local_job) with the clip's job.
async fn local_job(
    state: &SharedState,
    (guard, route, model_id): (&cancel::JobGuard, &Route, &str),
    call: &VideoCall<'_>,
    hooks: &dyn Hooks,
    ceiling: Option<std::time::Duration>,
) -> Result<Made, GatewayError> {
    let run = follow(state, (guard, route, model_id), call, hooks);
    let made = match ceiling {
        Some(d) => match tokio::time::timeout(d, run).await {
            Ok(made) => made,
            Err(_) => {
                guard.let_go(cancel::LetGo::Timeout(d));
                Err(GatewayError::Timeout)
            }
        },
        None => run.await,
    };
    guard.ended();
    made
}

/// Submit the call's job on row `model_id` and follow it to its clip.
async fn follow(
    state: &SharedState,
    (guard, route, model_id): (&cancel::JobGuard, &Route, &str),
    call: &VideoCall<'_>,
    hooks: &dyn Hooks,
) -> Result<Made, GatewayError> {
    let hold = guard.hold();
    let snap = state.snapshot();
    let row = snap
        .image_models
        .iter()
        .find(|m| m.model_id == model_id)
        .ok_or_else(|| GatewayError::UnknownAlias(call.alias.to_string()))?;
    let added = added_for(
        &call.body,
        job::preview_for(
            row,
            state.runtime().image_capabilities(model_id).as_ref(),
            hooks.follows(),
        ),
    );
    let mut body = call.body.clone();
    body.extend(added.clone());
    *call.added.lock().unwrap_or_else(|e| e.into_inner()) = added;
    let request = Value::Object(body);
    let ended = job::resubmit::once(hold, || async {
        let r = hold.on_attempt(route);
        let root = native_root(&r);
        let id = match answer::within(job::submit(state, &r, &root, &VID_GEN, &request)).await {
            Ok(id) => id?,
            Err(silent) => {
                tracing::warn!(
                    "image model '{model_id}': its image server {silent} when a video job was \
                     submitted; the call gives it up"
                );
                guard.submit_unanswered(&root);
                return Err(GatewayError::Timeout);
            }
        };
        guard.submitted(&root, &id);
        job::poll(
            state,
            &r,
            (&root, &id),
            (guard, call.alias),
            hooks,
            &VID_GEN,
        )
        .await
    })
    .await;
    // A clip that completed under a partial grant teaches the row the budget
    // it works with, and one the image server failed that it was not enough,
    // as a picture does (`vram::partial::work`).
    match ended {
        Ok(made) => {
            crate::vram::partial::work::learned(state, model_id).await;
            Ok(made)
        }
        Err(e) => {
            if let GatewayError::Upstream {
                status, message, ..
            } = &e
            {
                if *status >= 500 {
                    crate::vram::partial::work::failed(state, model_id, message).await;
                }
            }
            Err(e)
        }
    }
}

/// What the call adds to `body` for a job followed with `preview`: the
/// preview mode and its interval, unless the body names a preview itself.
/// An interval the body names without a mode is the caller's and stays.
fn added_for(
    body: &Map<String, Value>,
    preview: Option<lmgw_api_types::chat_media::PreviewMode>,
) -> Map<String, Value> {
    let mut added = Map::new();
    if body.contains_key("preview") {
        return added;
    }
    if let Some(mode) = preview.filter(|m| *m != lmgw_api_types::chat_media::PreviewMode::None) {
        added.insert("preview".into(), json!(mode.as_str()));
        if !body.contains_key("preview_interval") {
            added.insert("preview_interval".into(), json!(1));
        }
    }
    added
}

/// A completed `vid_gen` job's clip: `result.b64_json`, one encoded
/// container file (api.md "Result Payload", the same at `c678dfe`, `a3c49b1`
/// and `9e2415c`).
fn completed(job: &Value) -> Result<Made, GatewayError> {
    let bad = |message: String| GatewayError::Upstream {
        status: 502,
        provider_type: None,
        message,
    };
    let result = job.get("result").filter(|r| r.is_object());
    let b64 = result
        .and_then(|r| r.get("b64_json"))
        .and_then(Value::as_str)
        .filter(|b| !b.is_empty())
        .ok_or_else(|| bad("the image server finished the job with no clip".into()))?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .map_err(|e| bad(format!("the image server's clip is not base64: {e}")))?;
    let text = |k: &str| {
        result
            .and_then(|r| r.get(k))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let format = text("output_format");
    let mime = match text("mime_type") {
        m if !m.is_empty() => m,
        // A build that names the format and no media type.
        _ => match format.as_str() {
            "webm" => "video/webm",
            "webp" => "image/webp",
            "avi" => "video/x-msvideo",
            "mp4" => "video/mp4",
            _ => "application/octet-stream",
        }
        .to_string(),
    };
    let at = |k: &str| job.get(k).and_then(Value::as_u64);
    Ok(Made {
        clip: Clip {
            mime,
            format,
            bytes,
            fps: result
                .and_then(|r| r.get("fps"))
                .and_then(Value::as_f64)
                .filter(|f| *f > 0.0),
            frames: result
                .and_then(|r| r.get("frame_count"))
                .and_then(Value::as_u64),
        },
        job_ms: at("completed")
            .zip(at("started"))
            .map(|(c, s)| c.saturating_sub(s)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use lmgw_api_types::chat_media::PreviewMode;

    #[test]
    fn a_completed_job_gives_its_clip_and_its_time() {
        // api.md's completed `vid_gen` job, with three bytes for the clip.
        let job = json!({
            "id": "job_01HTXYZVID", "kind": "vid_gen", "status": "completed",
            "created": 1775401200000u64, "started": 1775401203000u64,
            "completed": 1775401215237u64, "queue_position": 0,
            "result": {"output_format": "webm", "mime_type": "video/webm", "fps": 16,
                       "frame_count": 33, "b64_json": "AQID"},
            "error": null
        });
        let made = completed(&job).unwrap();
        assert_eq!(made.job_ms, Some(12_237));
        assert_eq!(
            made.clip,
            Clip {
                mime: "video/webm".into(),
                format: "webm".into(),
                bytes: vec![1, 2, 3],
                fps: Some(16.0),
                frames: Some(33),
            }
        );
        assert_eq!(made.clip.extension(), "webm");
        assert_eq!(made.clip.seconds(), Some(33.0 / 16.0));
    }

    #[test]
    fn a_job_without_a_clip_is_an_upstream_error() {
        for result in [
            json!(null),
            json!({"output_format": "webm"}),
            json!({"b64_json": ""}),
            json!({"b64_json": "not base64!"}),
        ] {
            let e = completed(&json!({"status": "completed", "result": result})).unwrap_err();
            assert!(
                matches!(e, GatewayError::Upstream { status: 502, .. }),
                "{e:?}"
            );
        }
    }

    #[test]
    fn a_format_stands_in_for_a_missing_media_type() {
        let made = completed(&json!({"status": "completed",
            "result": {"output_format": "avi", "b64_json": "AQID"}}))
        .unwrap();
        assert_eq!(made.clip.mime, "video/x-msvideo");
        assert_eq!(made.clip.extension(), "avi");
        assert_eq!((made.clip.fps, made.clip.frames), (None, None));
        assert_eq!(made.clip.seconds(), None);
        assert_eq!(extension_of("", "image/webp"), "webp");
        assert_eq!(extension_of("mp4", ""), "mp4");
        assert_eq!(extension_of("mkv", "video/x-matroska"), "bin");
    }

    #[test]
    fn the_call_adds_a_preview_only_where_the_body_names_none() {
        let mut body = Map::new();
        body.insert("prompt".into(), json!("a cat"));
        let added = added_for(&body, Some(PreviewMode::Proj));
        assert_eq!(
            Value::Object(added),
            json!({"preview": "proj", "preview_interval": 1})
        );
        assert!(added_for(&body, None).is_empty());
        assert!(added_for(&body, Some(PreviewMode::None)).is_empty());
        // An interval named without a mode is the caller's.
        body.insert("preview_interval".into(), json!(4));
        assert_eq!(
            Value::Object(added_for(&body, Some(PreviewMode::Proj))),
            json!({"preview": "proj"})
        );
        // The caller's own `preview` stands, its interval with it.
        body.insert("preview".into(), json!("vae"));
        assert!(added_for(&body, Some(PreviewMode::Proj)).is_empty());
    }
}
