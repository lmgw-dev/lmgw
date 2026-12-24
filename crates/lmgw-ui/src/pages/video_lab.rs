//! Video lab — the Image lab's sibling for the video pipelines of
//! stable-diffusion.cpp (video-generation design §5): pick a model that
//! makes video, fill the form its pipeline understands, run it, watch the
//! clip.
//!
//! No `/v1` route serves video, so the lab's server (`/video-lab/api/*`)
//! makes the clip in process: the key policy, the GPU hold, admission, a job
//! on the row's image server (`POST /sdcpp/v1/vid_gen`) followed to its
//! end, and the `class = image` log row. A clip takes minutes, so the page
//! reads where the job stands while its run is out
//! (`/groups/{id}/progress`): the stage of bringing the model in, the queue
//! place, the steps, the image server's own stage word and its latest
//! preview frame.
//!
//! The request document is built by
//! [`lmgw_api_types::video_lab::VideoGenForm::native_body`], the function
//! the server builds the job's body with, so the "Request" panel shows what
//! will be sent (a file as its name, where the server sends its bytes).
//!
//! Every clip is kept on the server (labs-store design §5), as the Image
//! lab's pictures are: the page keeps the form and its input files as a
//! group first (`/video-lab/api/groups`), puts it in front of the history
//! in flight, then runs it (`/groups/{id}/run`) and puts the answered group
//! in its place. A Stop aborts the run's request, which cancels the job; the
//! group then has no run. A group goes back into the form ("Open in form",
//! its kept input files with it), and the form's prompt and settings can be
//! saved as named presets.

use gloo_net::http::Request;
use leptos::prelude::*;
use leptos_router::components::A;
use lmgw_api_types::chat_media::ToolProgressFrame;
use lmgw_api_types::lab_store::{LabGroupView, LabKind, LabPresetBody, LabPresetKind};
use lmgw_api_types::video_lab::{
    VideoGenForm, VideoInputs, VideoLabModel, VideoLabModels, VideoLoraRow, VideoSlot,
    VID_GEN_ENDPOINT,
};
use lmgw_api_types::ImageCapabilities;
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::lab_frame::{on_reconnect, Check, FactsMenu, LabFrame, LabView};
use super::lab_history::{ExportMenu, HistoryList, LabHistory};
use super::lab_presets::PresetsMenu;
use super::lab_rows::{FilePick, PromptField};
use crate::catalog::CatalogEntry;
use crate::scope::Scope;
use crate::widgets::model_picker::ListStatus;
use crate::widgets::{
    ActionRow, ComboRow, EntryRow, Explain, Ico, Icon, InfoRow, LoadError, ModelPicker, PrefGroup,
    Select, StackRow,
};

/// A kept clip's card.
mod card;
/// The form and the kept groups: Open in form, presets, the upload, the
/// run and its progress.
mod kept;

use card::{StrayCard, VideoCard};

/// The mode a row's clip settings are read under in its capabilities.
const VID_GEN: &str = "vid_gen";

type LabModel = VideoLabModel;

async fn lab_get<T: DeserializeOwned>(url: &str) -> Result<T, String> {
    let resp = Request::get(url)
        .send()
        .await
        .map_err(super::lab_rows::unanswered)?;
    let resp = crate::api::checked(resp).await.map_err(|e| e.to_string())?;
    let text = resp.text().await.map_err(super::lab_rows::unanswered)?;
    serde_json::from_str(&text).map_err(|e| format!("bad response body: {e}"))
}

fn now_hms() -> String {
    let d = js_sys::Date::new_0();
    format!(
        "{:02}:{:02}:{:02}",
        d.get_hours(),
        d.get_minutes(),
        d.get_seconds()
    )
}

// ---------------------------------------------------------------------------
// Page state (Copy bundles of signals, as the Image lab's)
// ---------------------------------------------------------------------------

/// One input file of the form: picked from disk (its `File` is in
/// [`Form::files`] under `key`) or kept in the lab store (`kept`).
#[derive(Clone, Debug, PartialEq)]
struct Picked {
    key: u32,
    slot: VideoSlot,
    name: String,
    /// The kept file's artifact id: sent by its ref, without an upload.
    kept: Option<i64>,
}

/// A LoRA row of the form, `(id, path, multiplier, high_noise)`: a plain
/// tuple, so a keyed `<For>` leaves a row's inputs alone while it is being
/// typed in.
type LoraRow = (u32, String, String, bool);

#[derive(Clone, Copy)]
struct Form {
    prompt: RwSignal<String>,
    negative_prompt: RwSignal<String>,
    width: RwSignal<String>,
    height: RwSignal<String>,
    frames: RwSignal<String>,
    fps: RwSignal<String>,
    steps: RwSignal<String>,
    cfg_scale: RwSignal<String>,
    flow_shift: RwSignal<String>,
    seed: RwSignal<String>,
    sampler: RwSignal<String>,
    scheduler: RwSignal<String>,
    high_noise_steps: RwSignal<String>,
    output_format: RwSignal<String>,
    output_compression: RwSignal<String>,
    loras: RwSignal<Vec<LoraRow>>,
    extra: RwSignal<String>,
    /// The input files, in the order they were chosen.
    picked: RwSignal<Vec<Picked>>,
    /// The picked files' handles, by [`Picked::key`].
    files: StoredValue<Vec<(u32, web_sys::File)>>,
    /// The next id of a LoRA row or a picked file.
    next: RwSignal<u32>,
}

impl Form {
    fn new() -> Self {
        let text = || RwSignal::new(String::new());
        Self {
            prompt: text(),
            negative_prompt: text(),
            width: text(),
            height: text(),
            frames: text(),
            fps: text(),
            steps: text(),
            cfg_scale: text(),
            flow_shift: text(),
            seed: text(),
            sampler: text(),
            scheduler: text(),
            high_noise_steps: text(),
            output_format: text(),
            output_compression: text(),
            loras: RwSignal::new(Vec::new()),
            extra: text(),
            picked: RwSignal::new(Vec::new()),
            files: StoredValue::new(Vec::new()),
            next: RwSignal::new(1),
        }
    }

