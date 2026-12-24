//! Audio model CRUD (`audio_model_set`), shared by `/api/op/audio_model_set`
//! and `lmgw__audio_model_set` — moved out of `web/api.rs` so the tool plane
//! posts the same patch at the same function, the way the image class's
//! [`super::image_model_set`] has been since it was built.

use serde::Deserialize;
use serde_json::Value;

use lmgw_api_types as dto;

use crate::config::HopKey;
use crate::detached::detached;
use crate::ops::fallback;
use crate::principal::Refusal;
use crate::runtime::{lifecycle, Class};
use crate::state::SharedState;
use crate::web::audio;

mod engine;

/// Audio model CRUD: a sparse patch (unknown fields are rejected) over the wider
/// audio.cpp field set, like the aux model patch. A save does not restart the
/// model's container; apply does. A save is validated: a task from the fixed
/// 13-value list, every voice preset naming a `voice_id`/`voice_ref`, a bare
/// `default_voice_preset` resolving to a declared preset, and every `voice_ref`
/// under `/models/...` existing on disk — audiocpp_server opens reference clips
/// at startup and exits if one is missing.
// Validation itself lives in `crate::web::audio`, next to the container it protects.
#[derive(Default, Deserialize, schemars::JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct AudioPatch {
    action: String,
    id: Option<i64>,
    model_id: Option<String>,
    family: Option<String>,
    path: Option<String>,
    task: Option<String>,
    mode: Option<String>,
    load_options: Option<serde_json::Map<String, Value>>,
    session_options: Option<serde_json::Map<String, Value>>,
    /// Request-option defaults for every call to this model (audio.cpp's
    /// `default_request_options`); a request that names one still wins.
    default_request_options: Option<serde_json::Map<String, Value>>,
    /// Per-model override of the class's `lazy_load`. `None` keeps the current
    /// value; name `lazy` in `clear` to go back to inheriting the class.
    lazy: Option<bool>,
    /// Per-model `busy_timeout_ms` (and the ceiling a request's own value is
    /// clamped to), in ms; `0` means "wait forever". Same clear convention as
    /// `lazy`.
    busy_timeout_ms: Option<i64>,
    /// Where this row runs: `cpu` runs it on the CPU — no VRAM charged,
    /// never evicted, served while the GPU hold is on, no residency learned.
    /// Blank (or `backend` in `clear`) inherits the class's backend. No other
    /// value is accepted: another GPU backend is the class setting.
    backend: Option<String>,
    /// The row's thread count, 1 or more (no upper cap; above this machine's
    /// CPUs the save says so). `threads` in `clear` inherits: this machine's
    /// physical cores for a row switched to the CPU itself, the class's
    /// count for every other row (one inheriting a class backend of `cpu`
    /// included).
    threads: Option<i64>,
    /// A `<family>.json` spec, or a directory of them, relative to the audio
    /// models dir — empty clears back to the image's own catalog.
    model_spec_override: Option<String>,
    /// Named config/weights asset ids for a model directory holding several;
    /// empty clears.
    config_id: Option<String>,
    weight_id: Option<String>,
    voice_presets: Option<serde_json::Map<String, Value>>,
    /// `None` = not supplied (update keeps the current value); an explicit
    /// blank string clears it back to `None`, the same "empty clears"
    /// convention the aux patch's `pooling` uses for a plain string field.
    default_voice_preset: Option<Value>,
    enabled: Option<bool>,
    /// Per-model container image override; empty clears back to inheriting the audio class settings' image.
    image: Option<String>,
    /// `podman run` args override; replaces the current value
    /// wholesale when supplied. `None` keeps the current value; an empty list
    /// is no override and inherits the class settings, as naming
    /// `extra_run_args` in `clear` does (same convention as the aux patch's `clear`).
    extra_run_args: Option<Vec<String>>,
    /// Start this model's own container at app launch.
    warm_start: Option<bool>,
    /// The model or alias that answers when this one cannot (openai egress
    /// design §14.2): a model of the same task (a speech-to-text model for
    /// one, a text-to-speech model for another). `clear: "fallback"` removes
    /// it.
    fallback: Option<String>,
    /// Field names to reset to unset, comma- or space-separated — see
    /// the aux patch's `clear`. `residency` (on `update`) forgets the
    /// learned residency, so the row is charged at its on-disk size until a
    /// request teaches it again.
    clear: Option<String>,
    /// The cards this model may run on (device-ledger design §8), by their
    /// ids as `GET /api/vram` lists them (`devices[].id`, `GPU-<uuid>` for an
    /// NVIDIA card): one card, it runs there or not at all; several, lmgw
    /// chooses among them. Omitted: as it is. `clear: "gpu_pin"` (or an
    /// empty list): lmgw chooses the card.
    gpu_pin: Option<Vec<String>>,
}

