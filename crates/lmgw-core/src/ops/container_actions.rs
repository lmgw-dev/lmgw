//! Container lifecycle: per-model actions, group actions, and the
//! `lmgw__container` dispatch -- plus the GPU-hold helpers
//! (`hold_refusal`, `start_model`, ...) they share with `hold::hold_set`.

use lmgw_api_types as dto;

use crate::config::{AudioModel, ImageModel, LocalModel, Snapshot};
use crate::runtime::descriptor::{model_runtime, model_runtimes};
use crate::runtime::registry::{PassWait, RuntimeError, RuntimeView};
use crate::runtime::{lifecycle, Class};
use crate::state::SharedState;
use crate::store::NewLocalModel;
use crate::vram::{Fit, VramView};

use super::*;

mod unheld;
use unheld::model_stop_unheld;

/// The answer of the `container` op, with the gateway's own views for the
/// runtime rows and the GPU ledger.
pub type ContainerAnswer = dto::ContainerAnswer<RuntimeView, VramView>;

/// A `{class, model_id}` pair for the answers' lists.
fn named(class: Class, model_id: &str) -> dto::ContainerModel {
    dto::ContainerModel {
        class: class.as_str().to_string(),
        model_id: model_id.to_string(),
    }
}

/// A model and its port.
fn ported(class: Class, model_id: &str, port: u16) -> dto::ContainerPort {
    dto::ContainerPort {
        class: class.as_str().to_string(),
        model_id: model_id.to_string(),
        port,
    }
}

/// One model's finished action: `ok`, the model and the sentence, with the
/// optional fields of `apply` left unset.
fn done(class: Class, model_id: &str, ok: bool, message: String) -> dto::ModelDone {
    dto::ModelDone {
        ok,
        class: class.as_str().to_string(),
        model_id: model_id.to_string(),
        port: None,
        applied: None,
        running: None,
        held: None,
        message,
        warnings: Vec::new(),
    }
}

/// The warnings of `class`/`model_id`'s runtime entry: what its start found,
/// and a start that fits only partially on the GPU (`vram::partial`).
fn entry_warnings(state: &SharedState, class: Class, model_id: &str) -> Vec<String> {
    state
        .runtime()
        .list()
        .into_iter()
        .find(|v| v.class == class && v.model_id == model_id)
        .map(|v| v.warnings)
        .unwrap_or_default()
}

/// The refusal `container` gives `start` and `restart` while the hold is on
/// (gpu-hold design §2).
///
/// Returned **before** the verb's own stop step, which is the point for
/// `restart`: a restart under a hold would stop the model and then fail to
/// start it, i.e. do exactly the destructive half of the operation the caller
/// asked for. `apply` is not refused — it stops on purpose, and says so.
fn hold_refusal(action: &str) -> String {
    format!(
        "GPU hold is active, so '{action}' is refused before anything is stopped — nothing new \
         starts on the GPU while lmgw is holding it. Release the hold (tray, the hold pill at \
         the foot of the dashboard's sidebar, or lmgw__hold_set active=false), or use \
         action=stop, status or logs."
    )
}

/// [`hold_refusal`] for the dashboard, which has no tool to name: code
/// `gpu_hold`, and a sentence (the Test's and the Benchmarks' too,
/// `web::api::held`).
pub(crate) const HOLD_FOR_PEOPLE: &str =
    "The GPU is on hold: nothing new starts on it until you release the hold.";

/// Who reads a container op's answer: an agent through the self-admin tool,
/// whose refusals name the tool calls that help, or a person on the
/// dashboard, whose refusals say what happened in a sentence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reader {
    Tool,
    People,
}

/// Canonical group target (per-model-containers design §8): `target` now
/// names a **group**, never a model — `all` spans every class; the pre-rename
/// `embed` is refused like any unknown group. `None` means "every class"
/// (`all`), so a caller filters the registry/vram views with
/// `Iterator::is_none_or` instead of a second branch per call site.
fn normalize_group_target(target: &str) -> Result<Option<Class>, String> {
    match target.trim() {
        "all" => Ok(None),
        "chat" => Ok(Some(Class::Chat)),
        "aux" => Ok(Some(Class::Aux)),
        "audio" => Ok(Some(Class::Audio)),
        "image" => Ok(Some(Class::Image)),
        other => Err(format!(
            "Unknown target '{other}' (all|chat|aux|audio|image)"
        )),
    }
}

fn target_label(class_filter: Option<Class>) -> &'static str {
    class_filter.map_or("all", Class::as_str)
}

/// Every class a model id is configured under. Usually exactly one — but
/// `model_id` is unique per table only (design §3.3), so a chat and an aux
/// model (say) can share one, and `model` alone would be ambiguous between
/// them without checking every table.
pub(super) fn find_model_classes(snap: &Snapshot, model_id: &str) -> Vec<Class> {
    let mut out = Vec::new();
    if snap.local_models.iter().any(|m| m.model_id == model_id) {
        out.push(Class::Chat);
    }
    if snap.aux_models.iter().any(|m| m.model_id == model_id) {
        out.push(Class::Aux);
    }
    if snap.audio_models.iter().any(|m| m.model_id == model_id) {
        out.push(Class::Audio);
    }
    if snap.image_models.iter().any(|m| m.model_id == model_id) {
        out.push(Class::Image);
    }
    out
}

