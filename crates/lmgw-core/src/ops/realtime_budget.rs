//! `realtime_budget` (realtime design §12): what the configured voice
//! cascade is expected to hold on the GPU, stage by stage, against what lmgw
//! may use.
//!
//! A voice session keeps its chat model, its ASR model and its TTS model
//! resident together (§9), so on one card the LLM and the voice are a
//! sliding scale. Every figure here is one lmgw already charges at
//! admission — [`crate::vram::VramScheduler::footprint`]: a chat row's GGUF
//! weights + KV cache + compute buffers, an audio row's learned residency or, before it has
//! one, its on-disk size (§9.4). Nothing is guessed: a stage lmgw has no
//! figure for is reported unknown, and the total is then a lower bound. A
//! cloud stage holds nothing here; turn detection runs on the CPU.

use lmgw_api_types::realtime as dto;
use lmgw_api_types::settings_labels as labels;

use crate::config::{BargeInCheck, Snapshot, UpstreamKind};
use crate::hf::fmt_bytes;
use crate::runtime::Class;
use crate::state::SharedState;
use crate::vram::{classify, Target};

/// Where one stage's alias runs.
enum Place {
    /// A model lmgw runs on this GPU, and why it is that one (a candidate
    /// alias's primary) when that needs saying.
    Local(Target, Option<String>),
    /// A provider lmgw only forwards to.
    Cloud(String),
    /// A server lmgw forwards to but does not manage — it may be on this
    /// machine, and then its memory is outside lmgw's plan.
    External(String),
    Unresolved(String),
}

fn place(snap: &Snapshot, alias: &str) -> Place {
    if let Some(ca) = snap.candidate_alias(alias) {
        // A candidate alias picks per request (candidate-aliases §4.2); its
        // primary is what it answers with while it fits.
        return match ca.candidates.first() {
            Some(primary) => Place::Local(
                Target {
                    class: Class::Chat,
                    model_id: primary.clone(),
                },
                Some(match &ca.candidates[1..] {
                    [] => format!("candidate alias: its primary '{primary}'"),
                    rest => format!(
                        "candidate alias: its primary '{primary}' — {} may answer instead",
                        rest.join(", ")
                    ),
                }),
            ),
            None => Place::Unresolved(format!("candidate alias '{alias}' has no candidates")),
        };
    }
    match snap.resolve(alias) {
        Err(e) => Place::Unresolved(e.to_string()),
        Ok(route) => match classify(&route) {
            Some(t) => Place::Local(t, None),
            None => {
                let u = &route.upstream;
                let on_this_box =
                    matches!(u.kind, UpstreamKind::LlamaServer | UpstreamKind::AudioCpp)
                        || loopback(&u.base_url);
                if on_this_box {
                    Place::External(u.name.clone())
                } else {
                    Place::Cloud(u.name.clone())
                }
            }
        },
    }
}

/// A base URL on this machine's loopback.
fn loopback(base_url: &str) -> bool {
    let rest = base_url.split("://").nth(1).unwrap_or(base_url);
    let host = rest.split(['/', '?']).next().unwrap_or_default();
    let host = match host.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or_default(),
        None => host.rsplit_once(':').map_or(host, |(h, _)| h),
    };
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// A local stage lmgw has a figure for: what is placed on the cards.
struct Sized {
    stage: String,
    target: Target,
    fp: crate::vram::Footprint,
}