    fn next_id(self) -> u32 {
        let id = self.next.get_untracked();
        self.next.set(id + 1);
        id
    }

    /// Empty `slot`.
    fn clear_slot(self, slot: VideoSlot) {
        let gone: Vec<u32> = self
            .picked
            .with_untracked(|v| v.iter().filter(|p| p.slot == slot).map(|p| p.key).collect());
        self.files
            .update_value(|f| f.retain(|(k, _)| !gone.contains(k)));
        self.picked.update(|v| v.retain(|p| p.slot != slot));
    }

    /// Put the files of a file dialog into `slot`: a single slot holds the
    /// one picked, a list slot gets them added.
    fn pick(self, slot: VideoSlot, chosen: Vec<web_sys::File>) {
        if chosen.is_empty() {
            return;
        }
        if !slot.many() {
            self.clear_slot(slot);
        }
        for file in chosen
            .into_iter()
            .take(if slot.many() { usize::MAX } else { 1 })
        {
            let key = self.next_id();
            let name = file.name();
            self.files.update_value(|f| f.push((key, file)));
            self.picked.update(|v| {
                v.push(Picked {
                    key,
                    slot,
                    name,
                    kept: None,
                })
            });
        }
    }
}

#[derive(Clone, Copy)]
struct Lab {
    models: RwSignal<Vec<LabModel>>,
    models_dir: RwSignal<String>,
    hold: RwSignal<bool>,
    /// The class's ceiling for one clip, seconds (0 = none).
    timeout_seconds: RwSignal<u64>,
    alias: RwSignal<String>,
    form: Form,
    list: RwSignal<ListStatus>,
    running: RwSignal<bool>,
    /// The request being kept as a group: model and start time, for the
    /// card it has until the group is made.
    pending: RwSignal<Option<(String, String)>>,
    /// The group whose request this page has out: its card is the live one.
    live: RwSignal<Option<i64>>,
    /// Where the live group's job stands, as last read.
    progress: RwSignal<Option<ToolProgressFrame>>,
    /// An answer whose group is no longer in the history, with why.
    stray: RwSignal<Option<(LabGroupView, String)>>,
    history: LabHistory,
    /// A model "Open in form" or a preset just picked: its row's own
    /// defaults are not put over the fields loaded with it.
    loaded: StoredValue<Option<String>>,
    view: RwSignal<LabView>,
    aborter: StoredValue<Option<web_sys::AbortController>>,
    scope: Scope,
    toasts: crate::widgets::Toasts,
}

impl Lab {
    /// Stop the request out: its fetch is aborted, which cancels the job.
    fn stop(self) {
        if let Some(a) = self.aborter.get_value() {
            a.abort();
        }
    }

    fn model(&self) -> Option<LabModel> {
        let alias = self.alias.get();
        self.models.get().into_iter().find(|m| m.name == alias)
    }

    /// The chosen model's runtime row in the live frame, when it has one.
    fn live_row(&self) -> Option<Option<lmgw_api_types::RuntimeStatus>> {
        let model_id = self.model()?.model_id;
        let rows = crate::live::use_live().runtime.get()?;
        Some(
            rows.into_iter()
                .find(|r| r.class == "image" && r.model_id == model_id),
        )
    }

    /// What the chosen model's container reports about its pipeline, the
    /// live frame before the list's snapshot (the Image lab's rule).
    fn caps(&self) -> Option<ImageCapabilities> {
        match self.live_row() {
            Some(Some(r)) => r.image_capabilities,
            _ => self.model()?.image_capabilities,
        }
    }

    /// Container state for the chosen model, live frame first.
    fn state(&self) -> Option<String> {
        match self.live_row() {
            Some(row) => row.map(|r| r.state),
            None => self.model()?.state,
        }
    }

    /// The download the selected model's start waits for, while it has no
    /// container.
    fn download(&self) -> Option<crate::gpu_download::Dl> {
        if self.state().is_some() {
            return None;
        }
        let model_id = self.model()?.model_id;
        crate::live::use_live().vram.with(|v| {
            v.as_ref()
                .and_then(|v| crate::gpu_download::for_model(v, "image", &model_id))
        })
    }

    fn warnings(&self) -> Vec<String> {
        match self.live_row() {
            Some(Some(r)) => r.warnings,
            _ => self.model().map(|m| m.warnings).unwrap_or_default(),
        }
    }

    /// The form as the server will read it.
    fn spec(&self) -> VideoGenForm {
        let f = self.form;
        VideoGenForm {
            model: self.alias.get(),
            prompt: f.prompt.get(),
            negative_prompt: f.negative_prompt.get(),
            width: f.width.get(),
            height: f.height.get(),
            frames: f.frames.get(),
            fps: f.fps.get(),
            steps: f.steps.get(),
            cfg_scale: f.cfg_scale.get(),
            flow_shift: f.flow_shift.get(),
            seed: f.seed.get(),
            sampler: f.sampler.get(),
            scheduler: f.scheduler.get(),
            high_noise_steps: f.high_noise_steps.get(),
            output_format: f.output_format.get(),
            output_compression: f.output_compression.get(),
            loras: f
                .loras
                .get()
                .into_iter()
                .map(|(_, path, multiplier, high_noise)| VideoLoraRow {
                    path,
                    multiplier,
                    high_noise,
                })
                .collect(),
            extra: f.extra.get(),
        }
    }