/// Start this model's container, or join a start already in flight, and drop
/// the claim immediately.
///
/// The `lmgw__container` surface's own primitive for "make this model warm":
/// [`crate::runtime::registry::Registry::acquire`] is what every inference
/// request already goes through (directly when admission is inactive,
/// through [`crate::vram::admit`] when it is active) — this calls it the same
/// way and then lets the guard drop, which is what makes the container
/// resident-but-unclaimed instead of pinned against eviction/the idle reaper
/// forever (design §3.2: "admit-less registry acquire→drop guard").
async fn start_model(state: &SharedState, class: Class, model_id: &str) -> Result<u16, String> {
    start_model_said(state, class, model_id)
        .await
        .map_err(|n| n.text)
}

/// Why [`start_model_said`] did not start a model: the whole text, as the
/// tool answers it, and the one line of it a person reads
/// ([`super::failed_starts::cause_line`] for a container that did not come
/// up; the whole text for a refusal before one was started).
struct NotStarted {
    text: String,
    line: String,
}

impl From<String> for NotStarted {
    fn from(text: String) -> Self {
        Self {
            line: text.clone(),
            text,
        }
    }
}

/// [`start_model`], with the line of this start's own failure for people.
async fn start_model_said(
    state: &SharedState,
    class: Class,
    model_id: &str,
) -> Result<u16, NotStarted> {
    // Read again whenever the check downloaded the model's engine image
    // first (machine-check design §5, `Fit::Downloaded`): that can take
    // minutes, and the row may have been edited or removed meanwhile. The
    // image is here then, so the next check does not wait for it.
    let (snap, runtime, permit) = loop {
        let snap = state.snapshot();
        let runtime = model_runtime(&snap, class, model_id)
            .ok_or_else(|| format!("No {class} model '{model_id}' is configured"))
            .map_err(NotStarted::from)?;
        // An operator start is not a request: nothing is waiting on it, so
        // it is refused rather than allowed to evict a model that is in use
        // (§4). When admission is inactive this is a no-op and the start
        // proceeds exactly as it did before. The permit holds the ledger
        // reservation until the acquire settles, so two concurrent starts
        // (group start, group apply) cannot both be told the same free bytes.
        let permit = match state
            .vram
            .check_background_start(state, &snap, class, model_id)
            .await
        {
            Fit::Full(why) => {
                return Err(format!("Not enough GPU memory to start it — {why}").into());
            }
            // Deliberately not the "not enough GPU memory" wording (gpu-hold
            // design §4): the card may be completely empty, and telling the
            // owner to free memory would send them looking for a victim that
            // does not exist. `container start`/`restart` are refused
            // earlier, before anything is stopped; this catches the paths
            // that reach a start another way — group apply, and a hold or a
            // benchmark's lease that came on mid-operation. The sentence
            // names which of the two it is and how it ends, so it is passed
            // on as it is: under a lease, "GPU hold is active" in front of it
            // was wrong.
            Fit::Held(why) => {
                return Err(why.into());
            }
            // Its engine image could not be downloaded (machine-check design
            // §5): the sentence names the image and where it is set.
            Fit::Failed(why) => {
                return Err(why.into());
            }
            Fit::Downloaded => continue,
            Fit::Go(permit) => Some(permit),
            Fit::Unchecked => None,
        };
        break (snap, runtime, permit);
    };
    let spec = lifecycle::acquire_spec(state, &snap, &runtime);
    // Whether it was up already: only a start that brought it up tells the
    // machine check anything (machine-check design §2.5, D68).
    let up = state.vram.is_up(
        state,
        &crate::vram::Target {
            class,
            model_id: model_id.to_string(),
        },
    );
    let started = state.runtime().acquire(&spec).await;
    drop(permit);
    let port = match started {
        Ok(guard) => {
            if !up {
                crate::machine::after_start(state, &runtime);
            }
            guard.port()
        }
        // A start that failed on the graphics card checks the machine
        // again, and says what on this computer keeps it from starting
        // (machine-check design §2.5).
        Err(e) => {
            let line = super::failed_starts::cause_line(&e);
            let err = crate::vram::start_error(state, &runtime, e).await;
            // What the machine check blames is the line then.
            let line = match &err {
                crate::error::GatewayError::GpuSetup { problem, .. } => problem.clone(),
                _ => line,
            };
            return Err(NotStarted {
                text: err.to_string(),
                line,
            });
        }
    };
    // Up now: learn its PID while it is known to be here (§4.7).
    state.vram.cache_pids(state);
    Ok(port)
}

// Per-model actions

async fn model_status(
    state: &SharedState,
    class: Class,
    model_id: &str,
) -> Result<ContainerAnswer, String> {
    let snap = state.snapshot();
    let rt = model_runtime(&snap, class, model_id);
    let runtime_view = state
        .runtime()
        .list()
        .into_iter()
        .find(|v| v.class == class && v.model_id == model_id);
    Ok(ContainerAnswer::Status(dto::ModelStatus {
        ok: true,
        class: class.as_str().to_string(),
        model_id: model_id.to_string(),
        engine: class.engine().to_string(),
        enabled: rt.as_ref().map(|r| r.enabled),
        warm_start: rt.as_ref().map(|r| r.warm_start),
        idle_seconds: rt.as_ref().map(|r| r.idle_seconds),
        image: rt.as_ref().map(|r| r.image.clone()),
        // `null` when nothing has ever started this model in this process —
        // distinct from a `stopped` entry, which the registry never keeps
        // around (§3.2: absent means "not running", not "unknown").
        runtime: runtime_view,
    }))
}

async fn model_start(
    state: &SharedState,
    class: Class,
    model_id: &str,
    reader: Reader,
) -> Result<ContainerAnswer, String> {
    match start_model_said(state, class, model_id).await {
        // The port is in `port`: nobody reaches a model on its own port
        // (they are loopback-only), so the sentence leaves it out.
        Ok(port) => Ok(ContainerAnswer::Done(dto::ModelDone {
            port: Some(port),
            warnings: entry_warnings(state, class, model_id),
            ..done(class, model_id, true, format!("'{model_id}' is running"))
        })),
        Err(e) => Err(not_started(class, model_id, e, reader)),
    }
}