/// One alias-backed stage, sized. `seen` holds the local models counted so
/// far: a model two stages share is held once.
async fn stage(
    state: &SharedState,
    snap: &Snapshot,
    seen: &mut Vec<Target>,
    sized: &mut Vec<Sized>,
    (id, label): (&str, &str),
    alias: Option<String>,
    unset: &str,
) -> dto::RealtimeBudgetStage {
    let mut out = dto::RealtimeBudgetStage {
        stage: id.into(),
        label: label.into(),
        alias: alias.clone(),
        ..Default::default()
    };
    let Some(alias) = alias else {
        out.placement = "unset".into();
        out.bytes = Some(0);
        out.note = unset.into();
        return out;
    };
    match place(snap, &alias) {
        Place::Unresolved(why) => {
            out.placement = "unresolved".into();
            out.note = format!("'{alias}' does not resolve: {why}");
        }
        Place::Cloud(upstream) => {
            out.placement = "cloud".into();
            out.bytes = Some(0);
            out.note = format!("served by the upstream '{upstream}' — nothing on this GPU");
        }
        Place::External(upstream) => {
            out.placement = "external".into();
            out.bytes = Some(0);
            out.note = format!(
                "served by the upstream '{upstream}', a server lmgw forwards to but does not \
                 run: whatever it holds is outside lmgw's plan, and on this GPU it is part of \
                 what other programs hold"
            );
        }
        Place::Local(target, why) => {
            out.model = Some(format!("{}/{}", target.class.as_str(), target.model_id));
            out.running = state.vram.is_up(state, &target);
            if seen.contains(&target) {
                out.placement = "shared".into();
                out.bytes = Some(0);
                out.note = "the same model as a stage above, which holds it once".into();
                return out;
            }
            seen.push(target.clone());
            // An audio row on the CPU holds nothing on this GPU.
            let on_cpu = snap
                .audio_models
                .iter()
                .find(|m| target.class == Class::Audio && m.model_id == target.model_id)
                .filter(|m| !crate::runtime::audio::placement(m, &snap.settings.audio).is_gpu());
            if let Some(m) = on_cpu {
                let host = crate::host::cpu();
                let (threads, source) =
                    crate::runtime::audio::threads_in_effect(m, &snap.settings.audio, host);
                out.placement = "cpu".into();
                out.bytes = Some(0);
                out.note = format!(
                    "runs on this machine's CPU ({threads} threads, {}): nothing on this GPU; \
                     host RAM is not measured by lmgw",
                    crate::runtime::audio::threads_source_label(source, host)
                );
                return out;
            }
            out.placement = "local".into();
            let fp = state
                .vram
                .footprint(snap, target.class, &target.model_id)
                .await;
            let mut parts: Vec<String> = why.into_iter().collect();
            match fp {
                None => parts.push(format!(
                    "no {} row describes '{}', so lmgw has no figure for it",
                    target.class.as_str(),
                    target.model_id
                )),
                Some(fp) => {
                    out.bytes = Some(fp.total_bytes);
                    parts.push(basis(state, snap, &target, &fp).await);
                    sized.push(Sized {
                        stage: id.to_string(),
                        target: target.clone(),
                        fp,
                    });
                }
            }
            out.note = parts.join("; ");
        }
    }
    out
}

/// What a local stage's figure is made of, in the words the models page and
/// the ledger use.
async fn basis(
    state: &SharedState,
    snap: &Snapshot,
    target: &Target,
    fp: &crate::vram::Footprint,
) -> String {
    match target.class {
        Class::Audio => match snap
            .audio_models
            .iter()
            .find(|m| m.model_id == target.model_id)
        {
            Some(m) => state.vram.audio_residency_note(state, snap, m).await,
            None => fp.note.clone().unwrap_or_default(),
        },
        Class::Chat => {
            let mut s = match fp.ctx_tokens {
                Some(ctx) => format!(
                    "GGUF weights {} + KV cache {} + compute buffers {} at {ctx} tokens; the \
                     engine's own cost on its card (the CUDA context) is counted beside it, a \
                     projector's compute buffer is the headroom's",
                    fmt_bytes(fp.weights_bytes),
                    fmt_bytes(fp.kv_cache_bytes),
                    fmt_bytes(fp.compute_bytes)
                ),
                None => format!("GGUF weights {}", fmt_bytes(fp.weights_bytes)),
            };
            if let Some(n) = &fp.note {
                s.push_str(&format!(" ({n})"));
            }
            let ladder = snap
                .local_models
                .iter()
                .find(|m| m.model_id == target.model_id)
                .is_some_and(|m| !m.ladder.is_empty());
            if ladder {
                s.push_str(
                    "; a ladder model: this is its base rung, and a climb to a larger one \
                     holds more",
                );
            }
            s
        }
        Class::Aux => {
            let mut s = match fp.ctx_tokens {
                Some(ctx) => format!(
                    "GGUF weights {} + KV cache {} + compute buffer {} at {ctx} tokens; the \
                     engine's own cost on its card (the CUDA context) is counted beside it",
                    fmt_bytes(fp.weights_bytes),
                    fmt_bytes(fp.kv_cache_bytes),
                    fmt_bytes(fp.compute_bytes)
                ),
                None => format!("GGUF weights {}", fmt_bytes(fp.weights_bytes)),
            };
            if let Some(n) = &fp.note {
                s.push_str(&format!(" ({n})"));
            }
            s
        }
        Class::Image => fp.note.clone().unwrap_or_default(),
    }
}