    /// The form's files as the request panel names them: the order the
    /// server sends them in (a list slot's kept files before its uploads).
    fn named_inputs(&self) -> VideoInputs {
        let mut inputs = VideoInputs::default();
        let picked = self.form.picked.get();
        for kept in [true, false] {
            for p in picked.iter().filter(|p| p.kept.is_some() == kept) {
                inputs.put(p.slot, file_label(p));
            }
        }
        inputs
    }

    /// The action bar's line: what a run would call, or what is missing.
    fn check(&self) -> Check {
        if self.models.with(Vec::is_empty) {
            return Check::Needs(match self.list.get() {
                ListStatus::Loading => "Loading the models that make video…".into(),
                _ => "No model here makes video".into(),
            });
        }
        if let Err(e) = self.spec().native_body(&VideoInputs::default()) {
            return if e.ends_with("is needed") {
                Check::Needs(e)
            } else {
                Check::Invalid(e)
            };
        }
        let mut line = VID_GEN_ENDPOINT.to_string();
        if self.hold.get() {
            line.push_str(" · GPU held: it refuses until the hold is released");
        } else if self.state().as_deref() != Some("ready") {
            line.push_str(" · the first run starts the pipeline");
        }
        Check::Ready(line)
    }

    /// The outgoing document, built by the function the server builds it
    /// with; a file stands as its name.
    fn preview(&self) -> String {
        match self.spec().native_body(&self.named_inputs()) {
            Ok(body) => serde_json::to_string_pretty(&Value::Object(body)).unwrap_or_default(),
            Err(e) => format!("⚠ {e}"),
        }
    }
}

/// A form file as the request panel names it.
fn file_label(p: &Picked) -> String {
    match p.kept {
        Some(id) => format!("{} (kept, lab-artifact:{id})", p.name),
        None => format!("{} (uploaded)", p.name),
    }
}