/// A start's failure as `reader` reads it: the tool gets the whole text, a
/// person "<id> did not start: <the line of this start's cause>" (the whole
/// text is in the log, `registry::owned`).
fn not_started(class: Class, model_id: &str, e: NotStarted, reader: Reader) -> String {
    match reader {
        Reader::Tool => format!("starting '{model_id}' ({class}) failed: {}", e.text),
        Reader::People => format!("{model_id} did not start: {}", e.line),
    }
}

/// `stop` refuses a model that is still serving requests unless the caller
/// passes `override=true` (design §3.6: "today `ops::container` stops
/// unconditionally, so this is new work, not an existing property").
async fn model_stop(
    state: &SharedState,
    class: Class,
    model_id: &str,
    force: bool,
) -> Result<ContainerAnswer, String> {
    // No entry is not "nothing running": a container the registry lost track
    // of runs under the name this model renders (`registry/unheld.rs`), and
    // only podman can say. Stopped by that name, and said so.
    if !state.runtime().contains(class, model_id) {
        return model_stop_unheld(state, class, model_id).await;
    }
    match state.runtime().stop(class, model_id, force).await {
        Ok(()) => Ok(ContainerAnswer::Done(done(
            class,
            model_id,
            true,
            format!("'{model_id}' ({class}) stopped"),
        ))),
        Err(RuntimeError::Busy { in_flight, .. }) => Err(format!(
            "'{model_id}' ({class}) is still serving {in_flight} request(s) — not stopping it; \
             pass override=true to force"
        )),
        Err(e) => Err(e.to_string()),
    }
}

/// `restart` and `apply` are the same operation on a single model (design
/// §3.6: argv is rendered fresh at every start, so there is no drift concept
/// to distinguish "reapply config" from "bounce it") — stop it if running,
/// then start it with freshly rendered arguments. A refusal to stop (still
/// serving requests) leaves the container exactly as it was, running the
/// previous configuration, rather than being forced.
async fn model_apply(
    state: &SharedState,
    class: Class,
    model_id: &str,
    reader: Reader,
) -> Result<ContainerAnswer, String> {
    if !state.runtime().contains(class, model_id) {
        // §3.6: "running → stop + start (fresh argv); **not running → no-op**".
        // There is no drift to correct — argv is rendered from the current
        // configuration at every start — so starting it here would silently
        // turn "apply my edit" into "and also put this model on the GPU",
        // which is a VRAM decision the caller did not ask for. The model is
        // named as configured, and nothing is started.
        let snap = state.snapshot();
        if model_runtime(&snap, class, model_id).is_none() {
            return Err(format!("No {class} model '{model_id}' is configured"));
        }
        return Ok(ContainerAnswer::Done(dto::ModelDone {
            applied: Some(false),
            running: Some(false),
            ..done(
                class,
                model_id,
                true,
                format!(
                    "'{model_id}' ({class}) is not running — nothing to apply; its arguments are \
                     rendered fresh at every start, so the next start uses the current \
                     configuration. Use action=start to bring it up now."
                ),
            )
        }));
    }
    let stopped = state.runtime().stop(class, model_id, false).await;
    if let Err(RuntimeError::Busy { in_flight, .. }) = &stopped {
        return Ok(ContainerAnswer::Done(done(
            class,
            model_id,
            false,
            format!(
                "'{model_id}' ({class}) is still serving {in_flight} request(s) — its \
                 container keeps running the previous configuration; stop it (with \
                 override=true if needed) to apply the change"
            ),
        )));
    }
    // Per model: a row on the CPU is not held, and starts again (§2 of the
    // gpu-hold design, by `gpu_block_for`). The dispatch refuses `apply`
    // under a benchmark's lease before this runs, so this is the hold.
    let held = state.snapshot().gpu_block_for(class, model_id).is_some();
    // A stop that *failed* while held is the one outcome that must not be
    // rounded up to the sentence below. Without a hold the `start_model` after
    // it is the recovery — the next start replaces the container by name — but
    // under a hold nothing starts, and the container is still holding GPU
    // memory the owner asked for back unless a later reconciliation pass
    // takes it up again (`lifecycle::readopt`). Saying "was stopped" here
    // would be simply false.
    if held {
        if let Err(e) = &stopped {
            return Ok(ContainerAnswer::Done(dto::ModelDone {
                applied: Some(true),
                running: Some(false),
                held: Some(true),
                ..done(
                    class,
                    model_id,
                    false,
                    format!(
                        "'{model_id}' ({class}) could NOT be stopped ({e}), and lmgw is holding \
                         the GPU so it is not started again either — its container may still be \
                         holding GPU memory. lmgw retries a container it started on later reaper \
                         ticks, backing off while the stop keeps failing; `podman stop` it if it \
                         stays. The new configuration takes effect at the first start after the \
                         hold is released."
                    ),
                )
            }));
        }
    }
    // Stopped, and deliberately not started again (gpu-hold design §2): the
    // hold wants this container down anyway, so apply does its useful half and
    // says plainly when the edit takes effect. Reported as `applied: true`,
    // because it was — the row is what a start renders argv from, and the next
    // start is the one that will.
    if held {
        return Ok(ContainerAnswer::Done(dto::ModelDone {
            applied: Some(true),
            running: Some(false),
            held: Some(true),
            ..done(
                class,
                model_id,
                true,
                format!(
                    "'{model_id}' ({class}) was stopped, and not started again — lmgw is \
                     holding the GPU. The new configuration takes effect at the first start \
                     after the hold is released."
                ),
            )
        }));
    }
    match start_model_said(state, class, model_id).await {
        Ok(port) => Ok(ContainerAnswer::Done(dto::ModelDone {
            port: Some(port),
            warnings: entry_warnings(state, class, model_id),
            ..done(
                class,
                model_id,
                true,
                format!("'{model_id}' is running with the current configuration"),
            )
        })),
        Err(e) => Err(not_started(class, model_id, e, reader)),
    }
}

