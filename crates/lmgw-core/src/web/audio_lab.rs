//! Audio lab: a "test the audio routes" playground, the Chat page's
//! counterpart for audio.cpp models. The panels (TTS + ASR), voice library and
//! result player are the SPA's Audio lab page; this module is its server
//! (`/audio-lab/api/*`).
//!
//! Synthesis and transcription are dispatched **in-process** through the very
//! handlers that serve `POST /v1/audio/speech` and `/v1/audio/transcriptions`
//! ([`proxy::handle_audio_speech`] / [`proxy::handle_audio_transcription`]), so
//! what the panel exercises is the real passthrough — alias resolution, model
//! rewrite, upstream error normalization and telemetry all included, and the
//! turns show up in Logs. Only the auth middleware and the HTTP hop are skipped
//! (same trade as the Chat tab, which drives `proxy::drive_upstream` directly).
//!
//! With `?group=<id>` a hand-off is kept in the lab store (labs-store design
//! §5): the page makes the group first ([`groups`]), and the hand-off records
//! its request and tees its answer into the group's run ([`kept`],
//! [`record`]), the answer still relayed as it streams.
//!
//! Reference audio is the one piece with no route behind it: audio.cpp takes
//! `voice_ref` as a path *on the server*, not an upload. The audio models dir
//! is bind-mounted into the container at `/models`, so a clip written under
//! `<models_dir>/voices/` on the host is readable in-container as
//! `/models/voices/<name>` — the voice library below is exactly that directory.