/// A row's `args` value as text: a number or a string; a switch has no
/// value to prefill with.
fn arg_text(args: &serde_json::Map<String, Value>, key: &str) -> String {
    match args.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

/// How long a clip of `frames` at `fps` plays, in words; empty unless both
/// read as numbers.
fn length_note(frames: &str, fps: &str) -> String {
    match (frames.trim().parse::<f64>(), fps.trim().parse::<f64>()) {
        (Ok(n), Ok(rate)) if n > 0.0 && rate > 0.0 => format!("{:.1} s of video", n / rate),
        _ => String::new(),
    }
}

/// A concrete, reusable seed (the Image lab's bound: sd-server's `seed` is
/// a C `int`).
fn random_seed() -> i64 {
    (js_sys::Math::random() * f64::from(i32::MAX)) as i64
}

/// `(value, label)` options with the "say nothing" entry in front.
fn with_default(values: Vec<String>) -> Vec<(String, String)> {
    std::iter::once((String::new(), "(server default)".to_string()))
        .chain(values.into_iter().map(|v| (v.clone(), v)))
        .collect()
}

// ---------------------------------------------------------------------------
// The page
// ---------------------------------------------------------------------------

#[component]
pub fn VideoLab() -> impl IntoView {
    let scope = Scope::new();
    let lab = Lab {
        models: RwSignal::new(Vec::new()),
        models_dir: RwSignal::new(String::new()),
        hold: RwSignal::new(false),
        timeout_seconds: RwSignal::new(0),
        alias: RwSignal::new(String::new()),
        form: Form::new(),
        list: RwSignal::new(ListStatus::Loading),
        running: RwSignal::new(false),
        pending: RwSignal::new(None),
        live: RwSignal::new(None),
        progress: RwSignal::new(None),
        stray: RwSignal::new(None),
        history: LabHistory::new(LabKind::Video, scope),
        loaded: StoredValue::new(None),
        view: RwSignal::new(LabView::Form),
        aborter: StoredValue::new(None),
        toasts: crate::widgets::use_toasts(),
        scope,
    };
    let download = Memo::new(move |_| lab.download());
    let downloading = Memo::new(move |_| download.with(Option::is_some));

    let load_models = move || {
        lab.scope.spawn(async move {
            match lab_get::<VideoLabModels>("/video-lab/api/models").await {
                Ok(m) => {
                    lab.models_dir.set(m.models_dir);
                    lab.hold.set(m.hold);
                    lab.timeout_seconds.set(m.timeout_seconds);
                    let first = m.models.first().map(|f| f.name.clone());
                    lab.models.set(m.models);
                    lab.list.set(ListStatus::Ready);
                    if lab.alias.get_untracked().is_empty() {
                        if let Some(alias) = first {
                            lab.alias.set(alias);
                        }
                    }
                }
                Err(e) => {
                    lab.models.set(Vec::new());
                    lab.list.set(ListStatus::Failed(e));
                }
            }
        });
    };
    load_models();
    on_reconnect(load_models);

    // Model change → adopt the defaults its row carries: the flags its
    // container is started with, and nothing else (the Image lab's rule).
    Effect::new(move |prev: Option<String>| {
        let alias = lab.alias.get();
        if prev.as_deref() == Some(alias.as_str()) {
            return alias;
        }
        let Some(m) = lab
            .models
            .get_untracked()
            .into_iter()
            .find(|m| m.name == alias)
        else {
            return alias;
        };
        // Loaded with its fields: the row's defaults stay out of them.
        if lab
            .loaded
            .try_update_value(Option::take)
            .flatten()
            .as_deref()
            == Some(alias.as_str())
        {
            return alias;
        }
        let f = lab.form;
        f.width.set(arg_text(&m.args, "width"));
        f.height.set(arg_text(&m.args, "height"));
        f.frames.set(arg_text(&m.args, "video_frames"));
        f.fps.set(arg_text(&m.args, "fps"));
        f.steps.set(arg_text(&m.args, "steps"));
        f.cfg_scale.set(arg_text(&m.args, "cfg_scale"));
        f.flow_shift.set(arg_text(&m.args, "flow_shift"));
        f.sampler.set(arg_text(&m.args, "sampling_method"));
        f.scheduler.set(arg_text(&m.args, "scheduler"));
        alias
    });

    let stop = move || lab.stop();

    let run = move || {
        if lab.running.get_untracked() {
            return;
        }
        let spec = untrack(|| lab.spec());
        if let Err(e) = spec.native_body(&VideoInputs::default()) {
            lab.toasts.err(e);
            return;
        }
        let picked = lab.form.picked.get_untracked();
        let files = lab.form.files.get_value();
        lab.view.set(LabView::Results);
        lab.stray.set(None);
        lab.progress.set(None);
        lab.running.set(true);
        lab.pending
            .set(Some((spec.model.trim().to_string(), now_hms())));
        let ctrl = web_sys::AbortController::new().ok();
        let signal = ctrl.as_ref().map(|c| c.signal());
        lab.aborter.set_value(ctrl);
        // A run the lab was left during ends with it: its job is cancelled.
        lab.scope.spawn(async move {
            match kept::make_group(&spec, &picked, &files, signal.as_ref()).await {
                Ok(g) => {
                    let id = g.id;
                    lab.live.set(Some(id));
                    lab.history.prepend(g);
                    lab.pending.set(None);
                    kept::run_group(lab, id, signal.as_ref()).await;
                    // A first run starts the container; its probe is what
                    // fills the sampler lists and the input slots.
                    load_models();
                }
                // Stopped while the ask was being kept: the server may have
                // made its group all the same, and the history shows it.
                Err(e) if kept::is_abort(&e) => lab.history.reload(),
                Err(e) => lab.toasts.err_for("Keeping the ask", e),
            }
            lab.history.refresh_usage();
            lab.live.set(None);
            lab.progress.set(None);
            lab.pending.set(None);
            lab.running.set(false);
            lab.aborter.set_value(None);
        });
    };

    on_cleanup(move || {
        lab.aborter
            .try_with_value(|a| a.as_ref().map(web_sys::AbortController::abort));
    });
    kept::follow_progress(lab);

    let entries = Signal::derive(move || {
        lab.models
            .get()
            .iter()
            .map(|m| CatalogEntry {
                id: m.name.clone(),
                source: "sdcpp".into(),
                group_label: "sd.cpp".into(),
                vendor: None,
                task: Some(m.task.clone()),
                ctx: None,
                price_in: None,
                price_out: None,
                price_varies: false,
                vision: Some(false),
                tools: false,
                reasoning: false,
                reasoning_facts: None,
                local: true,
                // Listed because its row makes video.
                routable: true,
            })
            .collect::<Vec<_>>()
    });
    let preview = Memo::new(move |_| lab.preview());
    let check = Memo::new(move |_| lab.check());
    let filter_models = Signal::derive(move || {
        lab.models
            .with(|v| v.iter().map(|m| m.name.clone()).collect::<Vec<_>>())
    });
    let card = Callback::new(move |id: i64| view! { <VideoCard lab=lab id=id/> }.into_any());
    let modes_badge = move || {
        lab.model().filter(|m| !m.modes.is_empty()).map(|m| {
            let modes = m
                .modes
                .iter()
                .map(|m| crate::labels::image_mode_label(m))
                .collect::<Vec<_>>()
                .join(" · ");
            view! { <span class="type-badge" title="What the model makes">{modes}</span> }
        })
    };
    let state_pill = move || {
        if downloading.get() {
            return view! {
                <crate::gpu_download::DlChip dl=Signal::derive(move || {
                    download.get().unwrap_or_default()
                })/>
            }
            .into_any();
        }
        let (cls, label) = match lab.state().as_deref() {
            Some("ready") => ("chip ok", "container ready"),
            Some("starting") => ("chip info", "starting…"),
            Some("stopping") => ("chip info", "stopping…"),
            Some(_) => ("chip off", "stopped"),
            None => ("chip off", "not loaded"),
        };
        view! {
            <span
                class=cls
                title="The first clip of a stopped pipeline starts its own container and loads the weights, so it pays a cold start"
            >
                <i class="dot"></i>
                {label}
            </span>
        }
        .into_any()
    };
    let preset_now =
        Callback::new(move |()| LabPresetBody::VideoPrompt(Box::new(untrack(|| lab.spec()))));
    let preset_load = Callback::new(move |b: LabPresetBody| {
        if let LabPresetBody::VideoPrompt(f) = b {
            lab.load_form(&f);
        }
    });

    // A typed prompt or a picked file: "Sign in again" keeps the page.
    crate::session::use_unsaved_input(Signal::derive(move || {
        let f = lab.form;
        [f.prompt, f.negative_prompt, f.extra]
            .iter()
            .any(|s| s.with(|t| !t.trim().is_empty()))
            || f.picked.with(|v| !v.is_empty())
    }));
    view! {
        <LabFrame
            title="Video lab"
            glyph=Ico::Film
            empty="Every clip you make lands here, newest first, and stays on the server until you delete it: one from its card, or all with Clear."
            persist="video-lab.pipeline"
            side_label="Pipeline"
            side_badge=Signal::derive(String::new)
            side=move || view! { <SidePanel lab=lab/> }
            model=move || view! { <ModelPicker value=lab.alias entries=entries status=lab.list/> }
            head=move || view! { <span class="lab-fold">{modes_badge}</span> }
            actions=move || {
                view! {
                    <span class="lab-fold">{state_pill}</span>
                    <FactsMenu
                        n=Signal::derive(move || {
                            usize::from(lab.model().is_some_and(|m| !m.modes.is_empty())) + 1
                        })
                        tone=Signal::derive(|| "")
                        btn_class="lab-facts-btn"
                        title="The picked model's facts and its state"
                        pills=move || view! { {modes_badge} {state_pill} }
                    />
                    <PresetsMenu
                        lab=LabKind::Video
                        kind=LabPresetKind::VideoPrompt
                        title="Prompt presets"
                        current=preset_now
                        on_load=preset_load
                    />
                    <button
                        class="icon-btn lab-reload"
                        title="Reload the model list and the probed capabilities"
                        aria-label="Reload"
                        on:click=move |_| load_models()
                    >
                        <Icon ico=Ico::Refresh/>
                    </button>
                }
            }
            form=move || {
                view! {
                    <Notices lab=lab on_retry=load_models/>
                    <PromptCard lab=lab/>
                    <InputsCard lab=lab/>
                    <ClipCard lab=lab/>
                    <SamplingCard lab=lab/>
                    <LoraCard lab=lab/>
                    <ExtraCard lab=lab/>
                    <details class="req-card wrap" open>
                        <summary>
                            "Request — "
                            <span class="mono-sm">{VID_GEN_ENDPOINT}</span>
                        </summary>
                        <pre class="preset">{move || preview.get()}</pre>
                    </details>
                }
            }
            results=move || {
                view! {
                    {move || {
                        lab.pending
                            .get()
                            .map(|(model, at)| {
                                view! {
                                    <div class="card result-card">
                                        <div class="run-head">
                                            <span class="run-model mono-sm" title=model.clone()>{model.clone()}</span>
                                            <span class="mono-sm dim">{VID_GEN_ENDPOINT}</span>
                                            <span class="spacer"></span>
                                            <span class="chip info" data-state="running">
                                                <i class="dot"></i>
                                                "keeping the ask…"
                                            </span>
                                            <button class="btn danger sm" on:click=move |_| stop()>
                                                "Stop"
                                            </button>
                                            <span class="mono-sm dim">{at}</span>
                                        </div>
                                    </div>
                                }
                            })
                    }}
                    <StrayCard lab=lab/>
                    <HistoryList history=lab.history card=card/>
                }
            }
            results_n=Signal::derive(move || lab.history.total.get() as usize)
            also_shown=Signal::derive(move || {
                lab.pending.with(Option::is_some) || lab.stray.with(Option::is_some)
            })
            results_read=lab.history.read()
            check=check
            run_label=Signal::derive(|| "Make clip".to_string())
            running=lab.running
            on_run=Callback::new(move |()| run())
            on_stop=Callback::new(move |()| stop())
            on_clear=Callback::new(move |()| lab.history.clear())
            clear=lab.history.clearing
            view=lab.view
            kept=Signal::derive(move || lab.history.usage.get())
            results_tools=move || view! { <ExportMenu history=lab.history models=filter_models/> }
        />
    }
}

// ---------------------------------------------------------------------------
// Notices
// ---------------------------------------------------------------------------

#[component]
fn Notices(lab: Lab, on_retry: impl Fn() + Copy + Send + Sync + 'static) -> impl IntoView {
    view! {
        {move || match lab.list.get() {
            ListStatus::Failed(e) => {
                view! {
                    <LoadError
                        what="the video model list"
                        error=Signal::derive(move || Some(e.clone()))
                        retry=Callback::new(move |()| on_retry())
                    />
                }
                    .into_any()
            }
            ListStatus::Ready if lab.models.with(Vec::is_empty) => {
                view! {
                    <div class="notice">
                        "No model here makes video. Add a video pipeline under "
                        <A href="/models">"Models · Image"</A>
                        " — Add from recipe has Wan 2.1 and 2.2, LTX-2.3, HunyuanVideo 1.5, MiniMax-H3 and LingBot-Video — "
                        "or set " <span class="mono-sm">"modes"</span> " to "
                        <span class="mono-sm">"vid_gen"</span> " on a row whose files are one."
                    </div>
                }
                    .into_any()
            }
            _ => ().into_any(),
        }}
        {move || {
            (lab.hold.get() && lab.model().is_some())
                .then(|| {
                    view! {
                        <div class="notice warn">
                            <b>"The GPU is held"</b>
                            "Local models are paused, and a clip is made on a local row only: a run refuses with "
                            <span class="mono-sm">"gpu_hold"</span>
                            " — release the hold from the On hold pill at the foot of the sidebar to make clips here."
                        </div>
                    }
                })
        }}
        {move || {
            let w = lab.warnings();
            (!w.is_empty())
                .then(|| {
                    view! {
                        <div class="notice warn">
                            <b>"What this container's start reported"</b>
                            {w.join(" · ")}
                        </div>
                    }
                })
        }}
    }
}

// ---------------------------------------------------------------------------
// The form's cards
// ---------------------------------------------------------------------------

#[component]
fn PromptCard(lab: Lab) -> impl IntoView {
    let f = lab.form;
    view! {
        <PromptField title="Prompt" value=f.prompt placeholder="What happens in the clip…"/>
        <PrefGroup>
            <EntryRow
                title="Negative prompt"
                wire="negative_prompt"
                value=f.negative_prompt
                placeholder="What to keep out of it"
                wide=true
            />
        </PrefGroup>
    }
}

/// The files a clip starts from, by the body's slot. What the loaded
/// pipeline says it takes is shown beside each slot; nothing is hidden by
/// it, because the row's files decide and the image server answers a slot
/// it cannot use in its own words.
#[component]
fn InputsCard(lab: Lab) -> impl IntoView {
    let f = lab.form;
    let rows = VideoSlot::ALL
        .into_iter()
        .map(|slot| {
            let names = move || {
                f.picked.with(|v| {
                    v.iter()
                        .filter(|p| p.slot == slot)
                        .map(|p| match p.kept {
                            Some(_) => format!("{} (kept)", p.name),
                            None => p.name.clone(),
                        })
                        .collect::<Vec<_>>()
                })
            };
            let sub = move || {
                let chosen = names();
                if !chosen.is_empty() {
                    return chosen.join(" · ");
                }
                let says = lab
                    .caps()
                    .and_then(|c| c.feature_of(VID_GEN, slot.as_str()));
                match says {
                    Some(true) => format!("None chosen — {}", slot_use(slot)),
                    Some(false) => "None chosen — the loaded pipeline says it takes none".into(),
                    None => format!("None chosen — {}", slot_use(slot)),
                }
            };
            let on_file = Callback::new(move |ev: web_sys::Event| {
                let el: web_sys::HtmlInputElement = event_target(&ev);
                let mut chosen = Vec::new();
                if let Some(list) = el.files() {
                    for i in 0..list.length() {
                        if let Some(file) = list.get(i) {
                            chosen.push(file);
                        }
                    }
                }
                f.pick(slot, chosen);
                // The same file can be picked again after a Clear.
                el.set_value("");
            });
            let has = move || f.picked.with(|v| v.iter().any(|p| p.slot == slot));
            view! {
                <ActionRow title=slot.label() wire=slot.as_str() sub=sub>
                    <Show when=has>
                        <button
                            type="button"
                            class="btn flat sm vdl-clear"
                            title="Take these files out of the request"
                            on:click=move |_| f.clear_slot(slot)
                        >
                            "Clear"
                        </button>
                    </Show>
                    <FilePick
                        accept=if slot.audio() { "audio/*" } else { "image/*" }
                        label=if slot.many() { "Add…" } else { "Choose…" }
                        title=slot_title(slot)
                        multiple=slot.many()
                        on_file=on_file
                    />
                </ActionRow>
            }
        })
        .collect::<Vec<_>>();
    view! {
        <PrefGroup
            title="Inputs"
            desc="What the clip starts from. Each file is kept with the ask and sent to the image server as a data: URL in the field named beside it; a text-to-video pipeline needs none."
        >
            {rows}
        </PrefGroup>
    }
}

/// What a slot is for, in a few words.
fn slot_use(slot: VideoSlot) -> &'static str {
    match slot {
        VideoSlot::InitImage => "the clip's first frame (image to video)",
        VideoSlot::EndImage => "the clip's last frame (first and last frame to video)",
        VideoSlot::RefImages => "pictures the prompt refers to, in order",
        VideoSlot::ControlFrames => "the frames a VACE pipeline is steered by, in order",
        VideoSlot::RefAudios => "the audio the clip is driven by or speaks with (WAV)",
    }
}