async fn model_logs(
    state: &SharedState,
    class: Class,
    model_id: &str,
    tail: i64,
) -> Result<ContainerAnswer, String> {
    let tail = if tail <= 0 { 60usize } else { tail as usize };
    let snap = state.snapshot();
    // The live entry's own name when there is one; otherwise the name this
    // model would render today, so a container that was stopped (but not
    // removed — a plain `stop` never removes it, §3.6) still has its logs
    // read back by the exact same name a fresh start would reuse.
    let name = state
        .runtime()
        .list()
        .into_iter()
        .find(|v| v.class == class && v.model_id == model_id)
        .map(|v| v.container_name)
        .unwrap_or_else(|| {
            crate::runtime::container_name(&snap.settings.container_prefix, class, model_id)
        });
    let text = state.runtime().logs_tail(&name, tail).await?;
    Ok(ContainerAnswer::Logs(dto::ModelLogs {
        ok: true,
        class: class.as_str().to_string(),
        model_id: model_id.to_string(),
        container: name,
        tail,
        logs: text,
    }))
}

// Group actions

/// The same static pre-flight the old chat-only `apply` ran, generalized to
/// every class (design §8: "Group responses keep the per-model pre-flight
/// shape the old chat apply had"). Problems and advisories come back apart,
/// as [`model_warnings`] finds them: the advisories describe a model that
/// does start.
async fn chat_model_problems(dir: &str, m: &LocalModel) -> ModelChecks {
    let mut issues: Vec<String> = Vec::new();
    for (what, rel) in [
        ("gguf_path", Some(&m.gguf_path)),
        ("mmproj_path", m.params.mmproj_path.as_ref()),
        ("draft_gguf_path", m.params.draft_gguf_path.as_ref()),
    ] {
        if let Some(rel) = rel.filter(|r| !r.is_empty()) {
            if !dir.trim().is_empty() && !std::path::Path::new(dir).join(rel).is_file() {
                issues.push(format!("{what} '{rel}' is missing from the models dir"));
            }
        }
    }
    // A ladder rung's own gguf, same check (review findings 10 and S3): a
    // save that leaves (or makes) the row disabled skips `validate_ladder`
    // at save time precisely so a stale rung path never blocks turning a
    // model off, so this read-only pre-flight is where it has to surface
    // instead.
    for (i, r) in m.ladder.iter().enumerate() {
        if !dir.trim().is_empty() && !std::path::Path::new(dir).join(&r.gguf_path).is_file() {
            issues.push(format!(
                "ladder rung {} gguf_path '{}' is missing from the models dir",
                i + 2,
                r.gguf_path
            ));
        }
    }
    let as_new = NewLocalModel {
        model_id: m.model_id.clone(),
        gguf_path: m.gguf_path.clone(),
        params: m.params.clone(),
        args: m.args.clone(),
        idle_seconds: m.idle_seconds,
        enabled: m.enabled,
        public: m.public,
        image: m.image.clone(),
        extra_run_args: m.extra_run_args.clone(),
        warm_start: m.warm_start,
        fallback: m.fallback.clone(),
        capabilities_override: m.capabilities_override.clone(),
        ladder: m.ladder.clone(),
    };
    let checks = model_warnings(dir, &as_new).await;
    issues.extend(checks.problems);
    ModelChecks {
        problems: issues,
        advisories: checks.advisories,
    }
}

/// Audio models point at a model *directory*, not a single GGUF (§3.6).
fn audio_model_problems(dir: &str, m: &AudioModel) -> Vec<String> {
    let mut out = Vec::new();
    // A directory, or the GGUF file itself: audio.cpp loads either.
    if !dir.trim().is_empty() && !std::path::Path::new(dir).join(&m.path).exists() {
        out.push(format!("path '{}' is missing from the models dir", m.path));
    }
    out
}

