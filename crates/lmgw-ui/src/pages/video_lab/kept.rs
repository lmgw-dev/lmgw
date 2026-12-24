//! The Video lab's form and its kept groups (video-generation design §5): a
//! group's stored form and input files put back into the page ("Open in
//! form"), a preset's prompt loaded, the upload a group is made from (the
//! form as JSON, a kept file as its ref, a picked file as a part named by
//! its slot), the run, and the progress read while it is out.

use gloo_net::http::Request;
use leptos::prelude::*;
use lmgw_api_types::lab_store::LabGroupView;
use lmgw_api_types::video_lab::{
    VideoGenForm, VideoLabAnswer, VideoLabFile, VideoLabForm, VideoLabProgress,
};

use super::super::lab_frame::LabView;
use super::{Lab, Picked};
use crate::api;

/// How often the running job's progress is read.
const PROGRESS_EVERY: std::time::Duration = std::time::Duration::from_secs(1);

impl Lab {
    /// Put `f` into the form: its model (when the list has it) and every
    /// field, the LoRA rows included. The model's own defaults are not
    /// applied over it. The input files are left as they are: a preset
    /// holds none.
    pub(super) fn load_form(self, f: &VideoGenForm) {
        let form = self.form;
        let model = f.model.trim().to_string();
        let listed = self
            .models
            .with_untracked(|v| v.iter().any(|m| m.name == model));
        if listed && model != self.alias.get_untracked() {
            // The alias effect would put the row's own defaults over the
            // fields set here.
            self.loaded.set_value(Some(model.clone()));
            self.alias.set(model);
        }
        form.prompt.set(f.prompt.clone());
        form.negative_prompt.set(f.negative_prompt.clone());
        form.width.set(f.width.clone());
        form.height.set(f.height.clone());
        form.frames.set(f.frames.clone());
        form.fps.set(f.fps.clone());
        form.steps.set(f.steps.clone());
        form.cfg_scale.set(f.cfg_scale.clone());
        form.flow_shift.set(f.flow_shift.clone());
        form.seed.set(f.seed.clone());
        form.sampler.set(f.sampler.clone());
        form.scheduler.set(f.scheduler.clone());
        form.high_noise_steps.set(f.high_noise_steps.clone());
        form.output_format.set(f.output_format.clone());
        form.output_compression.set(f.output_compression.clone());
        form.extra.set(f.extra.clone());
        let rows = f
            .loras
            .iter()
            .map(|r| {
                (
                    form.next_id(),
                    r.path.clone(),
                    r.multiplier.clone(),
                    r.high_noise,
                )
            })
            .collect();
        form.loras.set(rows);
    }

    /// "Open in form": the group's stored form and its kept input files,
    /// each named by its artifact, so it goes out again without an upload.
    pub(super) fn open_in_form(self, g: &LabGroupView) {
        let stored = match serde_json::from_value::<VideoLabForm>(g.form.clone()) {
            Ok(f) => f,
            Err(e) => {
                self.toasts
                    .err(format!("This ask's form does not read: {e}"));
                return;
            }
        };
        self.load_form(&stored.form);
        let form = self.form;
        form.files.set_value(Vec::new());
        let picked = stored
            .files
            .into_iter()
            .map(|f| Picked {
                key: form.next_id(),
                slot: f.slot,
                name: f.name,
                kept: Some(f.id),
            })
            .collect();
        form.picked.set(picked);
        self.view.set(LabView::Form);
    }
}

/// The `FormData` a group is made from: the form as JSON with the kept
/// files' refs, then each picked file as a part named by its slot, in the
/// order they were chosen.
fn build_upload(
    spec: &VideoGenForm,
    picked: &[Picked],
    files: &[(u32, web_sys::File)],
) -> Result<web_sys::FormData, String> {
    let upload = web_sys::FormData::new().map_err(|_| "FormData unavailable".to_string())?;
    let lab_form = VideoLabForm {
        form: spec.clone(),
        files: picked
            .iter()
            .filter_map(|p| {
                Some(VideoLabFile {
                    slot: p.slot,
                    id: p.kept?,
                    name: p.name.clone(),
                })
            })
            .collect(),
    };
    let json = serde_json::to_string(&lab_form).map_err(|e| e.to_string())?;
    let _ = upload.append_with_str("form", &json);
    for p in picked.iter().filter(|p| p.kept.is_none()) {
        let Some((_, file)) = files.iter().find(|(k, _)| *k == p.key) else {
            return Err(format!(
                "{}: the picked file is gone; pick it again",
                p.name
            ));
        };
        let _ = upload.append_with_blob_and_filename(p.slot.as_str(), file, &p.name);
    }
    Ok(upload)
}

