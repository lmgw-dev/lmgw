use leptos::prelude::*;
use leptos::task::spawn_local;
use lmgw_api_types::{AgentProvenance, AgentPulled, AgentReimported, AgentRuntime};
use serde_json::json;

use crate::fmt::stored_time;
use crate::widgets::Busy;
use crate::widgets::{use_toasts, Explain};

// ---------------------------------------------------------------------------
// The batch run surface (§6.2)
// ---------------------------------------------------------------------------

/// One limit, printed the way §4.1 asks for: the value, or the word for what
/// `0` means there. Never a number lmgw invented — an owner who set `0` gets
/// "unlimited", not a default printed as though they had chosen it.
pub fn limit_text(value: u64, unit: &str, zero: &str) -> String {
    if value == 0 {
        zero.to_string()
    } else {
        format!("{value} {unit}")
    }
}

/// The memory limit the same way: `memory_mb` is MiB (Podman's `--memory
/// <n>m`), said through the shared byte formatter ("2.0 GiB", D160).
pub fn memory_text(mib: u64, zero: &str) -> String {
    if mib == 0 {
        zero.to_string()
    } else {
        crate::fmt::fmt_bytes(mib.saturating_mul(1024 * 1024))
    }
}

/// Which phases have their `output` event checked against a declared schema,
/// and which do not (§4.1, per-phase `run.output`), in words.
///
/// A phase whose output nothing checks is said rather than omitted: it is a
/// fact the owner should have to read, not one they have to infer from an
/// absent row.
pub fn output_line(r: &AgentRuntime) -> String {
    if r.phases.is_empty() {
        return "no phases declared".to_string();
    }
    let (yes, no): (Vec<&String>, Vec<&String>) = r
        .phases
        .iter()
        .partition(|p| r.output_validated.contains(p));
    let names = |v: &[&String]| v.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ");
    match (yes.is_empty(), no.is_empty()) {
        (false, true) if yes.len() == 1 => "yes, against its declared schema".to_string(),
        (false, true) => "yes, each phase against its declared schema".to_string(),
        (true, _) => "no: no output schema is declared".to_string(),
        (false, false) => format!("in {}; not in {}", names(&yes), names(&no)),
    }
}

/// When podman pulls the agent's image, in words (`run.pull`: `always`,
/// `missing`, `never`); an unknown value stays as it is.
pub fn pull_words(policy: &str) -> String {
    match policy {
        "always" => "before every start".to_string(),
        "missing" => "only when it is not on this machine".to_string(),
        "never" => "never: it has to be on this machine".to_string(),
        other => other.to_string(),
    }
}

/// The bounds line under Apply for a container agent (§7): memory, CPU and the
/// deadline, the three the owner can actually feel.
pub fn bounds_line(r: &AgentRuntime) -> String {
    let cpus = if r.cpus <= 0.0 {
        "no CPU quota".to_string()
    } else {
        format!("{} CPU", r.cpus)
    };
    format!(
        "Bounds: {}, {cpus}, {}.",
        memory_text(r.memory_mb, "no memory limit"),
        limit_text(r.deadline_seconds, "s", "no deadline"),
    )
}

/// The provenance lines, in the order they answer "where did this come from?"
/// — and empty when the row was never installed from an image.
pub fn provenance_rows(p: &AgentProvenance) -> Vec<(String, String)> {
    // "installed from" is a claim about where this row's *document* came from,
    // and only an install can make it. A row whose digest was filled in by
    // Pull image alone (an authored manifest naming an image) says the honest,
    // smaller thing instead.
    let installed = !p.installed_at.is_empty();
    let mut out = vec![(
        if installed { "installed from" } else { "image" }.to_string(),
        p.image.clone(),
    )];
    out.push((
        "digest".to_string(),
        p.digest
            .clone()
            .unwrap_or_else(|| "podman could not report one".to_string()),
    ));
    if !p.manifest_path.is_empty() {
        out.push(("manifest".to_string(), p.manifest_path.clone()));
    }
    if installed {
        out.push(("installed".to_string(), stored_time(&p.installed_at)));
    }
    // Only when it is a *different* fact: an install sets both, and printing
    // the same timestamp twice would read as two events.
    if !p.pulled_at.is_empty() && p.pulled_at != p.installed_at {
        out.push(("last pulled".to_string(), stored_time(&p.pulled_at)));
    }
    out
}