fn check_task(task: &str) -> Result<(), String> {
    if audio::AUDIO_TASKS.contains(&task) {
        Ok(())
    } else {
        Err(format!(
            "Unknown task '{task}' (expected one of: {})",
            audio::AUDIO_TASKS.join(", ")
        ))
    }
}

/// A negative `busy_timeout_ms` is rejected by audiocpp_server **at startup**,
/// so saving one would trade an error message here for a container that never
/// comes up. `0` is legal and means "wait forever" — the engine's own way of
/// disabling the guard.
fn check_busy_timeout(ms: Option<i64>) -> Result<Option<i64>, String> {
    match ms {
        Some(v) if v < 0 => Err(
            "The busy timeout must be 0 or more milliseconds (0 = wait forever, no guard)".into(),
        ),
        other => Ok(other),
    }
}

/// The spec override is a path under the audio models dir, checked the same
/// way the model path is: it is mounted into the container, and `..` out of
/// the mount would name a file the container cannot read anyway.
fn check_spec_override(path: Option<&str>) -> Result<Option<String>, String> {
    let Some(raw) = path
        .map(|p| p.trim().trim_matches('/'))
        .filter(|p| !p.is_empty())
    else {
        return Ok(None);
    };
    crate::ops::check_rel_path(raw, "audio models dir")?;
    Ok(Some(raw.to_string()))
}

/// Every preset value needs a `voice_id`/`voice_ref`; a `default_voice_preset`
/// naming a bare preset must resolve to one of them — the rules themselves are
/// `crate::web::audio`'s, applied here over the already-typed JSON map.
fn check_presets(
    presets: &serde_json::Map<String, Value>,
    default: Option<&Value>,
) -> Result<(), String> {
    for (name, p) in presets {
        let obj = p
            .as_object()
            .ok_or_else(|| format!("The voice preset '{name}' must be a JSON object"))?;
        audio::check_voice_preset(&format!("voice preset '{name}'"), obj)?;
    }
    if let Some(v) = default {
        audio::check_default_voice_preset(v, presets)?;
    }
    Ok(())
}

/// A row whose task is not the one its package's variant runs (a Qwen3-TTS
/// VoiceDesign package saved as `tts`) is refused with the fix spelled out
/// (audio-class gap 2) — never corrected behind the owner's back. A package
/// lmgw cannot read (not downloaded yet, no variant) is not judged.
async fn check_variant_task(
    st: &SharedState,
    row: &crate::store::NewAudioModel,
) -> Result<(), String> {
    let models_dir = st.snapshot().settings.audio.models_dir.trim().to_string();
    if models_dir.is_empty() {
        return Ok(());
    }
    let models = std::path::PathBuf::from(models_dir);
    let root = models.join(row.path.trim_start_matches('/'));
    let (family, weight_id) = (row.family.clone(), row.weight_id.clone());
    let variant = tokio::task::spawn_blocking(move || {
        crate::audio::variant::package_variant(&models, &root, &family, weight_id.as_deref())
    })
    .await
    .ok()
    .flatten();
    match variant.and_then(|v| crate::audio::variant::mismatch(&row.model_id, &row.task, &v)) {
        Some(why) => Err(why),
        None => Ok(()),
    }
}

/// `Some("")` clears `default_voice_preset` back to `None` on update; `None`
/// (the field absent from the patch) keeps the current value.
fn overlay_default_preset(p: &Option<Value>, cur: Option<Value>) -> Option<Value> {
    match p {
        Some(Value::String(s)) if s.trim().is_empty() => None,
        Some(v) => Some(v.clone()),
        None => cur,
    }
}

/// Create, update or delete an audio row. Each write is followed, in the task
/// it runs as, by the reload, the container's hygiene and `/mcp` sessions
/// told to list again: the image and audio tools list the rows and aliases
/// that serve them (chat-media-tools design §3.2).
pub async fn audio_model_set(
    st: &SharedState,
    p: AudioPatch,
) -> Result<dto::AudioModelSaved, Refusal> {
    let pin = super::gpu_pin::patched(&p.action, &p.gpu_pin, p.clear.as_deref());
    let saved = audio_model_save(st, p).await?;
    super::gpu_pin::write(st, crate::runtime::Class::Audio, saved.id, pin).await?;
    Ok(saved)
}