fn slot_title(slot: VideoSlot) -> &'static str {
    match slot {
        VideoSlot::InitImage => "Pick the picture the clip starts on",
        VideoSlot::EndImage => "Pick the picture the clip ends on",
        VideoSlot::RefImages => "Add reference pictures",
        VideoSlot::ControlFrames => "Add control frames",
        VideoSlot::RefAudios => "Add audio files",
    }
}

#[component]
fn ClipCard(lab: Lab) -> impl IntoView {
    let f = lab.form;
    let format_opts = Signal::derive(move || {
        // The probed list when a container has answered, else the three
        // every pinned build encodes (webm, animated webp, avi).
        let probed = lab
            .caps()
            .map(|c| c.formats_of(VID_GEN))
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| {
                ["webm", "webp", "avi"]
                    .iter()
                    .map(|s| s.to_string())
                    .collect()
            });
        with_default(probed)
    });
    let desc = move || {
        let mut out = match lab.caps().map(|c| c.limits) {
            Some(l) if l.max_width.is_some() => format!(
                "This pipeline accepts {}–{} × {}–{} px, its own numbers.",
                l.min_width.unwrap_or_default(),
                l.max_width.unwrap_or_default(),
                l.min_height.unwrap_or_default(),
                l.max_height.unwrap_or_default(),
            ),
            _ => "Empty means the row's own default.".to_string(),
        };
        out.push_str(
            " The model aligns the frame count itself (Wan, HunyuanVideo and LingBot to 4n+1, LTX to 8n+1, MiniMax-H3 to 17n+5), so a clip can come back a few frames longer than asked.",
        );
        let length = length_note(&f.frames.get(), &f.fps.get());
        if !length.is_empty() {
            out.push_str(&format!(" As set: {length}."));
        }
        out
    };
    view! {
        <PrefGroup title="Clip" desc=desc>
            <EntryRow title="Width" wire="width" value=f.width placeholder="row default"/>
            <EntryRow title="Height" wire="height" value=f.height placeholder="row default"/>
            <EntryRow title="Frames" wire="video_frames" value=f.frames placeholder="row default"/>
            <EntryRow title="FPS" wire="fps" value=f.fps placeholder="row default"/>
            <ComboRow
                title="Format"
                wire="output_format"
                value=f.output_format
                options=format_opts
                placeholder="(server default)"
            />
            <EntryRow
                title="Compression"
                wire="output_compression"
                value=f.output_compression
                placeholder="server default"
            />
        </PrefGroup>
    }
}