/// The Runtime block folded to one line: the image, then the bounds a run is
/// held to, in the table's order — or, for a row that only has a package,
/// where it was installed from.
pub fn runtime_summary(r: Option<&AgentRuntime>, p: Option<&AgentProvenance>) -> String {
    match r {
        Some(r) => {
            let cpus = if r.cpus <= 0.0 {
                "no CPU quota".to_string()
            } else {
                format!("{} CPU", r.cpus)
            };
            let mut parts = vec![
                r.image.clone(),
                memory_text(r.memory_mb, "no memory limit"),
                cpus,
                limit_text(r.deadline_seconds, "s", "no deadline"),
                if r.read_only { "read-only" } else { "writable" }.to_string(),
            ];
            if !r.podman {
                parts.push("podman missing".to_string());
            }
            parts.join(" · ")
        }
        None => p
            .map(|p| format!("installed from {}", p.image))
            .unwrap_or_default(),
    }
}

/// The Runtime block on the Run tab (§7): the image the owner is about to
/// start, the pull policy that is never implicit, every limit with its value
/// printed rather than applied behind their back — and, for a row installed
/// from an image (§3.4), where the document came from plus the two acts that
/// keep it current: **Pull image** and **Re-import from image**.
///
/// Two boxed groups of rows: the bounds (a `container` agent's), and the
/// package (a row installed from an image). A long value (an image
/// reference, a digest) ellipsizes with the whole of it in its tooltip.
#[component]
pub(super) fn RuntimeBlock(
    id: String,
    runtime: Option<AgentRuntime>,
    /// Where this row was installed from. `None` for a pasted manifest — the
    /// package half of the block is simply absent then.
    provenance: Option<AgentProvenance>,
    reload: Callback<()>,
) -> impl IntoView {
    if runtime.is_none() && provenance.is_none() {
        return None;
    }
    let agent_id = StoredValue::new(id);
    let toasts = use_toasts();
    let busy = RwSignal::new(false);
    // The pull's own answer, kept on the page rather than in a toast that
    // disappears: "the digest moved and the manifest differs" is the one thing
    // this button exists to say, and it comes with a decision to make.
    let pulled = RwSignal::new(None::<String>);
    let offer_reimport = RwSignal::new(false);

    let press = move |reimport: bool| {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        pulled.set(None);
        spawn_local(async move {
            let body = json!({ "id": agent_id.get_value() });
            // What the page keeps of either answer: its message, the pull's
            // note on how the manifests compared, and whether they differ (a
            // re-import has adopted the new one, so there is nothing to offer).
            let res = if reimport {
                crate::api::post::<AgentReimported, _>("/api/op/agent_reimport", &body)
                    .await
                    .map(|r| (r.message, String::new(), false))
            } else {
                crate::api::post::<AgentPulled, _>("/api/op/agent_pull", &body)
                    .await
                    .map(|r| (r.message, r.note, r.manifest_differs == Some(true)))
            };
            busy.set(false);
            match res {
                Ok((message, note, differs)) => {
                    offer_reimport.set(differs);
                    pulled.set(Some(if note.is_empty() {
                        message.clone()
                    } else {
                        format!("{message}. {note}")
                    }));
                    toasts.ok_for("Pulling the image", message);
                    reload.try_run(());
                }
                Err(e) => toasts.err_for("Pulling the image", e),
            }
        });
    };

    let title = if runtime.is_some() {
        "Runtime"
    } else {
        "Package"
    };
    let prov_rows = StoredValue::new(provenance.as_ref().map(provenance_rows).unwrap_or_default());
    let has_package = provenance.is_some();
    let from_package = provenance
        .as_ref()
        .is_some_and(|p| !p.installed_at.is_empty());
    let podman = runtime.as_ref().map(|r| {
        if r.podman {
            (true, "podman is available".to_string())
        } else {
            (false, format!("podman is NOT available: {}", r.podman_note))
        }
    });
    let limits = StoredValue::new(
        runtime
            .map(|r| {
                vec![
                    ("Image".to_string(), r.image.clone()),
                    ("Pulls the image".into(), pull_words(&r.pull)),
                    ("Phases".into(), r.phases.join(", ")),
                    ("Memory".into(), memory_text(r.memory_mb, "unlimited (0)")),
                    (
                        "CPUs".into(),
                        if r.cpus <= 0.0 {
                            "unlimited (0)".to_string()
                        } else {
                            r.cpus.to_string()
                        },
                    ),
                    ("Processes".into(), limit_text(r.pids, "", "unlimited (0)")),
                    (
                        "Deadline".into(),
                        limit_text(r.deadline_seconds, "s", "unbounded (0)"),
                    ),
                    (
                        "Stop grace".into(),
                        // `0` here is *stricter*, not looser, and the page
                        // says so rather than calling it unlimited (§4.1).
                        limit_text(
                            r.stop_grace_seconds,
                            "s",
                            "0 — SIGKILL at once, no chance to flush",
                        ),
                    ),
                    (
                        "Filesystem".into(),
                        if r.read_only {
                            "read-only, with a tmpfs on /tmp".to_string()
                        } else {
                            "writable".to_string()
                        },
                    ),
                    ("Output checked".into(), output_line(&r)),
                ]
            })
            .unwrap_or_default(),
    );
    let podman = StoredValue::new(podman);

    let has_limits = limits.with_value(|l| !l.is_empty());
    Some(view! {
        {has_limits
            .then(|| {
                view! {
                    <section class="pref-group run-rt">
                        <div class="pref-head">
                            <h2>{title}</h2>
                        </div>
                        <Explain summary="0 means no limit — except stop grace." persist="agents.explain.bounds">
                            "Every bound is a manifest field with its value printed here. 0 means no limit "
                            "everywhere except stop grace, where it means SIGKILL at once."
                        </Explain>
                        <div class="boxed">
                            {limits
                                .get_value()
                                .into_iter()
                                .map(|(k, v)| view! { <KvRow title=k value=v/> })
                                .collect_view()}
                            {podman
                                .get_value()
                                .map(|(ok, line)| {
                                    view! {
                                        <div class=if ok { "prow notice-row" } else { "prow problem-row" }>
                                            {line}
                                        </div>
                                    }
                                })}
                        </div>
                    </section>
                }
            })}
        <Show when=move || has_package>
            <section class="pref-group run-pkg">
                <div class="pref-head">
                    <h2>"Package"</h2>
                </div>
                <Explain
                    summary=if from_package {
                        "Installed from an image that carries its manifest."
                    } else {
                        "Written here; only the image below has been pulled."
                    }
                    persist="agents.explain.package"
                >
                    "Pull asks podman for that image again and says whether it moved; "
                    "re-import reads the manifest out of it and keeps this row's config. "
                    "Nothing polls in the background."
                </Explain>
                <div class="boxed">
                    {prov_rows
                        .get_value()
                        .into_iter()
                        .map(|(k, v)| view! { <KvRow title=crate::labels::capitalise(&k) value=v/> })
                        .collect_view()}
                    {move || pulled.get().map(|m| view! { <div class="prow notice-row">{m}</div> })}
                    <div class="prow">
                        <div class="prow-text">
                            <span class="prow-title">"Keep it current"</span>
                            <span class="prow-sub">"podman pull and a digest comparison; or the manifest read out of the image again"</span>
                        </div>
                        <div class="prow-end">
                            <button
                                class="btn flat sm"
                                aria-disabled=Busy::new(busy).aria_disabled() aria-busy=Busy::new(busy).aria_busy()
                                title="podman pull, and a digest comparison afterwards"
                                on:click=Busy::new(busy).press(move |_| press(false))
                            >
                                {move || if busy.get() { "Working…" } else { "Pull image" }}
                            </button>
                            <button
                                class=move || {
                                    if offer_reimport.get() { "btn suggested sm" } else { "btn sm" }
                                }
                                aria-disabled=Busy::new(busy).aria_disabled() aria-busy=Busy::new(busy).aria_busy()
                                title="read the manifest out of the image again, keeping the config"
                                on:click=Busy::new(busy).press(move |_| press(true))
                            >
                                "Re-import"
                            </button>
                        </div>
                    </div>
                </div>
            </section>
        </Show>
    })
}

/// A title and its value, read only. A one-word value that is no plain
/// number (an image, a path, a digest) is set in mono and ellipsizes, its
/// tooltip holding the whole of it; words ("only when it is not on this
/// machine", a date) and figures are set in the text face and wrap.
#[component]
fn KvRow(title: String, value: String) -> impl IntoView {
    let tip = value.clone();
    let v = value.trim();
    let mono = !v.contains(' ') && !v.chars().all(|c| c.is_ascii_digit() || c == '.');
    view! {
        <div class="prow kv-row">
            <div class="prow-text">
                <span class="prow-title">{title}</span>
            </div>
            <span class="prow-value" class:mono=mono title=tip>{value}</span>
        </div>
    }
}
