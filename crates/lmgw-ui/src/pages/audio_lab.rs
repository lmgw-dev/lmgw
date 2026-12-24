//! Audio lab — Chat's counterpart for audio.cpp models: pick a served model,
//! fill the form its task needs, fire the request, hear the result.
//!
//! Port of the old Lit island (`crates/lmgw-core/assets/audio-lab/audio-lab.js`)
//! onto the same `/audio-lab/api/*` endpoints, which are unchanged: they are
//! thin in-process wrappers over the *real* `/v1/audio/*` and `/v1/tasks/*`
//! handlers, so what this page exercises is the gateway passthrough — including
//! its error shape, which is why upstream failures are rendered from
//! `error.message` rather than guessed at.
//!
//! The request vocabulary and the pure builders live in [`super::audio_spec`],
//! SSE + WAV assembly in [`super::audio_stream`]; both are unit-tested natively.
//!
//! The layout is the labs' shared one ([`super::lab_frame`]): the form beside
//! the kept run history, the voice library folded to the right.
//!
//! Every run is kept on the server (labs-store design §5): the page makes a
//! group of the form first (`/audio-lab/api/groups`) and puts it in front of
//! the history, its card the live one while the request (`?group=<id>`) is
//! out. Once the answer has ended the page reads the group until it is no
//! longer in flight and the kept run takes the live card's place, drawn by
//! [`card`]: speech as the file the gateway kept as it streamed, an upload
//! as the group's input, a stopped stream as far as it got. An answer that
//! ended without a kept run (the store failed, the lab refused the
//! hand-off, the connection broke) keeps its live card, which says so, until
//! the next run. A run goes back into the form ("Open in form"), and the speech
//! settings can be saved as named presets. The voice library stays what it
//! is: reference input, not history.
//!
//! Deliberately absent, as in the old app: microphone capture (live
//! transcription needs a duplex chunked upload the gateway does not proxy),
//! and any container control — starting or applying the audio container
//! stays on its own surface.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use gloo_net::http::Request;
use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_router::components::A;
use lmgw_api_types::audio_lab::{
    AudioLabModel, AudioLabModels, Clip, ClipList, ClipTranscribed, ClipTranscription, ClipsAck,
    ClipsUploaded, LabVoices, VoiceTranscribed,
};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};

use super::audio_spec::{
    field_spec, field_words, fmt_ms, is_openai_shaped, multipart_preview, speech_body, task_body,
    task_fields, task_label, time_text, timeline_rate, transcription_body, SpeechForm, Widget,
    GROUPS, TASKS,
};
use super::audio_stream::{read_sse, AudioEvent, StreamAcc};
use super::lab_frame::{
    on_reconnect, Check, FactsMenu, LabFrame, LabView, TaskGroup, TaskMenu, TaskOpt,
};
use super::lab_history::{ExportMenu, HistoryList, LabHistory};
use super::lab_presets::PresetsMenu;
use super::lab_rows::unanswered;
use super::lab_rows::{FilePick, PromptField};
use crate::catalog::CatalogEntry;
use crate::fmt::fmt_bytes;
use crate::scope::Latest;
use crate::scope::Scope;
use crate::widgets::model_picker::ListStatus;
use crate::widgets::{
    use_toasts, ActionRow, AudioPlayer, ComboRow, ConfirmButton, EntryRow, Explain, Ico, Icon,
    LoadError, ModelPicker, PrefGroup, Select, StackRow, SwitchRow, TextRow, Toasts,
};
use lmgw_api_types::lab_store::{LabKind, LabPresetBody, LabPresetKind};

/// A kept run's card.
mod card;
/// The form and its kept groups: the route, the group made first, Open in
/// form, the speech settings a preset keeps.
mod kept;
/// What an answer adds up to, live or kept.
mod result;
/// The built-in voice picker's options and notes.
mod voices;

use card::AudioCard;
use voices::{HeldNote, MissingVoices, VoiceListNote};

// ---------------------------------------------------------------------------
// Server shapes
// ---------------------------------------------------------------------------

// The lab's answers are `lmgw_api_types::audio_lab`'s types — the ones the
// gateway builds — so a renamed field breaks this build, not the page.
type AudioModel = AudioLabModel;

#[derive(Clone, Debug, Default, PartialEq)]
struct RuntimeRow {
    model_id: String,
    state: String,
}

// ---------------------------------------------------------------------------
// Fetch helpers
//
// The `/audio-lab/api/*` plane answers failures as `{"error": "…"}` (or the
// upstream's own `{"error": {"message": …}}`), and as the admin plane's
// `{code, message}` where the shared middleware refuses (the session): the
// kit's `checked` reads each of them as its message, and a
// `401 session_required` raises the sign-in.
// ---------------------------------------------------------------------------

async fn finish<T: DeserializeOwned>(resp: gloo_net::http::Response) -> Result<T, String> {
    let resp = crate::api::checked(resp).await.map_err(|e| e.to_string())?;
    let text = resp.text().await.map_err(unanswered)?;
    serde_json::from_str(&text).map_err(|e| format!("bad response body: {e}"))
}

async fn lab_get<T: DeserializeOwned>(url: String) -> Result<T, String> {
    let resp = Request::get(&url).send().await.map_err(unanswered)?;
    finish(resp).await
}

async fn lab_post_empty<T: DeserializeOwned>(url: String) -> Result<T, String> {
    let resp = Request::post(&url).send().await.map_err(unanswered)?;
    finish(resp).await
}

/// POST with a JSON body — the transcript save, and the only lab call that
/// carries one to a `/refs/` route.
async fn lab_post_json<T: DeserializeOwned>(url: String, body: Value) -> Result<T, String> {
    let resp = Request::post(&url)
        .json(&body)
        .map_err(|e| e.to_string())?
        .send()
        .await
        .map_err(unanswered)?;
    finish(resp).await
}

fn enc(s: &str) -> String {
    js_sys::encode_uri_component(s).into()
}

// ---------------------------------------------------------------------------
// Results
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
struct Track {
    /// Stem id for `named_audio_outputs` (separation); empty for a single track.
    id: String,
    url: String,
    name: String,
    size: usize,
    sample_rate: Option<f64>,
}

/// One shape for every response kind, so the renderer never has to ask which
/// endpoint produced it: a task result may carry any mix of audio tracks, text
/// and timeline rows.
#[derive(Clone, Debug, Default)]
struct RunResult {
    tracks: Vec<Track>,
    text: String,
    language: String,
    segments: Vec<Value>,
    speaker_turns: Vec<Value>,
    words: Vec<Value>,
    json: Option<Value>,
    /// `/v1/tasks/stream` only — a buffered event list inside the JSON.
    events: Option<Vec<Value>>,
}

impl RunResult {
    fn has_timeline(&self) -> bool {
        !self.segments.is_empty() || !self.speaker_turns.is_empty() || !self.words.is_empty()
    }
    fn result_rate(&self) -> Option<f64> {
        self.tracks.iter().find_map(|t| t.sample_rate)
    }
    /// Whether any timeline row counts its time in samples only, which
    /// takes a rate to read: the rows that state `start` and `end` in
    /// seconds (the alignment answer's words) do not.
    fn rows_need_rate(&self) -> bool {
        [&self.segments, &self.speaker_turns, &self.words]
            .into_iter()
            .flatten()
            .any(|row| row["start"].as_f64().is_none() || row["end"].as_f64().is_none())
    }
}

/// What a run was, fixed when it starts.
#[derive(Clone, Debug, PartialEq)]
struct RunHead {
    id: u32,
    model: String,
    task: String,
    endpoint: &'static str,
    at: String,
}

#[derive(Clone, Debug, Default)]
struct RunStats {
    status: u16,
    ttfb_ms: Option<f64>,
    total_ms: Option<f64>,
    bytes: Option<usize>,
    mime: String,
    /// audio.cpp's own numbers, when the JSON body carries them — server
    /// measurement beats the client's round trip (same rule as Chat).
    wall_ms: Option<f64>,
    audio_ms: Option<f64>,
    rtf: Option<f64>,
    /// `x-lmgw-speech`: what lmgw changed in the request on its way to the
    /// model (a voice moved, tags stripped, characters the engine cannot
    /// say replaced or dropped).
    shaped: Option<String>,
}

/// `alias` → a safe file stem for downloads (runs of unusable characters
/// collapse to one dash, as in the old app).
fn track_stem(alias: &str) -> String {
    let mut out = String::with_capacity(alias.len());
    let mut dash = false;
    for c in alias.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
            out.push(c);
            dash = false;
        } else if !dash {
            out.push('-');
            dash = true;
        }
    }
    if out.is_empty() {
        "audio".to_string()
    } else {
        out
    }
}

fn blob_url(bytes: &[u8], mime: &str) -> Option<String> {
    let arr = js_sys::Uint8Array::from(bytes);
    let parts = js_sys::Array::new();
    parts.push(&arr);
    let opts = web_sys::BlobPropertyBag::new();
    opts.set_type(mime);
    let blob = web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &opts).ok()?;
    web_sys::Url::create_object_url_with_blob(&blob).ok()
}

// ---------------------------------------------------------------------------
// Form + page state (Copy bundles of signals, so handlers and child components
// can capture them freely — signals created inside a handler would die with
// that handler's view scope)
// ---------------------------------------------------------------------------

/// The lab route behind the ASR panel. `?details=1` is the whole difference
/// between the two transcription endpoints as far as the client is concerned
/// — same body, same form fields, richer answer.
fn transcription_url(details: bool) -> String {
    match details {
        true => "/audio-lab/api/transcriptions?details=1".into(),
        false => "/audio-lab/api/transcriptions".into(),
    }
}

