//! What a running media call reports to its caller's hooks
//! (chat-media-tools design §5.1, §5.3): the stages of bringing its model
//! in, the image server's queue, and the steps and previews of the job.
//!
//! The job is polled at `agent::CANCEL_POLL`; a poll that says nothing new
//! reports nothing, and a preview is passed on only when its `(pass, step)`
//! changed since the last one — the image server keeps the latest frame
//! only, so a poll between two steps reads the same one again.
//!
//! **Steps and stage** ([`steps_of`], [`stage_of`]): a job's steps are its
//! preview's `(pass, step, total_steps)` where it has one, which is all
//! `0518b34` reports; a newer build also publishes a `progress` object on
//! every poll, with or without a preview (`stage`, `pass`, `completed`,
//! `total`, `unit`; api.md "Job Model", read at `a3c49b1` and `9e2415c`),
//! whose steps stand in where the preview has none and whose stage
//! (`conditioning`, `sampling`, `vae_decode`, `encoding`, …) is passed on
//! as the image server's own word. A video job spends minutes outside its
//! steps, decoding and encoding the clip, and the stage is what says so.

use lmgw_api_types::chat_media::{CancelKind, MediaPhase};
use serde_json::Value;

use crate::state::SharedState;
use crate::vram::stage_watch::WaitPhase;
use crate::vram::Target;

use super::Hooks;

/// Where a job's steps stand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Steps {
    /// A new pass (a batch item, a high- or low-noise stage, a hires pass)
    /// starts its steps again.
    pub pass: u32,
    pub step: u32,
    pub total: u32,
}

/// One report of a running call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MediaProgress {
    /// Before admission: `model`'s engine image is being downloaded
    /// (machine-check design §5), `done` of `total` bytes (`None` while the
    /// size is not known).
    Downloading {
        model: String,
        image: String,
        done: u64,
        total: Option<u64>,
        /// Why `total` is not known, when the pull said.
        size_note: Option<String>,
    },
    /// Before the job: bringing `model` in (`loading`), another model going
    /// to make room (`unloading`, `model` the one going), waiting for room
    /// (`room`: needs, free) — or an audio call at work.
    ///
    /// An upscale at work is [`Self::Upscaling`], which can be cancelled.
    Stage {
        phase: MediaPhase,
        model: String,
        room: Option<(u64, u64)>,
        /// On a computer with several graphics cards, the card or cards an
        /// unloading or a wait for room is on, in words (device-ledger
        /// design §10); `None` on one card.
        on: Option<String>,
        /// Unloading: the model goes on another card that has room
        /// (device-ledger design §6.2).
        moves: bool,
    },
    /// The image server holds the job at `position` of its queue.
    Queued {
        model: String,
        position: u32,
        cancel: CancelKind,
    },
    /// An upscale on `model`'s image server: a synchronous request with no
    /// job, which a cancel stops by the rule for one (design §5.4).
    Upscaling { model: String, cancel: CancelKind },
    /// Drawing: its steps where the job reports them (a build or a mode
    /// without previews does not), and the latest preview, base64 PNG as
    /// the image server drew it.
    Generating {
        model: String,
        steps: Option<Steps>,
        /// What the job is doing, in the image server's own word, where its
        /// build reports one (module doc).
        stage: Option<String>,
        preview: Option<String>,
        cancel: CancelKind,
    },
}

impl MediaProgress {
    /// Whether this says something `last` did not. A preview alone is no
    /// news: it changes with its step (module doc).
    pub fn is_news_after(&self, last: Option<&MediaProgress>) -> bool {
        let Some(last) = last else {
            return true;
        };
        match (self, last) {
            (
                Self::Generating {
                    model,
                    steps,
                    stage,
                    cancel,
                    ..
                },
                Self::Generating {
                    model: m,
                    steps: s,
                    stage: g,
                    cancel: c,
                    ..
                },
            ) => (model, steps, stage, cancel) != (m, s, g, c),
            _ => self != last,
        }
    }

    /// What a cancel would do now; `None` before a job exists.
    pub fn cancel(&self) -> Option<CancelKind> {
        match self {
            Self::Stage { .. } | Self::Downloading { .. } => None,
            Self::Queued { cancel, .. }
            | Self::Generating { cancel, .. }
            | Self::Upscaling { cancel, .. } => Some(*cancel),
        }
    }
}