/// An argument given (`""` included) wins over the saved setting.
fn pick(arg: Option<String>, saved: &str) -> Option<String> {
    let v = arg.unwrap_or_else(|| saved.to_string());
    let v = v.trim();
    (!v.is_empty()).then(|| v.to_string())
}

/// `realtime_budget` (module doc).
pub async fn realtime_budget(
    state: &SharedState,
    a: dto::RealtimeBudgetArgs,
) -> Result<dto::RealtimeBudget, String> {
    let snap = state.snapshot();
    let rt = &snap.settings.realtime;
    let check = match a.barge_in_check.as_deref().map(str::trim) {
        None => rt.barge_in_check,
        Some("words") => BargeInCheck::Words,
        Some("duration") => BargeInCheck::Duration,
        Some(other) => {
            return Err(format!(
                "The barge-in check is 'words' or 'duration', not '{other}'"
            ))
        }
    };
    let chat = pick(a.default_model, &rt.default_model);
    // As a session resolves it (§5.2): the realtime setting, else the Chat's
    // transcription model.
    let own_asr = pick(a.asr_alias, &rt.asr_alias);
    let asr_from_chat = own_asr.is_none();
    let asr = own_asr.or_else(|| pick(None, &snap.settings.chat_stt_alias));
    let tts = pick(a.tts_alias, &rt.tts_alias);
    let check_alias = pick(a.barge_in_check_alias, &rt.barge_in_check_alias);

    let mut seen: Vec<Target> = Vec::new();
    let mut sized: Vec<Sized> = Vec::new();
    let mut stages = vec![dto::RealtimeBudgetStage {
        stage: "turn".into(),
        label: "Turn detection".into(),
        placement: "cpu".into(),
        bytes: Some(0),
        note: "Silero VAD and Smart Turn run inside lmgw on the CPU (ONNX Runtime) — no GPU \
               memory"
            .into(),
        ..Default::default()
    }];
    stages.push(
        stage(
            state,
            &snap,
            &mut seen,
            &mut sized,
            ("chat", labels::CHAT_MODEL),
            chat,
            &format!(
                "no chat model is set ({}): a session that names no chat alias has none",
                labels::REALTIME_CHAT_MODEL_AT
            ),
        )
        .await,
    );
    let mut asr_stage = stage(
        state,
        &snap,
        &mut seen,
        &mut sized,
        ("asr", labels::SPEECH_TO_TEXT),
        asr.clone(),
        &format!(
            "no speech-to-text model ({}, or the Chat's own, {}): audio turns fail at their \
             commit",
            labels::REALTIME_ASR_AT,
            labels::CHAT_STT_AT
        ),
    )
    .await;
    if asr_from_chat && asr.is_some() {
        asr_stage.note = format!(
            "the Chat's speech-to-text model ({}), as {} names none; {}",
            labels::CHAT_STT_AT,
            labels::REALTIME_ASR_AT,
            asr_stage.note
        );
    }
    stages.push(asr_stage);
    // The word check holds a model of its own only when it uses another
    // alias than the turns (§6.4).
    match (check, &check_alias) {
        (BargeInCheck::Words, Some(alias)) if Some(alias) != asr.as_ref() => {
            stages.push(
                stage(
                    state,
                    &snap,
                    &mut seen,
                    &mut sized,
                    ("check", "Barge-in word check"),
                    Some(alias.clone()),
                    "",
                )
                .await,
            );
        }
        _ => {}
    }
    stages.push(
        stage(
            state,
            &snap,
            &mut seen,
            &mut sized,
            ("tts", labels::TEXT_TO_SPEECH),
            tts,
            &format!(
                "no text-to-speech model is set ({}): audio responses fail before they start",
                labels::REALTIME_TTS_AT
            ),
        )
        .await,
    );

    let total_bytes: u64 = stages.iter().filter_map(|s| s.bytes).sum();
    let unknown: Vec<String> = stages
        .iter()
        .filter(|s| s.bytes.is_none())
        .map(|s| s.stage.clone())
        .collect();
    let lower = if unknown.is_empty() { "" } else { "at least " };
    // On a machine of several cards the cascade is placed model by model
    // (device-ledger design §3.1); on one card it is the sum of before.
    let models: Vec<(Target, crate::vram::Footprint)> = sized
        .iter()
        .map(|z| (z.target.clone(), z.fp.clone()))
        .collect();
    let placed = match models.len() {
        0 => None,
        _ => state.vram.place_group(state, &snap, &models).await,
    };
    if let Some(g) = placed {
        return Ok(on_cards(
            stages,
            &sized,
            &g,
            unknown,
            total_bytes,
            lower,
            &snap,
        ));
    }
    // The engine's own cost (§4.2), on the card or the cards each model is
    // charged on.
    let mut engine_bytes = 0u64;
    for z in &sized {
        let e = state.vram.engine_pooled(&snap, &z.target);
        engine_bytes = engine_bytes.saturating_add(e);
        if let Some(st) = stages.iter_mut().find(|st| st.stage == z.stage) {
            st.engine_bytes = (e > 0).then_some(e);
        }
    }
    let view = state.vram.view(state).await;
    let headroom_bytes = view.headroom_bytes;
    let needed_bytes = total_bytes
        .saturating_add(engine_bytes)
        .saturating_add(headroom_bytes);
    let (capacity_bytes, capacity_source) = if view.capacity_bytes > 0 {
        let vs = &snap.settings.vram;
        let source = if vs.budget_mb > 0 {
            format!(
                "the declared budget, {} MiB ({})",
                vs.budget_mb,
                labels::BUDGET_AT
            )
        } else {
            format!("the GPU's total, from {}", view.telemetry)
        };
        let source = if vs.enabled {
            source
        } else {
            format!(
                "{source}; admission is off ({}), so nothing is refused for it",
                labels::ADMISSION_AT
            )
        };
        (Some(view.capacity_bytes), source)
    } else {
        (
            None,
            view.inactive_reason
                .clone()
                .unwrap_or_else(|| "no capacity figure".into()),
        )
    };
    let outside_bytes = view.outside_share_bytes;
    let outside_note = view.external_trigger_reason.clone();
    let made_of = made_of(total_bytes, engine_bytes, headroom_bytes);

    let (verdict, summary) = match capacity_bytes {
        None => (
            "unknown",
            format!(
                "the cascade needs {lower}{} with the headroom; lmgw has no capacity to compare \
                 it with: {capacity_source}",
                fmt_bytes(needed_bytes)
            ),
        ),
        Some(cap) if needed_bytes > cap => (
            "too_large",
            format!(
                "the cascade needs {lower}{} ({made_of}) and lmgw may use {} — not all of it can \
                 be resident at once, so its models will evict each other",
                fmt_bytes(needed_bytes),
                fmt_bytes(cap)
            ),
        ),
        Some(cap) if !unknown.is_empty() => (
            "unknown",
            format!(
                "the known stages need {} ({made_of}) of the {} lmgw may use; {} has no figure, \
                 so whether all of it fits is unknown",
                fmt_bytes(needed_bytes),
                fmt_bytes(cap),
                unknown.join(", ")
            ),
        ),
        Some(cap) => match outside_bytes {
            Some(out) if needed_bytes > cap.saturating_sub(out) => (
                "tight",
                format!(
                    "the cascade needs {} ({made_of}) of the {} lmgw may use, but other \
                     programs hold {} now — beside them it does not fit, and a start waits or \
                     falls back",
                    fmt_bytes(needed_bytes),
                    fmt_bytes(cap),
                    fmt_bytes(out)
                ),
            ),
            _ => (
                "fits",
                format!(
                    "the cascade needs {} ({made_of}) of the {} lmgw may use",
                    fmt_bytes(needed_bytes),
                    fmt_bytes(cap)
                ),
            ),
        },
    };
    Ok(dto::RealtimeBudget {
        stages,
        total_bytes,
        unknown,
        engine_bytes,
        headroom_bytes,
        needed_bytes,
        capacity_bytes,
        capacity_source,
        outside_bytes,
        outside_note,
        verdict: verdict.into(),
        summary,
    })
}