use axum::body::Body;
use axum::extract::rejection::QueryRejection;
use axum::extract::{FromRequest, Multipart, Path, Query, Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use lmgw_api_types::audio_lab::{
    AudioLabModel, AudioLabModels, AudioRoute, Clip, ClipFailed, ClipList, ClipTranscribed,
    ClipTranscription, ClipWritten, ClipsAck, ClipsUploaded, DetailsQuery, GroupQuery, LabError,
    LabVoicesQuery, SetRefText, TaskRunQuery, TranscribeRef,
};
use serde_json::Value;

use crate::proxy::{self, RequestCtx};
use crate::state::SharedState;
use crate::store;

mod extract;
/// `POST /audio-lab/api/groups`: a kept group, made before its request.
pub(super) mod groups;
/// The hand-offs with `?group=`: claim, read, dispatch, tee.
mod kept;
/// A kept hand-off's run: the claim, the request as kept, the teed answer.
mod record;
/// A task answer's base64 audio found in its text, for its artifacts.
mod task_audio;
pub(crate) mod transcribe;

use extract::{LabJson, LabOptJson};

/// Subdirectory of the audio models dir holding uploaded reference clips.
/// Inside the container this is `/models/voices` (the models dir is mounted at
/// `/models`), which is what goes into a request's `voice_ref`.
pub(crate) const VOICES_SUBDIR: &str = "voices";
/// The same directory as the container sees it.
pub(crate) const CONTAINER_VOICES_DIR: &str = "/models/voices";
/// audio.cpp's transcript index for a voice library: one
/// `<basename-without-extension>|<transcript>` line per clip, read when a
/// request's `voice` resolves to `<voice_dir>/<name>.wav` so the clone gets
/// its `reference_text` without the caller repeating it.
///
/// Stored in the engine's own format rather than in a sidecar of lmgw's
/// invention: this directory *is* the `voice_dir` the class settings point
/// at, so the file has to be the one audiocpp_server reads.
pub(crate) const PROMPT_TEXT_FILE: &str = "prompt_text";

// ---------------------------------------------------------------------------
// Model list
// ---------------------------------------------------------------------------

/// `GET /audio-lab/api/models` — the enabled audio models with the metadata the
/// panel needs to pick a form: `task` decides TTS vs ASR vs "generic", `mode`
/// decides whether streaming is offered. `GET /v1/models` can't answer this —
/// it flattens every upstream to `{id, context_length, pricing}` — but the
/// gateway owns the `audio_models` rows that generated `server.json`, so the
/// authoritative answer is local. The container's state rides along so the
/// panel can say "not running" instead of failing every request.
pub async fn list_models(State(state): State<SharedState>) -> Response {
    let snap = state.snapshot();
    let s = &snap.settings.audio;
    let prefix = s.public_prefix.trim_matches('/').to_string();
    let models = store::list_audio_models(&state.db)
        .await
        .unwrap_or_default();
    let out: Vec<AudioLabModel> = models
        .iter()
        .filter(|m| m.enabled)
        .map(|m| AudioLabModel {
            alias: if prefix.is_empty() {
                m.model_id.clone()
            } else {
                format!("{prefix}/{}", m.model_id)
            },
            model_id: m.model_id.clone(),
            family: m.family.clone(),
            task: m.task.clone(),
            mode: m.mode.clone(),
            runs_on: crate::runtime::audio::placement(m, s).as_str().to_string(),
        })
        .collect();
    // Per-model containers (§3.2): "is audio up" is no longer one answer, so
    // the panel gets the runtime rows for this class and decides per model.
    let runtime: Vec<_> = state
        .runtime()
        .list()
        .into_iter()
        .filter(|v| v.class == crate::runtime::Class::Audio)
        .collect();
    Json(AudioLabModels {
        models: out,
        // The runtime view itself: the document's `RuntimeStatus` is its mirror.
        runtime,
        // Surfaced so the panel can explain where a stored clip actually lives.
        voices_dir: voices_dir(&state).map(|p| p.display().to_string()),
        container_voices_dir: CONTAINER_VOICES_DIR.to_string(),
        // Whether the class's `voice_dir` actually points at this library —
        // which decides whether a clip is only a `voice_ref` path or also a
        // *voice name* every TTS model in the class answers to.
        voice_library_active: s.voice_dir.trim() == CONTAINER_VOICES_DIR,
    })
    .into_response()
}

// ---------------------------------------------------------------------------
// Voices of a model (the picker's list)
// ---------------------------------------------------------------------------

/// `GET /audio-lab/api/voices?model=<alias>` — the model's voice names for
/// the picker, read the moment a model is selected and never starting
/// anything: a local row is answered from lmgw's own catalog (its presets,
/// the voices its package ships, embeddings, the voice library), also under
/// the GPU hold, and names only a container that is already up reports are
/// added to it ([`proxy::lab_voices`]). An empty list is normal: the model
/// carries no cached voice ids and wants a `voice_ref` clip instead.
pub async fn list_voices(
    State(state): State<SharedState>,
    Query(q): Query<LabVoicesQuery>,
) -> Response {
    proxy::lab_voices(state, q.model.trim()).await
}

// ---------------------------------------------------------------------------
// Voice library — reference clips under <models_dir>/voices
// ---------------------------------------------------------------------------

/// Why there is no voice library: the audio class has no models dir. Where
/// to set one, by its label (`hf::models_dir_location`).
pub(crate) fn no_audio_models_dir() -> String {
    format!(
        "the audio models directory is not set, so there is no voice library — choose where \
         audio models are stored first: {}",
        crate::hf::models_dir_location("audio")
    )
}

pub(crate) fn voices_dir(state: &SharedState) -> Option<std::path::PathBuf> {
    let dir = state
        .snapshot()
        .settings
        .audio
        .models_dir
        .trim()
        .to_string();
    if dir.is_empty() {
        return None;
    }
    Some(std::path::PathBuf::from(dir).join(VOICES_SUBDIR))
}

/// The answer to a write into the voice library a dev instance may not make:
/// its audio models dir lies outside its data dir, so the library may be the
/// installed app's ([`crate::config::dev_models_dir_refusal`]). `None` when
/// the write may go ahead.
fn refuse_library_write(state: &SharedState, dir: &std::path::Path) -> Option<Response> {
    let why = state.refuse_shared_models_dir(dir).err()?;
    Some((StatusCode::BAD_REQUEST, Json(error_body(why))).into_response())
}

/// `{"error": message}`, the shape this plane answers failures in, plus the
/// `code` of a refusal that has one (`dev_shared_models_dir`).
fn error_body(message: String) -> LabError {
    LabError {
        code: crate::config::dev_models_dir_code(&message).map(str::to_string),
        error: message,
    }
}

/// A failure in this plane's shape, without a code.
fn fail(status: StatusCode, message: impl Into<String>) -> Response {
    let body = LabError {
        error: message.into(),
        code: None,
    };
    (status, Json(body)).into_response()
}

/// The voice names the library answers to — its clips' names without the
/// extension — when the audio class's `voice_dir` is this library: what a
/// realtime session's `{id}` voice names (realtime design §5.3). `None`: the
/// class points `voice_dir` elsewhere (or no models dir is set), so no clip
/// here is a voice name any model answers to.
pub(crate) fn library_voices(state: &SharedState) -> Option<Vec<String>> {
    if state.snapshot().settings.audio.voice_dir.trim() != CONTAINER_VOICES_DIR {
        return None;
    }
    let dir = voices_dir(state)?;
    Some(clip_entries(&dir).into_iter().map(|e| e.voice).collect())
}

/// Whether the audio class's `voice_dir` is lmgw's voice library — the one
/// directory of clips lmgw can list itself. An empty one names no clips at
/// all; any other is mounted by the owner (`extra_run_args`) and only the
/// engine sees it.
pub(crate) fn voice_dir_is_library(settings: &crate::config::AudioSettings) -> bool {
    let dir = settings.voice_dir.trim();
    dir.is_empty() || dir == CONTAINER_VOICES_DIR
}

/// [`library_voices`] with each clip's transcript state — what the voice
/// list of a local row shows (`crate::audio::voices`).
pub(crate) fn library_clips(state: &SharedState) -> Option<Vec<crate::audio::voices::LibraryClip>> {
    if state.snapshot().settings.audio.voice_dir.trim() != CONTAINER_VOICES_DIR {
        return None;
    }
    let dir = voices_dir(state)?;
    Some(
        clip_entries(&dir)
            .into_iter()
            .map(|e| crate::audio::voices::LibraryClip {
                transcript: !e.transcript.trim().is_empty(),
                voice: e.voice,
            })
            .collect(),
    )
}

/// Accept only a plain file name built from safe characters. This is a path
/// that ends up inside a container request, so anything that could climb out of
/// the voices dir (`..`, separators, NUL) is rejected outright rather than
/// sanitized into something the user didn't name.
pub(crate) fn safe_clip_name(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Empty file name".into());
    }
    if name.starts_with('.') {
        return Err("A file name may not start with '.'".into());
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ' '))
    {
        return Err(format!(
            "Invalid file name `{name}` — use letters, digits, space, '.', '_' or '-'"
        ));
    }
    Ok(name.to_string())
}

