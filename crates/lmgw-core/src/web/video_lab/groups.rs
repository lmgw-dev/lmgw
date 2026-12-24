//! `POST /video-lab/api/groups` (video-generation design §5): the page's
//! form and its input files, kept as a group of one cell before anything is
//! sent. The upload is multipart: `form` (the [`VideoLabForm`] as JSON) and
//! one file part per input, named by the slot it fills (`init_image`,
//! `end_image`, `ref_images`, `control_frames`, `ref_audios`; a list slot's
//! part repeats, in order).
//!
//! The form may name kept files instead (`files`: `{slot, id, name}`), so a
//! re-opened group or a kept picture sent to a slot goes out again without
//! the page uploading it. A single slot holds one file, an uploaded part
//! standing in for a ref; a list slot holds its refs in the form's order,
//! then its uploaded parts in the upload's. A file, uploaded or kept, must
//! be of its slot's kind: a picture, or audio for `ref_audios`.

use axum::extract::{Multipart, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use lmgw_api_types::lab_store::{artifact_ref, LabCell, LabKind};
use lmgw_api_types::video_lab::{
    VideoInputs, VideoLabFile, VideoLabForm, VideoSlot, GENERATE_VARIANT,
};

use super::kept::{refused, store_failed};
use crate::labs::artifacts;
use crate::labs::record::{self, NewArtifact, NewGroup, RecordError};
use crate::state::SharedState;
use crate::store;

/// A form that does not describe a request: a missing prompt, a frame count
/// that is not a number, two start images. 400, in the gateway's envelope,
/// because it never left the browser.
fn bad_form(message: String) -> Response {
    refused(StatusCode::BAD_REQUEST, "video_lab_form", message)
}

/// One uploaded file part.
struct Upload {
    slot: VideoSlot,
    filename: String,
    content_type: Option<String>,
    bytes: axum::body::Bytes,
}

/// A slot's file is of its kind: a picture, or audio for `ref_audios`.
/// `named` is the file in the refusal, `mime` its type as the store keeps
/// it (sniffed from its bytes, the declared type where they are of no kind
/// lmgw recognises).
fn of_slots_kind(slot: VideoSlot, named: &str, mime: &str) -> Result<(), Response> {
    let (kind, wanted) = match slot.audio() {
        true => ("audio/", "audio"),
        false => ("image/", "a picture"),
    };
    if mime.starts_with(kind) {
        return Ok(());
    }
    Err(bad_form(format!(
        "{}: {named} is {mime}, not {wanted}",
        slot.as_str()
    )))
}

/// The kept file `r` as a group's input, checked to be of its slot's kind.
async fn kept_input(state: &SharedState, r: &VideoLabFile) -> Result<VideoLabFile, Response> {
    let what = r.slot.as_str();
    let row = match store::lab_artifact(&state.db, r.id).await {
        Ok(Some(row)) => row,
        Ok(None) => {
            return Err(bad_form(format!(
                "{what}: {} names no artifact the store keeps; pick the file again",
                artifact_ref(r.id)
            )))
        }
        Err(e) => return Err(store_failed("reading the kept file", e)),
    };
    of_slots_kind(r.slot, &artifact_ref(r.id), &row.mime)?;
    // The kept file's own name: the page's label for it is not sent.
    Ok(VideoLabFile {
        slot: r.slot,
        id: 0,
        name: row.name,
    })
}

/// The group's inputs in the order they are sent: slot by slot, a single
/// slot's one file, a list slot's refs then its uploads (module doc). Each
/// with the form's entry for it, its id set once the store has given one.
async fn inputs_of(
    state: &SharedState,
    refs: &[VideoLabFile],
    mut uploads: Vec<Upload>,
) -> Result<Vec<(NewArtifact, VideoLabFile)>, Response> {
    let mut out = Vec::new();
    for slot in VideoSlot::ALL {
        let mut uploaded = Vec::new();
        let mut rest = Vec::new();
        for u in uploads {
            match u.slot == slot {
                true => uploaded.push(u),
                false => rest.push(u),
            }
        }
        uploads = rest;
        let kept: Vec<&VideoLabFile> = refs.iter().filter(|r| r.slot == slot).collect();
        if !slot.many() && (uploaded.len() > 1 || (uploaded.is_empty() && kept.len() > 1)) {
            return Err(bad_form(format!(
                "{}: one file, not {}",
                slot.as_str(),
                uploaded.len().max(kept.len())
            )));
        }
        // An upload of a single slot stands in for its ref.
        if slot.many() || uploaded.is_empty() {
            for r in kept {
                let named = kept_input(state, r).await?;
                out.push((NewArtifact::Existing { id: r.id }, named));
            }
        }
        for u in uploaded {
            // The rule a kept file is held to, so a group made from an
            // upload can be opened and run again from its kept file.
            let mime = artifacts::mime_of(u.bytes.clone(), u.content_type.as_deref()).await;
            of_slots_kind(slot, &u.filename, &mime)?;
            let named = VideoLabFile {
                slot,
                id: 0,
                name: u.filename.clone(),
            };
            out.push((
                NewArtifact::Bytes {
                    name: u.filename,
                    bytes: u.bytes,
                    declared_mime: u.content_type,
                    data_url_head: None,
                },
                named,
            ));
        }
    }
    Ok(out)
}

/// `POST /video-lab/api/groups` — see the module doc. Nothing is sent:
/// `/groups/{id}/run` runs it.
pub async fn create(State(state): State<SharedState>, mut mp: Multipart) -> Response {
    let mut form: Option<VideoLabForm> = None;
    let mut uploads: Vec<Upload> = Vec::new();
    loop {
        let field = match mp.next_field().await {
            Ok(Some(f)) => f,
            Ok(None) => break,
            Err(e) => return bad_form(format!("invalid multipart body: {e}")),
        };
        let name = field.name().unwrap_or_default().to_string();
        // Dispatched on the field name, never on whether a filename could
        // be parsed out of the header (the Image lab's edit upload has the
        // case that taught this).
        if name == "form" {
            let text = match field.text().await {
                Ok(t) => t,
                Err(e) => return bad_form(format!("reading the form field: {e}")),
            };
            match serde_json::from_str(&text) {
                Ok(f) => form = Some(f),
                Err(e) => return bad_form(format!("the form field is not valid JSON: {e}")),
            }
            continue;
        }
        let Some(slot) = VideoSlot::parse(&name) else {
            continue;
        };
        let filename = field
            .file_name()
            .map(String::from)
            .unwrap_or_else(|| name.clone());
        let content_type = field.content_type().map(String::from);
        match field.bytes().await {
            Ok(bytes) => uploads.push(Upload {
                slot,
                filename,
                content_type,
                bytes,
            }),
            Err(e) => return bad_form(format!("reading upload: {e}")),
        }
    }
    let Some(form) = form else {
        return bad_form("no `form` field in the upload".into());
    };
    // The form must build its body before anything is kept: the files do
    // not change whether it does.
    if let Err(e) = form.form.native_body(&VideoInputs::default()) {
        return bad_form(e);
    }
    let inputs = match inputs_of(&state, &form.files, uploads).await {
        Ok(i) => i,
        Err(r) => return r,
    };
    let (artifacts, mut files): (Vec<NewArtifact>, Vec<VideoLabFile>) = inputs.into_iter().unzip();
    let plan = vec![LabCell {
        model: form.form.model.trim().to_string(),
        variant: GENERATE_VARIANT.into(),
    }];
    let title = form.form.title();
    let gen_form = form.form;
    let recorded = record::group(
        &state.db,
        &state.data_dir,
        NewGroup {
            lab: LabKind::Video,
            title,
            plan,
            inputs: artifacts,
        },
        move |ids| {
            if ids.len() != files.len() {
                return Err("An input file has no row".to_string());
            }
            for (f, id) in files.iter_mut().zip(ids) {
                f.id = *id;
            }
            let stored = VideoLabForm {
                form: gen_form,
                files,
            };
            let text = serde_json::to_string(&stored).map_err(|e| e.to_string())?;
            Ok((text, None))
        },
    )
    .await;
    let id = match recorded {
        Ok((id, _)) => id,
        Err(RecordError::Refused(m)) => return bad_form(m),
        Err(RecordError::Taken(m) | RecordError::Failed(m)) => {
            return store_failed("keeping the group", m)
        }
    };
    match super::super::labs_store::groups::one(&state, LabKind::Video, id).await {
        Ok(Some(g)) => Json(g).into_response(),
        Ok(None) => store_failed("reading the group back", format!("group {id} is gone")),
        Err(_) => store_failed("reading the group back", format!("group {id} did not read")),
    }
}