#[component]
fn SamplingCard(lab: Lab) -> impl IntoView {
    let f = lab.form;
    let samplers = move || lab.caps().map(|c| c.samplers).unwrap_or_default();
    let schedulers = move || lab.caps().map(|c| c.schedulers).unwrap_or_default();
    let sampler_opts = Signal::derive(move || with_default(samplers()));
    let scheduler_opts = Signal::derive(move || with_default(schedulers()));
    let no_lists = Memo::new(move |_| samplers().is_empty());
    let no_scheds = Memo::new(move |_| schedulers().is_empty());
    // A pipeline with a high-noise model (Wan 2.2 A14B) samples in two
    // stages: the row's files say so before a container has run.
    let two_stage = move || {
        lab.model()
            .is_some_and(|m| m.files.iter().any(|k| k == "high_noise_diffusion_model"))
    };
    let desc = move || {
        if no_lists.get() {
            "Start the model to load its sampler list — the names come from the running container's own capabilities, and a typed one is passed through as written."
        } else {
            ""
        }
    };
    view! {
        <PrefGroup title="Sampling" desc=desc>
            <EntryRow title="Steps" wire="sample_params.sample_steps" value=f.steps placeholder="row default"/>
            <EntryRow
                title="CFG scale"
                wire="sample_params.guidance.txt_cfg"
                value=f.cfg_scale
                placeholder="row default"
            />
            <EntryRow
                title="Flow shift"
                wire="sample_params.flow_shift"
                value=f.flow_shift
                placeholder="row default"
            />
            <EntryRow title="Seed" wire="seed" value=f.seed placeholder="server default">
                <button
                    class="btn flat sm"
                    title="Pick a random seed to reuse; -1 means a new random seed on every run"
                    on:click=move |_| f.seed.set(random_seed().to_string())
                >
                    "Random"
                </button>
            </EntryRow>
            {move || {
                if no_lists.get() {
                    view! {
                        <EntryRow
                            title="Sampler"
                            wire="sample_params.sample_method"
                            value=f.sampler
                            placeholder="euler"
                            mono=true
                        />
                    }
                        .into_any()
                } else {
                    view! {
                        <ComboRow
                            title="Sampler"
                            wire="sample_params.sample_method"
                            value=f.sampler
                            options=sampler_opts
                            placeholder="(server default)"
                        />
                    }
                        .into_any()
                }
            }}
            {move || {
                if no_scheds.get() {
                    view! {
                        <EntryRow
                            title="Scheduler"
                            wire="sample_params.scheduler"
                            value=f.scheduler
                            placeholder="discrete"
                            mono=true
                        />
                    }
                        .into_any()
                } else {
                    view! {
                        <ComboRow
                            title="Scheduler"
                            wire="sample_params.scheduler"
                            value=f.scheduler
                            options=scheduler_opts
                            placeholder="(server default)"
                        />
                    }
                        .into_any()
                }
            }}
            <Show when=two_stage>
                <EntryRow
                    title="High-noise steps"
                    wire="high_noise_sample_params.sample_steps"
                    value=f.high_noise_steps
                    placeholder="server default"
                />
            </Show>
        </PrefGroup>
    }
}