/// Keep the form and its files as a group (`POST /video-lab/api/groups`),
/// nothing sent yet: the group, or why not (an abort says "abort").
pub(super) async fn make_group(
    spec: &VideoGenForm,
    picked: &[Picked],
    files: &[(u32, web_sys::File)],
    signal: Option<&web_sys::AbortSignal>,
) -> Result<LabGroupView, String> {
    let upload = build_upload(spec, picked, files)?;
    let resp = Request::post("/video-lab/api/groups")
        .abort_signal(signal)
        .body(upload)
        .map_err(|e| e.to_string())?
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let resp = api::checked(resp).await.map_err(|e| refusal_text(&e))?;
    let text = resp.text().await.map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| format!("bad response body: {e}"))
}

/// A fetch the page aborted itself (Stop, or the page left).
pub(super) fn is_abort(e: &str) -> bool {
    e.to_lowercase().contains("abort")
}

/// A refusal of a call the page built itself, as the page shows it: the
/// envelope's code and message.
fn refusal_text(e: &crate::api::Error) -> String {
    match e {
        crate::api::Error::Api(err) if !err.code.is_empty() && err.code != "http_error" => {
            format!("{}: {}", err.code, err.message)
        }
        other => other.to_string(),
    }
}

/// Run kept group `id` (`POST /video-lab/api/groups/{id}/run`) and put the
/// answered group in its place. A Stop aborts the request, which cancels
/// the job: the group is read again once it is no longer in flight, and
/// has no run. A refusal or a group not kept is the group's note.
pub(super) async fn run_group(lab: Lab, id: i64, signal: Option<&web_sys::AbortSignal>) {
    let sent = Request::post(&format!("/video-lab/api/groups/{id}/run"))
        .abort_signal(signal)
        .send()
        .await;
    let resp = match sent {
        Err(e) if is_abort(&e.to_string()) => None,
        Err(e) => {
            lab.history.note(id, format!("not sent: {e}"));
            None
        }
        Ok(resp) => match crate::api::checked(resp).await {
            Ok(resp) => Some(resp),
            Err(e) => {
                let why = refusal_text(&e);
                lab.toasts.err_for("Making the clip", &why);
                lab.history.note(id, format!("refused: {why}"));
                None
            }
        },
    };
    let Some(resp) = resp else {
        // Stopped, refused or cut off: whatever the gateway kept, once it
        // is no longer in flight.
        if let Err(e) = lab.history.settle(id).await {
            lab.toasts.err_for("Loading the kept ask", e);
        }
        return;
    };
    let text = resp.text().await.unwrap_or_default();
    match serde_json::from_str::<VideoLabAnswer>(&text) {
        Ok(a) => {
            if let Some(e) = &a.store_error {
                lab.toasts.err(format!("Not kept: {e}"));
                lab.history.note(id, format!("not kept: {e}"));
            }
            let group = a.group;
            lab.history.replace(group.clone());
            // Its group is gone from the list (a Clear while it ran): the
            // clip is still the user's, so it stays on a card above the
            // history, saying why, until the next run.
            if !lab
                .history
                .groups
                .with_untracked(|v| v.iter().any(|g| g.id == id))
            {
                let why = match &a.store_error {
                    Some(e) => format!("not kept: {e}"),
                    None => "not kept: its group was deleted while the clip was made".to_string(),
                };
                lab.stray.set(Some((group, why)));
            }
        }
        Err(e) => {
            lab.toasts.err_for("Reading the answer", e);
            let _ = lab.history.settle(id).await;
        }
    }
}

/// While the page has a run out, read where its job stands once a second
/// (`GET /video-lab/api/groups/{id}/progress`) into `lab.progress`. One
/// read at a time; a read that fails says nothing (the next one will).
pub(super) fn follow_progress(lab: Lab) {
    let reading = StoredValue::new(false);
    let tick = move || {
        let Some(id) = lab.live.get_untracked() else {
            return;
        };
        if reading.get_value() {
            return;
        }
        reading.set_value(true);
        lab.scope.spawn(async move {
            let read =
                super::lab_get::<VideoLabProgress>(&format!("/video-lab/api/groups/{id}/progress"))
                    .await;
            reading.try_set_value(false);
            // Only the group still out: an answer may have landed meanwhile.
            if let (Ok(p), Some(now)) = (read, lab.live.try_get_untracked().flatten()) {
                if now == id && p.running {
                    lab.progress.set(p.progress);
                }
            }
        });
    };
    if let Ok(h) = set_interval_with_handle(tick, PROGRESS_EVERY) {
        on_cleanup(move || h.clear());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stop_is_told_from_a_refusal() {
        assert!(is_abort("AbortError: The user aborted a request."));
        assert!(is_abort("signal is aborted without reason"));
        assert!(!is_abort("video_lab_form: A prompt is needed"));
    }
}
