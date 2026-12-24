//! A kept clip (video-generation design §5): its prompt, when and on which
//! model it was asked, what came back (the clip, served from the lab store,
//! or the gateway's error as it said it) and the request that made it. A
//! group with no run is this page's request in flight (where its job
//! stands, with Stop), another's in flight, one this page knows was not
//! kept, or one that was stopped. The card's menu: Open in form, Save,
//! Delete (not while it is in flight).

use leptos::prelude::*;
use lmgw_api_types::chat_media::{MediaPhase, ToolProgressFrame};
use lmgw_api_types::lab_store::{LabArtifactRole, LabExportFormat, LabGroupView, LabRunView};
use lmgw_api_types::video_lab::VideoLabResult;

use super::super::lab_history::{runless, ExportScope, Runless};
use super::Lab;
use crate::fmt::{fmt_bytes, local_datetime};
use crate::pages::docs::download;
use crate::widgets::{MenuItem, RowMenu};

/// How a clip is shown, by its media type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Player {
    /// `<video>`: WebM and MP4.
    Video,
    /// `<img>`: an animated WebP plays as a picture.
    Picture,
    /// No browser plays it in the page (AVI): a link to save it.
    Link,
}

pub(super) fn player_of(mime: &str) -> Player {
    match mime {
        "video/webm" | "video/mp4" => Player::Video,
        "image/webp" => Player::Picture,
        _ => Player::Link,
    }
}

/// A run's clip: where it is, what to call it, how to show it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Clip {
    pub src: String,
    pub name: String,
    pub bytes: u64,
    pub player: Player,
}

/// The answer's document, where the run has one.
pub(super) fn result_of(run: &LabRunView) -> Option<VideoLabResult> {
    serde_json::from_str(run.response.as_deref()?).ok()
}

/// A run's clip: its kept output file, or, for a run the store could not
/// keep, the base64 still inline in its answer (under one of the four types
/// the image server makes, never another).
pub(super) fn clip_of(run: &LabRunView) -> Option<Clip> {
    if let Some(a) = run
        .artifacts
        .iter()
        .find(|a| a.role == LabArtifactRole::Output)
    {
        return Some(Clip {
            src: a.href.clone(),
            name: a.name.clone(),
            bytes: a.size,
            player: player_of(&a.mime),
        });
    }
    if run.id.is_some() {
        return None;
    }
    let r = result_of(run)?;
    let known = matches!(
        r.mime_type.as_str(),
        "video/webm" | "video/mp4" | "image/webp" | "video/x-msvideo"
    );
    if !known || r.b64_json.is_empty() || r.b64_json.starts_with("lab-artifact:") {
        return None;
    }
    let b64 = &r.b64_json;
    Some(Clip {
        src: format!("data:{};base64,{b64}", r.mime_type),
        name: format!("clip.{}", r.output_format),
        // base64 is 4 characters per 3 bytes, padding included.
        bytes: (b64.len() / 4 * 3)
            .saturating_sub(b64.chars().rev().take_while(|c| *c == '=').count())
            as u64,
        player: player_of(&r.mime_type),
    })
}

/// The clip's facts in one line: frames, rate, length, format.
pub(super) fn facts_line(r: &VideoLabResult) -> String {
    let mut parts = Vec::new();
    if let Some(n) = r.frame_count {
        parts.push(crate::fmt::count_of(n as usize, "frames"));
    }
    if let Some(fps) = r.fps.filter(|f| *f > 0.0) {
        parts.push(format!("{fps} fps"));
        if let Some(n) = r.frame_count {
            parts.push(format!("{:.1} s", n as f64 / fps));
        }
    }
    if !r.output_format.is_empty() {
        parts.push(r.output_format.clone());
    }
    parts.join(" · ")
}