#[component]
fn LoraCard(lab: Lab) -> impl IntoView {
    let f = lab.form;
    let known = move || {
        lab.caps()
            .map(|c| c.loras.into_iter().map(|a| a.name).collect::<Vec<_>>())
            .unwrap_or_default()
    };
    let add = move |_| {
        let id = f.next_id();
        f.loras
            .update(|v| v.push((id, String::new(), String::new(), false)));
    };
    let desc = move || {
        let n = known().len();
        if n > 0 {
            format!("{n} found under --lora-model-dir.")
        } else {
            String::new()
        }
    };
    view! {
        <PrefGroup
            title="LoRA"
            desc=desc
            suffix=move || {
                view! {
                    <button class="btn flat sm lora-add" title="Add a LoRA to the request" on:click=add>
                        <Icon ico=Ico::Plus/>
                        "Add LoRA"
                    </button>
                }
            }
        >
            <Show when=move || f.loras.with(Vec::is_empty)>
                <StackRow class="lora-none">
                    <span class="dim">"None: the request sends no LoRA."</span>
                </StackRow>
            </Show>
            <For each=move || f.loras.get() key=|(id, _, _, _)| *id let:row>
                {
                    let (id, path, mult, high) = row;
                    let known_opts = Signal::derive(move || with_default(known()));
                    let pick = RwSignal::new(path.clone());
                    let set = move |change: &dyn Fn(&mut LoraRow)| {
                        f.loras
                            .update(|rows| {
                                if let Some(r) = rows.iter_mut().find(|r| r.0 == id) {
                                    change(r);
                                }
                            });
                    };
                    // The picker writes the path field; a name not on disk
                    // here stays typeable, because the server resolves it.
                    Effect::new(move |_| {
                        let v = pick.get();
                        if !v.is_empty() {
                            set(&|r| r.1 = v.clone());
                        }
                    });
                    view! {
                        <StackRow class="lora-prow">
                            <div class="lora-row vdl-lora-row">
                                <input
                                    class="input mono"
                                    aria-label="LoRA name or path"
                                    placeholder="lora name or path under --lora-model-dir"
                                    prop:value=path
                                    on:input=move |ev| {
                                        let v = event_target_value(&ev);
                                        set(&|r| r.1 = v.clone());
                                    }
                                />
                                <div class="lora-pick">
                                    <Show when=move || !known().is_empty()>
                                        <Select value=pick options=known_opts placeholder="on disk"/>
                                    </Show>
                                </div>
                                <input
                                    class="input"
                                    aria-label="Multiplier"
                                    placeholder="multiplier"
                                    prop:value=mult
                                    on:input=move |ev| {
                                        let v = event_target_value(&ev);
                                        set(&|r| r.2 = v.clone());
                                    }
                                />
                                <label
                                    class="vdl-high"
                                    title="Applies to the high-noise stage only (lora[].is_high_noise): a Wan 2.2 A14B LoRA comes as a high-noise and a low-noise file"
                                >
                                    <input
                                        type="checkbox"
                                        prop:checked=high
                                        on:change=move |ev| {
                                            let on = event_target_checked(&ev);
                                            set(&|r| r.3 = on);
                                        }
                                    />
                                    "high noise"
                                </label>
                                <button
                                    class="icon-btn sm del"
                                    title="Remove this LoRA"
                                    aria-label="Remove this LoRA"
                                    on:click=move |_| f.loras.update(|rows| rows.retain(|r| r.0 != id))
                                >
                                    <Icon ico=Ico::Close/>
                                </button>
                            </div>
                        </StackRow>
                    }
                }
            </For>
        </PrefGroup>
    }
}