/// The report of the admission wait's `phase` for the call's own `model`.
/// Waiting for the gate and measuring are part of bringing the model in;
/// an eviction names the model it stops.
pub(crate) fn of_wait(phase: &WaitPhase, model: &str) -> MediaProgress {
    let stage = |phase, model: &str| MediaProgress::Stage {
        phase,
        model: model.to_string(),
        room: None,
        on: None,
        moves: false,
    };
    let on = |cards: &[lmgw_api_types::WaitCard]| {
        (!cards.is_empty()).then(|| lmgw_api_types::WaitCard::list(cards))
    };
    match phase {
        WaitPhase::Downloading {
            image,
            done_bytes,
            total_bytes,
            size_note,
        } => MediaProgress::Downloading {
            model: model.to_string(),
            image: image.clone(),
            done: *done_bytes,
            total: *total_bytes,
            size_note: size_note.clone(),
        },
        WaitPhase::Gate | WaitPhase::Measuring | WaitPhase::Starting => {
            stage(MediaPhase::Loading, model)
        }
        WaitPhase::Evicting {
            victim,
            cards,
            moves,
        } => MediaProgress::Stage {
            phase: MediaPhase::Unloading,
            model: victim.clone(),
            room: None,
            on: on(cards),
            moves: *moves,
        },
        WaitPhase::WaitingForRoom {
            needs_bytes,
            free_bytes,
            cards,
        } => MediaProgress::Stage {
            phase: MediaPhase::WaitingForRoom,
            model: model.to_string(),
            room: Some((*needs_bytes, *free_bytes)),
            on: on(cards),
            moves: false,
        },
    }
}

/// Admission (`admit`) of a call for `alias` on `target`, its stages passed
/// to `hooks` as they happen (design §5.3): `loading` first when the row
/// has no ready container, then the phases of its own wait for room — the
/// model an eviction stops, the wait, the start.
pub(super) async fn admit_followed<F: std::future::Future>(
    state: &SharedState,
    target: Option<Target>,
    alias: &str,
    hooks: &dyn Hooks,
    admit: F,
) -> F::Output {
    if let Some(t) = target {
        if state.runtime().ready_port(t.class, &t.model_id).is_none() {
            hooks.progress(&MediaProgress::Stage {
                phase: MediaPhase::Loading,
                model: alias.to_string(),
                room: None,
                on: None,
                moves: false,
            });
        }
    }
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let admit = crate::vram::stage_watch::follow(tx, admit);
    tokio::pin!(admit);
    loop {
        tokio::select! {
            biased;
            opened = &mut admit => return opened,
            Some(phase) = rx.recv() => hooks.progress(&of_wait(&phase, alias)),
        }
    }
}

/// A job poll's report, for `status` `queued` or `generating`; `cancel`
/// what a cancel would do now.
pub(crate) fn of_job(
    status: &str,
    job: &Value,
    model: &str,
    cancel: CancelKind,
) -> Option<MediaProgress> {
    let n = |v: Option<&Value>| v.and_then(Value::as_u64).map(|n| n as u32);
    match status {
        "queued" => Some(MediaProgress::Queued {
            model: model.to_string(),
            position: n(job.get("queue_position")).unwrap_or(0),
            cancel,
        }),
        "generating" => {
            let preview = job
                .get("preview")
                .filter(|p| p.is_object())
                .and_then(|p| p.get("b64_json"))
                .and_then(Value::as_str)
                .filter(|b| !b.is_empty())
                .map(str::to_string);
            Some(MediaProgress::Generating {
                model: model.to_string(),
                steps: steps_of(job),
                stage: stage_of(job),
                preview,
                cancel,
            })
        }
        _ => None,
    }
}

/// Where a generating job's steps stand (module doc): its preview's, else
/// its `progress` object's while that counts steps of a pass.
pub(super) fn steps_of(job: &Value) -> Option<Steps> {
    let n = |v: Option<&Value>| v.and_then(Value::as_u64).map(|n| n as u32);
    let of_preview = job.get("preview").filter(|p| p.is_object()).and_then(|p| {
        Some(Steps {
            pass: n(p.get("pass"))?,
            step: n(p.get("step"))?,
            total: n(p.get("total_steps"))?,
        })
    });
    of_preview.or_else(|| {
        let p = job.get("progress").filter(|p| p.is_object())?;
        if p.get("unit").and_then(Value::as_str) != Some("steps") {
            return None;
        }
        let steps = Steps {
            pass: n(p.get("pass"))?,
            step: n(p.get("completed"))?,
            total: n(p.get("total"))?,
        };
        // Pass 0 is before sampling, and a total of 0 counts nothing.
        (steps.pass > 0 && steps.total > 0).then_some(steps)
    })
}

