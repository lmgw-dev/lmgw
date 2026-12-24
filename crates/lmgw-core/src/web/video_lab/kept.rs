//! A Video lab job kept as its group's run (video-generation design §5,
//! labs-store Decision 20): the clip becomes an output artifact, the run's
//! answer is the image server's `result` of the job with the clip's
//! `lab-artifact:<id>` where its base64 was ([`VideoLabResult`]), and the
//! lab answers 200 with the group, its run inside, whatever came of the job.
//! A job that failed is kept as the gateway's error envelope with its
//! status, the way a route's refusal is.
//!
//! The run's **request** is the `vid_gen` body as it was submitted: the
//! form's body with each input file as its `lab-artifact:<id>`, and the
//! fields the call added to follow the job (`preview`, `preview_interval`).
//! Its **endpoint** is the image server's own route,
//! `/sdcpp/v1/vid_gen`: the lab dispatches through no `/v1` route, because
//! none serves video.
//!
//! The answer is kept on a task of its own, which holds the cell's claim
//! until the run is in, so a page that goes away once the job ended does
//! not take the clip with it. A run the store could not keep is answered
//! all the same: no `id`, its clip inline as base64, and `store_error` says
//! why.

use std::collections::BTreeMap;
use std::time::Instant;

use axum::body::Bytes;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::Engine as _;
use lmgw_api_types::lab_store::{artifact_ref, LabRunView};
use lmgw_api_types::video_lab::{
    VideoLabAnswer, VideoLabResult, GENERATE_VARIANT, VID_GEN_ENDPOINT,
};
use lmgw_api_types::OpenAiError;
use serde_json::{Map, Value};

use crate::error::GatewayError;
use crate::ingress::ClientProto;
use crate::labs::claims::CellClaim;
use crate::labs::record::{self, NewArtifact, NewRun, RunTexts};
use crate::labs::run_facts::failure_of;
use crate::labs::views;
use crate::proxy::image_call::video::{Clip, VideoOutput};
use crate::proxy::{FALLBACK_HEADER, FALLBACK_REASON_HEADER};
use crate::state::SharedState;
use crate::store::{LabArtifactRow, LabGroupRow, LabRunData, LabRunRow};

/// The lab's own refusal, in the envelope the gateway's routes answer in.
pub(super) fn refused(status: StatusCode, code: &str, message: impl Into<String>) -> Response {
    (
        status,
        Json(OpenAiError::new(
            message.into(),
            "invalid_request_error",
            code,
        )),
    )
        .into_response()
}

/// A store that failed before anything was sent: the lab's 500.
pub(super) fn store_failed(what: &str, e: impl std::fmt::Display) -> Response {
    tracing::warn!("video lab: {what} failed: {e}");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(OpenAiError::new(
            format!("{what} failed: {e}"),
            "api_error",
            "lab_store",
        )),
    )
        .into_response()
}

/// The one cell of a group being run, with the group as the run route read
/// it: what the answer is built from.
pub(super) struct Cell {
    pub group: LabGroupRow,
    /// The group's inputs.
    pub inputs: Vec<LabArtifactRow>,
    pub model: String,
    /// The body as it is kept: the form's, its files as refs.
    pub request: Map<String, Value>,
    /// What the clip's file is named after: `<stem>.<ext>`.
    pub stem: String,
}

/// The media types a clip is kept under: the four the image server makes
/// (api.md "Result Payload"). Any other word it might say is not trusted as
/// a type a browser is told, and the clip is kept as plain bytes.
fn clip_mime(clip: &Clip) -> &'static str {
    match clip.mime.as_str() {
        "video/webm" => "video/webm",
        "image/webp" => "image/webp",
        "video/x-msvideo" => "video/x-msvideo",
        "video/mp4" => "video/mp4",
        _ => "application/octet-stream",
    }
}

/// The answer's document for `clip`, `b64_json` what stands for the clip.
fn result_of(clip: &Clip, job_ms: Option<u64>, b64_json: String) -> VideoLabResult {
    VideoLabResult {
        output_format: clip.format.clone(),
        mime_type: clip.mime.clone(),
        fps: clip.fps,
        frame_count: clip.frames,
        job_ms,
        b64_json,
    }
}

fn text_of(result: &VideoLabResult) -> String {
    serde_json::to_string(result).unwrap_or_else(|_| "{}".into())
}

/// Keep the call's `result` (asked at `started`, `added` what the call
/// added to the body) as the cell's run, on a task that holds `claim` until
/// the run is in, and answer the group.
pub(super) async fn answer(
    state: &SharedState,
    cell: Cell,
    result: Result<VideoOutput, GatewayError>,
    added: Map<String, Value>,
    started: Instant,
    claim: CellClaim,
) -> Response {
    let state = state.clone();
    let kept = tokio::spawn(async move {
        let answer = keep(&state, cell, result, added, started).await;
        // Released once the run is in (or could not be).
        drop(claim);
        answer
    });
    match kept.await {
        Ok(a) => Json(a).into_response(),
        Err(e) => store_failed("keeping the answer", e),
    }
}