/// Where a running job stands, in words.
pub(super) fn progress_line(p: &ToolProgressFrame) -> String {
    let on = |s: &str| match &p.on {
        Some(card) => format!("{s} on {card}"),
        None => s.to_string(),
    };
    let line = match p.phase {
        None => "starting…".to_string(),
        Some(MediaPhase::Downloading) => match (p.done_bytes, p.total_bytes) {
            (Some(done), Some(total)) => format!(
                "downloading the engine image, {} of {}",
                fmt_bytes(done),
                fmt_bytes(total)
            ),
            (Some(done), None) => format!("downloading the engine image, {}", fmt_bytes(done)),
            _ => "downloading the engine image…".to_string(),
        },
        Some(MediaPhase::Unloading) => on(&match &p.model {
            Some(m) => format!("making room: unloading {m}"),
            None => "making room…".to_string(),
        }),
        Some(MediaPhase::Loading) => "loading the pipeline…".to_string(),
        Some(MediaPhase::WaitingForRoom) => on(&match (p.needs_bytes, p.free_bytes) {
            (Some(needs), Some(free)) => format!(
                "waiting for memory: needs {}, {} free",
                fmt_bytes(needs),
                fmt_bytes(free)
            ),
            _ => "waiting for memory…".to_string(),
        }),
        Some(MediaPhase::Queued) => match p.queue_position {
            Some(n) if n > 0 => format!("queued on the image server, {n} ahead"),
            _ => "queued on the image server".to_string(),
        },
        Some(_) => {
            let mut s = p.stage.clone().unwrap_or_else(|| "generating".to_string());
            if let (Some(step), Some(total)) = (p.step, p.total_steps) {
                s.push_str(&format!(" · step {step} of {total}"));
                if let Some(pass) = p.pass.filter(|n| *n > 1) {
                    s.push_str(&format!(" (pass {pass})"));
                }
            }
            s
        }
    };
    format!("{line} · {}", elapsed(p.elapsed_ms))
}

/// `m:ss` since the run began.
fn elapsed(ms: u64) -> String {
    let s = ms / 1000;
    format!("{}:{:02}", s / 60, s % 60)
}

/// A failed run's line: its status, the code when it says more than the
/// status, the message.
pub(super) fn failure_line(run: &LabRunView) -> String {
    let mut s = format!("HTTP {}", run.http_status);
    if let Some(c) = run
        .error_code
        .as_ref()
        .filter(|c| **c != run.http_status.to_string())
    {
        s.push_str(&format!(" · {c}"));
    }
    if let Some(m) = &run.error_message {
        s.push_str(&format!(": {m}"));
    }
    s
}

fn when(created_at: &str) -> String {
    let ms = js_sys::Date::parse(created_at);
    if ms.is_nan() {
        created_at.to_string()
    } else {
        local_datetime(ms / 1000.0)
    }
}

/// The card of kept group `id`.
#[component]
pub(super) fn VideoCard(lab: Lab, id: i64) -> impl IntoView {
    let group = Memo::new(move |_| {
        lab.history
            .groups
            .with(|v| v.iter().find(|g| g.id == id).cloned())
    });
    let menu = Signal::derive(move || {
        let Some(g) = group.get() else {
            return Vec::new();
        };
        let flying = g.in_flight || lab.live.get() == Some(id);
        let files = lab
            .history
            .export_href(LabExportFormat::Files, &ExportScope::Group(id));
        let made = g.runs.first().is_some_and(|r| {
            r.artifacts
                .iter()
                .any(|a| a.role == LabArtifactRole::Output)
        });
        vec![
            MenuItem::new("Open in form", move || lab.open_in_form(&g))
                .title("Put this ask's model, form and input files back into the form"),
            MenuItem::new("Save clip…", move || download(&files, ""))
                .disabled(!made)
                .title(if made {
                    "Save the clip under a readable name"
                } else {
                    "No clip came back to save"
                }),
            MenuItem::new("Delete…", move || lab.history.ask_delete(id))
                .destructive()
                .disabled(flying)
                .title(if flying {
                    "In flight: stop it, or delete it once its answer is in"
                } else {
                    "Delete this ask, its run and the files nothing else names"
                }),
        ]
    });
    view! {
        {move || group.get().map(|g| view! { <CardBody lab=lab g=g menu=menu/> })}
    }
}