/// What a figure the cascade needs is made of, in words: the models, the
/// engine's cost where there is one, and the headroom.
fn made_of(total: u64, engine: u64, headroom: u64) -> String {
    match engine {
        0 => format!("{} + {} headroom", fmt_bytes(total), fmt_bytes(headroom)),
        e => format!(
            "{} + {} the engine costs on its cards + {} headroom",
            fmt_bytes(total),
            fmt_bytes(e),
            fmt_bytes(headroom)
        ),
    }
}

/// The budget on a machine of several cards (device-ledger design §3.1):
/// the local stages placed model by model, each beside the ones before it
/// (`VramScheduler::place_group`). It fits where every model finds a card
/// beside what other programs hold now; it is tight where they find one
/// only on the cards' totals; it is too large where not even those hold
/// them all.
fn on_cards(
    mut stages: Vec<dto::RealtimeBudgetStage>,
    sized: &[Sized],
    g: &crate::vram::place::in_turn::GroupPlaced,
    unknown: Vec<String>,
    total_bytes: u64,
    lower: &str,
    snap: &Snapshot,
) -> dto::RealtimeBudget {
    let fits_now = g.now.iter().all(|p| p.card.is_some());
    let fits_ever = g.ever.iter().all(|p| p.card.is_some());
    // The placing shown: beside what other programs hold now where that
    // holds every model, else on the cards' totals.
    let shown = if fits_now { &g.now } else { &g.ever };
    let (mut engine_bytes, mut headroom_bytes) = (0u64, 0u64);
    for (z, p) in sized.iter().zip(shown) {
        engine_bytes = engine_bytes.saturating_add(p.engine);
        headroom_bytes = headroom_bytes.saturating_add(p.keep);
        if let Some(st) = stages.iter_mut().find(|st| st.stage == z.stage) {
            st.engine_bytes = p.card.as_ref().map(|_| p.engine).filter(|e| *e > 0);
            st.card = p.label.clone();
        }
    }
    let needed_bytes = total_bytes
        .saturating_add(engine_bytes)
        .saturating_add(headroom_bytes);
    let n = g.cards.devices.len();
    let capacity = g.cards.usable(false);
    let outside = g.cards.outside_sum();
    let where_: Vec<String> = sized
        .iter()
        .zip(shown)
        .filter_map(|(z, p)| {
            Some(format!(
                "{}/{} on {}",
                z.target.class.as_str(),
                z.target.model_id,
                p.label.as_ref()?
            ))
        })
        .collect();
    let first_short = |placed: &[crate::vram::place::in_turn::InTurn]| {
        sized
            .iter()
            .zip(placed)
            .find(|(_, p)| p.card.is_none())
            .map(|(z, _)| format!("{}/{}", z.target.class.as_str(), z.target.model_id))
            .unwrap_or_default()
    };
    let made_of = made_of(total_bytes, engine_bytes, headroom_bytes);
    let placed_words = match where_.is_empty() {
        true => String::new(),
        false => format!(": {}", crate::vram::place::in_words(&where_)),
    };
    let (verdict, summary) = if !fits_ever {
        (
            "too_large",
            format!(
                "the cascade does not fit on the {n} graphics cards together: placed one by \
                 one, with nothing else of lmgw's on them, {} finds no card with room — not \
                 all of it can be resident at once, so its models will evict each other",
                first_short(&g.ever)
            ),
        )
    } else if !unknown.is_empty() {
        (
            "unknown",
            format!(
                "the known stages need {} ({made_of}), placed one by one on the {n} graphics \
                 cards{placed_words}; {} has no figure, so whether all of it fits is unknown",
                fmt_bytes(needed_bytes),
                unknown.join(", ")
            ),
        )
    } else if !fits_now {
        (
            "tight",
            format!(
                "the cascade needs {} ({made_of}), placed one by one on the {n} graphics \
                 cards{placed_words}; but other programs hold {} on them now, and beside that \
                 {} finds no card with room — a start waits or falls back",
                fmt_bytes(needed_bytes),
                fmt_bytes(outside),
                first_short(&g.now)
            ),
        )
    } else {
        (
            "fits",
            format!(
                "the cascade needs {lower}{} ({made_of}), placed one by one on the {n} graphics \
                 cards{placed_words}",
                fmt_bytes(needed_bytes)
            ),
        )
    };
    let enabled = snap.settings.vram.enabled;
    dto::RealtimeBudget {
        stages,
        total_bytes,
        unknown,
        engine_bytes,
        headroom_bytes,
        needed_bytes,
        capacity_bytes: Some(capacity),
        capacity_source: match enabled {
            true => format!("the {n} graphics cards' totals"),
            false => format!(
                "the {n} graphics cards' totals; admission is off ({}), so nothing is refused \
                 for it",
                labels::ADMISSION_AT
            ),
        },
        outside_bytes: Some(outside),
        outside_note: None,
        verdict: verdict.into(),
        summary,
    }
}

#[cfg(test)]
mod tests {
    use super::loopback;

    #[test]
    fn a_loopback_base_url_is_this_machine() {
        assert!(loopback("http://127.0.0.1:9393/v1"));
        assert!(loopback("http://localhost:8080"));
        assert!(loopback("http://[::1]:8080/v1"));
        assert!(!loopback("https://api.openai.com/v1"));
        assert!(!loopback("http://198.51.100.20:8080/v1"));
    }
}