#[derive(Clone, Copy)]
struct Form {
    // TTS
    input: RwSignal<String>,
    voice: RwSignal<String>,
    voice_ref: RwSignal<String>,
    reference_text: RwSignal<String>,
    speed: RwSignal<String>,
    instructions: RwSignal<String>,
    seed: RwSignal<String>,
    max_tokens: RwSignal<String>,
    response_format: RwSignal<String>,
    stream: RwSignal<bool>,
    pcm_rate: RwSignal<String>,
    pcm_channels: RwSignal<String>,
    pcm_bits: RwSignal<String>,
    options: RwSignal<String>,
    // ASR
    asr_source: RwSignal<String>, // "upload" | "path"
    asr_path: RwSignal<String>,
    asr_file: StoredValue<Option<web_sys::File>>,
    asr_file_name: RwSignal<String>,
    /// Which fetch of a kept upload into the file slot is current: a later
    /// Open in form or a file picked by hand makes an earlier one's answer
    /// stale.
    asr_reads: Latest,
    language: RwSignal<String>,
    asr_stream: RwSignal<bool>,
    /// Send the same request to `…/transcriptions/details`, which answers
    /// with the word timings, segments and speaker turns the plain route
    /// drops — the lab is where you find out whether *this* model makes any.
    asr_details: RwSignal<bool>,
    // Generic /v1/tasks/run panel
    task_values: RwSignal<BTreeMap<String, String>>,
    task_flags: RwSignal<BTreeMap<String, bool>>,
    task_json: RwSignal<String>,
    task_stream: RwSignal<bool>,
    // Result view
    timeline_rate: RwSignal<String>,
}

impl Form {
    fn new() -> Self {
        Self {
            input: RwSignal::new(String::new()),
            voice: RwSignal::new(String::new()),
            voice_ref: RwSignal::new(String::new()),
            reference_text: RwSignal::new(String::new()),
            speed: RwSignal::new(String::new()),
            instructions: RwSignal::new(String::new()),
            seed: RwSignal::new(String::new()),
            max_tokens: RwSignal::new(String::new()),
            response_format: RwSignal::new(String::new()),
            stream: RwSignal::new(false),
            pcm_rate: RwSignal::new("24000".to_string()),
            pcm_channels: RwSignal::new("1".to_string()),
            pcm_bits: RwSignal::new("16".to_string()),
            options: RwSignal::new(String::new()),
            asr_source: RwSignal::new("upload".to_string()),
            asr_path: RwSignal::new(String::new()),
            asr_file: StoredValue::new(None),
            asr_file_name: RwSignal::new(String::new()),
            asr_reads: Latest::new(),
            language: RwSignal::new(String::new()),
            asr_stream: RwSignal::new(false),
            asr_details: RwSignal::new(false),
            task_values: RwSignal::new(BTreeMap::new()),
            task_flags: RwSignal::new(BTreeMap::new()),
            task_json: RwSignal::new(String::new()),
            task_stream: RwSignal::new(false),
            timeline_rate: RwSignal::new("16000".to_string()),
        }
    }
}

#[derive(Clone, Copy)]
struct Lab {
    models: RwSignal<Vec<AudioModel>>,
    runtime: RwSignal<Vec<RuntimeRow>>,
    alias: RwSignal<String>,
    /// Which task's form is shown. Follows the selected model, but is
    /// overridable: audio.cpp routes by the *model*, never by this picker, so
    /// an override only changes which fields the form offers (a bench needs to
    /// be able to look at every request shape).
    task_sel: RwSignal<String>,
    /// Force the generic panel for a tts/asr model — the same model is
    /// reachable both ways, and comparing them is half the point of a bench.
    generic: RwSignal<bool>,
    /// The selected model's voices (lmgw's catalog; nothing is started).
    voices: RwSignal<LabVoices>,
    /// Where `voices` stands for the selected model.
    voice_list: RwSignal<VoiceList>,
    /// The newest voice read; an older answer landing later is dropped.
    voice_reads: Latest,
    clips: RwSignal<Vec<Clip>>,
    clips_err: RwSignal<String>,
    voices_dir: RwSignal<String>,
    voice_library_active: RwSignal<bool>,
    form: Form,
    /// Where the model list stands (the picker says so while it loads).
    list: RwSignal<ListStatus>,
    running: RwSignal<bool>,
    /// The run in flight: what it is, and what has arrived so far (a stream
    /// fills it as it plays). It joins `runs` when it ends.
    current: RwSignal<Option<RunHead>>,
    error: RwSignal<String>,
    result: RwSignal<Option<RunResult>>,
    stats: RwSignal<Option<RunStats>>,
    /// The kept history (`/labs/api/audio/*`).
    history: LabHistory,
    /// The group whose request this page has out, or whose answer ended
    /// without a kept run: its card is the live one.
    live: RwSignal<Option<i64>>,
    /// A model "Open in form" just picked: its own task is not put over the
    /// task loaded with it.
    loaded: StoredValue<Option<String>>,
    next_run: StoredValue<u32>,
    /// Stop was pressed: an aborted run says so instead of nothing.
    stopped: StoredValue<bool>,
    view: RwSignal<LabView>,
    uploading: RwSignal<bool>,
    preview_clip: RwSignal<Option<String>>,
    aborter: StoredValue<Option<web_sys::AbortController>>,
    /// Object URLs of the run in flight; they move into its history entry.
    urls: StoredValue<Vec<String>>,
    /// The page's lifetime: a read or a run that answers after the lab was
    /// left ends there (review code:C4).
    scope: Scope,
    toasts: Toasts,
}

/// The voice list of the selected model, read as soon as it is selected: it
/// comes from lmgw's own catalog and starts nothing.
#[derive(Clone, Debug, PartialEq)]
enum VoiceList {
    /// No model selected yet.
    Idle,
    Loading,
    Loaded,
    Failed(String),
}

enum Dispatch {
    Json {
        url: String,
        body: Value,
    },
    Form {
        url: String,
        form: web_sys::FormData,
    },
}

impl Lab {
    fn model(&self) -> Option<AudioModel> {
        let alias = self.alias.get();
        self.models.get().into_iter().find(|m| m.alias == alias)
    }

    /// The GPU hold is on and the selected model runs on the GPU: it does
    /// not start meanwhile (a CPU row serves under the hold).
    fn held_here(&self) -> bool {
        crate::live::use_live()
            .vram
            .with(|v| v.as_ref().is_some_and(|v| v.hold_active))
            && self.model().is_some_and(|m| m.runs_on != "cpu")
    }

    /// The selected model's own container answers — each audio model has its
    /// own container now, so "audio is up" says nothing about this one.
    fn model_ready(&self) -> bool {
        let Some(m) = self.model() else {
            return false;
        };
        self.runtime.with(|rows| {
            rows.iter()
                .any(|r| r.model_id == m.model_id && r.state == "ready")
        })
    }

    /// The download the selected model's start waits for, while its
    /// container is not up (machine-check design §5).
    fn download(&self) -> Option<crate::gpu_download::Dl> {
        if self.model_ready() {
            return None;
        }
        let model_id = self.model()?.model_id;
        let live = crate::live::use_live();
        live.vram.with(|v| {
            v.as_ref()
                .and_then(|v| crate::gpu_download::for_model(v, "audio", &model_id))
        })
    }

    /// Read the selected model's voices.
    fn load_voices(self) {
        let alias = self.alias.get_untracked();
        if alias.is_empty() {
            return;
        }
        self.voice_list.set(VoiceList::Loading);
        let url = format!("/audio-lab/api/voices?model={}", enc(&alias));
        let ticket = self.voice_reads.next();
        self.scope.spawn(async move {
            let res = lab_get::<LabVoices>(url).await;
            // A newer read (another model, or the same one turning ready)
            // went out meanwhile: only the newest is applied.
            if !ticket.is_some_and(|t| self.voice_reads.is(t)) {
                return;
            }
            match res {
                Ok(v) => {
                    self.voices.set(v);
                    self.voice_list.set(VoiceList::Loaded);
                }
                Err(e) => self.voice_list.set(VoiceList::Failed(e)),
            }
        });
    }

    fn task(&self) -> String {
        self.task_sel.get()
    }

    fn streaming_model(&self) -> bool {
        self.model().map(|m| m.mode == "streaming").unwrap_or(false)
    }

    fn use_generic(&self) -> bool {
        !is_openai_shaped(&self.task()) || self.generic.get()
    }

    fn speech_form(&self) -> SpeechForm {
        let f = self.form;
        SpeechForm {
            model: self.alias.get(),
            input: f.input.get(),
            voice: f.voice.get(),
            voice_ref: f.voice_ref.get(),
            reference_text: f.reference_text.get(),
            speed: f.speed.get(),
            // Shared with the ASR panel: one language box per lab, because it
            // means the same thing on both routes.
            language: f.language.get(),
            instructions: f.instructions.get(),
            seed: f.seed.get(),
            max_tokens: f.max_tokens.get(),
            response_format: f.response_format.get(),
            stream: f.stream.get(),
            options: f.options.get(),
        }
    }

    fn task_body(&self) -> Result<Value, String> {
        task_body(
            &self.alias.get(),
            &self.task(),
            &self.form.task_values.get(),
            &self.form.task_flags.get(),
            &self.form.task_json.get(),
        )
    }