/// [`audio_model_set`] without the pin (device-ledger design §8).
async fn audio_model_save(
    st: &SharedState,
    p: AudioPatch,
) -> Result<dto::AudioModelSaved, Refusal> {
    use crate::store;
    // From the snapshot the checks read to the commit (§14.2).
    let routing = st.routing_write().await;
    let snap = st.snapshot();
    match p.action.as_str() {
        "create" => {
            let model_id = p
                .model_id
                .clone()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| Refusal::invalid("model_id", "A model id is needed"))?;
            crate::ops::refuse_if_candidate_alias_name(&snap, &snap.audio_public_name(&model_id))
                .map_err(|m| Refusal::taken("model_id", m))?;
            crate::ops::model_id_taken(
                snap.audio_models
                    .iter()
                    .map(|m| (m.id, m.model_id.as_str())),
                &model_id,
                None,
            )?;
            let family = p
                .family
                .clone()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| Refusal::invalid("family", "A family is needed"))?;
            let path = p
                .path
                .as_deref()
                .map(|s| s.trim().trim_matches('/').to_string())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| Refusal::invalid("path", "A path is needed"))?;
            crate::ops::check_rel_path(&path, "audio models dir")
                .map_err(|m| Refusal::invalid("path", m))?;
            let task = p
                .task
                .clone()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| Refusal::invalid("task", "A task is needed"))?;
            check_task(&task)?;
            let voice_presets = p.voice_presets.clone().unwrap_or_default();
            // Same "blank clears" convention `overlay_default_preset` applies on
            // update: the Leptos form always supplies this field, so an explicit
            // `Some("")` (no default chosen) must not be validated as a literal
            // empty-named preset — there is no "current" value to fall back to on
            // create, so the overlay's `cur` is unconditionally `None`.
            let default_voice_preset = overlay_default_preset(&p.default_voice_preset, None);
            check_presets(&voice_presets, default_voice_preset.as_ref())?;
            let row_fallback = fallback::patched(p.clear.as_deref(), &p.fallback, None)
                .map_err(|m| Refusal::invalid("fallback", m))?;
            let mut fallback_notes = Vec::new();
            if let Some(f) = &row_fallback {
                let owner = fallback::Owner::typed(
                    None,
                    snap.audio_public_name(&model_id),
                    fallback::ModelType::audio(&task),
                );
                fallback_notes = fallback::validate(st, &owner, f)
                    .await
                    .map_err(|m| Refusal::invalid("fallback", m))?;
            }
            let new = store::NewAudioModel {
                model_id: model_id.clone(),
                family,
                path,
                task,
                mode: match p.mode.as_deref() {
                    Some("streaming") => "streaming".to_string(),
                    _ => "offline".to_string(),
                },
                // A field named in `clear` is unset on create too, whatever
                // value came with it — the dashboard's editor sends a blank
                // field as its empty value *and* its name in `clear`. An empty
                // `extra_run_args` is no override even without the clear
                // (`ops::run_args_override`).
                lazy: if crate::ops::clear_has(p.clear.as_deref(), "lazy") {
                    None
                } else {
                    p.lazy
                },
                busy_timeout_ms: if crate::ops::clear_has(p.clear.as_deref(), "busy_timeout_ms") {
                    None
                } else {
                    check_busy_timeout(p.busy_timeout_ms)?
                },
                backend: engine::backend(
                    p.backend.as_deref(),
                    crate::ops::clear_has(p.clear.as_deref(), "backend"),
                    None,
                )?,
                threads: engine::threads(
                    p.threads,
                    crate::ops::clear_has(p.clear.as_deref(), "threads"),
                    None,
                )?,
                load_options: p.load_options.clone().unwrap_or_default(),
                session_options: p.session_options.clone().unwrap_or_default(),
                default_request_options: p.default_request_options.clone().unwrap_or_default(),
                model_spec_override: check_spec_override(p.model_spec_override.as_deref())?,
                config_id: p.config_id.clone().filter(|s| !s.trim().is_empty()),
                weight_id: p.weight_id.clone().filter(|s| !s.trim().is_empty()),
                voice_presets,
                default_voice_preset,
                enabled: p.enabled.unwrap_or(true),
                image: p.image.clone().filter(|s| !s.is_empty()),
                extra_run_args: if crate::ops::clear_has(p.clear.as_deref(), "extra_run_args") {
                    None
                } else {
                    crate::ops::run_args_override(
                        p.extra_run_args
                            .as_deref()
                            .map(crate::ops::arg_list)
                            .transpose()?,
                    )
                },
                warm_start: p.warm_start.unwrap_or(false),
                fallback: row_fallback,
            };
            audio::check_voice_refs(st, &new)?;
            check_variant_task(st, &new).await?;
            // A fallback that holds the new name reaches this row from now
            // on: checked in a dry run (§14.2, `fallback::referrers`).
            let mut tx = store::begin_write(&st.db)
                .await
                .map_err(|e| e.to_string())?;
            let dry = store::insert_audio_model_in(&mut tx, &new)
                .await
                .map_err(|e| e.to_string())?;
            let row = (store::FallbackTable::AudioModels, dry);
            fallback::dry_run(
                st,
                &snap,
                tx,
                &[fallback::Touch::Row(row.0, dry)],
                Some(row),
            )
            .await?;
            // The write and everything after it are a task of their own (*changed
            // 2026-10-24*, see [`crate::detached::detached`]): a dropped request
            // would leave the snapshot without the new model.
            let task_st = st.clone();
            detached("creating the audio model", async move {
                let st = &task_st;
                let id = store::insert_audio_model(&st.db, &new)
                    .await
                    .map_err(|e| e.to_string())?;
                st.reload_snapshot_releasing(routing)
                    .await
                    .map_err(|e| e.to_string())?;
                st.mcp.notify_tools_changed();
                let threads = engine::note(new.threads, crate::host::cpu())
                    .map(|n| format!("; {n}"))
                    .unwrap_or_default();
                Ok(dto::AudioModelSaved {
                    ok: true,
                    id,
                    message: format!(
                        "audio model '{model_id}' created — start it to serve it{threads}"
                    ),
                    fallback_notes,
                    ..Default::default()
                })
            })
            .await
            .map_err(|r| r.message)?
        }
        "update" | "enable" | "disable" => {
            let id = p.id.ok_or("An id is needed")?;
            let cur = store::get_audio_model(&st.db, id)
                .await
                .map_err(|e| e.to_string())?
                .ok_or_else(|| format!("No audio model with id {id}"))?;
            // See `aux_model_set`: the running container is named after the
            // pre-patch id.
            let cur_model_id = cur.model_id.clone();
            let path = match p.path.as_deref() {
                Some(s) => s.trim().trim_matches('/').to_string(),
                None => cur.path,
            };
            crate::ops::check_rel_path(&path, "audio models dir")
                .map_err(|m| Refusal::invalid("path", m))?;
            let task = p.task.clone().unwrap_or_else(|| cur.task.clone());
            check_task(&task)?;
            let voice_presets = p.voice_presets.clone().unwrap_or(cur.voice_presets);
            let default_voice_preset =
                overlay_default_preset(&p.default_voice_preset, cur.default_voice_preset);
            check_presets(&voice_presets, default_voice_preset.as_ref())?;
            let enabled = match p.action.as_str() {
                "enable" => true,
                "disable" => false,
                _ => p.enabled.unwrap_or(cur.enabled),
            };
            let row_fallback =
                fallback::patched(p.clear.as_deref(), &p.fallback, cur.fallback.clone())
                    .map_err(|m| Refusal::invalid("fallback", m))?;
            let new_audio_model_id = p
                .model_id
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(cur.model_id);
            crate::ops::refuse_if_candidate_alias_name(
                &snap,
                &snap.audio_public_name(&new_audio_model_id),
            )
            .map_err(|m| Refusal::taken("model_id", m))?;
            crate::ops::model_id_taken(
                snap.audio_models
                    .iter()
                    .map(|m| (m.id, m.model_id.as_str())),
                &new_audio_model_id,
                Some(id),
            )?;
            // Checked when it changes, and when the task does (the row's
            // type is its task, §14.2 item 4).
            let key = HopKey::Local(Class::Audio, cur_model_id.clone());
            let (old_name, new_name) = (
                snap.audio_public_name(&cur_model_id),
                snap.audio_public_name(&new_audio_model_id),
            );
            let mut fallback_notes = Vec::new();
            let own_checked =
                row_fallback.is_some() && (row_fallback != cur.fallback || task != cur.task);
            if row_fallback != cur.fallback || task != cur.task {
                if let Some(f) = &row_fallback {
                    let owner = fallback::Owner::typed(
                        Some(key.clone()),
                        new_name.clone(),
                        fallback::ModelType::audio(&task),
                    )
                    .renamed_from(Some(old_name.clone()));
                    fallback_notes = fallback::validate(st, &owner, f)
                        .await
                        .map_err(|m| Refusal::invalid("fallback", m))?;
                }
            }
            // A rename never breaks a chain (decision 27).
            let rewrites = match new_name != old_name {
                true => fallback::rename_rewrites(&snap, &[(key.clone(), new_name)], Some(&key)),
                false => fallback::Rewrites::default(),
            };
            fallback_notes.extend(rewrites.notes.iter().cloned());
            let upd = store::NewAudioModel {
                model_id: new_audio_model_id,
                family: p
                    .family
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(cur.family),
                path,
                task,
                mode: match p.mode.as_deref() {
                    Some("streaming") => "streaming".to_string(),
                    Some(_) => "offline".to_string(),
                    None => cur.mode,
                },
                lazy: if crate::ops::clear_has(p.clear.as_deref(), "lazy") {
                    None
                } else {
                    p.lazy.or(cur.lazy)
                },
                busy_timeout_ms: if crate::ops::clear_has(p.clear.as_deref(), "busy_timeout_ms") {
                    None
                } else {
                    check_busy_timeout(p.busy_timeout_ms)?.or(cur.busy_timeout_ms)
                },
                backend: engine::backend(
                    p.backend.as_deref(),
                    crate::ops::clear_has(p.clear.as_deref(), "backend"),
                    cur.backend.clone(),
                )?,
                threads: engine::threads(
                    p.threads,
                    crate::ops::clear_has(p.clear.as_deref(), "threads"),
                    cur.threads,
                )?,
                load_options: p.load_options.clone().unwrap_or(cur.load_options),
                session_options: p.session_options.clone().unwrap_or(cur.session_options),
                default_request_options: p
                    .default_request_options
                    .clone()
                    .unwrap_or(cur.default_request_options),
                model_spec_override: match p.model_spec_override.as_deref() {
                    Some(s) if s.trim().is_empty() => None,
                    Some(_) => check_spec_override(p.model_spec_override.as_deref())?,
                    None => cur.model_spec_override,
                },
                config_id: match p.config_id.clone() {
                    Some(s) if s.trim().is_empty() => None,
                    Some(s) => Some(s),
                    None => cur.config_id,
                },
                weight_id: match p.weight_id.clone() {
                    Some(s) if s.trim().is_empty() => None,
                    Some(s) => Some(s),
                    None => cur.weight_id,
                },
                voice_presets,
                default_voice_preset,
                enabled,
                image: match p.image.clone() {
                    Some(s) if s.is_empty() => None,
                    Some(s) => Some(s),
                    None => cur.image,
                },
                // An empty list inherits the class, as a clear does.
                extra_run_args: if crate::ops::clear_has(p.clear.as_deref(), "extra_run_args") {
                    None
                } else {
                    crate::ops::run_args_override(
                        p.extra_run_args
                            .as_deref()
                            .map(crate::ops::arg_list)
                            .transpose()?
                            .or(cur.extra_run_args),
                    )
                },
                warm_start: p.warm_start.unwrap_or(cur.warm_start),
                fallback: row_fallback,
            };
            audio::check_voice_refs(st, &upd)?;
            // Enabling or disabling a row saved before this check is never
            // refused for it; an edit has to fix it.
            if p.action == "update" {
                check_variant_task(st, &upd).await?;
            }
            // What a rename, a task change, an enable or a disable does to
            // the fallbacks naming this row, in a dry run (§14.2).
            let mut tx = store::begin_write(&st.db)
                .await
                .map_err(|e| e.to_string())?;
            store::update_audio_model_in(&mut tx, id, &upd)
                .await
                .map_err(|e| e.to_string())?;
            store::rewrite_fallbacks_in(&mut tx, &rewrites.rows)
                .await
                .map_err(|e| e.to_string())?;
            let row = (store::FallbackTable::AudioModels, id);
            fallback::dry_run(
                st,
                &snap,
                tx,
                &[fallback::Touch::Row(row.0, row.1)],
                own_checked.then_some(row),
            )
            .await?;
            let clear_residency = crate::ops::clear_has(p.clear.as_deref(), "residency");
            let verb = super::saved_verb(&p.action);
            // The write and everything after it are a task of their own (*changed
            // 2026-10-24*, see [`crate::detached::detached`]): a dropped request
            // would leave the snapshot serving the old row and the container on
            // the old configuration (or, renamed or disabled, running).
            let task_st = st.clone();
            detached("updating the audio model", async move {
                let st = &task_st;
                let mut tx = crate::store::begin_write(&st.db)
                    .await
                    .map_err(|e| e.to_string())?;
                store::update_audio_model_in(&mut tx, id, &upd)
                    .await
                    .map_err(|e| e.to_string())?;
                store::rewrite_fallbacks_in(&mut tx, &rewrites.rows)
                    .await
                    .map_err(|e| e.to_string())?;
                tx.commit().await.map_err(|e| e.to_string())?;
                // The owner's reset of the learned residency (realtime design
                // §9.4): back to the on-disk charge until a request teaches it
                // again. A configuration change needs no reset — the figure is
                // keyed and simply stops being charged.
                let residency_reset =
                    clear_residency && cur.residency.is_some();
                if residency_reset {
                    // Under the residency's store lock, so a reading that began
                    // before the reset cannot write its figure back after it.
                    st.vram.reset_audio_residency(st, id, &cur_model_id).await?;
                }
                st.reload_snapshot_releasing(routing).await.map_err(|e| e.to_string())?;
                st.mcp.notify_tools_changed();
                // Container hygiene (per-model-containers §3.4/§3.6). Audio's
                // per-model `server.json` is rendered fresh at every start, so
                // stopping the container *is* the apply. A rename is the exception
                // (see the chat path in `ops::local_model_set`): the old container
                // — and the old per-model config dir it mounts, which is keyed on
                // the model id too — belong to a model that no longer exists.
                // Whether a container was there to stop: a dropped one is
                // "stopped and removed" only then.
                let had_container = st.runtime().contains(Class::Audio, &cur_model_id);
                let renamed = upd.model_id != cur_model_id;
                let dropped = renamed || !enabled;
                let note = if dropped {
                    lifecycle::drop_model(st, Class::Audio, &cur_model_id).await;
                    None
                } else {
                    lifecycle::stop_for_apply(st, Class::Audio, &cur_model_id).await
                };
                let mut reset = if residency_reset {
                    "; its learned residency was reset, so it is charged at its on-disk size until a \
                     request teaches it again"
                        .to_string()
                } else {
                    String::new()
                };
                if let Some(n) = engine::note(upd.threads, crate::host::cpu()) {
                    reset.push_str(&format!("; {n}"));
                }
                Ok(dto::AudioModelSaved {
                    ok: true,
                    id,
                    residency_reset: Some(residency_reset),
                    fallback_notes,
                    message: match note {
                        _ if dropped => super::dropped_words::dropped(
                            verb,
                            &upd.model_id,
                            had_container,
                            renamed.then_some(cur_model_id.as_str()),
                            &reset,
                        ),
                        Some(note) => {
                            format!(
                                "audio model '{}' {} — {note}{reset}",
                                upd.model_id,
                                verb
                            )
                        }
                        None => format!(
                            "audio model '{}' {} — it is not running, so the next request \
                             starts it with the new configuration{reset}",
                            upd.model_id,
                            verb
                        ),
                    },
                })
            })
            .await
            .map_err(|r| r.message)?
        }
        "delete" => {
            let id = p.id.ok_or("An id is needed")?;
            let cur = store::get_audio_model(&st.db, id)
                .await
                .map_err(|e| e.to_string())?
                .ok_or_else(|| format!("No audio model with id {id}"))?;
            let fallback_notes =
                fallback::delete_notes(&snap, &HopKey::Local(Class::Audio, cur.model_id.clone()));
            // The delete and everything after it are a task of their own (*changed
            // 2026-10-24*, see [`crate::detached::detached`]): a dropped request
            // would leave the snapshot serving the deleted row and its container
            // running.
            let task_st = st.clone();
            detached("deleting the audio model", async move {
                let st = &task_st;
                store::delete_audio_model(&st.db, id)
                    .await
                    .map_err(|e| e.to_string())?;
                st.reload_snapshot_releasing(routing)
                    .await
                    .map_err(|e| e.to_string())?;
                st.mcp.notify_tools_changed();
                // §3.4: immediately, not at the next boot.
                let had_container = st.runtime().contains(Class::Audio, &cur.model_id);
                lifecycle::drop_model(st, Class::Audio, &cur.model_id).await;
                Ok(dto::AudioModelSaved {
                    ok: true,
                    id,
                    message: super::dropped_words::dropped(
                        "deleted",
                        &cur.model_id,
                        had_container,
                        None,
                        "",
                    ),
                    fallback_notes,
                    ..Default::default()
                })
            })
            .await
            .map_err(|r| r.message)?
        }
        other => Err(
            format!("Unknown action '{other}' (create, update, delete, enable, disable)").into(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::AppState;
    use crate::store;

    /// Args as `audio_model_set` receives them from `POST /api/op/audio_model_set`.
    fn patch(args: serde_json::Value) -> AudioPatch {
        crate::ops::patch_from_args(Some(args.as_object().unwrap().clone())).unwrap()
    }

    /// A fresh in-memory state with `settings.audio.models_dir` pointed at a
    /// scratch dir, so `check_voice_refs` has somewhere real to look.
    async fn state_with_models_dir() -> (SharedState, tempfile::TempDir) {
        let state = AppState::init_for_tests().await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut settings = state.snapshot().settings.clone();
        settings.audio.models_dir = dir.path().display().to_string();
        store::save_settings(&state.db, &settings).await.unwrap();
        state.reload_snapshot().await.unwrap();
        (state, dir)
    }

    fn minimal_new_model() -> store::NewAudioModel {
        store::NewAudioModel {
            model_id: "fish".into(),
            family: "fish_audio".into(),
            path: "Fish-Audio-S2-Pro-GGUF".into(),
            task: "tts".into(),
            mode: "offline".into(),
            lazy: None,
            busy_timeout_ms: None,
            backend: None,
            threads: None,
            load_options: Default::default(),
            session_options: Default::default(),
            default_request_options: Default::default(),
            model_spec_override: None,
            config_id: None,
            weight_id: None,
            voice_presets: Default::default(),
            default_voice_preset: None,
            enabled: true,
            image: None,
            extra_run_args: None,
            warm_start: false,
            fallback: None,
        }
    }

    #[tokio::test]
    async fn create_happy_path_inserts_and_reloads() {
        let (state, _dir) = state_with_models_dir().await;
        let res = audio_model_set(
            &state,
            patch(serde_json::json!({
                "action": "create",
                "model_id": "fish",
                "family": "fish_audio",
                "path": "Fish-Audio-S2-Pro-GGUF",
                "task": "tts",
            })),
        )
        .await
        .unwrap();
        assert!(res.ok);
        let id = res.id;
        let saved = store::get_audio_model(&state.db, id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(saved.model_id, "fish");
        assert_eq!(saved.family, "fish_audio");
        assert_eq!(saved.path, "Fish-Audio-S2-Pro-GGUF");
        assert_eq!(saved.task, "tts");
        assert_eq!(saved.mode, "offline");
        assert!(saved.enabled);
    }

    /// The Leptos editor always sends `default_voice_preset` — a blank one
    /// means "no default", not a preset literally named "".
    #[tokio::test]
    async fn create_treats_a_blank_default_preset_as_none() {
        let (state, _dir) = state_with_models_dir().await;
        let res = audio_model_set(
            &state,
            patch(serde_json::json!({
                "action": "create",
                "model_id": "pocket",
                "family": "pocket_tts",
                "path": "PocketTTS-GGUF/english",
                "task": "tts",
                "voice_presets": {"me": {"voice_id": "narrator"}},
                "default_voice_preset": "",
            })),
        )
        .await
        .unwrap();
        assert!(res.ok);
        let saved = store::get_audio_model(&state.db, res.id)
            .await
            .unwrap()
            .unwrap();
        assert!(saved.default_voice_preset.is_none());
    }

    /// The engine keys added with audio.cpp's own: they round-trip through the
    /// row, and a blank one on update means *inherit the class* — a reset
    /// named in `clear`, not a zero written into the column (0 is a real
    /// value there: "wait forever").
    #[tokio::test]
    async fn per_model_engine_keys_round_trip_and_clear_back_to_inherit() {
        let (state, _dir) = state_with_models_dir().await;
        let res = audio_model_set(
            &state,
            patch(serde_json::json!({
                "action": "create",
                "model_id": "yue2",
                "family": "yue2",
                "path": "YuE2-GGUF",
                "task": "gen",
                "lazy": false,
                "busy_timeout_ms": 900_000,
                "default_request_options": {"cot": "full"},
                "model_spec_override": "specs/yue2.json",
                "config_id": "base",
                "weight_id": "q8_0",
            })),
        )
        .await
        .unwrap();
        let id = res.id;
        let saved = store::get_audio_model(&state.db, id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(saved.lazy, Some(false));
        assert_eq!(saved.busy_timeout_ms, Some(900_000));
        assert_eq!(saved.default_request_options["cot"], "full");
        assert_eq!(
            saved.model_spec_override.as_deref(),
            Some("specs/yue2.json")
        );
        assert_eq!(saved.config_id.as_deref(), Some("base"));
        assert_eq!(saved.weight_id.as_deref(), Some("q8_0"));

        audio_model_set(
            &state,
            patch(serde_json::json!({
                "action": "update",
                "id": id,
                "clear": "lazy busy_timeout_ms",
                "model_spec_override": "",
                "config_id": "",
                "weight_id": "",
            })),
        )
        .await
        .unwrap();
        let saved = store::get_audio_model(&state.db, id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(saved.lazy, None, "back to the class's lazy_load");
        assert_eq!(saved.busy_timeout_ms, None);
        assert!(saved.model_spec_override.is_none());
        assert!(saved.config_id.is_none() && saved.weight_id.is_none());
        assert_eq!(
            saved.default_request_options["cot"], "full",
            "a field the patch left out keeps its value"
        );
    }

    /// audiocpp_server refuses a negative `busy_timeout_ms` at startup, so a
    /// saved one would cost a container that never comes up.
    #[tokio::test]
    async fn create_rejects_a_negative_busy_timeout() {
        let (state, _dir) = state_with_models_dir().await;
        let err = audio_model_set(
            &state,
            patch(serde_json::json!({
                "action": "create", "model_id": "x", "family": "f", "path": "p", "task": "tts",
                "busy_timeout_ms": -1,
            })),
        )
        .await
        .map_err(String::from)
        .unwrap_err();
        assert!(err.contains("busy timeout"), "{err}");
    }

    /// A spec override is mounted into the container like the model path, so
    /// it is bounded the same way.
    #[tokio::test]
    async fn create_rejects_a_spec_override_outside_the_models_dir() {
        let (state, _dir) = state_with_models_dir().await;
        let err = audio_model_set(
            &state,
            patch(serde_json::json!({
                "action": "create", "model_id": "x", "family": "f", "path": "p", "task": "tts",
                "model_spec_override": "../../etc/passwd",
            })),
        )
        .await
        .map_err(String::from)
        .unwrap_err();
        assert!(!err.is_empty(), "a traversing path must not be saved");
    }

    #[tokio::test]
    async fn create_rejects_unknown_task() {
        let (state, _dir) = state_with_models_dir().await;
        let err = audio_model_set(
            &state,
            patch(serde_json::json!({
                "action": "create", "model_id": "x", "family": "f", "path": "p",
                "task": "bogus",
            })),
        )
        .await
        .map_err(String::from)
        .unwrap_err();
        assert!(err.contains("Unknown task"), "{err}");
    }

    #[tokio::test]
    async fn create_rejects_a_voice_preset_without_a_voice() {
        let (state, _dir) = state_with_models_dir().await;
        let err = audio_model_set(
            &state,
            patch(serde_json::json!({
                "action": "create", "model_id": "x", "family": "f", "path": "p", "task": "tts",
                "voice_presets": {"narrator": {"reference_text": "hi"}},
            })),
        )
        .await
        .map_err(String::from)
        .unwrap_err();
        assert!(err.contains("voice_id"), "{err}");
    }

    #[tokio::test]
    async fn create_rejects_a_default_naming_an_undeclared_preset() {
        let (state, _dir) = state_with_models_dir().await;
        let err = audio_model_set(
            &state,
            patch(serde_json::json!({
                "action": "create", "model_id": "x", "family": "f", "path": "p", "task": "tts",
                "voice_presets": {"narrator": {"voice_id": "alba"}},
                "default_voice_preset": "narrater",
            })),
        )
        .await
        .map_err(String::from)
        .unwrap_err();
        assert!(err.contains("narrater"), "{err}");
    }

    /// audiocpp_server opens every `voice_ref` at startup — a missing file
    /// there must fail the save, not surface as a dead container later.
    #[tokio::test]
    async fn create_rejects_a_voice_ref_to_a_missing_file() {
        let (state, _dir) = state_with_models_dir().await;
        let err = audio_model_set(
            &state,
            patch(serde_json::json!({
                "action": "create", "model_id": "x", "family": "f", "path": "p", "task": "tts",
                "voice_presets": {"narrator": {"voice_ref": "/models/voices/missing.wav"}},
            })),
        )
        .await
        .map_err(String::from)
        .unwrap_err();
        assert!(err.contains("is no file"), "{err}");
    }

    #[tokio::test]
    async fn create_accepts_a_voice_ref_that_exists_on_disk() {
        let (state, dir) = state_with_models_dir().await;
        std::fs::create_dir_all(dir.path().join("voices")).unwrap();
        std::fs::write(dir.path().join("voices").join("n.wav"), b"fake wav").unwrap();
        let res = audio_model_set(
            &state,
            patch(serde_json::json!({
                "action": "create", "model_id": "x", "family": "f", "path": "p", "task": "tts",
                "voice_presets": {"narrator": {"voice_ref": "/models/voices/n.wav"}},
                "default_voice_preset": "narrator",
            })),
        )
        .await
        .unwrap();
        assert!(res.ok);
    }

    /// A sparse update patch (only `enabled`) must not clobber the fields it
    /// omits — the whole point of overlaying onto the current row instead of
    /// requiring a full replace.
    #[tokio::test]
    async fn update_overlays_only_supplied_fields() {
        let (state, _dir) = state_with_models_dir().await;
        let id = store::insert_audio_model(&state.db, &minimal_new_model())
            .await
            .unwrap();

        let res = audio_model_set(
            &state,
            patch(serde_json::json!({ "action": "update", "id": id, "enabled": false })),
        )
        .await
        .unwrap();
        assert!(res.ok);

        let saved = store::get_audio_model(&state.db, id)
            .await
            .unwrap()
            .unwrap();
        assert!(!saved.enabled);
        assert_eq!(saved.model_id, "fish");
        assert_eq!(saved.family, "fish_audio");
        assert_eq!(saved.path, "Fish-Audio-S2-Pro-GGUF");
        assert_eq!(saved.task, "tts");
        assert_eq!(saved.mode, "offline");
    }

    /// The merged result is re-validated on update too: overlaying an unknown
    /// task onto an otherwise-valid row must still be rejected.
    #[tokio::test]
    async fn update_revalidates_the_merged_result() {
        let (state, _dir) = state_with_models_dir().await;
        let id = store::insert_audio_model(&state.db, &minimal_new_model())
            .await
            .unwrap();

        let err = audio_model_set(
            &state,
            patch(serde_json::json!({ "action": "update", "id": id, "task": "bogus" })),
        )
        .await
        .map_err(String::from)
        .unwrap_err();
        assert!(err.contains("Unknown task"), "{err}");
    }

    #[tokio::test]
    async fn delete_removes_the_row() {
        let (state, _dir) = state_with_models_dir().await;
        let id = store::insert_audio_model(&state.db, &minimal_new_model())
            .await
            .unwrap();

        let res = audio_model_set(
            &state,
            patch(serde_json::json!({ "action": "delete", "id": id })),
        )
        .await
        .unwrap();
        assert!(res.ok);
        assert!(store::get_audio_model(&state.db, id)
            .await
            .unwrap()
            .is_none());
    }
}