/// The transcript index as a map, or empty when there is none. Malformed
/// lines are skipped rather than failing the listing — the file is editable by
/// hand and a bad line should cost that line, not the library.
pub(crate) fn read_prompt_text(
    dir: &std::path::Path,
) -> std::collections::BTreeMap<String, String> {
    let Ok(raw) = std::fs::read_to_string(dir.join(PROMPT_TEXT_FILE)) else {
        return Default::default();
    };
    raw.lines()
        .filter_map(|line| {
            let (name, text) = line.split_once('|')?;
            let name = name.trim();
            (!name.is_empty()).then(|| (name.to_string(), text.trim().to_string()))
        })
        .collect()
}

/// Write the index back, atomically (a temporary file of its own + rename
/// inside the directory the container has mounted, so it never reads a
/// half-written file). An empty map removes the file: no index at all is
/// what "no transcripts" means to audiocpp_server. Every caller reads the
/// index, changes it and writes it back holding
/// [`crate::voice_lab::library_write`], so two writers never lose one's line.
pub(crate) fn write_prompt_text(
    dir: &std::path::Path,
    map: &std::collections::BTreeMap<String, String>,
) -> std::io::Result<()> {
    let path = dir.join(PROMPT_TEXT_FILE);
    if map.is_empty() {
        return match std::fs::remove_file(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            other => other,
        };
    }
    let body: String = map
        .iter()
        .map(|(name, text)| format!("{name}|{text}\n"))
        .collect();
    let tmp = dir.join(crate::voice_lab::temp_name(PROMPT_TEXT_FILE));
    std::fs::write(&tmp, body)?;
    std::fs::rename(&tmp, &path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// The voice name a clip answers to: its file name without the extension,
/// which is the key both `prompt_text` and a request's `voice` use.
pub(crate) fn voice_name(file_name: &str) -> &str {
    file_name
        .rsplit_once('.')
        .map(|(n, _)| n)
        .unwrap_or(file_name)
}

pub(crate) fn clip_entries(dir: &std::path::Path) -> Vec<Clip> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let texts = read_prompt_text(dir);
    let mut out: Vec<Clip> = rd
        .filter_map(Result::ok)
        .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            // The transcript index lives in the same directory and is not a
            // clip — audio.cpp's own layout puts it there, so it has to be
            // skipped here rather than renamed out of the way.
            if name == PROMPT_TEXT_FILE || safe_clip_name(&name).is_err() {
                return None;
            }
            let size = e.metadata().map(|m| m.len()).unwrap_or(0);
            let voice = voice_name(&name).to_string();
            let transcript = texts.get(&voice).cloned().unwrap_or_default();
            Some(Clip {
                // What goes into `voice_ref` / `audio`: the container's view.
                server_path: format!("{CONTAINER_VOICES_DIR}/{name}"),
                name,
                size,
                // What a request's `voice` names, once the class points
                // `voice_dir` at this directory.
                voice,
                transcript,
            })
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// `GET /audio-lab/api/refs` — the stored reference clips.
pub async fn list_refs(State(state): State<SharedState>) -> Response {
    let Some(dir) = voices_dir(&state) else {
        return Json(ClipList {
            clips: Vec::new(),
            error: Some(no_audio_models_dir()),
        })
        .into_response();
    };
    Json(ClipList {
        clips: clip_entries(&dir),
        error: None,
    })
    .into_response()
}

/// `POST /audio-lab/api/refs` — multipart upload of one or more clips into the
/// voices dir. Body size is deliberately unbounded (the route disables axum's
/// limit): a reference clip or a recording to transcribe is as big as it is,
/// and a guessed cap would reject legitimate audio silently.
pub async fn upload_ref(State(state): State<SharedState>, mut mp: Multipart) -> Response {
    let Some(dir) = voices_dir(&state) else {
        return fail(StatusCode::BAD_REQUEST, no_audio_models_dir());
    };
    if let Some(refusal) = refuse_library_write(&state, &dir) {
        return refusal;
    }
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("creating {}: {e}", dir.display()),
        );
    }
    let mut saved: Vec<String> = Vec::new();
    let mut transcript: Option<String> = None;
    loop {
        let field = match mp.next_field().await {
            Ok(Some(f)) => f,
            Ok(None) => break,
            Err(e) => {
                return fail(
                    StatusCode::BAD_REQUEST,
                    format!("invalid multipart body: {e}"),
                )
            }
        };
        let Some(file_name) = field.file_name().map(String::from) else {
            // A plain form value: the only one this route reads is the
            // transcript, which becomes the clip's `prompt_text` line.
            if field.name() == Some("transcript") {
                transcript = field.text().await.ok().map(|t| t.trim().to_string());
            }
            continue;
        };
        let name = match safe_clip_name(&file_name) {
            Ok(n) => n,
            Err(e) => return fail(StatusCode::BAD_REQUEST, e),
        };
        let bytes = match field.bytes().await {
            Ok(b) => b,
            Err(e) => return fail(StatusCode::BAD_REQUEST, format!("reading upload: {e}")),
        };
        // A temporary file of its own + rename, so the container never sees
        // a half-written clip; under the library's lock, so a Voices lab save
        // checking that name does not race it.
        let tmp = dir.join(crate::voice_lab::temp_name(&name));
        if let Err(e) = std::fs::write(&tmp, &bytes) {
            let _ = std::fs::remove_file(&tmp);
            return fail(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("writing {}: {e}", tmp.display()),
            );
        }
        let lock = crate::voice_lab::library_write().await;
        if let Err(e) = std::fs::rename(&tmp, dir.join(&name)) {
            let _ = std::fs::remove_file(&tmp);
            return fail(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("saving {name}: {e}"),
            );
        }
        drop(lock);
        saved.push(name);
    }
    if saved.is_empty() {
        return fail(StatusCode::BAD_REQUEST, "no file field in the upload");
    }
    // One transcript belongs to one clip: with several files in the same
    // upload there is no way to say which, so it is only applied when the
    // upload is unambiguous.
    let typed = transcript.filter(|t| !t.is_empty());
    let applied = typed.is_some() && saved.len() == 1;
    if let (Some(text), [only]) = (typed, saved.as_slice()) {
        let _lock = crate::voice_lab::library_write().await;
        let mut texts = read_prompt_text(&dir);
        texts.insert(voice_name(only).to_string(), text);
        if let Err(e) = write_prompt_text(&dir, &texts) {
            return fail(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("writing {PROMPT_TEXT_FILE}: {e}"),
            );
        }
    }
    // Without a typed transcript, a speech-to-text model writes one —
    // only when the owner chose one (`audio.voice_transcribe_alias`, empty
    // by default). The upload stands either way; a failure is reported.
    let mut transcribed: Vec<ClipTranscription> = Vec::new();
    let setting = state
        .snapshot()
        .settings
        .audio
        .voice_transcribe_alias
        .clone();
    let alias = setting.trim();
    if !applied && !alias.is_empty() {
        for clip in &saved {
            transcribed.push(
                match transcribe::transcribe_clip(&state, clip, alias).await {
                    Ok(w) => ClipTranscription::Written(ClipWritten {
                        clip: clip.clone(),
                        provenance: w.provenance(),
                    }),
                    Err(e) => ClipTranscription::Failed(ClipFailed {
                        clip: clip.clone(),
                        transcribe_error: e.to_string(),
                    }),
                },
            );
        }
    }
    Json(ClipsUploaded {
        saved,
        transcribed,
        clips: clip_entries(&dir),
    })
    .into_response()
}