/// The answer whose group was deleted while it came (a Clear): its card,
/// with why it was not kept, until the next run.
#[component]
pub(super) fn StrayCard(lab: Lab) -> impl IntoView {
    move || {
        lab.stray.get().map(|(g, why)| {
            let menu = {
                let g = g.clone();
                Signal::derive(move || {
                    let g = g.clone();
                    vec![MenuItem::new("Open in form", move || lab.open_in_form(&g))
                        .title("Put this ask's model and form back into the form")]
                })
            };
            view! {
                <div class="notice warn">{why}</div>
                <CardBody lab=lab g=g menu=menu/>
            }
        })
    }
}

/// The page's own request while its job runs: where it stands, its latest
/// preview frame, and Stop.
fn live_view(lab: Lab) -> AnyView {
    let line = move || {
        lab.progress
            .with(|p| p.as_ref().map(progress_line))
            .unwrap_or_else(|| "starting…".to_string())
    };
    // The preview alone, so the picture is not drawn anew with each line.
    let preview = Memo::new(move |_| {
        lab.progress
            .with(|p| p.as_ref().and_then(|p| p.preview.clone()))
    });
    let fraction = move || {
        lab.progress.with(|p| {
            let p = p.as_ref()?;
            Some((p.step?, p.total_steps.filter(|t| *t > 0)?))
        })
    };
    view! {
        <div class="dl-status vdl-live">
            <span class="chip info" data-state="running">
                <i class="dot"></i>
                {line}
            </span>
            <button class="btn danger sm" on:click=move |_| lab.stop()>
                "Stop"
            </button>
        </div>
        {move || {
            fraction()
                .map(|(step, total)| {
                    view! { <progress class="vdl-steps" max=total value=step></progress> }
                })
        }}
        {move || {
            preview
                .get()
                .map(|b64| {
                    view! {
                        <img
                            class="vdl-preview"
                            src=format!("data:image/png;base64,{b64}")
                            alt="The job's latest preview frame"
                        />
                    }
                })
        }}
    }
    .into_any()
}

/// What a group with no run shows.
fn runless_view(lab: Lab, state: Runless) -> AnyView {
    match state {
        Runless::Live => live_view(lab),
        Runless::InFlight => view! {
            <div class="dl-status">
                <span class="chip info" data-state="running">
                    <i class="dot"></i>
                    "in flight — its clip is being made"
                </span>
            </div>
        }
        .into_any(),
        Runless::NotKept(why) => view! {
            <div class="dl-status">
                <span class="chip warn">{why}</span>
            </div>
        }
        .into_any(),
        Runless::Stopped => view! {
            <div class="dl-status">
                <span class="chip warn">"stopped — no clip was made"</span>
            </div>
        }
        .into_any(),
    }
}

#[component]
fn CardBody(lab: Lab, g: LabGroupView, menu: Signal<Vec<MenuItem>>) -> impl IntoView {
    let cell = g.plan.first().cloned().unwrap_or_default();
    let run = g.runs.first().cloned();
    let failed = run
        .as_ref()
        .is_some_and(|r| !(200..300).contains(&r.http_status));
    let sub = format!("#{} · {} · {}", g.id, when(&g.created_at), cell.model);
    let inputs: Vec<String> = g
        .artifacts
        .iter()
        .map(|a| format!("{} ({})", a.name, fmt_bytes(a.size)))
        .collect();
    let id = g.id;
    let in_flight = g.in_flight;
    let body = match run {
        None => (move || {
            let note = lab.history.notes.with(|n| n.get(&id).cloned());
            runless_view(
                lab,
                runless(lab.live.get() == Some(id), in_flight, note.as_deref()),
            )
        })
        .into_any(),
        Some(run) => view! { <RunBody run=run/> }.into_any(),
    };
    view! {
        <div class="card result-card il-group" class:failed=failed>
            <div class="run-head">
                <span class="run-model dl-title" title=g.title.clone()>
                    {g.title.clone()}
                </span>
                <span class="spacer"></span>
                <RowMenu items=menu title="Ask actions"/>
            </div>
            <div class="dl-group-sub mono-sm dim">{sub}</div>
            {(!inputs.is_empty())
                .then(|| {
                    view! { <div class="mono-sm dim il-inputs">{format!("from: {}", inputs.join(" · "))}</div> }
                })}
            {body}
        </div>
    }
}