/// An image row names a *set* of files and two maps of flags
/// (image-generation design §4), so its pre-flight has three questions the
/// other classes do not: does every file exist, is every key a flag this
/// engine has, and does the row name exactly one of the two ways to load a
/// pipeline.
///
/// Checked against the **embedded** vocabulary rather than a probe of the
/// row's image: this runs on a save and on every group apply, and neither may
/// depend on the GPU being free enough to run a throwaway container (§12.7).
/// A row using a flag newer than lmgw is therefore reported here and still
/// starts, because the start re-renders against the image's own `--help`.
pub(super) fn image_model_problems(dir: &str, m: &ImageModel) -> Vec<String> {
    use crate::runtime::image as image_cfg;

    let caps = crate::sdcpp_caps::SdcppCaps::embedded();
    let mut out = image_key_problems(&caps, &m.files, &m.args);

    let named = |k: &str| image_names(&caps, &m.files, k);
    match (named("model"), named("diffusion_model")) {
        (true, true) => out.push(
            "files names both 'model' and 'diffusion_model' — an all-in-one checkpoint and a \
             standalone diffusion model are alternatives, not a pair"
                .into(),
        ),
        (false, false) => out.push(
            "files names neither 'model' (an all-in-one checkpoint) nor 'diffusion_model' (a \
             standalone diffusion model) — one of the two is what loads the pipeline"
                .into(),
        ),
        _ => {}
    }

    let defaults: Vec<&str> = image_cfg::DEFAULT_DIRS.iter().map(|(k, _)| *k).collect();
    for (key, value) in &m.files {
        let resolved = caps.resolve_key(key);
        let Some(rel) = value.as_str().map(str::trim).filter(|v| !v.is_empty()) else {
            out.push(format!(
                "files key '{key}' must be a non-empty path relative to the image models dir"
            ));
            continue;
        };
        // Checked for *every* key, the two default directories included: their
        // value is the one `files` path lmgw itself joins onto the models dir
        // and creates (`ensure_dirs`), so a `..` in it escapes the tree on the
        // host rather than inside the container.
        if let Err(e) = check_rel_path(rel, "image models dir") {
            out.push(format!("files key '{key}': {e}"));
            continue;
        }
        // The two directories lmgw renders unconditionally are created at
        // every start (`runtime::image::ensure_dirs`), so their absence now is
        // not a problem the owner has to do anything about. An unconfigured
        // models dir resolves nothing, so nothing is missing from it either —
        // the start refuses on the directory instead.
        if defaults.contains(&resolved.as_str()) || dir.trim().is_empty() {
            continue;
        }
        let path = image_cfg::file_target(dir, rel);
        let ok = if image_cfg::is_dir_key(&resolved) {
            path.is_dir()
        } else {
            path.is_file()
        };
        if !ok {
            out.push(format!(
                "{key} '{rel}' is missing from the image models dir"
            ));
        }
    }
    out
}

/// Outcome of recreating one running model's container (group `apply`/
/// `restart`).
enum Recreated {
    Ok(u16),
    Busy(u32),
    Failed(String),
    /// Stopped and left down because the GPU hold is on (gpu-hold design §2).
    /// Group `apply`'s counterpart to the per-model `apply` message — group
    /// `restart` never reaches it, being refused before any stop is issued.
    Held,
}

/// Stop one running model and start it again with freshly rendered
/// arguments. A busy refusal leaves it running untouched — group apply/restart
/// never forces a stop, the same restraint the per-model actions take.
async fn recreate_one(state: &SharedState, class: Class, model_id: &str, held: bool) -> Recreated {
    match state.runtime().stop(class, model_id, false).await {
        // Under a hold the stop *is* the whole operation — the model stays
        // down, and the caller is told the configuration lands at the next
        // start. Restarting here would fail on `Fit::Held` anyway, but it
        // would be reported as a failed apply rather than as the hold doing
        // its job.
        Ok(()) if held => Recreated::Held,
        Ok(()) => match start_model(state, class, model_id).await {
            Ok(port) => Recreated::Ok(port),
            Err(e) => Recreated::Failed(format!("stopped, but restarting it failed: {e}")),
        },
        Err(RuntimeError::Busy { in_flight, .. }) => Recreated::Busy(in_flight),
        // A *failed* stop under a hold is not the hold doing its job: the
        // container is still on the card, the registry has already dropped its
        // entry, and only a later tick's reconciliation pass takes it up again.
        // Reporting it as `Held` — "stopped, starts again at release" — would
        // be the exact opposite of what happened, so the error is reported as
        // an error (gpu-hold design §2: hold refuses and stops, it never
        // invents a success). No restart is attempted either; `start_model`
        // would only answer `Fit::Held`.
        Err(e) if held => Recreated::Failed(format!("stopping it failed: {e}")),
        // Once a stop has failed, lmgw's belief about the container is
        // worthless (runtime/registry/stop.rs's own reasoning for dropping the
        // entry regardless) — starting fresh is the recovery, not a second failure.
        Err(e) => match start_model(state, class, model_id).await {
            Ok(port) => Recreated::Ok(port),
            Err(e2) => Recreated::Failed(format!("{e}; then restarting it failed: {e2}")),
        },
    }
}

/// Recreate every currently running member of `class_filter` (`None` = every
/// class), concurrently. Returns `(recreated, busy, errors, held)`, each a
/// typed list ready to embed in a response — `held` is populated only while
/// the GPU hold is on, with the members it holds (a row on the CPU is not
/// held, and is recreated): for `apply` "recreate" means "stop, and start at
/// release"; a `restart` (`keep_held`) leaves them running untouched, since
/// stopping one it cannot start again is the destructive half of a restart.
async fn recreate_running(
    state: &SharedState,
    class_filter: Option<Class>,
    keep_held: bool,
) -> Recreation {
    let snap = state.snapshot();
    type Members = Vec<(Class, String)>;
    let (running, kept): (Members, Members) = state
        .runtime()
        .list()
        .into_iter()
        .filter(|v| class_filter.is_none_or(|c| v.class == c))
        .map(|v| (v.class, v.model_id))
        .partition(|(c, m)| !keep_held || snap.gpu_block_for(*c, m).is_none());
    let outcomes = futures::future::join_all(running.iter().map(|(c, m)| {
        let held = snap.gpu_block_for(*c, m).is_some();
        recreate_one(state, *c, m, held)
    }))
    .await;

    let mut recreated = Vec::new();
    let mut busy = Vec::new();
    let mut errors = Vec::new();
    let mut stopped_held = Vec::new();
    for ((class, model_id), outcome) in running.iter().zip(outcomes) {
        match outcome {
            Recreated::Ok(port) => recreated.push(ported(*class, model_id, port)),
            Recreated::Busy(in_flight) => busy.push(dto::ContainerBusy {
                class: class.as_str().to_string(),
                model_id: model_id.clone(),
                in_flight,
            }),
            Recreated::Failed(message) => errors.push(dto::ContainerFailure {
                class: class.as_str().to_string(),
                model_id: model_id.clone(),
                error: message,
            }),
            Recreated::Held => stopped_held.push(named(*class, model_id)),
        }
    }
    for (class, model_id) in kept {
        stopped_held.push(named(class, &model_id));
    }
    Recreation {
        recreated,
        busy,
        errors,
        held: stopped_held,
    }
}