    /// Which gateway route this run will hit — shown next to the request
    /// preview so there is never a doubt about what is being tested.
    fn endpoint(&self) -> &'static str {
        if self.use_generic() {
            if self.form.task_stream.get() {
                "POST /v1/tasks/stream"
            } else {
                "POST /v1/tasks/run"
            }
        } else if self.task() == "tts" {
            "POST /v1/audio/speech"
        } else if self.form.asr_details.get() {
            "POST /v1/audio/transcriptions/details"
        } else {
            "POST /v1/audio/transcriptions"
        }
    }

    fn run_label(&self) -> &'static str {
        if self.use_generic() {
            "Run task"
        } else if self.task() == "tts" {
            "Synthesize"
        } else {
            "Transcribe"
        }
    }

    /// The exact outgoing document. Built by the same functions the dispatch
    /// uses, so the preview can never drift from what is sent.
    fn preview(&self) -> String {
        let pretty = |r: Result<Value, String>| match r {
            Ok(v) => serde_json::to_string_pretty(&v).unwrap_or_default(),
            Err(e) => format!("⚠ {e}"),
        };
        if self.use_generic() {
            return pretty(self.task_body());
        }
        if self.task() == "tts" {
            return pretty(speech_body(&self.speech_form()));
        }
        let f = self.form;
        if f.asr_source.get() == "path" {
            return pretty(Ok(transcription_body(
                &self.alias.get(),
                &f.asr_path.get(),
                &f.language.get(),
            )));
        }
        let name = f.asr_file_name.get();
        multipart_preview(
            &self.alias.get(),
            (!name.is_empty()).then_some(name.as_str()),
            &f.language.get(),
            f.asr_stream.get(),
        )
    }

    fn build(&self) -> Result<Dispatch, String> {
        let alias = self.alias.get_untracked();
        if alias.is_empty() {
            return Err("A model is needed".into());
        }
        let f = self.form;
        if self.use_generic() {
            let body = self.task_body()?;
            let q = if f.task_stream.get_untracked() {
                "?stream=1"
            } else {
                ""
            };
            return Ok(Dispatch::Json {
                url: format!("/audio-lab/api/tasks/run{q}"),
                body,
            });
        }
        if self.task() == "tts" {
            let body = speech_body(&self.speech_form())?;
            if body["input"].as_str().unwrap_or("").trim().is_empty() {
                return Err("The text to synthesize is needed".into());
            }
            return Ok(Dispatch::Json {
                url: "/audio-lab/api/speech".into(),
                body,
            });
        }
        // ASR
        if f.asr_source.get_untracked() == "path" {
            let body = transcription_body(
                &alias,
                &f.asr_path.get_untracked(),
                &f.language.get_untracked(),
            );
            if body["audio"].as_str().unwrap_or("").is_empty() {
                return Err("A server-side audio path is needed".into());
            }
            return Ok(Dispatch::Json {
                url: transcription_url(f.asr_details.get_untracked()),
                body,
            });
        }
        let file = f
            .asr_file
            .get_value()
            .ok_or("An audio file to upload is needed")?;
        let form = web_sys::FormData::new().map_err(|_| "FormData unavailable")?;
        let _ = form.append_with_str("model", &alias);
        let _ = form.append_with_blob_and_filename("file", &file, &file.name());
        let lang = f.language.get_untracked();
        if !lang.trim().is_empty() {
            let _ = form.append_with_str("language", lang.trim());
        }
        if f.asr_stream.get_untracked() {
            let _ = form.append_with_str("stream", "true");
        }
        Ok(Dispatch::Form {
            url: transcription_url(f.asr_details.get_untracked()),
            form,
        })
    }

    /// The action bar's line: what a run would call, or what is missing.
    /// The same refusals [`Self::build`] makes, read live so they show
    /// before the button is pressed — a request override that does not parse
    /// included, which used to surface only inside the folded preview.
    fn check(&self) -> Check {
        if self.models.with(Vec::is_empty) {
            return Check::Needs(match self.list.get() {
                ListStatus::Loading => "Loading the served models…".into(),
                _ => "No audio model is served here".into(),
            });
        }
        if self.alias.with(String::is_empty) {
            return Check::Needs("A model is needed".into());
        }
        let f = self.form;
        let parsed = if self.use_generic() {
            self.task_body().map(|_| ())
        } else if self.task() == "tts" {
            match speech_body(&self.speech_form()) {
                Ok(b) if b["input"].as_str().unwrap_or("").trim().is_empty() => {
                    return Check::Needs("The text to synthesize is needed".into())
                }
                other => other.map(|_| ()),
            }
        } else if f.asr_source.get() == "path" {
            if f.asr_path.with(|p| p.trim().is_empty()) {
                return Check::Needs("A server-side audio path is needed".into());
            }
            Ok(())
        } else {
            if f.asr_file_name.with(String::is_empty) {
                return Check::Needs("An audio file to upload is needed".into());
            }
            Ok(())
        };
        match parsed {
            Err(e) => Check::Invalid(e),
            Ok(()) if self.model_ready() => Check::Ready(self.endpoint().to_string()),
            // Under the GPU hold a GPU row does not start: as the Image lab
            // says it.
            Ok(()) if self.held_here() => Check::Ready(format!(
                "{} · GPU held: the fallback answers or it refuses",
                self.endpoint()
            )),
            // Not an error: a stopped model starts on the first request
            // (per-model containers §3.2) — it just pays a cold load.
            Ok(()) => Check::Ready(format!(
                "{} · the first run starts the model",
                self.endpoint()
            )),
        }
    }

    fn revoke(urls: &[String]) {
        for url in urls {
            let _ = web_sys::Url::revoke_object_url(url);
        }
    }

    /// Everything this page handed to the live run's players. A kept run's
    /// card revokes its own.
    fn revoke_tracks(&self) {
        if let Some(urls) = self.urls.try_get_value() {
            Self::revoke(&urls);
        }
        self.urls.try_set_value(Vec::new());
    }

    /// The run in flight is over: its live card goes, the kept one (in the
    /// history now) shows it.
    fn settle(&self) {
        self.revoke_tracks();
        self.current.set(None);
        self.result.set(None);
        self.stats.set(None);
        self.error.set(String::new());
        self.live.set(None);
    }

    /// Stop the request out: its fetch is aborted, and once the gateway has
    /// kept what came its group lands.
    fn stop(self) {
        if let Some(a) = self.aborter.get_value() {
            self.stopped.set_value(true);
            a.abort();
        }
    }

    /// The model the run in flight was sent to — what its files are named
    /// after — not whatever the picker says by the time a cold load answers
    /// (code:A5).
    fn sent_model(&self) -> String {
        self.current
            .with_untracked(|h| h.as_ref().map(|h| h.model.clone()))
            .unwrap_or_else(|| self.alias.get_untracked())
    }
}

fn now() -> f64 {
    js_sys::Date::now()
}

// ---------------------------------------------------------------------------
// The page
// ---------------------------------------------------------------------------

