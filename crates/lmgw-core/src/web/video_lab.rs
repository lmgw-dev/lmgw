//! Video lab: the playground for the video pipelines of stable-diffusion.cpp
//! (video-generation design §5), the Image lab's sibling. The model picker,
//! the form and the kept history are the SPA's Video lab page; this module
//! is its server (`/video-lab/api/*`).
//!
//! No `/v1` route serves video, so there is no handler to dispatch through:
//! a clip is made **in process** by [`crate::proxy::image_call::video`], the
//! same call the image class's load test makes — the key policy, the GPU
//! hold, the route check, admission, a job on the row's image server
//! (`POST /sdcpp/v1/vid_gen`) followed to its end, and one `class = image`
//! log row. What the page exercises is therefore the gateway's own path to a
//! video row, with the request built by the function the page previews it
//! with (`VideoGenForm::native_body`, in `lmgw-api-types`).
//!
//! Every clip is kept in the lab store, as the other labs' answers are: the
//! page makes a group of one cell from its form and input files first
//! (`/video-lab/api/groups`), then runs it (`/groups/{id}/run`), and the run
//! is the job's answer with the clip an output artifact. While the job
//! runs, the page reads where it stands (`/groups/{id}/progress`). A run the
//! page stops before the job ended is dropped with its handler: the job is
//! cancelled by the rule a stopped image job is
//! (`proxy::image_call::cancel`), and the group has no run.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use lmgw_api_types::video_lab::{VideoLabModel, VideoLabModels, VideoLabProgress};

use crate::capabilities::exposed::exposed_entries;
use crate::state::SharedState;

/// `POST /video-lab/api/groups`: the form and its input files kept as a
/// group.
mod groups;
/// Recording a job's answer as the group's run, and the lab's refusals.
mod kept;
/// `POST /video-lab/api/groups/{id}/run`: the group's one cell, run.
mod run;

pub use groups::create;
pub use run::run;

/// `GET /video-lab/api/models` — every enabled image row whose `modes` name
/// `vid_gen`, with what the form needs to shape itself: the flags its
/// container is started with (the form's defaults; the lab invents none),
/// the roles of the files it names, its container's state and, once that
/// container has been probed, what the loaded pipeline reports for video
/// (its inputs, formats, samplers and limits).
///
/// The rows arrive from [`exposed_entries`], the join `/v1/models`
/// publishes, so a row's notes here are the ones it publishes there.
pub async fn list_models(State(state): State<SharedState>) -> Response {
    let snap = state.snapshot();
    let runtime: Vec<_> = state
        .runtime()
        .list()
        .into_iter()
        .filter(|v| v.class == crate::runtime::Class::Image)
        .collect();

    let mut models: Vec<VideoLabModel<crate::runtime::image::ImageCapabilities>> = Vec::new();
    for e in exposed_entries(&state).await {
        let Some(row) = snap
            .enabled_image_models()
            .find(|m| snap.image_public_name(&m.model_id) == e.name)
        else {
            continue;
        };
        if !row.makes_video() {
            continue;
        }
        let rt = runtime.iter().find(|r| r.model_id == row.model_id);
        models.push(VideoLabModel {
            model_id: row.model_id.clone(),
            task: e
                .capabilities
                .as_ref()
                .map(|c| c.task.clone())
                .unwrap_or_default(),
            modes: row.modes(),
            args: row.args.clone(),
            files: row.files.keys().cloned().collect(),
            notes: e.notes,
            state: rt.map(|r| r.state.as_str().to_string()),
            warnings: rt.map(|r| r.warnings.clone()).unwrap_or_default(),
            image_capabilities: rt.and_then(|r| r.image_capabilities.clone()),
            name: e.name,
        });
    }
    Json(VideoLabModels {
        models,
        models_dir: snap.settings.image.models_dir.clone(),
        hold: snap.settings.hold.active,
        timeout_seconds: snap.settings.image.request_timeout_seconds,
    })
    .into_response()
}

/// `GET /video-lab/api/groups/{id}/progress` — where the group's job
/// stands: whether its run is out, and the latest report of it (the stage of
/// bringing the model in, the queue place, the steps, the image server's
/// own stage word and the latest preview frame). A group that is not
/// running answers `running: false` and no report, whether it has its run,
/// was stopped, or does not exist: the history says which.
pub async fn progress(State(state): State<SharedState>, Path(id): Path<String>) -> Response {
    let Ok(id) = id.parse::<i64>() else {
        return kept::refused(
            StatusCode::BAD_REQUEST,
            "bad_request",
            format!("'{id}' is not a group id"),
        );
    };
    let (running, progress) = state.lab_progress.of(id);
    Json(VideoLabProgress { running, progress }).into_response()
}