/// What [`recreate_running`] did, member by member.
struct Recreation {
    recreated: Vec<dto::ContainerPort>,
    busy: Vec<dto::ContainerBusy>,
    errors: Vec<dto::ContainerFailure>,
    held: Vec<dto::ContainerModel>,
}

async fn group_status(
    state: &SharedState,
    class_filter: Option<Class>,
) -> Result<ContainerAnswer, String> {
    let runtime: Vec<_> = state
        .runtime()
        .list()
        .into_iter()
        .filter(|v| class_filter.is_none_or(|c| v.class == c))
        .collect();
    Ok(ContainerAnswer::GroupStatus(dto::GroupStatus {
        ok: true,
        target: target_label(class_filter).to_string(),
        runtime,
        // One GPU behind every class, so the ledger is reported whole even
        // when the caller asked about a single group (design §8: "one
        // scheduler view, no third shape").
        vram: state.vram.view(state).await,
    }))
}

/// Group `start` only starts that group's `warm_start`-flagged models — never
/// every configured model, which could ask for more VRAM than the box has
/// (design §8's documented restraint; a caller wanting a specific *other*
/// model up front uses `model=<id>`).
async fn group_start(
    state: &SharedState,
    class_filter: Option<Class>,
) -> Result<ContainerAnswer, String> {
    let snap = state.snapshot();
    let registry = state.runtime();
    let candidates: Vec<_> = model_runtimes(&snap)
        .into_iter()
        .filter(|r| r.enabled && r.warm_start)
        .filter(|r| class_filter.is_none_or(|c| r.class == c))
        .collect();
    let already_running: Vec<dto::ContainerModel> = candidates
        .iter()
        .filter(|r| registry.contains(r.class, &r.model_id))
        .map(|r| named(r.class, &r.model_id))
        .collect();
    // Under the GPU hold only the models on the CPU start; the rest are
    // named, not attempted (the dispatch refuses a group start under a
    // benchmark's lease before this runs).
    let (to_start, held): (Vec<_>, Vec<_>) = candidates
        .into_iter()
        .filter(|r| !registry.contains(r.class, &r.model_id))
        .partition(|r| snap.gpu_block_for(r.class, &r.model_id).is_none());
    let held: Vec<dto::ContainerModel> = held.iter().map(|r| named(r.class, &r.model_id)).collect();

    let outcomes = futures::future::join_all(
        to_start
            .iter()
            .map(|r| start_model(state, r.class, &r.model_id)),
    )
    .await;

    let mut started = Vec::new();
    let mut errors = Vec::new();
    for (r, outcome) in to_start.iter().zip(outcomes) {
        match outcome {
            Ok(port) => started.push(ported(r.class, &r.model_id, port)),
            Err(e) => errors.push(dto::ContainerFailure {
                class: r.class.as_str().to_string(),
                model_id: r.model_id.clone(),
                error: e,
            }),
        }
    }
    Ok(ContainerAnswer::GroupStart(dto::GroupStarted {
        ok: errors.is_empty(),
        target: target_label(class_filter).to_string(),
        started,
        already_running,
        held,
        errors,
        note: "Group start only starts the models that start with lmgw (warm_start) — starting every configured \
               model in a class could ask for more VRAM than the box has. Start any other \
               model on demand with model=<id> action=start."
            .to_string(),
    }))
}

/// Stop every running member of `class_filter`. `force` (the `override`
/// input) is honored per model exactly as the per-model `stop` action honors
/// it — a group stop is N per-model stops, not a new refusal rule.
async fn group_stop(
    state: &SharedState,
    class_filter: Option<Class>,
    force: bool,
) -> Result<ContainerAnswer, String> {
    let running: Vec<(Class, String)> = state
        .runtime()
        .list()
        .into_iter()
        .filter(|v| class_filter.is_none_or(|c| v.class == c))
        .map(|v| (v.class, v.model_id))
        .collect();
    let registry = state.runtime();
    let outcomes =
        futures::future::join_all(running.iter().map(|(c, m)| registry.stop(*c, m, force))).await;

    let mut stopped = Vec::new();
    let mut busy = Vec::new();
    let mut errors = Vec::new();
    for ((class, model_id), outcome) in running.iter().zip(outcomes) {
        match outcome {
            Ok(()) => stopped.push(named(*class, model_id)),
            Err(RuntimeError::Busy { in_flight, .. }) => busy.push(dto::ContainerBusy {
                class: class.as_str().to_string(),
                model_id: model_id.clone(),
                in_flight,
            }),
            Err(e) => errors.push(dto::ContainerFailure {
                class: class.as_str().to_string(),
                model_id: model_id.clone(),
                error: e.to_string(),
            }),
        }
    }
    let message = if busy.is_empty() {
        format!("stopped {} container(s)", stopped.len())
    } else {
        format!(
            "stopped {} container(s); {} still serving requests (pass override=true to force)",
            stopped.len(),
            busy.len()
        )
    };
    Ok(ContainerAnswer::GroupStop(dto::GroupStopped {
        ok: errors.is_empty(),
        target: target_label(class_filter).to_string(),
        stopped,
        busy,
        errors,
        message,
    }))
}