/// `POST /audio-lab/api/refs/{name}/delete`.
pub async fn delete_ref(State(state): State<SharedState>, Path(name): Path<String>) -> Response {
    let (Some(dir), Ok(name)) = (voices_dir(&state), safe_clip_name(&name)) else {
        return fail(StatusCode::BAD_REQUEST, "invalid clip");
    };
    if let Some(refusal) = refuse_library_write(&state, &dir) {
        return refusal;
    }
    let _lock = crate::voice_lab::library_write().await;
    match std::fs::remove_file(dir.join(&name)) {
        Ok(()) => {
            // A transcript for a clip that is gone would silently re-attach
            // itself to the next clip uploaded under the same name.
            let mut texts = read_prompt_text(&dir);
            if texts.remove(voice_name(&name)).is_some() {
                let _ = write_prompt_text(&dir, &texts);
            }
            Json(ClipsAck {
                ok: true,
                clips: clip_entries(&dir),
            })
            .into_response()
        }
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// `POST /audio-lab/api/refs/{name}/text` — set (or, with an empty string,
/// drop) the clip's transcript in the library's `prompt_text` index.
///
/// This is what makes a library *voice* work rather than just a path: with
/// the class's `voice_dir` pointing here, a request `"voice": "<name>"`
/// clones `<name>.wav` and audiocpp_server injects this line as the
/// `reference_text` the caller did not send. A cloning model without one
/// reads the target text in an unconditioned voice.
pub async fn set_ref_text(
    State(state): State<SharedState>,
    Path(name): Path<String>,
    LabJson(body): LabJson<SetRefText>,
) -> Response {
    let (Some(dir), Ok(name)) = (voices_dir(&state), safe_clip_name(&name)) else {
        return fail(StatusCode::BAD_REQUEST, "invalid clip");
    };
    if let Some(refusal) = refuse_library_write(&state, &dir) {
        return refusal;
    }
    if !dir.join(&name).is_file() {
        return fail(StatusCode::NOT_FOUND, format!("no clip named {name}"));
    }
    let text = body
        .transcript
        .trim()
        // The index is one line per clip, so a pasted newline would split it
        // into a line that names no clip and a clip that lost its text.
        .replace(['\n', '\r'], " ");
    let _lock = crate::voice_lab::library_write().await;
    let mut texts = read_prompt_text(&dir);
    let voice = voice_name(&name).to_string();
    match text.is_empty() {
        true => {
            texts.remove(&voice);
        }
        false => {
            texts.insert(voice, text);
        }
    }
    match write_prompt_text(&dir, &texts) {
        Ok(()) => Json(ClipsAck {
            ok: true,
            clips: clip_entries(&dir),
        })
        .into_response(),
        Err(e) => fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("writing {PROMPT_TEXT_FILE}: {e}"),
        ),
    }
}

/// `POST /audio-lab/api/refs/{name}/transcribe` — `{alias?}`: transcribe the
/// clip with a speech-to-text model (the alias, else the setting
/// `audio.voice_transcribe_alias`) and record it as its transcript,
/// replacing one it had ([`transcribe`]).
pub async fn transcribe_ref(
    State(state): State<SharedState>,
    Path(name): Path<String>,
    LabOptJson(body): LabOptJson<TranscribeRef>,
) -> Response {
    let asked = body.and_then(|b| b.alias);
    let alias = match transcribe::alias_for(&state, asked.as_deref()) {
        Ok(a) => a,
        Err(e) => return fail(StatusCode::BAD_REQUEST, e),
    };
    match transcribe::transcribe_clip(&state, &name, &alias).await {
        Ok(w) => {
            let clips = voices_dir(&state)
                .map(|d| clip_entries(&d))
                .unwrap_or_default();
            Json(ClipTranscribed {
                ok: true,
                message: format!("{name} transcribed by {}", w.by),
                provenance: w.provenance(),
                clip: name,
                transcript: w.transcript,
                clips,
            })
            .into_response()
        }
        Err(e) => (StatusCode::BAD_REQUEST, Json(error_body(e.to_string()))).into_response(),
    }
}

/// `GET /audio-lab/api/refs/{name}` — serve a stored clip back so the panel can
/// preview it in an `<audio>` element: streamed, whole or the one `Range` the
/// player asks ([`super::ranged`]).
pub async fn get_ref(
    State(state): State<SharedState>,
    Path(name): Path<String>,
    ask: super::ranged::RangeAsk,
) -> Response {
    let (Some(dir), Ok(name)) = (voices_dir(&state), safe_clip_name(&name)) else {
        return fail(StatusCode::BAD_REQUEST, "invalid clip");
    };
    let path = dir.join(&name);
    let head = super::ranged::Head::typed(
        mime_guess::from_path(&path)
            .first_or_octet_stream()
            .as_ref(),
    );
    match super::ranged::file(&ask, &path, head).await {
        // `ranged` sends nosniff + sandbox on the 200, the 206 and the 416.
        Ok(resp) => resp,
        Err(e) => fail(StatusCode::NOT_FOUND, e.to_string()),
    }
}

// ---------------------------------------------------------------------------
// The routes under test
// ---------------------------------------------------------------------------

/// `POST /audio-lab/api/speech` — the panel's synthesis call, handed straight to
/// the `/v1/audio/speech` handler. The response (a WAV body, a JSON envelope or
/// an SSE stream, per `response_format` / `stream_format`) is relayed verbatim;
/// with `?group=` it is kept as that group's run as it streams.
pub async fn speech(
    State(state): State<SharedState>,
    q: Result<Query<GroupQuery>, QueryRejection>,
    req: Request<Body>,
) -> Response {
    let q = match extract::openai_query(q) {
        Ok(q) => q,
        Err(refusal) => return refusal,
    };
    if let Some(group) = q.group {
        return kept::speech(state, group, req).await;
    }
    let body = match extract::openai_body(Json::<Value>::from_request(req, &state).await) {
        Ok(b) => b,
        Err(refusal) => return refusal,
    };
    proxy::handle_audio_speech(state, RequestCtx::default(), body).await
}

/// `POST /audio-lab/api/transcriptions` — same idea for `/v1/audio/transcriptions`.
/// Both request shapes the real route accepts work here: a JSON body naming a
/// server-local `audio` path, or a multipart upload.
///
/// `?details=1` sends the same request to `/v1/audio/transcriptions/details`
/// instead, which answers with the word timings, segments and speaker turns a
/// model produced — the lab is where you find out whether *this* model
/// produces any.
pub async fn transcriptions(
    State(state): State<SharedState>,
    q: Result<Query<DetailsQuery>, QueryRejection>,
    req: Request<Body>,
) -> Response {
    let q = match extract::openai_query(q) {
        Ok(q) => q,
        Err(refusal) => return refusal,
    };
    let (which, route) = if q.details {
        (
            proxy::AudioUpload::TranscriptionDetails,
            AudioRoute::TranscriptionDetails,
        )
    } else {
        (proxy::AudioUpload::Transcription, AudioRoute::Transcription)
    };
    if let Some(group) = q.group {
        return kept::upload(state, group, route, which, req).await;
    }
    proxy::handle_audio_upload(state, RequestCtx::default(), req, which).await
}

/// `POST /audio-lab/api/alignments` — the multipart forced-alignment route,
/// for an `align` model. Upload-only, exactly like `/v1/audio/alignments`.
pub async fn alignments(
    State(state): State<SharedState>,
    q: Result<Query<GroupQuery>, QueryRejection>,
    req: Request<Body>,
) -> Response {
    let q = match extract::openai_query(q) {
        Ok(q) => q,
        Err(refusal) => return refusal,
    };
    if let Some(group) = q.group {
        let which = proxy::AudioUpload::Alignment;
        return kept::upload(state, group, AudioRoute::Alignment, which, req).await;
    }
    proxy::handle_audio_upload(
        state,
        RequestCtx::default(),
        req,
        proxy::AudioUpload::Alignment,
    )
    .await
}

/// `POST /audio-lab/api/tasks/run` — the generic task route behind the twelve
/// tasks with no OpenAI shape. `?stream=1` selects `/v1/tasks/stream` instead,
/// which a streaming-mode model answers with its buffered event list.
pub async fn tasks_run(
    State(state): State<SharedState>,
    q: Result<Query<TaskRunQuery>, QueryRejection>,
    req: Request<Body>,
) -> Response {
    let q = match extract::openai_query(q) {
        Ok(q) => q,
        Err(refusal) => return refusal,
    };
    if let Some(group) = q.group {
        return kept::task(state, group, q.stream, req).await;
    }
    let body = match extract::openai_body(Json::<Value>::from_request(req, &state).await) {
        Ok(b) => b,
        Err(refusal) => return refusal,
    };
    let ctx = RequestCtx::default();
    if q.stream {
        proxy::handle_task_stream(state, ctx, body).await
    } else {
        proxy::handle_task_run(state, ctx, body).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_names_cannot_escape_the_voices_dir() {
        assert!(safe_clip_name("demo_01_man.wav").is_ok());
        assert!(safe_clip_name("My Voice 2.wav").is_ok());
        assert!(safe_clip_name("../../etc/passwd").is_err());
        assert!(safe_clip_name("a/b.wav").is_err());
        assert!(safe_clip_name(".hidden").is_err());
        assert!(safe_clip_name("").is_err());
        assert!(safe_clip_name("nul\0.wav").is_err());
    }
}