#[component]
fn ExtraCard(lab: Lab) -> impl IntoView {
    let f = lab.form;
    view! {
        <PrefGroup title="More fields">
            <StackRow>
                <textarea
                    class="input ta mono vdl-extra"
                    aria-label="More fields, as a JSON object"
                    placeholder="{\"moe_boundary\": 0.9}"
                    prop:value=move || f.extra.get()
                    on:input=move |ev| f.extra.set(event_target_value(&ev))
                ></textarea>
            </StackRow>
        </PrefGroup>
        <Explain summary="A JSON object, merged over the request last." persist="video-lab.explain.extra">
            "Everything the form has no field for goes here as the image server's own "
            <span class="mono-sm">"vid_gen"</span> " fields: "
            <span class="mono-sm">"strength, moe_boundary, vace_strength, vae_tiling_params, cache_mode, increase_ref_index"</span>
            ", a second guidance scale inside " <span class="mono-sm">"sample_params"</span>
            ". An object merges into the object the form built; any other value replaces it. The request panel shows the result."
        </Explain>
    }
}

// ---------------------------------------------------------------------------
// Side panel — what the loaded pipeline says about itself
// ---------------------------------------------------------------------------

#[component]
fn SidePanel(lab: Lab) -> impl IntoView {
    view! {
        <div class="lab-help">
            {move || {
                let Some(m) = lab.model() else {
                    return view! { <div class="empty">"No model selected."</div> }.into_any();
                };
                let caps = lab.caps();
                let timeout = match lab.timeout_seconds.get() {
                    0 => "none".to_string(),
                    s => format!("{} min", s / 60),
                };
                view! {
                    <PrefGroup title="Where its clips are made">
                        <StackRow>
                            <span class="mono-sm lab-routes">{VID_GEN_ENDPOINT}</span>
                            <p class="dim mini-note">
                                "The image server's own job route, inside this row's container. No /v1 route serves video yet."
                            </p>
                        </StackRow>
                        <InfoRow title="Files" value=m.files.join(", ") mono=true/>
                        <div title="image.request_timeout_seconds: a clip that takes longer is cancelled. Raise it under Settings for a long clip on a small card; 0 sets none.">
                            <InfoRow title="Time limit per clip" value=timeout mono=true/>
                        </div>
                    </PrefGroup>
                    {(!m.notes.is_empty())
                        .then(|| {
                            let n = m.notes.len();
                            view! {
                                <details class="lab-details">
                                    <summary>{format!("What it publishes — {n}")}</summary>
                                    <ul class="side-notes">
                                        {m
                                            .notes
                                            .iter()
                                            .map(|n| view! { <li>{n.clone()}</li> })
                                            .collect::<Vec<_>>()}
                                    </ul>
                                </details>
                            }
                        })}
                    {match caps {
                        None => {
                            view! {
                                <p class="dim mini-note">
                                    "This container has not reported its capabilities yet — it is not running, or its probe did not answer. The sampler and scheduler fields are free text until it does, and every input slot is offered."
                                </p>
                            }
                                .into_any()
                        }
                        Some(c) => {
                            let takes = VideoSlot::ALL
                                .into_iter()
                                .filter(|s| c.feature_of(VID_GEN, s.as_str()) == Some(true))
                                .map(VideoSlot::as_str)
                                .collect::<Vec<_>>();
                            let takes = if takes.is_empty() {
                                "text only".to_string()
                            } else {
                                takes.join(", ")
                            };
                            let modes = c.supported_modes.join(", ");
                            let formats = c.formats_of(VID_GEN).join(", ");
                            view! {
                                <PrefGroup title="What it reports">
                                    <StackRow title="Modes"><span class="mono" style="overflow-wrap:anywhere">{modes}</span></StackRow>
                                    <StackRow title="Takes"><span class="mono" style="overflow-wrap:anywhere">{takes}</span></StackRow>
                                    <StackRow title="Formats"><span class="mono" style="overflow-wrap:anywhere">{formats}</span></StackRow>
                                    <InfoRow title="Samplers" value=c.samplers.len().to_string() mono=true/>
                                    <InfoRow title="Schedulers" value=c.schedulers.len().to_string() mono=true/>
                                    <InfoRow title="LoRAs" value=c.loras.len().to_string() mono=true/>
                                </PrefGroup>
                            }
                                .into_any()
                        }
                    }}
                }
                    .into_any()
            }}
            <div class="row" style="margin-top:auto">
                {move || {
                    let dir = lab.models_dir.get();
                    (!dir.is_empty())
                        .then(|| view! { <p class="dim mono-sm path-note">{dir}</p> })
                }}
            </div>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A row's own flags are the form's defaults; anything else stays
    /// empty, which is how the row's default applies.
    #[test]
    fn row_args_prefill_only_what_they_state() {
        let args = serde_json::json!({"video_frames": 33, "flow_shift": "3.0", "vae_tiling": true});
        let args = args.as_object().unwrap().clone();
        assert_eq!(arg_text(&args, "video_frames"), "33");
        assert_eq!(arg_text(&args, "flow_shift"), "3.0");
        assert_eq!(arg_text(&args, "fps"), "");
        assert_eq!(arg_text(&args, "vae_tiling"), "");
    }

    #[test]
    fn a_clips_length_is_said_once_frames_and_rate_read() {
        assert_eq!(length_note("33", "16"), "2.1 s of video");
        assert_eq!(length_note(" 81 ", "16"), "5.1 s of video");
        assert_eq!(length_note("", "16"), "");
        assert_eq!(length_note("33", "0"), "");
        assert_eq!(length_note("many", "16"), "");
    }

    #[test]
    fn a_form_file_is_named_by_where_it_comes_from() {
        let mut p = Picked {
            key: 1,
            slot: VideoSlot::InitImage,
            name: "start.png".into(),
            kept: None,
        };
        assert_eq!(file_label(&p), "start.png (uploaded)");
        p.kept = Some(9);
        assert_eq!(file_label(&p), "start.png (kept, lab-artifact:9)");
    }
}