/// Stop and start every running member — no pre-flight, unlike `apply`
/// (design §8: apply and restart differ at group granularity even though
/// they are identical at the per-model one, because apply additionally
/// reports the static checks).
async fn group_restart(
    state: &SharedState,
    class_filter: Option<Class>,
) -> Result<ContainerAnswer, String> {
    // Under the hold only the members on the CPU are restarted; the rest
    // are left running untouched and named in `held`.
    let Recreation {
        recreated,
        busy,
        errors,
        held,
    } = recreate_running(state, class_filter, true).await;
    let held_note = if held.is_empty() {
        String::new()
    } else {
        format!(
            "; {} on the GPU left as they are — lmgw is holding the GPU, so they would not \
             start again",
            held.len()
        )
    };
    Ok(ContainerAnswer::GroupRestart(dto::GroupRestarted {
        ok: errors.is_empty(),
        target: target_label(class_filter).to_string(),
        message: format!(
            "restarted {} running container(s){held_note}",
            recreated.len()
        ),
        restarted: recreated,
        busy,
        held,
        errors,
    }))
}

/// Group `apply`: recreate every running member, and report the static
/// pre-flight over every *enabled* model in scope, not just the running ones
/// (design §8, generalizing the old chat-only `models_enabled` /
/// `models_with_problems` / `problems` shape to every class).
///
/// **Staleness.** The registry does not track the argv a running container
/// was started with (§3.2's `Entry` carries no rendered spec), so there is no
/// way to tell "this one's config changed" from "this one didn't" without
/// re-rendering and diffing on every apply. Per design §8's explicit fallback
/// ("if not tracked, recreate all running members — state which you did"),
/// apply recreates **every** running member of the group unconditionally —
/// stated in the response's `message`, not left implicit.
async fn group_apply(
    state: &SharedState,
    class_filter: Option<Class>,
) -> Result<ContainerAnswer, String> {
    let snap = state.snapshot();
    let mut models_enabled = 0usize;
    let mut problems: Vec<dto::ContainerProblems> = Vec::new();
    let mut advisories: Vec<dto::ContainerAdvisories> = Vec::new();

    if class_filter.is_none_or(|c| c == Class::Chat) {
        let dir = snap.settings.router.models_dir.clone();
        for m in snap.local_models.iter().filter(|m| m.enabled) {
            models_enabled += 1;
            let checks = chat_model_problems(&dir, m).await;
            if !checks.problems.is_empty() {
                problems.push(dto::ContainerProblems {
                    class: "chat".into(),
                    model_id: m.model_id.clone(),
                    issues: checks.problems,
                });
            }
            if !checks.advisories.is_empty() {
                advisories.push(dto::ContainerAdvisories {
                    class: "chat".into(),
                    model_id: m.model_id.clone(),
                    advisories: checks.advisories,
                });
            }
        }
    }
    if class_filter.is_none_or(|c| c == Class::Aux) {
        let dir = snap.settings.aux_router.models_dir.clone();
        for m in snap.aux_models.iter().filter(|m| m.enabled) {
            models_enabled += 1;
            let issues = aux_model_problems(&dir, m).await;
            if !issues.is_empty() {
                problems.push(dto::ContainerProblems {
                    class: "aux".into(),
                    model_id: m.model_id.clone(),
                    issues,
                });
            }
        }
    }
    if class_filter.is_none_or(|c| c == Class::Audio) {
        let dir = snap.settings.audio.models_dir.clone();
        for m in snap.audio_models.iter().filter(|m| m.enabled) {
            models_enabled += 1;
            let issues = audio_model_problems(&dir, m);
            if !issues.is_empty() {
                problems.push(dto::ContainerProblems {
                    class: "audio".into(),
                    model_id: m.model_id.clone(),
                    issues,
                });
            }
        }
    }
    if class_filter.is_none_or(|c| c == Class::Image) {
        let dir = snap.settings.image.models_dir.clone();
        for m in snap.image_models.iter().filter(|m| m.enabled) {
            models_enabled += 1;
            let issues = image_model_problems(&dir, m);
            if !issues.is_empty() {
                problems.push(dto::ContainerProblems {
                    class: "image".into(),
                    model_id: m.model_id.clone(),
                    issues,
                });
            }
        }
    }

    let Recreation {
        recreated,
        busy,
        errors,
        held,
    } = recreate_running(state, class_filter, false).await;
    let held_note = if held.is_empty() {
        String::new()
    } else {
        format!(
            " {} of them were stopped and not started again — lmgw is holding the GPU, so their \
             new configuration takes effect at the first start after the hold is released.",
            held.len()
        )
    };
    Ok(ContainerAnswer::GroupApply(dto::GroupApplied {
        ok: errors.is_empty(),
        target: target_label(class_filter).to_string(),
        held,
        models_enabled,
        models_with_problems: problems.len(),
        problems,
        // Models that start but misbehave under some input; never counted as
        // problems.
        models_with_advisories: advisories.len(),
        advisories,
        message: format!(
            "recreated {} running container(s) — argv isn't tracked per running container, so \
             apply recreates every member currently up rather than only the ones whose \
             configuration actually changed.{held_note}",
            recreated.len()
        ),
        recreated,
        busy,
        errors,
        note: "The problems list is static checks only — a clean result does not prove a \
               model loads. Run lmgw__local_model_test to confirm. 'advisories' are not \
               problems: those models start, but misbehave under some input."
            .to_string(),
    }))
}

// Dispatch