#[component]
pub fn AudioLab() -> impl IntoView {
    let toasts = use_toasts();
    let scope = Scope::new();
    let lab = Lab {
        models: RwSignal::new(Vec::new()),
        runtime: RwSignal::new(Vec::new()),
        alias: RwSignal::new(String::new()),
        task_sel: RwSignal::new("tts".to_string()),
        generic: RwSignal::new(false),
        voices: RwSignal::new(LabVoices::default()),
        voice_list: RwSignal::new(VoiceList::Idle),
        voice_reads: Latest::new(),
        clips: RwSignal::new(Vec::new()),
        clips_err: RwSignal::new(String::new()),
        voices_dir: RwSignal::new(String::new()),
        voice_library_active: RwSignal::new(false),
        form: Form::new(),
        list: RwSignal::new(ListStatus::Loading),
        running: RwSignal::new(false),
        current: RwSignal::new(None),
        error: RwSignal::new(String::new()),
        result: RwSignal::new(None),
        stats: RwSignal::new(None),
        history: LabHistory::new(LabKind::Audio, scope),
        live: RwSignal::new(None),
        loaded: StoredValue::new(None),
        next_run: StoredValue::new(1),
        stopped: StoredValue::new(false),
        view: RwSignal::new(LabView::Form),
        uploading: RwSignal::new(false),
        preview_clip: RwSignal::new(None),
        aborter: StoredValue::new(None),
        urls: StoredValue::new(Vec::new()),
        scope,
        toasts,
    };

    let load_models = move || {
        lab.scope.spawn(async move {
            match lab_get::<AudioLabModels>("/audio-lab/api/models".into()).await {
                Ok(m) => {
                    lab.runtime.set(
                        m.runtime
                            .into_iter()
                            .map(|r| RuntimeRow {
                                model_id: r.model_id,
                                state: r.state,
                            })
                            .collect(),
                    );
                    lab.voices_dir.set(m.voices_dir.unwrap_or_default());
                    lab.voice_library_active.set(m.voice_library_active);
                    let first = m.models.first().map(|f| f.alias.clone());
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
    let load_clips = move || {
        lab.scope.spawn(async move {
            match lab_get::<ClipList>("/audio-lab/api/refs".into()).await {
                Ok(r) => {
                    lab.clips.set(r.clips);
                    lab.clips_err.set(r.error.unwrap_or_default());
                }
                Err(e) => {
                    lab.clips.set(Vec::new());
                    lab.clips_err.set(e);
                }
            }
        });
    };
    load_models();
    load_clips();
    on_reconnect(move || {
        load_models();
        load_clips();
    });

    // The runtime rows follow the live bus once it has spoken, so a model
    // that comes up (or goes away) while the page is open is seen here.
    let live = crate::live::use_live();
    Effect::new(move |_| {
        if let Some(rows) = live.runtime.get() {
            lab.runtime.set(
                rows.into_iter()
                    .filter(|r| r.class == "audio")
                    .map(|r| RuntimeRow {
                        model_id: r.model_id,
                        state: r.state,
                    })
                    .collect(),
            );
        }
    });

    // Model change → adopt its task, and read its voices. One-way
    // (the picker never writes the alias back), so no notify-on-equal
    // ping-pong. The history stays: comparing models is what it is for.
    let model_ready = Memo::new(move |_| lab.model_ready());
    // A start waiting for its download (machine-check design §5): the flag
    // alone redraws the state chip, the bytes move inside it, so its bar
    // is not drawn anew with every `vram` frame.
    let download = Memo::new(move |_| lab.download());
    let downloading = Memo::new(move |_| download.with(Option::is_some));
    Effect::new(move |prev: Option<(String, bool)>| {
        let alias = lab.alias.get();
        let ready = model_ready.get();
        let switched = prev.as_ref().is_none_or(|(a, _)| *a != alias);
        if switched {
            lab.voices.set(LabVoices::default());
            // Picked with a task of its own ("Open in form"): that task stays.
            let loaded = lab
                .loaded
                .try_update_value(Option::take)
                .flatten()
                .as_deref()
                == Some(alias.as_str());
            if let Some(m) = lab
                .models
                .get_untracked()
                .into_iter()
                .find(|m| m.alias == alias)
                .filter(|_| !loaded)
            {
                lab.task_sel.set(m.task);
            }
        }
        if alias.is_empty() {
            lab.voice_list.set(VoiceList::Idle);
        } else {
            // Read at once, container or not: the list is lmgw's catalog. A
            // model turning ready reads it again, for the names only its
            // running container adds.
            lab.load_voices();
        }
        (alias, ready)
    });

    let stop = move || lab.stop();

    let run = move || {
        if lab.running.get_untracked() {
            return;
        }
        // A live card left by an answer that was not kept goes now.
        lab.settle();
        lab.stopped.set_value(false);
        let id = lab.next_run.get_value();
        lab.next_run.set_value(id + 1);
        let (task, endpoint) = untrack(|| {
            let mut task = task_label(&lab.task());
            if is_openai_shaped(&lab.task()) && lab.use_generic() {
                task.push_str(" · via tasks");
            }
            (task, lab.endpoint())
        });
        lab.current.set(Some(RunHead {
            id,
            model: lab.alias.get_untracked(),
            task,
            endpoint,
            at: now_hms(),
        }));
        lab.view.set(LabView::Results);
        let dispatch = match lab.build() {
            Ok(d) => d,
            Err(e) => {
                lab.toasts.err(super::lab_frame::sentence(&e));
                lab.settle();
                return;
            }
        };
        let route = untrack(|| lab.route());
        lab.running.set(true);
        let ctrl = web_sys::AbortController::new().ok();
        let signal = ctrl.as_ref().map(|c| c.signal());
        lab.aborter.set_value(ctrl);
        let t0 = now();
        // A run the lab was left during ends with it: its result has no
        // history to land in (and would leave object URLs behind).
        lab.scope.spawn(async move {
            // The group first: the request is its run. In front of the
            // history at once, its card the live one.
            let Some(group) = lab.start_group(route).await else {
                return;
            };
            let sent = kept::send(dispatch, group, signal.as_ref()).await;
            match sent {
                Err(e) => {
                    if !e.to_lowercase().contains("abort") {
                        lab.error.set(format!("not sent: {e}"));
                    }
                }
                Ok(resp) => {
                    let status = resp.status();
                    let ct = resp
                        .headers()
                        .get("content-type")
                        .unwrap_or_default()
                        .to_string();
                    let shaped = resp.headers().get("x-lmgw-speech");
                    lab.stats.set(Some(RunStats {
                        status,
                        ttfb_ms: Some(now() - t0),
                        mime: ct.clone(),
                        shaped,
                        ..Default::default()
                    }));
                    if !(200..300).contains(&status) {
                        // Read as every call reads a refusal: a `401
                        // session_required` raises the login gate.
                        if let Err(e) = crate::api::checked(resp).await {
                            lab.error.set(e.to_string());
                        }
                    } else if ct.starts_with("text/event-stream") {
                        consume_stream(lab, &resp, t0).await;
                    } else if ct.starts_with("application/json") {
                        match resp.text().await {
                            Ok(text) => match serde_json::from_str::<Value>(&text) {
                                Ok(j) => consume_json(lab, j),
                                Err(e) => lab.error.set(format!("bad response body: {e}")),
                            },
                            Err(e) => lab.error.set(e.to_string()),
                        }
                    } else {
                        match resp.binary().await {
                            Ok(bytes) => consume_binary(lab, &bytes, &ct),
                            Err(e) => lab.error.set(e.to_string()),
                        }
                    }
                }
            }
            // The kept run takes the live card's place.
            lab.land(group, lab.stopped.get_value()).await;
            lab.running.set(false);
            lab.aborter.set_value(None);
        });
    };

    on_cleanup(move || {
        lab.revoke_tracks();
        lab.aborter
            .try_with_value(|a| a.as_ref().map(web_sys::AbortController::abort));
    });

    let entries = Signal::derive(move || {
        lab.models
            .get()
            .iter()
            .map(|m| CatalogEntry {
                id: m.alias.clone(),
                source: "audiocpp".into(),
                group_label: "audio.cpp".into(),
                vendor: Some(m.family.clone()),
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
                routable: true,
            })
            .collect::<Vec<_>>()
    });
    let task_groups = Signal::derive(move || {
        let native = lab.model().map(|m| m.task).unwrap_or_default();
        GROUPS
            .iter()
            .map(|g| TaskGroup {
                label: g,
                opts: TASKS
                    .iter()
                    .filter(|t| t.group == *g)
                    .map(|t| TaskOpt {
                        id: t.id.to_string(),
                        label: t.label.to_string(),
                        tag: t.id.to_string(),
                        native: t.id == native,
                        off: None,
                    })
                    .collect(),
            })
            .collect::<Vec<_>>()
    });
    let preview = Memo::new(move |_| lab.preview());
    let check = Memo::new(move |_| lab.check());
    let filter_models = Signal::derive(move || {
        lab.models
            .with(|v| v.iter().map(|m| m.alias.clone()).collect::<Vec<_>>())
    });
    let card = Callback::new(move |id: i64| view! { <AudioCard lab=lab id=id/> }.into_any());
    let preset_now = Callback::new(move |()| kept::preset_now(lab));
    let preset_load = Callback::new(move |b: LabPresetBody| kept::preset_load(lab, b));
    // The pills the header bar shows (folded into its Facts popover in a
    // narrow pane). Which family (the `options` keys that apply) and whether
    // it streams: what the old head said and the picker does not;
    // then the container's state.
    let families = super::lab_frame::audio_family_names();
    let family_name = move || {
        lab.model()
            .and_then(|m| families.with(|n| n.get(&m.family).cloned()))
    };
    let family_pills = move || {
        lab.model().map(|m| {
            view! {
                {family_name().map(|name| {
                    view! {
                        <span
                            class="type-badge"
                            title="The model's family: it decides which settings apply"
                        >
                            {name}
                        </span>
                    }
                })}
                {(m.mode == "streaming")
                    .then(|| {
                        view! {
                            <span
                                class="chip ok"
                                title="A streaming model: its reply arrives while it is produced"
                            >
                                <i class="dot"></i>
                                "streaming"
                            </span>
                        }
                    })}
            }
        })
    };
    let state_pill = move || {
        // A start waiting for its download (machine-check
        // design §5): that is what the first run waits for.
        if downloading.get() {
            return view! {
                <crate::gpu_download::DlChip dl=Signal::derive(move || {
                    download.get().unwrap_or_default()
                })/>
            }
            .into_any();
        }
        let (cls, label, title) = if model_ready.get() {
            ("chip ok", "running", "This model's container is up")
        } else {
            // Not an error: a stopped model starts on the
            // first request (§3.2) — it just pays a cold load.
            (
                                "chip off",
                                "not loaded",
                                "The first run starts this model's own container, so it pays a cold load before the first byte",
                            )
        };
        view! {
            <span class=cls title=title>
                <i class="dot"></i>
                {label}
            </span>
        }
        .into_any()
    };

    // Typed text or a picked file: "Sign in again" keeps the page.
    crate::session::use_unsaved_input(Signal::derive(move || {
        let f = lab.form;
        [f.input, f.instructions, f.reference_text, f.asr_file_name]
            .iter()
            .any(|s| s.with(|t| !t.trim().is_empty()))
    }));
    view! {
        <LabFrame
            title="Audio lab"
            glyph=Ico::Wave
            empty="Every run lands here, newest first, and stays on the server until you delete it: one from its card, or all with Clear."
            persist="audio-lab.library"
            side_label="Voice library"
            side_badge=Signal::derive(move || {
                let n = lab.clips.with(Vec::len);
                if n == 0 { String::new() } else { n.to_string() }
            })
            side=move || view! { <VoiceLibrary lab=lab on_reload=load_clips toasts=toasts/> }
            model=move || view! { <ModelPicker value=lab.alias entries=entries status=lab.list/> }
            head=move || {
                view! {
                    <span class="lab-fold">{family_pills}</span>
                    <TaskMenu
                        value=lab.task_sel
                        groups=task_groups
                        on_pick=Callback::new(move |t: String| lab.task_sel.set(t))
                    />
                    // The same model is reachable both ways; comparing them
                    // is half the point of a bench.
                    <Show when=move || is_openai_shaped(&lab.task()) && lab.model().is_some()>
                        <label
                            class="check"
                            title="Run this model through the generic task route instead of its OpenAI-shaped one"
                        >
                            <input
                                type="checkbox"
                                prop:checked=move || lab.generic.get()
                                on:change=move |ev| lab.generic.set(event_target_checked(&ev))
                            />
                            <span class="mono-sm">"via /v1/tasks/run"</span>
                        </label>
                    </Show>
                }
            }
            actions=move || {
                view! {
                    <span class="lab-fold">{state_pill}</span>
                    <FactsMenu
                        n=Signal::derive(move || {
                            lab.model().map_or(0, |m| {
                                usize::from(family_name().is_some()) + usize::from(m.mode == "streaming")
                            }) + 1
                        })
                        tone=Signal::derive(|| "")
                        btn_class="lab-facts-btn"
                        title="The picked model's facts and its state"
                        pills=move || view! { {family_pills} {state_pill} }
                    />
                    <Show when=move || !lab.use_generic() && lab.task() == "tts">
                        <PresetsMenu
                            lab=LabKind::Audio
                            kind=LabPresetKind::AudioSettings
                            title="Speech presets"
                            current=preset_now
                            on_load=preset_load
                        />
                    </Show>
                    <button
                        class="icon-btn lab-reload"
                        title="Reload the served model list and the voice library"
                        aria-label="Reload"
                        on:click=move |_| {
                            load_models();
                            load_clips();
                        }
                    >
                        <Icon ico=Ico::Refresh/>
                    </button>
                }
            }
            form=move || {
                view! {
                    <Notices lab=lab on_retry=load_models/>
                    {move || {
                        if lab.use_generic() {
                            view! { <GenericPanel lab=lab/> }.into_any()
                        } else if lab.task() == "tts" {
                            view! { <TtsPanel lab=lab/> }.into_any()
                        } else {
                            view! { <AsrPanel lab=lab/> }.into_any()
                        }
                    }}
                    <details class="req-card">
                        <summary>
                            "Request — "
                            <span class="mono-sm">{move || lab.endpoint()}</span>
                        </summary>
                        <pre class="preset">{move || preview.get()}</pre>
                    </details>
                }
            }
            results=move || {
                view! {
                    {move || {
                        // Until its group is made; then the group's card is
                        // the live one, while the history holds it.
                        let carded = lab.live.get().is_some_and(|id| {
                            lab.history.groups.with(|v| v.iter().any(|g| g.id == id))
                        });
                        lab.current
                            .get()
                            .filter(|_| !carded)
                            .map(|head| {
                                view! {
                                    <RunCard
                                        head=head
                                        lab=lab
                                        live=true
                                        on_stop=Callback::new(move |()| stop())
                                    />
                                }
                            })
                    }}
                    <HistoryList history=lab.history card=card/>
                }
            }
            results_n=Signal::derive(move || lab.history.total.get() as usize)
            also_shown=Signal::derive(move || lab.current.with(Option::is_some))
            results_read=lab.history.read()
            check=check
            run_label=Signal::derive(move || lab.run_label().to_string())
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
// Response consumption
// ---------------------------------------------------------------------------

/// A complete audio file (or a JSON envelope carrying one) — nothing to
/// assemble, the server already produced a playable container.
fn consume_json(lab: Lab, j: Value) {
    let r = result::from_json(&j, &lab.sent_model(), &[]);
    lab.urls.update_value(|v| v.extend(r.urls.iter().cloned()));
    lab.stats.update(|s| {
        if let Some(s) = s {
            if r.bytes.is_some() {
                s.bytes = r.bytes;
            }
            s.wall_ms = r.timing["wall_ms"].as_f64();
            s.audio_ms = r.timing["audio_duration_ms"].as_f64();
            s.rtf = r.timing["rtf"].as_f64().filter(|v| v.is_finite());
        }
    });
    lab.result.set(Some(r.result));
}

fn consume_binary(lab: Lab, bytes: &[u8], mime: &str) {
    let r = result::from_binary(bytes, mime, &lab.sent_model());
    lab.urls.update_value(|v| v.extend(r.urls.iter().cloned()));
    lab.stats.update(|s| {
        if let Some(s) = s {
            s.bytes = r.bytes;
        }
    });
    lab.result.set(Some(r.result));
}

/// SSE covers both streaming shapes: `speech.audio.delta` (base64 PCM, which is
/// reassembled and wrapped in a WAV header from the declared format) and
/// `transcript.text.delta` (text, appended live so a long transcription shows
/// progress). A stream can carry both.
async fn consume_stream(lab: Lab, resp: &gloo_net::http::Response, t0: f64) {
    let acc = Rc::new(RefCell::new(StreamAcc::default()));
    let first = Rc::new(Cell::new(false));
    lab.result.set(Some(RunResult::default()));
    {
        let acc = acc.clone();
        let _ = read_sse(resp, move |ev| {
            if !first.get() {
                first.set(true);
                lab.stats.update(|s| {
                    if let Some(s) = s {
                        s.ttfb_ms = Some(now() - t0);
                    }
                });
            }
            let live_text = matches!(ev, AudioEvent::TextDelta(_) | AudioEvent::TextDone(_));
            let is_err = matches!(ev, AudioEvent::Error(_));
            let mut a = acc.borrow_mut();
            a.apply(ev);
            if is_err {
                lab.error.set(a.error.clone().unwrap_or_default());
            }
            if live_text {
                lab.result.set(Some(RunResult {
                    text: a.text.clone(),
                    ..Default::default()
                }));
            }
        })
        .await;
    }
    let acc = acc.borrow();
    let f = lab.form;
    let pcm = result::Pcm::read(
        &f.pcm_rate.get_untracked(),
        &f.pcm_channels.get_untracked(),
        &f.pcm_bits.get_untracked(),
    );
    let r = result::from_stream(&acc, pcm, &lab.sent_model());
    lab.urls.update_value(|v| v.extend(r.urls.iter().cloned()));
    if r.bytes.is_some() {
        lab.stats.update(|s| {
            if let Some(s) = s {
                s.bytes = r.bytes;
            }
        });
    }
    lab.result.set(Some(r.result));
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
                        what="the audio model list"
                        error=Signal::derive(move || Some(e.clone()))
                        retry=Callback::new(move |()| on_retry())
                    />
                }
                    .into_any()
            }
            ListStatus::Ready if lab.models.with(Vec::is_empty) => {
                view! {
                    <div class="notice">
                        "No audio models yet. Add one: "
                        <A href="/models">"Models"</A>
                        " → Audio model from the catalog."
                    </div>
                }
                    .into_any()
            }
            _ => ().into_any(),
        }}
        // As the Image lab says it; a CPU row serves under the hold.
        {move || {
            lab.held_here()
                .then(|| {
                    view! {
                        <div class="notice warn">
                            <b>"The GPU is held"</b>
                            "Local models are paused. A request either answers from this row's "
                            "fallback alias or refuses with "
                            <span class="mono-sm">"gpu_hold"</span>
                            " — release the hold from the On hold pill at the foot of the sidebar to run it here."
                        </div>
                    }
                })
        }}
        {move || {
            let sel = lab.task_sel.get();
            lab.model()
                .filter(|m| m.task != sel)
                .map(|m| {
                    view! {
                        <div class="notice">
                            {format!(
                                "Form only: {} is a \"{}\" model. audio.cpp routes by the model, not by this picker — the request below is sent as-is.",
                                m.alias,
                                task_label(&m.task),
                            )}
                        </div>
                    }
                })
        }}
    }
}

// ---------------------------------------------------------------------------
// Panels
// ---------------------------------------------------------------------------

#[component]
fn TtsPanel(lab: Lab) -> impl IntoView {
    let f = lab.form;
    let voice_opts = Signal::derive(move || {
        let current = f.voice.get();
        lab.voices.with(|v| voices::voice_options(v, &current))
    });
    let clip_opts = Signal::derive(move || {
        std::iter::once((String::new(), "(none)".to_string()))
            .chain(lab.clips.get().into_iter().map(|c| (c.server_path, c.name)))
            .collect::<Vec<_>>()
    });
    let format_opts = Signal::derive(|| {
        vec![
            (String::new(), "wav (default)".to_string()),
            ("json".to_string(), "json (base64 wav)".to_string()),
            ("pcm".to_string(), "pcm".to_string()),
        ]
    });
    let bits_opts = Signal::derive(|| {
        vec![
            ("16".to_string(), "16 (s16le)".to_string()),
            ("32".to_string(), "32 (f32le)".to_string()),
        ]
    });
    view! {
        <PromptField title="Text" value=f.input placeholder="Text to synthesize…"/>

        <PrefGroup title="Voice">
            <ComboRow title="Built-in voice or preset" value=f.voice options=voice_opts placeholder="(none)"/>
            <ComboRow title="Reference clip" value=f.voice_ref options=clip_opts placeholder="(none)"/>
            <EntryRow
                title="Instructions"
                sub="Delivery or style guidance, where the model takes it"
                value=f.instructions
                placeholder="e.g. read this slowly and warmly"
                wide=true
            />
            <EntryRow
                title="Reference text"
                sub="The transcript of the reference clip"
                value=f.reference_text
                placeholder="What the reference clip says"
                wide=true
            />
        </PrefGroup>
        <VoiceListNote lab=lab/>
        <HeldNote lab=lab/>
        <MissingVoices lab=lab/>
        <Show when=move || {
            lab.voice_list.get() == VoiceList::Loaded && lab.voices.with(voices::no_built_in)
        }>
            <p class="dim mini-note">
                "This model reports no built-in voices, so cloning families need a reference clip. "
                "Upload one on the right — it is written to the audio models dir, which the container sees read-only at "
                <span class="mono-sm">"/models/voices"</span> "."
            </p>
        </Show>

        <PrefGroup title="Synthesis">
            <EntryRow title="Seed" value=f.seed placeholder="model default"/>
            <EntryRow title="Max tokens" value=f.max_tokens placeholder="model default"/>
            <EntryRow title="Speed" value=f.speed placeholder="1.0 · model default"/>
            <EntryRow title="Language" value=f.language placeholder="model default"/>
            <ComboRow
                title="Response format"
                value=f.response_format
                options=format_opts
                placeholder="wav (default)"
            />
            <Show when=move || lab.streaming_model()>
                <SwitchRow title="Stream" sub="Server-sent events carrying PCM" value=f.stream/>
            </Show>
        </PrefGroup>
        <Show when=move || f.stream.get()>
            <PrefGroup
                title="PCM stream"
                desc="A PCM stream carries no format header, so these values are a declaration, not a measurement — they only decide how the received bytes are wrapped for playback. Getting them wrong yields audio at the wrong pitch, not an error."
            >
                <EntryRow title="Sample rate" value=f.pcm_rate placeholder="24000"/>
                <EntryRow title="Channels" value=f.pcm_channels placeholder="1"/>
                <ComboRow title="Bit depth" value=f.pcm_bits options=bits_opts placeholder="16 (s16le)"/>
            </PrefGroup>
        </Show>

        <PrefGroup title="Advanced parameters">
            <TextRow
                mono=true
                title="Options"
                sub="JSON passed through to the model family"
                wire="options"
                value=f.options
                placeholder=r#"{"temperature": 0.8, "top_p": 0.9}"#
            />
        </PrefGroup>
    }
}

#[component]
fn AsrPanel(lab: Lab) -> impl IntoView {
    let f = lab.form;
    let upload = move || f.asr_source.get() == "upload";
    let file_sub = move || {
        let name = f.asr_file_name.get();
        if name.is_empty() {
            "No file chosen".to_string()
        } else {
            name
        }
    };
    let pick = Callback::new(move |ev: web_sys::Event| {
        let el: web_sys::HtmlInputElement = event_target(&ev);
        let file = el.files().and_then(|l| l.get(0));
        // A kept upload still being fetched is not put over the file
        // picked by hand.
        f.asr_reads.next();
        f.asr_file_name
            .set(file.as_ref().map(|x| x.name()).unwrap_or_default());
        f.asr_file.set_value(file);
    });
    let desc = move || {
        if upload() {
            "Uploaded bytes go through the gateway's multipart re-encode — the same path an OpenAI Whisper client takes."
        } else {
            ""
        }
    };
    view! {
        <PrefGroup title="Audio" desc=desc>
            <ActionRow title="Source" sub=move || if upload() { "A file, sent as multipart" } else { "A path on the server, sent as JSON" }>
                <div class="seg" role="group" aria-label="Source">
                    <button
                        type="button"
                        class="seg-btn"
                        class:active=move || upload()
                        aria-pressed=move || upload().to_string()
                        title="Upload a file (multipart)"
                        on:click=move |_| f.asr_source.set("upload".into())
                    >
                        "Upload"
                    </button>
                    <button
                        type="button"
                        class="seg-btn"
                        class:active=move || !upload()
                        aria-pressed=move || (!upload()).to_string()
                        title="A server-side path (JSON)"
                        on:click=move |_| f.asr_source.set("path".into())
                    >
                        "Server path"
                    </button>
                </div>
            </ActionRow>
            <Show
                when=upload
                fallback=move || {
                    view! {
                        <EntryRow
                            title="Path as the container sees it"
                            value=f.asr_path
                            placeholder="/models/voices/clip.wav"
                            mono=true
                            wide=true
                        />
                        <Show when=move || !lab.clips.with(Vec::is_empty)>
                            <StackRow title="From the voice library">
                                <div class="row clip-picks">
                                    <For each=move || lab.clips.get() key=|c| c.name.clone() let:c>
                                        {
                                            let path = c.server_path.clone();
                                            view! {
                                                <button
                                                    class="btn sm mono-sm"
                                                    on:click=move |_| f.asr_path.set(path.clone())
                                                >
                                                    {c.name.clone()}
                                                </button>
                                            }
                                        }
                                    </For>
                                </div>
                            </StackRow>
                        </Show>
                    }
                }
            >
                <ActionRow title="File" sub=file_sub>
                    <FilePick accept="audio/*" title="Pick the audio to transcribe" on_file=pick/>
                </ActionRow>
            </Show>
            <EntryRow title="Language" value=f.language placeholder="auto"/>
            // Streaming rides the multipart route only, so the toggle is not
            // offered for a server-side path (where it would silently do nothing).
            <Show when=move || lab.streaming_model() && upload() && !f.asr_details.get()>
                <SwitchRow title="Stream the transcript" sub="Server-sent events; an upload only" value=f.asr_stream/>
            </Show>
            <Show when=move || !f.asr_stream.get()>
                <SwitchRow
                    title="Detailed result"
                    sub="Words, segments and speaker turns"
                    value=f.asr_details
                />
            </Show>
        </PrefGroup>
        <Explain summary="The details come from the model, not from the route." persist="audio-lab.explain.details">
            "A model that does not align words or separate speakers answers with text and "
            "timing either way. Streaming and details are exclusive — a transcript delta has "
            "nowhere to carry them."
        </Explain>
        <Explain summary="Live microphone transcription is not offered here." persist="audio-lab.explain.live">
            "It is a different route ("
            <span class="mono-sm">"/v1/audio/transcriptions/live"</span>
            "): it needs a duplex chunked upload the gateway does not proxy and a browser cannot drive."
        </Explain>
    }
}

#[component]
fn GenericPanel(lab: Lab) -> impl IntoView {
    let f = lab.form;
    let by = move |pick: fn(Widget) -> bool| {
        task_fields(&lab.task())
            .iter()
            .filter(|n| field_spec(n).is_some_and(|s| pick(s.widget)))
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
    };
    let wide = move || by(|w| matches!(w, Widget::Textarea | Widget::Clip));
    let narrow = move || by(|w| matches!(w, Widget::Text | Widget::Int | Widget::Float));
    let flags = move || by(|w| w == Widget::Bool);
    view! {
        <PrefGroup title=move || format!("{} request", task_label(&lab.task()))>
            <For each=wide key=|n| n.clone() let:name>
                <FieldView name=name lab=lab/>
            </For>
            <For each=narrow key=|n| n.clone() let:name>
                <FieldView name=name lab=lab/>
            </For>
            <For each=flags key=|n| n.clone() let:name>
                <FieldView name=name lab=lab/>
            </For>
            <Show when=move || task_fields(&lab.task()).is_empty()>
                <StackRow>
                    <span class="dim">
                        "No field list for this task — use the overrides below; the request object is passed through untouched."
                    </span>
                </StackRow>
            </Show>
        </PrefGroup>

        <PrefGroup title="Request overrides">
            <TextRow
                mono=true
                title="Overrides"
                sub="JSON merged into request last — it reaches fields with no row above"
                value=f.task_json
                placeholder=r#"{"options": {"num_inference_steps": 10}}"#
            />
            <Show when=move || lab.streaming_model()>
                <SwitchRow
                    title="Use /v1/tasks/stream"
                    sub="A buffered event list"
                    value=f.task_stream
                />
            </Show>
        </PrefGroup>
    }
}

/// One row for a `/v1/tasks/run` request field. `clip` fields get the
/// voice-library picker *and* a free-text path, because audio.cpp resolves them
/// on its own filesystem and a clip may live outside the library.
#[component]
fn FieldView(name: String, lab: Lab) -> impl IntoView {
    let Some(spec) = field_spec(&name) else {
        return ().into_any();
    };
    let f = lab.form;
    let key = name.clone();
    let (label, hint) = field_words(&lab.task(), spec);
    if spec.widget == Widget::Bool {
        // A local switch mirrored into the map, one way and guarded.
        let on = RwSignal::new(
            f.task_flags
                .get_untracked()
                .get(&key)
                .copied()
                .unwrap_or(false),
        );
        let k = key.clone();
        Effect::new(move |_| {
            let v = on.get();
            let same = f
                .task_flags
                .with_untracked(|m| m.get(&k).copied().unwrap_or(false) == v);
            if !same {
                f.task_flags.update(|m| {
                    m.insert(k.clone(), v);
                });
            }
        });
        return view! { <SwitchRow title=label wire=spec.name value=on/> }.into_any();
    }

    // A local mirror per field keeps typing cheap and lets the clip picker and
    // its free-text twin drive one value; the write-through is one-way and
    // guarded, so it cannot ping-pong with the map.
    let local = RwSignal::new(
        f.task_values
            .get_untracked()
            .get(&key)
            .cloned()
            .unwrap_or_default(),
    );
    let k = key.clone();
    Effect::new(move |_| {
        let v = local.get();
        let same = f
            .task_values
            .with_untracked(|m| m.get(&k).map(String::as_str) == Some(v.as_str()));
        if !same {
            f.task_values.update(|m| {
                m.insert(k.clone(), v);
            });
        }
    });

    // The hint (allowed values, the default) is the row's subtitle, which
    // wraps, so it is always shown in full; the placeholder stays short.
    let placeholder = if hint.is_empty() || hint.contains("blank") {
        "model default"
    } else {
        ""
    };
    let sub = hint;
    match spec.widget {
        Widget::Textarea => view! {
            <TextRow title=label wire=spec.name value=local/>
        }
        .into_any(),
        Widget::Clip => {
            let clip_opts = Signal::derive(move || {
                std::iter::once((String::new(), "(none)".to_string()))
                    .chain(lab.clips.get().into_iter().map(|c| (c.server_path, c.name)))
                    .collect::<Vec<_>>()
            });
            view! {
                <StackRow title=label wire=spec.name>
                    <div class="clip-row">
                        <Select value=local options=clip_opts placeholder="(none)"/>
                        <input
                            class="input mono"
                            aria-label=format!("{label} path")
                            placeholder="/models/voices/clip.wav"
                            prop:value=move || local.get()
                            on:input=move |ev| local.set(event_target_value(&ev))
                        />
                    </div>
                </StackRow>
            }
            .into_any()
        }
        _ => view! {
            <EntryRow title=label sub=sub wire=spec.name value=local placeholder=placeholder/>
        }
        .into_any(),
    }
}

// ---------------------------------------------------------------------------
// Result
// ---------------------------------------------------------------------------

/// One run in the results column: which model, which task, which route and
/// when; then what came back, or why nothing did.
#[component]
fn RunCard(
    head: RunHead,
    lab: Lab,
    /// The run in flight: it reads the live signals and offers Stop.
    #[prop(optional)]
    live: bool,
    #[prop(optional)] on_stop: Option<Callback<()>>,
) -> impl IntoView {
    let rate_field = lab.form.timeline_rate;
    let body = move || {
        result_body(
            lab.result.get().unwrap_or_default(),
            lab.stats.get(),
            lab.error.get(),
            rate_field,
        )
    };
    view! {
        <div class="card result-card">
            <div class="run-head">
                <span class="run-model mono-sm" title=head.model.clone()>
                    {head.model.clone()}
                </span>
                <span class="type-badge">{head.task.clone()}</span>
                <span class="mono-sm dim">{head.endpoint}</span>
                <span class="spacer"></span>
                {live
                    .then(|| {
                        view! {
                            <span class="chip info" data-state="running">
                                <i class="dot"></i>
                                "running…"
                            </span>
                            {on_stop
                                .map(|stop| {
                                    view! {
                                        <button class="btn danger sm" on:click=move |_| stop.run(())>
                                            "Stop"
                                        </button>
                                    }
                                })}
                        }
                    })}
                <span class="mono-sm dim">{head.at.clone()}</span>
            </div>
            {body}
        </div>
    }
}

/// What one run brought back: players, text, timelines, raw events or JSON,
/// the error, and the numbers.
fn result_body(
    r: RunResult,
    s: Option<RunStats>,
    error: String,
    rate_field: RwSignal<String>,
) -> impl IntoView {
    let result_rate = r.result_rate();
    // Read where the cells render, so typing a rate re-reads the spans
    // without rebuilding the card (and the field being typed in).
    let rate = Signal::derive(move || timeline_rate(result_rate, &rate_field.get()));
    let has_timeline = r.has_timeline();
    let needs_rate = r.rows_need_rate();
    let locked = result_rate.is_some();
    let raw_json = r
        .json
        .clone()
        .filter(|_| r.tracks.is_empty() && r.text.is_empty() && !has_timeline);
    view! {
        {(!error.is_empty()).then(|| view! { <div class="notice err">{error}</div> })}
        {r
            .tracks
            .iter()
            .map(|t| {
                view! {
                    {(!t.id.is_empty())
                        .then(|| {
                            view! { <div class="track-name">{t.id.clone()}</div> }
                        })}
                    <AudioPlayer src=Some(t.url.clone())/>
                    <div class="row">
                        <a class="btn ghost sm" href=t.url.clone() download=t.name.clone()>
                            {format!("Save {}…", t.name)}
                        </a>
                        <span class="dim mono-sm">
                            {format!(
                                "{}{}",
                                fmt_bytes(t.size as u64),
                                t.sample_rate.map(|r| format!(" · {r:.0} Hz")).unwrap_or_default(),
                            )}
                        </span>
                    </div>
                }
            })
            .collect::<Vec<_>>()}
        {(!r.text.is_empty())
            .then(|| {
                view! {
                    <div class="transcript">{r.text.clone()}</div>
                    {(!r.language.is_empty())
                        .then(|| {
                            view! {
                                <div class="dim mini-note">{format!("language: {}", r.language)}</div>
                            }
                        })}
                }
            })}
        {(has_timeline && needs_rate)
            .then(|| {
                view! {
                    <div class="field rate-field">
                        <label>"timeline rate (Hz)"</label>
                        <input
                            class="input mono w-num"
                            disabled=locked
                            title=if locked {
                                "the result states its own sample rate"
                            } else {
                                "analysis spans are sample indices; audio.cpp resamples to 16 kHz"
                            }
                            prop:value=move || rate_field.get()
                            on:input=move |ev| rate_field.set(event_target_value(&ev))
                        />
                    </div>
                }
            })}
        {(!r.segments.is_empty())
            .then(|| {
                view! {
                    <Timeline
                        title="Speech segments"
                        rows=r.segments.clone()
                        cols=vec!["text"]
                        rate=rate
                    />
                }
            })}
        {(!r.speaker_turns.is_empty())
            .then(|| {
                view! {
                    <Timeline
                        title="Speaker turns"
                        rows=r.speaker_turns.clone()
                        cols=vec!["speaker_id", "text"]
                        rate=rate
                    />
                }
            })}
        {(!r.words.is_empty())
            .then(|| {
                view! {
                    <Timeline title="Word timings" rows=r.words.clone() cols=vec!["word"] rate=rate/>
                }
            })}
        {r
            .events
            .clone()
            .map(|events| {
                view! {
                    <details class="lab-details">
                        <summary>{format!("Stream events — {}", events.len())}</summary>
                        <pre class="preset">
                            {serde_json::to_string_pretty(&events).unwrap_or_default()}
                        </pre>
                    </details>
                }
            })}
        {raw_json
            .map(|j| {
                view! {
                    <details class="lab-details" open>
                        <summary>"Response JSON"</summary>
                        <pre class="preset">{serde_json::to_string_pretty(&j).unwrap_or_default()}</pre>
                    </details>
                }
            })}
        {s
            .map(|s| {
                let mut parts = vec![
                    format!("status {}", s.status),
                    format!("ttfb {}", fmt_ms(s.ttfb_ms)),
                    format!("total {}", fmt_ms(s.total_ms)),
                ];
                if let Some(b) = s.bytes {
                    parts.push(format!("size {}", fmt_bytes(b as u64)));
                }
                if s.wall_ms.is_some() {
                    parts.push(format!("infer {}", fmt_ms(s.wall_ms)));
                }
                if s.audio_ms.is_some() {
                    parts.push(format!("audio {}", fmt_ms(s.audio_ms)));
                }
                if let Some(rtf) = s.rtf {
                    parts.push(format!("rtf {rtf:.3}"));
                }
                view! {
                    <div class="lab-stats mono-sm dim">
                        <span>{parts.join(" · ")}</span>
                        <span>{s.mime}</span>
                    </div>
                    {s
                        .shaped
                        .map(|h| {
                            view! {
                                <div
                                    class="dim mini-note mono-sm"
                                    title="The x-lmgw-speech header: what lmgw changed in the request for this model"
                                >
                                    {format!("shaped: {h}")}
                                </div>
                            }
                        })}
                }
            })}
    }
}

#[component]
fn Timeline(
    title: &'static str,
    rows: Vec<Value>,
    cols: Vec<&'static str>,
    rate: Signal<f64>,
) -> impl IntoView {
    let n = rows.len();
    view! {
        <details class="lab-details" open>
            <summary>{format!("{title} — {n}")}</summary>
            <div class="table-scroll">
                <table class="data">
                    <thead>
                        <tr>
                            <th>"start"</th>
                            <th>"end"</th>
                            {cols.iter().map(|c| view! { <th>{*c}</th> }).collect::<Vec<_>>()}
                            <th>"conf"</th>
                        </tr>
                    </thead>
                    <tbody>
                        {rows
                            .iter()
                            .map(|row| {
                                let (start, end) = (
                                    (row["start"].as_f64(), row["start_sample"].as_f64()),
                                    (row["end"].as_f64(), row["end_sample"].as_f64()),
                                );
                                view! {
                                    <tr>
                                        <td class="num">
                                            {move || time_text(start.0, start.1, rate.get())}
                                        </td>
                                        <td class="num">{move || time_text(end.0, end.1, rate.get())}</td>
                                        {cols
                                            .iter()
                                            .map(|c| {
                                                let v = &row[*c];
                                                let text = v
                                                    .as_str()
                                                    .map(str::to_string)
                                                    .unwrap_or_else(|| {
                                                        if v.is_null() {
                                                            String::new()
                                                        } else {
                                                            v.to_string()
                                                        }
                                                    });
                                                view! { <td class="wrap">{text}</td> }
                                            })
                                            .collect::<Vec<_>>()}
                                        <td class="num">
                                            {row["confidence"]
                                                .as_f64()
                                                .map(|c| format!("{c:.3}"))
                                                .unwrap_or_else(|| "–".to_string())}
                                        </td>
                                    </tr>
                                }
                            })
                            .collect::<Vec<_>>()}
                    </tbody>
                </table>
            </div>
        </details>
    }
}

// ---------------------------------------------------------------------------
// Voice library
// ---------------------------------------------------------------------------

#[component]
fn VoiceLibrary(
    lab: Lab,
    on_reload: impl Fn() + Copy + Send + Sync + 'static,
    toasts: crate::widgets::Toasts,
) -> impl IntoView {
    let upload = move |ev: web_sys::Event| {
        let el: web_sys::HtmlInputElement = event_target(&ev);
        let Some(files) = el.files() else { return };
        if files.length() == 0 {
            return;
        }
        let Ok(form) = web_sys::FormData::new() else {
            return;
        };
        for i in 0..files.length() {
            if let Some(file) = files.get(i) {
                let _ = form.append_with_blob_and_filename("file", &file, &file.name());
            }
        }
        el.set_value(""); // so re-picking the same file fires again
        lab.uploading.set(true);
        spawn_local(async move {
            let sent = match Request::post("/audio-lab/api/refs").body(form) {
                Ok(req) => req.send().await.map_err(|e| e.to_string()),
                Err(e) => Err(e.to_string()),
            };
            match sent {
                Ok(resp) => match finish::<ClipsUploaded>(resp).await {
                    Ok(r) => {
                        lab.clips.set(r.clips);
                        lab.clips_err.set(String::new());
                        let failed: Vec<String> = r
                            .transcribed
                            .iter()
                            .filter_map(|t| match t {
                                ClipTranscription::Failed(f) => Some(f.transcribe_error.clone()),
                                ClipTranscription::Written(_) => None,
                            })
                            .collect();
                        let by = r
                            .transcribed
                            .first()
                            .and_then(|t| match t {
                                ClipTranscription::Written(w) => Some(w.provenance.by.as_str()),
                                ClipTranscription::Failed(_) => None,
                            })
                            .map(|by| format!(" by {by}"))
                            .unwrap_or_default();
                        match (r.transcribed.len(), failed.first()) {
                            (0, _) => toasts.ok_for("Uploading the clip", "Clip uploaded"),
                            (_, None) => toasts.ok_for(
                                "Uploading the clip",
                                format!("Clip uploaded and transcribed{by}"),
                            ),
                            (_, Some(why)) => toasts.warn_for(
                                "Uploading the clip",
                                format!("Clip uploaded, not transcribed: {why}"),
                            ),
                        }
                    }
                    Err(e) => lab.clips_err.set(e),
                },
                Err(e) => lab.clips_err.set(e),
            }
            lab.uploading.set(false);
        });
    };

    // The transcript index audio.cpp reads (`<voice>|<text>` per line). Saved
    // on blur rather than behind a button: one input per clip, and a row of
    // Save buttons would be the only thing in this panel that needs one.
    let save_text = move |voice: String, text: String| {
        spawn_local(async move {
            let url = format!("/audio-lab/api/refs/{}/text", enc(&voice));
            let body = json!({ "transcript": text });
            match lab_post_json::<ClipsAck>(url, body).await {
                Ok(r) => {
                    lab.clips.set(r.clips);
                    lab.clips_err.set(String::new());
                }
                Err(e) => lab.clips_err.set(e),
            }
        });
    };

    // A speech-to-text model writes the transcript (audio-class gap
    // 5): the setting's, `Settings → Model containers → Audio → Clip transcripts`.
    // One at a time — the clip being transcribed, or `*` for all missing.
    let transcribing = RwSignal::new(None::<String>);
    let transcribe_title = StoredValue::new(format!(
        "Transcribe: writes the transcript with the speech-to-text model of {}, replacing this one",
        lmgw_api_types::settings_labels::CLIP_TRANSCRIPTS_AT
    ));
    let transcribe = move |name: String| {
        transcribing.set(Some(name.clone()));
        spawn_local(async move {
            let url = format!("/audio-lab/api/refs/{}/transcribe", enc(&name));
            match lab_post_json::<ClipTranscribed>(url, json!({})).await {
                Ok(r) => {
                    lab.clips.set(r.clips);
                    lab.clips_err.set(String::new());
                    // Who wrote it, a fallback named as one (review V1).
                    toasts.ok_for("Transcribing the clip", r.message);
                }
                Err(e) => lab.clips_err.set(e),
            }
            transcribing.set(None);
        });
    };
    let transcribe_missing = move |_| {
        transcribing.set(Some("*".into()));
        spawn_local(async move {
            match crate::api::post::<VoiceTranscribed, _>("/api/op/voice_transcribe", &json!({}))
                .await
            {
                Ok(done) => match done.failed.is_empty() {
                    false => toasts.warn_for("Transcribing the clips", done.message),
                    true => toasts.ok_for("Transcribing the clips", done.message),
                },
                Err(e) => lab.clips_err.set(e.to_string()),
            }
            transcribing.set(None);
            on_reload();
        });
    };

    let delete = move |name: String| {
        spawn_local(async move {
            let url = format!("/audio-lab/api/refs/{}/delete", enc(&name));
            match lab_post_empty::<ClipsAck>(url).await {
                Ok(r) => {
                    toasts.ok_for("Deleting the clip", format!("Deleted '{name}'"));
                    if !lab.scope.alive() {
                        return;
                    }
                    lab.clips.set(r.clips);
                    lab.clips_err.set(String::new());
                    if lab.preview_clip.get_untracked().as_deref() == Some(name.as_str()) {
                        lab.preview_clip.set(None);
                    }
                }
                Err(e) => lab.clips_err.set(e),
            }
        });
    };

    view! {
        <div class="lab-help">
            <p class="dim mini-note">
                "Reference clips live in the audio models dir and reach the container read-only as "
                <span class="mono-sm">"/models/voices/<name>"</span>
                " — which is what a " <span class="mono-sm">"voice_ref"</span>
                " needs, since audio.cpp takes a server path rather than an upload."
            </p>
            {move || {
                match lab.voice_library_active.get() {
                    true => {
                        view! {
                            <p class="dim mini-note">
                                "This directory is the class's voice library, so a clip's name is "
                                "also a voice: " <span class="mono-sm">
                                    r#""voice": "<name>""#
                                </span>
                                " clones it, and the line below it is sent as the reference text."
                            </p>
                        }
                            .into_any()
                    }
                    false => {
                        view! {
                            <p class="dim mini-note">
                                "The voice library under "
                                <a href=super::settings::href("audio.voice_dir")>
                                    "Settings → Model containers → Audio"
                                </a>
                                " does not point here, so these clips are reachable as a " <span class="mono-sm">"voice_ref"</span>
                                " path only. Set it to " <span class="mono-sm">"/models/voices"</span>
                                " to clone them by name."
                            </p>
                        }
                            .into_any()
                    }
                }
            }}
            <div class="row vl-lib-head">
                <FilePick
                    accept="audio/*"
                    label="Upload clips…"
                    title="Upload reference clips into the audio models dir"
                    multiple=true
                    disabled=Signal::derive(move || lab.uploading.get())
                    on_file=Callback::new(upload)
                />
                <Show when=move || lab.uploading.get()>
                    <span class="chip info">
                        <i class="dot"></i>
                        "uploading…"
                    </span>
                </Show>
            </div>
            {move || {
                let e = lab.clips_err.get();
                (!e.is_empty()).then(|| view! { <div class="notice err">{e}</div> })
            }}
            <div class="clip-list">
                <Show
                    when=move || !lab.clips.get().is_empty()
                    fallback=|| view! { <div class="empty">"No clips yet."</div> }
                >
                    // Keyed on the transcript too, so a transcript written by
                    // the server shows in the row's box.
                    <For
                        each=move || lab.clips.get()
                        key=|c| (c.name.clone(), c.transcript.clone())
                        let:c
                    >
                        {
                            let name = c.name.clone();
                            let (n2, n3, n4) = (name.clone(), name.clone(), name.clone());
                            let text_sig = RwSignal::new(c.transcript.clone());
                            let voice = c.voice.clone();
                            view! {
                                <div class="clip-entry">
                                <div class="clip-item" title=c.server_path.clone()>
                                    <span class="n" title=c.name.clone()>{c.name.clone()}</span>
                                    <span class="dim mono-sm">{fmt_bytes(c.size)}</span>
                                    <button
                                        class="icon-btn sm"
                                        title="Preview"
                                        aria-label="Preview"
                                        on:click=move |_| lab.preview_clip.set(Some(n2.clone()))
                                    >
                                        <Icon ico=Ico::Play/>
                                    </button>
                                    <button
                                        class="btn ghost sm clip-transcribe"
                                        title=transcribe_title.get_value()
                                        // Another clip's transcript on its way:
                                        // one at a time. This clip's own: the
                                        // button keeps the focus and waits.
                                        disabled={
                                            let n = n4.clone();
                                            move || transcribing.with(|t| t.as_ref().is_some_and(|t| *t != n))
                                        }
                                        aria-busy={
                                            let n = n4.clone();
                                            move || transcribing.with(|t| t.as_ref() == Some(&n)).then_some("true")
                                        }
                                        aria-disabled={
                                            let n = n4.clone();
                                            move || transcribing.with(|t| t.as_ref() == Some(&n)).then_some("true")
                                        }
                                        on:click=move |_| {
                                            if transcribing.with_untracked(Option::is_none) {
                                                transcribe(n4.clone());
                                            }
                                        }
                                    >
                                        "Transcribe"
                                    </button>
                                    <ConfirmButton
                                        label=""
                                        icon=|| view! { <Icon ico=Ico::Trash/> }
                                        confirm="Delete?"
                                        class="btn ghost sm del"
                                        title="Delete this clip"
                                        on_confirm=Callback::new(move |()| delete(n3.clone()))
                                    />
                                </div>
                                <div class="clip-text">
                                    <input
                                        class="input mono-sm"
                                        aria-label="What this clip says"
                                        title="What this clip says"
                                        placeholder="What this clip says"
                                        prop:value=move || text_sig.get()
                                        on:input=move |ev| text_sig.set(event_target_value(&ev))
                                        on:change=move |_| save_text(
                                            voice.clone(),
                                            text_sig.get_untracked(),
                                        )
                                    />
                                </div>
                                </div>
                            }
                        }
                    </For>
                </Show>
            </div>
            {move || {
                lab.preview_clip
                    .get()
                    .map(|name| {
                        view! {
                            <AudioPlayer
                                src=Some(format!("/audio-lab/api/refs/{}", enc(&name)))
                                autoplay=true
                            />
                        }
                    })
            }}
            <Show when=move || transcribing.get().is_some()>
                <div class="chip info">
                    <i class="dot"></i>
                    "transcribing…"
                </div>
            </Show>
            <div class="row lab-help-foot">
                <button class="btn flat sm" on:click=move |_| on_reload()>
                    "Refresh"
                </button>
                <button
                    class="btn flat sm"
                    title=format!(
                        "Transcribe every clip without a transcript, with the speech-to-text model of {}",
                        lmgw_api_types::settings_labels::CLIP_TRANSCRIPTS_AT
                    )
                    disabled=move || transcribing.with(|t| t.as_deref().is_some_and(|t| t != "*"))
                    aria-busy=move || transcribing.with(|t| t.as_deref() == Some("*")).then_some("true")
                    aria-disabled=move || transcribing.with(|t| t.as_deref() == Some("*")).then_some("true")
                    on:click=move |ev| {
                        if transcribing.with_untracked(Option::is_none) {
                            transcribe_missing(ev);
                        }
                    }
                >
                    "Transcribe missing"
                </button>
            </div>
            {move || {
                let dir = lab.voices_dir.get();
                if dir.is_empty() {
                    view! {
                        <p class="dim mini-note">
                            "No audio models dir configured — set one under "
                            <a href=super::settings::href("audio.models_dir")>
                                "Settings → Model containers → Audio"
                            </a>
                            " before uploading."
                        </p>
                    }
                        .into_any()
                } else {
                    view! { <p class="dim mono-sm path-note">{dir}</p> }.into_any()
                }
            }}
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_shape_the_lab_plane_answers_reads_as_its_message() {
        let msg = |status, body| crate::api::parse_error_body(status, body).message;
        assert_eq!(
            msg(502, r#"{"error": {"message": "model not served"}}"#),
            "model not served"
        );
        assert_eq!(
            msg(400, r#"{"error": "audio models dir is not configured"}"#),
            "audio models dir is not configured"
        );
        assert_eq!(
            msg(
                500,
                r#"{"code": "internal", "message": "database is locked"}"#
            ),
            "database is locked"
        );
        assert_eq!(msg(500, "plain text boom"), "plain text boom");
        assert_eq!(msg(503, ""), "HTTP 503");
    }

    #[test]
    fn download_names_collapse_unusable_characters() {
        assert_eq!(track_stem("audio/kokoro"), "audio-kokoro");
        assert_eq!(track_stem("my model v1.2"), "my-model-v1.2");
        assert_eq!(track_stem(""), "audio");
    }
}
