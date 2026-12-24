//! `POST /video-lab/api/groups/{id}/run` (video-generation design §5): the
//! group's one cell, claimed, its `vid_gen` body built from the stored form
//! with the kept input files as `data:` URLs, and handed to the gateway's
//! video call in process. The job's answer is kept as the run
//! ([`super::kept`]): 200 with the group whatever came of the job
//! (labs-store Decision 20).
//!
//! While the call runs its reports are the group's progress
//! (`state.lab_progress`, read on `/groups/{id}/progress`). A request the
//! page stops (or whose page goes away) before the job ended is dropped
//! with this handler, and the call with it: its job is cancelled by its
//! guard, and the group has no run.

use std::time::Instant;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use lmgw_api_types::lab_store::{artifact_ref, LabKind};
use lmgw_api_types::video_lab::{VideoInputs, VideoLabForm};

use super::kept::{self, refused, store_failed, Cell};
use crate::config::Route;
use crate::erased::Erased;
use crate::ingress::ClientProto;
use crate::labs::progress::Reporting;
use crate::labs::{artifacts, views};
use crate::proxy::image_call::video::{self, VideoCall};
use crate::proxy::image_call::{Follows, Hooks, MediaProgress};
use crate::proxy::RequestCtx;
use crate::state::SharedState;
use crate::store::{self, LabArtifactRow};

fn no_group(id: i64) -> Response {
    refused(
        StatusCode::NOT_FOUND,
        "not_found",
        format!("the video lab has no group {id}"),
    )
}

/// The stored form or one of its files no longer builds a request: the
/// lab's 500, nothing sent.
fn unbuilt(id: i64, e: impl std::fmt::Display) -> Response {
    refused(
        StatusCode::INTERNAL_SERVER_ERROR,
        "cell_unbuilt",
        format!("group {id} could not be built into a request: {e}"),
    )
}

/// The 409 of a cell answered or being answered.
fn answered(id: i64) -> Response {
    refused(
        StatusCode::CONFLICT,
        "cell_answered",
        format!("group {id} has its run or is being answered; a re-ask is a new group"),
    )
}

/// The lab's side of a running call: no claim to let go, its reports kept
/// as the group's latest, previews followed.
struct LabHooks<'a> {
    group: i64,
    reporting: &'a Reporting,
    started: Instant,
}

impl Hooks for LabHooks<'_> {
    fn before_admit<'a>(&'a self, _route: &'a Route) -> Erased<'a, ()> {
        Box::pin(async {})
    }

    fn progress(&self, p: &MediaProgress) {
        self.reporting
            .set(super::super::chat_media::progress::frame(
                &self.group.to_string(),
                p,
                self.started.elapsed().as_millis() as u64,
            ));
    }

    fn follows(&self) -> Follows {
        Follows::Previews
    }
}

/// The body's inputs twice over, from the stored form's files: as the
/// `data:` URLs the image server is sent, and as the `lab-artifact:<id>`
/// refs the run keeps in their place.
async fn inputs_of(
    state: &SharedState,
    form: &VideoLabForm,
    kept_inputs: &[LabArtifactRow],
) -> Result<(VideoInputs, VideoInputs), Response> {
    let mut sent = VideoInputs::default();
    let mut refs = VideoInputs::default();
    for f in &form.files {
        let Some(row) = kept_inputs.iter().find(|a| a.id == f.id) else {
            return Err(refused(
                StatusCode::INTERNAL_SERVER_ERROR,
                "cell_unbuilt",
                format!(
                    "{}: {} is not one of the group's inputs",
                    f.slot.as_str(),
                    artifact_ref(f.id)
                ),
            ));
        };
        let bytes = artifacts::read(&state.data_dir, &row.sha256)
            .await
            .map_err(|e| refused(StatusCode::NOT_FOUND, "file_missing", e))?;
        sent.put(f.slot, artifacts::data_url_again(None, &row.mime, &bytes));
        refs.put(f.slot, artifact_ref(f.id));
    }
    Ok((sent, refs))
}

/// `POST /video-lab/api/groups/{id}/run` — see the module doc.
pub async fn run(State(state): State<SharedState>, Path(id): Path<String>) -> Response {
    let Ok(id) = id.parse::<i64>() else {
        return refused(
            StatusCode::BAD_REQUEST,
            "bad_request",
            format!("'{id}' is not a group id"),
        );
    };
    let g = match store::lab_group(&state.db, LabKind::Video, id).await {
        Ok(Some(g)) => g,
        Ok(None) => return no_group(id),
        Err(e) => return store_failed("reading the group", e),
    };
    let Some(cell) = views::plan_of(&g).into_iter().next() else {
        return no_group(id);
    };
    // Held until the run is recorded, or the request is dropped first.
    let Some(claim) = state.lab_cells.claim(id, 0) else {
        return answered(id);
    };
    match store::lab_run_exists(&state.db, id, 0, false).await {
        Ok(false) => {}
        Ok(true) => return answered(id),
        Err(e) => return store_failed("reading the group's run", e),
    }
    let inputs: Vec<LabArtifactRow> = match store::lab_artifacts_of(&state.db, &[id]).await {
        Ok(rows) => rows.into_iter().filter(|a| a.run_id.is_none()).collect(),
        Err(e) => return store_failed("reading the group's files", e),
    };
    let form: VideoLabForm = match serde_json::from_str(&g.form) {
        Ok(f) => f,
        Err(e) => return unbuilt(id, format!("the stored form does not read: {e}")),
    };
    let (sent, refs) = match inputs_of(&state, &form, &inputs).await {
        Ok(both) => both,
        Err(r) => return r,
    };
    let body = match form.form.native_body(&sent) {
        Ok(b) => b,
        Err(e) => return unbuilt(id, e),
    };
    drop(sent);
    // The same form with the refs where the files went: what the run keeps.
    let kept_body = match form.form.native_body(&refs) {
        Ok(b) => b,
        Err(e) => return unbuilt(id, e),
    };
    let model = cell.model.clone();
    let cell = Cell {
        group: g,
        inputs,
        model: model.clone(),
        request: kept_body,
        stem: super::super::image_lab::model_stem(&model),
    };

    let started = Instant::now();
    let reporting = state.lab_progress.begin(id);
    let hooks = LabHooks {
        group: id,
        reporting: &reporting,
        started,
    };
    let added = video::Added::default();
    let call = VideoCall {
        alias: &model,
        body,
        added: added.clone(),
    };
    let result = video::run(
        &state,
        &RequestCtx::default(),
        ClientProto::OpenaiChat,
        call,
        &hooks,
        None,
    )
    .await;
    // The job is over: the group is no longer running, before its run is
    // being kept.
    drop(reporting);
    let added = std::mem::take(&mut *added.lock().unwrap_or_else(|e| e.into_inner()));
    kept::answer(&state, cell, result, added, started, claim).await
}