/// Per-model-container lifecycle (design §8): `target` names a **group**
/// (`all | chat | aux | audio`, `embed` accepted for `aux`); the new `model`
/// parameter addresses one model within a group by id, with its class found
/// automatically from the local/aux/audio tables. `target` may be omitted
/// when `model` is given; when both are given they must agree, so a model
/// literally named `all` stays reachable without target's meaning being
/// overloaded.
///
/// `force` is the `override` input: it forces a `stop` (per-model or group)
/// that would otherwise be refused because the model is still serving
/// requests. `tail` bounds the `logs` action's line count (model only).
pub async fn container(
    state: &SharedState,
    target: Option<&str>,
    model: Option<&str>,
    action: &str,
    force: bool,
    tail: Option<i64>,
) -> Result<ContainerAnswer, String> {
    let args = (target, model, action, force, tail);
    container_for(state, args, Reader::Tool)
        .await
        .map_err(|r| r.message)
}

/// [`container`] for the dashboard: the GPU hold's refusal is code
/// `gpu_hold` with a sentence, and a failed start, restart or apply says the
/// model did not start and the line of this start that names why (the whole
/// text is in the gateway's log and the container's own logs).
pub async fn container_for_people(
    state: &SharedState,
    target: Option<&str>,
    model: Option<&str>,
    action: &str,
    force: bool,
    tail: Option<i64>,
) -> Result<ContainerAnswer, crate::principal::Refusal> {
    let args = (target, model, action, force, tail);
    container_for(state, args, Reader::People).await
}

type ContainerArgs<'a> = (Option<&'a str>, Option<&'a str>, &'a str, bool, Option<i64>);

async fn container_for(
    state: &SharedState,
    (target, model, action, force, tail): ContainerArgs<'_>,
    reader: Reader,
) -> Result<ContainerAnswer, crate::principal::Refusal> {
    let snap = state.snapshot();
    let model = model.map(str::trim).filter(|s| !s.is_empty());
    let target = target.map(str::trim).filter(|s| !s.is_empty());

    // `None` = no `target` given; `Some(None)` = `target=all`; `Some(Some(c))`
    // = `target=<class>`.
    let group_target: Option<Option<Class>> = target.map(normalize_group_target).transpose()?;

    let model_class: Option<Class> = match model {
        Some(mid) => Some(resolve_model_class(&snap, mid, group_target.flatten())?),
        None => None,
    };

    // The GPU hold's operator gate (gpu-hold design §2), before either
    // dispatch and therefore before any verb's stop step. `stop`, `status` and
    // `logs` are untouched — a hold wants models stopped, and reading is never
    // a GPU decision. Per model: a row on the CPU is not held. A group verb
    // decides per member (`group_start`, `group_restart`) when its group has
    // a model on the CPU, and is refused whole as before when it has none.
    let held = match model_class.zip(model) {
        Some((c, m)) => snap.gpu_block_for(c, m).is_some(),
        None => !model_runtimes(&snap).iter().any(|r| {
            r.enabled
                && group_target.flatten().is_none_or(|c| r.class == c)
                && !r.placement().is_gpu()
        }),
    };
    if snap.settings.hold.active && held && matches!(action, "start" | "restart") {
        return Err(match reader {
            Reader::Tool => hold_refusal(action).into(),
            Reader::People => crate::principal::Refusal {
                status: axum::http::StatusCode::BAD_REQUEST,
                field: None,
                code: "gpu_hold",
                message: HOLD_FOR_PEOPLE.to_string(),
            },
        });
    }
    // A benchmark run holds the card (benchmark design §3.2): the same gate,
    // for `apply` too — its stop would be followed by a start the lease
    // refuses, and the run has already stopped everything anyway.
    if let Some(l) = &snap.gpu_lease {
        if matches!(action, "start" | "restart" | "apply") {
            return Err(format!(
                "Benchmark run {} has the GPU to itself, so '{action}' is refused before \
                 anything is stopped — nothing starts on the GPU until the run ends. Wait for \
                 it, cancel it (Benchmarks page, or lmgw__bench_cancel), or use action=stop, \
                 status or logs.",
                l.run_id
            )
            .into());
        }
    }

    // A verb that acts on what is running acts on all of it: a container the
    // registry lost track of is adopted — or removed — first
    // (`lifecycle::readopt`), so `apply` does not answer "not running" over a
    // container that runs, and "stop all" reaches it. A per-model `stop` asks
    // podman by name instead (`model_stop`).
    //
    // Waited for at most one reaper tick — a pass that takes longer is stuck
    // on podman, and the verb goes ahead on what the registry holds.
    if matches!(action, "restart" | "apply") || (model_class.is_none() && action == "stop") {
        lifecycle::readopt(state, PassWait::Join, lifecycle::REAP_INTERVAL).await;
    }

    if let Some(class) = model_class {
        let mid = model.expect("model_class is only Some when model is Some");
        return match action {
            "status" => model_status(state, class, mid).await,
            "start" => model_start(state, class, mid, reader).await,
            "stop" => model_stop(state, class, mid, force).await,
            "restart" | "apply" => model_apply(state, class, mid, reader).await,
            "logs" => model_logs(state, class, mid, tail.unwrap_or(60)).await,
            other => Err(format!(
                "Unknown action '{other}' (status|start|stop|restart|apply|logs)"
            )),
        }
        .map_err(Into::into);
    }

    let class_filter = group_target.ok_or_else(|| "Pass target or model".to_string())?;
    match action {
        "status" => group_status(state, class_filter).await,
        "start" => group_start(state, class_filter).await,
        "stop" => group_stop(state, class_filter, force).await,
        "restart" => group_restart(state, class_filter).await,
        "apply" => group_apply(state, class_filter).await,
        "logs" => Err("The action 'logs' needs model=<id> — there is no group log stream".into()),
        other => Err(format!(
            "Unknown action '{other}' (status|start|stop|restart|apply)"
        )),
    }
    .map_err(Into::into)
}