/// Record the answer: the group with its run.
async fn keep(
    state: &SharedState,
    cell: Cell,
    result: Result<VideoOutput, GatewayError>,
    added: Map<String, Value>,
    started: Instant,
) -> VideoLabAnswer {
    let latency_ms = started.elapsed().as_millis() as i64;
    let mut request = cell.request;
    request.extend(added);
    let request = Value::Object(request).to_string();
    let group_id = cell.group.id;

    let mut headers: BTreeMap<String, String> = BTreeMap::new();
    let mut outputs = Vec::new();
    // The clip's facts and its bytes (shared with its artifact), kept for
    // an answer the store does not keep.
    let mut made: Option<(Clip, Option<u64>, Bytes)> = None;
    let (http_status, response, error_code, error_message, answered_by, fallback_reason) =
        match result {
            Ok(mut out) => {
                if let Some(by) = &out.answered_by {
                    headers.insert(FALLBACK_HEADER.into(), by.clone());
                }
                if let Some(why) = out.fallback {
                    headers.insert(FALLBACK_REASON_HEADER.into(), why.as_str().into());
                }
                let bytes = Bytes::from(std::mem::take(&mut out.clip.bytes));
                outputs.push(NewArtifact::Typed {
                    name: format!("{}.{}", cell.stem, out.clip.extension()),
                    bytes: bytes.clone(),
                    mime: clip_mime(&out.clip).to_string(),
                });
                let by = out.answered_by.clone();
                let why = out.fallback.map(|r| r.as_str().to_string());
                made = Some((out.clip, out.job_ms, bytes));
                // Written once the clip has its id, below.
                (200, None, None, None, by, why)
            }
            Err(e) => {
                let proto = ClientProto::OpenaiChat;
                let status = i64::from(proto.error_status(&e).as_u16());
                let text = proto.serialize_error(&e).to_string();
                let (code, message) = failure_of(Some(&text));
                (status, Some(text), code, message, None, None)
            }
        };
    let data = LabRunData {
        group_id,
        cell: 0,
        variant: GENERATE_VARIANT.into(),
        endpoint: VID_GEN_ENDPOINT.into(),
        model_asked: cell.model.clone(),
        answered_by: answered_by.unwrap_or_else(|| cell.model.clone()),
        fallback_reason,
        upstream_model: None,
        http_status,
        error_code,
        error_message,
        request,
        response,
        response_type: Some("application/json".into()),
        headers: serde_json::to_string(&headers).unwrap_or_else(|_| "{}".into()),
        input_tokens: None,
        output_tokens: None,
        latency_ms,
        readable: None,
    };
    let stored_request = data.request.clone();
    let facts = made
        .as_ref()
        .map(|(clip, job_ms, _)| (clip.clone(), *job_ms));
    let recorded = record::run_with(
        &state.db,
        &state.data_dir,
        NewRun {
            data: data.clone(),
            outputs,
            replace_failed: false,
        },
        Vec::new(),
        move |_, out_ids| {
            let (clip, job_ms) = facts?;
            let id = *out_ids.first()?;
            Some(RunTexts {
                request: stored_request,
                response: Some(text_of(&result_of(&clip, job_ms, artifact_ref(id)))),
            })
        },
    )
    .await;
    let (run, store_error) = match recorded {
        Ok(r) => {
            let mut data = data;
            if let Some(t) = r.texts {
                data.request = t.request;
                data.response = t.response;
            }
            let outs = r
                .outputs
                .iter()
                .map(|a| views::artifact_view(a, views::api_href(a.id)))
                .collect();
            let row = LabRunRow {
                id: r.id,
                created_at: r.created_at,
                data,
            };
            (views::run_view(&row, outs), None)
        }
        Err(e) => {
            tracing::warn!("video lab: group {group_id} not kept: {e}");
            // The answer as it came, its clip inline.
            let response = match &made {
                Some((clip, job_ms, bytes)) => Some(text_of(&result_of(
                    clip,
                    *job_ms,
                    base64::engine::general_purpose::STANDARD.encode(bytes),
                ))),
                None => data.response.clone(),
            };
            let row = LabRunRow {
                id: 0,
                created_at: chrono::Utc::now()
                    .format("%Y-%m-%dT%H:%M:%S%.3fZ")
                    .to_string(),
                data: LabRunData { response, ..data },
            };
            let run = LabRunView {
                id: None,
                ..views::run_view(&row, Vec::new())
            };
            (run, Some(e.to_string()))
        }
    };
    let inputs = cell
        .inputs
        .iter()
        .map(|a| views::artifact_view(a, views::api_href(a.id)))
        .collect();
    VideoLabAnswer {
        group: views::group_view(cell.group, vec![run], inputs),
        store_error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(mime: &str, format: &str) -> Clip {
        Clip {
            mime: mime.into(),
            format: format.into(),
            bytes: vec![1, 2, 3],
            fps: Some(16.0),
            frames: Some(33),
        }
    }

    #[test]
    fn a_clip_is_kept_under_a_type_the_image_server_makes_or_as_bytes() {
        for (mime, kept) in [
            ("video/webm", "video/webm"),
            ("image/webp", "image/webp"),
            ("video/x-msvideo", "video/x-msvideo"),
            ("video/mp4", "video/mp4"),
            ("text/html", "application/octet-stream"),
            ("", "application/octet-stream"),
        ] {
            assert_eq!(clip_mime(&clip(mime, "webm")), kept, "{mime}");
        }
    }

    #[test]
    fn the_answer_is_the_jobs_result_with_the_clip_named() {
        let text = text_of(&result_of(
            &clip("video/webm", "webm"),
            Some(12_237),
            artifact_ref(9),
        ));
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            v,
            serde_json::json!({
                "output_format": "webm", "mime_type": "video/webm", "fps": 16.0,
                "frame_count": 33, "job_ms": 12237, "b64_json": "lab-artifact:9",
            })
        );
        let back: VideoLabResult = serde_json::from_str(&text).unwrap();
        assert_eq!(back.frame_count, Some(33));
    }
}