#[component]
fn RunBody(run: LabRunView) -> impl IntoView {
    let ok = (200..300).contains(&run.http_status);
    let clip = clip_of(&run);
    let result = result_of(&run).filter(|_| ok);
    let request =
        lmgw_api_types::ordered_json::pretty(&run.request).unwrap_or_else(|_| run.request.clone());
    let headers = run
        .headers
        .iter()
        .map(|(k, v)| format!("{k}: {v}"))
        .collect::<Vec<_>>()
        .join(" · ");
    let failure = (!ok).then(|| failure_line(&run));
    // Its model could not start on the graphics card because of the
    // computer (machine-check design D179, D188): the check's line.
    let gpu_setup = run.error_code.as_deref() == Some("gpu_setup");
    let empty = ok && clip.is_none();
    let raw = run.response.clone();
    let facts = result.as_ref().map(facts_line).unwrap_or_default();
    let job = result
        .as_ref()
        .and_then(|r| r.job_ms)
        .map(|ms| format!("{:.1} s on the image server · ", ms as f64 / 1000.0))
        .unwrap_or_default();
    view! {
        {failure.map(|f| view! { <div class="notice err">{f}</div> })}
        {gpu_setup
            .then(|| {
                view! { <crate::widgets::machine_check::MachineInCard/> }
            })}
        {empty.then(|| view! { <div class="notice err">"The answer carried no clip"</div> })}
        {clip
            .map(|c| {
                let shown = match c.player {
                    Player::Video => view! {
                        <video class="vdl-clip" src=c.src.clone() controls=true loop=true playsinline=true preload="metadata"></video>
                    }
                    .into_any(),
                    Player::Picture => view! { <img class="vdl-clip" src=c.src.clone() alt=c.name.clone()/> }
                        .into_any(),
                    Player::Link => view! {
                        <p class="dim mini-note">
                            "This format does not play in the page: save it to watch it, or ask for webm."
                        </p>
                    }
                    .into_any(),
                };
                view! {
                    <figure class="shot vdl-shot">
                        {shown}
                        <figcaption class="meta">
                            <a class="btn ghost" href=c.src.clone() download=c.name.clone()>
                                "Save…"
                            </a>
                            <span class="dim mono-sm">{facts.clone()}</span>
                            <span class="spacer" style="flex:1"></span>
                            <span class="dim mono-sm">{fmt_bytes(c.bytes)}</span>
                        </figcaption>
                    </figure>
                }
            })}
        <div class="lab-stats mono-sm dim">
            <span>
                {format!(
                    "{job}{:.1} s in the gateway · HTTP {}",
                    run.latency_ms as f64 / 1000.0,
                    run.http_status,
                )}
            </span>
            {(!headers.is_empty()).then(|| view! { <span>{headers.clone()}</span> })}
        </div>
        {run.id.is_none().then(|| view! { <div class="notice warn">"not kept: this answer is the page's only copy"</div> })}
        <details class="lab-details">
            <summary>"The request that made it"</summary>
            <pre class="preset">{request}</pre>
        </details>
        {(!ok)
            .then(|| {
                raw.map(|t| {
                    view! {
                        <details class="lab-details">
                            <summary>"The answer as the gateway kept it"</summary>
                            <pre class="preset">{t}</pre>
                        </details>
                    }
                })
            })}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(response: Option<&str>, id: Option<i64>, artifacts: serde_json::Value) -> LabRunView {
        serde_json::from_value(serde_json::json!({
            "id": id, "group_id": 1, "cell": 0, "variant": "generate",
            "endpoint": "/sdcpp/v1/vid_gen", "model_asked": "image/wan",
            "answered_by": "image/wan", "fallback_reason": null, "upstream_model": null,
            "http_status": 200, "error_code": null, "error_message": null,
            "request": "{\"prompt\":\"a cat\"}",
            "response": response, "response_type": "application/json", "headers": {},
            "input_tokens": null, "output_tokens": null, "latency_ms": 12,
            "created_at": "", "artifacts": artifacts
        }))
        .unwrap()
    }

    const RESULT: &str = r#"{"output_format":"webm","mime_type":"video/webm","fps":16.0,"frame_count":33,"job_ms":12237,"b64_json":"lab-artifact:9"}"#;

    #[test]
    fn a_kept_run_shows_its_file_and_an_unkept_one_its_inline_clip() {
        let kept = run(
            Some(RESULT),
            Some(4),
            serde_json::json!([{
                "id": 9, "run_id": 4, "role": "output", "ord": 0, "name": "image-wan.webm",
                "mime": "video/webm", "size": 1234, "sha256": "ab", "data_url_head": null,
                "href": "/labs/api/artifacts/9", "created_at": ""
            }]),
        );
        let c = clip_of(&kept).unwrap();
        assert_eq!(c.src, "/labs/api/artifacts/9");
        assert_eq!(c.player, Player::Video);
        assert_eq!(
            facts_line(&result_of(&kept).unwrap()),
            "33 frames · 16 fps · 2.1 s · webm"
        );

        // A kept run whose file is gone shows no clip: its ref is no data.
        assert!(clip_of(&run(Some(RESULT), Some(4), serde_json::json!([]))).is_none());

        let unkept = run(
            Some(
                r#"{"output_format":"webp","mime_type":"image/webp","fps":null,"frame_count":null,"job_ms":null,"b64_json":"AAAA"}"#,
            ),
            None,
            serde_json::json!([]),
        );
        let c = clip_of(&unkept).unwrap();
        assert_eq!(c.src, "data:image/webp;base64,AAAA");
        assert_eq!((c.bytes, c.player), (3, Player::Picture));
        assert_eq!(c.name, "clip.webp");

        // A type the image server does not make is never put in a data: URL.
        let odd = run(
            Some(
                r#"{"output_format":"html","mime_type":"text/html","fps":null,"frame_count":null,"job_ms":null,"b64_json":"AAAA"}"#,
            ),
            None,
            serde_json::json!([]),
        );
        assert!(clip_of(&odd).is_none());
    }

    #[test]
    fn a_clip_plays_by_its_type() {
        assert_eq!(player_of("video/webm"), Player::Video);
        assert_eq!(player_of("video/mp4"), Player::Video);
        assert_eq!(player_of("image/webp"), Player::Picture);
        assert_eq!(player_of("video/x-msvideo"), Player::Link);
        assert_eq!(player_of("application/octet-stream"), Player::Link);
    }

    #[test]
    fn the_progress_line_says_the_stage_the_steps_and_the_time() {
        let mut p = ToolProgressFrame {
            call_id: "7".into(),
            elapsed_ms: 83_000,
            ..Default::default()
        };
        assert_eq!(progress_line(&p), "starting… · 1:23");
        p.phase = Some(MediaPhase::Loading);
        assert_eq!(progress_line(&p), "loading the pipeline… · 1:23");
        p.phase = Some(MediaPhase::Queued);
        p.queue_position = Some(2);
        assert_eq!(
            progress_line(&p),
            "queued on the image server, 2 ahead · 1:23"
        );
        p.phase = Some(MediaPhase::Generating);
        assert_eq!(progress_line(&p), "generating · 1:23");
        p.step = Some(3);
        p.total_steps = Some(8);
        p.pass = Some(2);
        p.stage = Some("sampling · low_noise".into());
        assert_eq!(
            progress_line(&p),
            "sampling · low_noise · step 3 of 8 (pass 2) · 1:23"
        );
    }

    #[test]
    fn a_failure_line_leaves_out_a_code_that_repeats_the_status() {
        let mut r = run(None, Some(1), serde_json::json!([]));
        r.http_status = 502;
        r.error_code = Some("502".into());
        r.error_message = Some("the image server could not make the clip: boom".into());
        assert_eq!(
            failure_line(&r),
            "HTTP 502: the image server could not make the clip: boom"
        );
        r.error_code = Some("generation_failed".into());
        assert!(failure_line(&r).starts_with("HTTP 502 · generation_failed: "));
    }
}