/// What a generating job is doing, in its image server's own word (module
/// doc): `progress.stage`, with its `detail` where it has one
/// (`sampling · high_noise`, `encoding · video`). `None` on a build that
/// publishes no `progress`.
pub(super) fn stage_of(job: &Value) -> Option<String> {
    let p = job.get("progress").filter(|p| p.is_object())?;
    let stage = p
        .get("stage")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let detail = p
        .get("detail")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|d| !d.is_empty());
    Some(match detail {
        Some(d) => format!("{stage} · {d}"),
        None => stage.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn generating(pass: u32, step: u32, b64: &str) -> MediaProgress {
        let job = json!({"status": "generating",
                         "preview": {"pass": pass, "step": step, "total_steps": 8, "b64_json": b64}});
        of_job("generating", &job, "image/z", CancelKind::Restart).unwrap()
    }

    #[test]
    fn a_preview_is_news_only_with_a_new_step_or_pass() {
        let a = generating(1, 3, "AAA");
        assert!(a.is_news_after(None));
        assert!(!generating(1, 3, "BBB").is_news_after(Some(&a)));
        assert!(generating(1, 4, "BBB").is_news_after(Some(&a)));
        // Pass 2 starts its steps again: step 3 of pass 2 is news.
        assert!(generating(2, 3, "AAA").is_news_after(Some(&a)));
        let MediaProgress::Generating { preview, steps, .. } = generating(2, 1, "") else {
            panic!()
        };
        assert_eq!(preview, None, "an empty frame is no preview");
        assert_eq!(steps.map(|s| (s.pass, s.step, s.total)), Some((2, 1, 8)));
    }

    #[test]
    fn a_job_without_a_preview_reports_no_steps() {
        let p = of_job(
            "generating",
            &json!({"status": "generating"}),
            "image/z",
            CancelKind::Native,
        );
        assert_eq!(
            p,
            Some(MediaProgress::Generating {
                model: "image/z".into(),
                steps: None,
                stage: None,
                preview: None,
                cancel: CancelKind::Native,
            })
        );
    }

    /// A newer build's `progress` object (api.md "Job Model", `a3c49b1` and
    /// later): its steps stand in where the job has no preview, its stage is
    /// news of its own, and the stages before sampling count no steps.
    #[test]
    fn a_progress_object_gives_steps_and_the_stage() {
        let job = |stage: &str, detail: &str, pass: u32, done: Value, total: Value, unit: Value| {
            json!({"status": "generating", "progress": {
                "stage": stage, "detail": detail, "pass": pass, "completed": done,
                "total": total, "unit": unit, "stage_elapsed_ms": 10, "elapsed_ms": 20}})
        };
        let read = |j: &Value| of_job("generating", j, "image/wan", CancelKind::Native).unwrap();
        let conditioning = read(&job(
            "conditioning",
            "positive_prompt",
            0,
            Value::Null,
            Value::Null,
            Value::Null,
        ));
        let MediaProgress::Generating { steps, stage, .. } = &conditioning else {
            panic!()
        };
        assert_eq!(*steps, None, "before sampling there are no steps");
        assert_eq!(stage.as_deref(), Some("conditioning · positive_prompt"));

        let sampling = read(&job(
            "sampling",
            "high_noise",
            1,
            json!(3),
            json!(20),
            json!("steps"),
        ));
        let MediaProgress::Generating { steps, stage, .. } = &sampling else {
            panic!()
        };
        assert_eq!(steps.map(|s| (s.pass, s.step, s.total)), Some((1, 3, 20)));
        assert_eq!(stage.as_deref(), Some("sampling · high_noise"));
        assert!(sampling.is_news_after(Some(&conditioning)));

        // The decode after the last step: the same steps no longer count
        // (another unit), and the stage alone is news.
        let decode = read(&job(
            "vae_decode",
            "",
            2,
            Value::Null,
            Value::Null,
            Value::Null,
        ));
        let MediaProgress::Generating { steps, stage, .. } = &decode else {
            panic!()
        };
        assert_eq!((*steps, stage.as_deref()), (None, Some("vae_decode")));
        assert!(decode.is_news_after(Some(&sampling)));
        assert!(!decode.clone().is_news_after(Some(&decode)));

        // A preview's own steps win where it has them.
        let both = json!({"status": "generating",
            "preview": {"pass": 1, "step": 2, "total_steps": 20, "b64_json": "AAA"},
            "progress": {"stage": "sampling", "detail": "", "pass": 1, "completed": 3,
                         "total": 20, "unit": "steps"}});
        assert_eq!(steps_of(&both).map(|s| s.step), Some(2));
        // An encoding stage counts images, not steps.
        let encoding = job("encoding", "video", 2, json!(1), json!(1), json!("images"));
        assert_eq!(steps_of(&encoding), None);
    }

    #[test]
    fn an_eviction_names_its_victim() {
        let p = of_wait(
            &WaitPhase::Evicting {
                victim: "chat/qwen".into(),
                cards: Vec::new(),
                moves: false,
            },
            "image/z",
        );
        assert_eq!(
            p,
            MediaProgress::Stage {
                phase: MediaPhase::Unloading,
                model: "chat/qwen".into(),
                room: None,
                on: None,
                moves: false,
            }
        );
    }
}
