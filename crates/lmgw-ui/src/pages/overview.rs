//! Overview — gateway state at a glance. Proving ground for the live-data
//! patterns: initial fetch via `/api/status` + `/api/connect` + `/api/logs`,
//! then everything moves on the shared SSE bus.
//!
//! The glance is what is running and what just happened, so those two own the
//! screen: the running models, and the live feed filling whatever height
//! is left. Everything that is merely *configured* (the stopped models, how to
//! connect) folds to one line with its count.

use std::collections::BTreeMap;

use leptos::prelude::*;
use lmgw_api_types::{ConnectInfo, GatewayStatus, LogsResponse, ModelsFull, RequestRow};

use crate::fmt::{age, grouped, hue_for, log_time};
use crate::live::use_live;
use crate::model_ops::{LogsButton, ModelRunButtons};
use crate::widgets::{fig_or_dash, filter_words, matches_word, CopyBtn, Facet, FacetSet};
use crate::widgets::{
    Dot, FilterBar, Ico, Icon, LoadError, Loading, MachineCard, PageFrame, PageMode,
};
use crate::widgets::{Section, StateChip, StateDot};

/// Where the focus goes when a press takes its own button away.
mod hand_focus;
/// The run buttons' focus after their row moved.
mod run_focus;
/// The checklist an empty install shows in the Running models section.
mod setup;

const FEED_LIMIT: usize = 25;

#[component]
pub fn Overview() -> impl IntoView {
    let live = use_live();

    let status = LocalResource::new(|| crate::api::get::<GatewayStatus>("/api/status"));
    // The passthrough catalogs in name order: the gateway lists them in no
    // fixed one, and the lines that name them stay put between reads.
    let connect = LocalResource::new(|| async {
        crate::api::get::<ConnectInfo>("/api/connect")
            .await
            .map(|mut ci| {
                ci.catalog_prefixes.sort();
                ci
            })
    });
    // Enabled models of every class, to find the ones with no runtime entry
    // (§8: "one row per enabled-but-not-running model, with a Start action").
    let models = LocalResource::new(|| crate::api::get::<ModelsFull>("/api/models/full"));
    let conn = crate::live::use_connection();

    // Live feed: seeded from the log store, prepended from SSE.
    let feed = RwSignal::new(Vec::<RequestRow>::new());
    let seeded = RwSignal::new(false);
    let seed = LocalResource::new(move || {
        crate::api::get::<LogsResponse>(format!("/api/logs?limit={FEED_LIMIT}"))
    });
    Effect::new(move |_| {
        if seeded.get_untracked() {
            return;
        }
        if let Some(Ok(resp)) = seed.get() {
            feed.set(resp.logs);
            seeded.set(true);
        }
    });
    // A request came while the page is open: the feed shows from then on,
    // the setup checklist's or not.
    let feed_back = RwSignal::new(false);
    Effect::new(move |_| {
        let Some(row) = live.request.get() else {
            return;
        };
        if !feed_back.get_untracked() {
            feed_back.set(true);
        }
        feed.update(|f| {
            if f.first().map(|r| r.log_id) == Some(row.log_id) {
                return; // duplicate frame (reconnect replay)
            }
            f.insert(0, row);
            f.truncate(FEED_LIMIT);
        });
    });

    // Every read again once the live stream is back after an outage: what
    // failed while the gateway was gone, and the feed it could not fill.
    let reconnect = crate::live::use_reconnect();
    Effect::new(move |prev: Option<u64>| {
        let n = reconnect.get();
        if prev.is_some() {
            status.refetch();
            connect.refetch();
            models.refetch();
            seeded.set(false);
            seed.refetch();
        }
        n
    });

    // Stat tiles: live stats once the bus delivers, else the initial fetch;
    // `None` until one of them answered ("—" on the tiles).
    let nums = Memo::new(move |_| {
        if let Some(s) = live.stats.get() {
            Some((
                s.active_requests,
                s.req_last_minute,
                s.err_last_minute,
                s.prompt_tokens + s.completion_tokens,
            ))
        } else if let Some(Ok(s)) = status.get() {
            Some((
                s.requests.active,
                s.requests.last_minute,
                s.requests.errors_last_minute,
                s.requests.prompt_tokens + s.requests.completion_tokens,
            ))
        } else {
            None
        }
    });
    let active = move || nums.get().map(|n| n.0);
    let per_min = move || nums.get().map(|n| n.1);
    let errors = move || nums.get().map(|n| n.2);
    let tokens = move || nums.get().map(|n| n.3);
    let uptime = move || {
        status
            .get()
            .and_then(|r| r.ok())
            .map(|s| age(s.uptime_seconds))
    };

    let sub = move || {
        status
            .get()
            .and_then(|r| r.ok())
            .map(|s| format!("v{} · up {}", s.version, age(s.uptime_seconds)))
            .unwrap_or_default()
    };

    // A fetch that failed says so where its answer would have been, with a
    // Retry: never "No models configured yet" or "No requests yet" about a
    // list that did not arrive (review code:U2).
    let models_err = Signal::derive(move || match models.get() {
        Some(Err(e)) => Some(e.to_string()),
        _ => None,
    });
    let models_ready = Signal::derive(move || matches!(models.get(), Some(Ok(_))));
    let retry_models = Callback::new(move |()| models.refetch());

    // A container that failed to start or ended by itself shows up in the
    // models list, which drops the entry again at the row's next start: it
    // is read again whenever the running containers change, and whenever a
    // Start, Stop or Restart pressed on this page answers (a start that
    // fails before its container shows in the runtime frame changes no
    // container). A start a request makes that fails that fast shows at the
    // next read, not yet at once: no live frame says it.
    let rows = model_rows(live, models);
    let setup = setup::use_setup(models);
    // The checklist alone, titled "Getting started", while the install has
    // no model of any class and nothing runs; once a model exists it stands
    // above the Running models table, which keeps its title and count.
    let first_steps = Memo::new(move |_| {
        setup.shown() && models_ready.get() && !setup.has_model() && rows.with(Vec::is_empty)
    });
    // While the checklist shows and nothing was ever requested, the live
    // feed is not drawn: the state column takes the page.
    let solo = Memo::new(move |_| {
        setup.shown()
            && !feed_back.get()
            && matches!(seed.get(), Some(Ok(_)))
            && feed.with(Vec::is_empty)
    });
    // A press of a row's Start, Stop or Restart that answered reads the
    // models again, and its focus follows the row to the other table.
    run_focus::provide(retry_models, move || rows.track());
    let rt_keys = Memo::new(move |_| {
        live.runtime.with(|r| {
            r.as_ref().map(|v| {
                v.iter()
                    .map(|x| (x.class.clone(), x.model_id.clone(), x.state.clone()))
                    .collect::<Vec<_>>()
            })
        })
    });
    Effect::new(move |prev: Option<bool>| {
        let have = rt_keys.with(Option::is_some);
        if prev == Some(true) {
            models.refetch();
        }
        have
    });
    let running = Memo::new(move |_| {
        rows.with(|r| {
            r.iter()
                .filter(|m| m.rt.is_some())
                .cloned()
                .collect::<Vec<_>>()
        })
    });
    // Starts waiting for their download (machine-check design §5, D39):
    // nothing runs for them yet, so they are not counted as running.
    let fetching = Memo::new(move |_| {
        rows.with(|r| {
            r.iter()
                .filter(|m| m.rt.is_none() && m.download)
                .cloned()
                .collect::<Vec<_>>()
        })
    });
    let stopped = Memo::new(move |_| {
        rows.with(|r| {
            r.iter()
                .filter(|m| m.rt.is_none() && !m.download)
                .cloned()
                .collect::<Vec<_>>()
        })
    });

    view! {
        <PageFrame title="Overview" sub=sub mode=PageMode::Fill class="overview">

            <LoadError
                what="the gateway status"
                error=Signal::derive(move || match status.get() {
                    Some(Err(e)) if live.stats.with(Option::is_none) => Some(e.to_string()),
                    _ => None,
                })
                retry=Callback::new(move |()| status.refetch())
            />
            <div class="auto-grid fit tile-row">
                <div class={move || if active().is_some_and(|v| v > 0) { "tile hot" } else { "tile" }}>
                    <div class="tile-value">{move || fig_or_dash(active())}</div>
                    <div class="tile-label">"Active now"</div>
                </div>
                <div class="tile">
                    <div class="tile-value">{move || fig_or_dash(per_min())}</div>
                    <div class="tile-label">"Requests / min"</div>
                </div>
                <div class={move || if errors().is_some_and(|v| v > 0) { "tile bad" } else { "tile" }}>
                    <div class="tile-value">{move || fig_or_dash(errors())}</div>
                    <div class="tile-label">"Errors / min"</div>
                </div>
                // Counted in memory by this gateway process, so it starts over
                // with it: the tile says so, the tooltip says since when.
                <div
                    class="tile"
                    title=move || {
                        uptime()
                            .map(|u| {
                                format!(
                                    "prompt + completion tokens since the gateway started, {u} ago — Usage has the history",
                                )
                            })
                            .unwrap_or_default()
                    }
                >
                    <div class="tile-value">{move || fig_or_dash(tokens().map(grouped))}</div>
                    <div class="tile-label">"Tokens since start"</div>
                </div>
            </div>

            <div class="ov-split">
                <div class="ov-state">
                    // The machine check, while it wants something done and
                    // local models are involved (machine-check design §2.1,
                    // D172, D184): the first block of the column that gives
                    // way, so it never pushes the live feed off the screen.
                    <MachineCard class="ov-machine"/>
                    <Show when=move || fetching.with(|f| !f.is_empty())>
                        <Section
                            title="Downloading before they start"
                            count=Signal::derive(move || grouped(fetching.with(Vec::len) as u64))
                            persist="overview.fetching"
                        >
                            <WaitingTable rows=fetching/>
                        </Section>
                    </Show>
                    // Running counts once the runtime frame came; Stopped once
                    // the models list is in as well.
                    <Section
                        title=move || {
                            if first_steps.get() { "Getting started" } else { "Running models" }
                        }
                        count=Signal::derive(move || {
                            if first_steps.get() {
                                return String::new();
                            }
                            fig_or_dash(
                                live
                                    .runtime
                                    .with(Option::is_some)
                                    .then(|| grouped(running.with(Vec::len) as u64)),
                            )
                        })
                        persist="overview.backends"
                    >
                        {move || {
                            if first_steps.get() {
                                view! { <setup::SetupList setup=setup/> }.into_any()
                            } else {
                                view! {
                                    <Show when=move || setup.shown()>
                                        <setup::SetupList setup=setup/>
                                    </Show>
                                    <RunningTable
                                        rows=running
                                        stopped=stopped
                                        fetching=fetching
                                        ready=models_ready
                                        err=models_err
                                        retry=retry_models
                                        connect=connect
                                    />
                                }
                                    .into_any()
                            }
                        }}
                    </Section>
                    <Section
                        title="Stopped"
                        count=Signal::derive(move || {
                            fig_or_dash(
                                models_ready
                                    .get()
                                    .then(|| grouped(stopped.with(Vec::len) as u64)),
                            )
                        })
                        summary=Signal::derive(move || stopped.with(|s| class_summary(s)))
                        persist="overview.stopped"
                        default_open=false
                        lazy=true
                    >
                        <StoppedTable rows=stopped ready=models_ready err=models_err retry=retry_models/>
                    </Section>
                    <Section
                        title="Connect"
                        summary=Signal::derive(move || connect_summary(connect.get()))
                        persist="overview.connect"
                        default_open=false
                        lazy=true
                    >
                        <ConnectPanel connect=connect/>
                    </Section>
                </div>

                <Show when=move || !solo.get()>
                <section class="ov-feed">
                    // The feed keeps the newest FEED_LIMIT and drops the rest as
                    // new ones arrive; the head says so, and where the rest are.
                    <div class="sec-head">
                        <span class="sec-title ov-title">"Live requests"</span>
                        // "paused" while the stream is down: nothing new
                        // arrives until it is back.
                        <span class="sec-summary">
                            {move || {
                                let state = if conn.get().is_down() { "paused" } else { "live" };
                                format!("Latest {FEED_LIMIT} · {state} · ")
                            }}
                            <a href="/traffic">"Open in Traffic →"</a>
                        </span>
                    </div>
                    <div class="fill-pane card pad0">
                        <table class="data">
                            <thead>
                                <tr>
                                    <th title="local time">"Time"</th>
                                    <th>"Model"</th>
                                    <th class="col-p3">"Upstream"</th>
                                    <th>"Status"</th>
                                    <th class="num-h col-p2">"TTFB"</th>
                                    <th class="num-h">"Total"</th>
                                    <th class="num-h">"Tokens"</th>
                                </tr>
                            </thead>
                            <tbody>
                                <For each=move || feed.get() key=|r| r.log_id let:r>
                                    <FeedRow r=r/>
                                </For>
                            </tbody>
                        </table>
                        <Show when=move || feed.with(Vec::is_empty)>
                            {move || match seed.get() {
                                None => {
                                    view! {
                                        <Loading
                                            what="the latest requests"
                                            retry=Callback::new(move |()| seed.refetch())
                                        />
                                    }
                                        .into_any()
                                }
                                Some(Err(e)) => {
                                    let e = e.to_string();
                                    view! {
                                        <LoadError
                                            what="the latest requests"
                                            error=Signal::stored(Some(e))
                                            retry=Callback::new(move |()| seed.refetch())
                                            class="feed-err"
                                        />
                                    }
                                        .into_any()
                                }
                                Some(Ok(_)) => {
                                    view! {
                                        <div class="empty">"No requests yet — traffic appears here live."</div>
                                    }
                                        .into_any()
                                }
                            }}
                        </Show>
                    </div>
                </section>
                </Show>
            </div>
        </PageFrame>
    }
}

/// One row of the runtime tables: either a live registry entry (running,
/// starting or stopping) or an enabled model the registry has no entry for
/// (not running — `rt: None`). Class-then-model_id order, same as the
/// Models page's per-class sections.
#[derive(Clone, PartialEq)]
struct ModelRow {
    class: &'static str,
    model_id: String,
    /// What clients ask for (`embed/…`, `audio/…`): the name, and the colour,
    /// every other page shows this model under (review ux:U-14). The id
    /// until the models list has it.
    name: String,
    warm_start: bool,
    rt: Option<lmgw_api_types::RuntimeStatus>,
    /// No container yet: its start waits for the download for the graphics
    /// card (machine-check design §5), listed under its own heading.
    download: bool,
    /// Its last start failed, or its container ended by itself, with the
    /// line that says why (no container now).
    fault: Option<Fault>,
    /// It runs on the graphics card, so the GPU hold pauses it (a CPU row of
    /// the aux or audio class keeps serving).
    gpu: bool,
}

/// Why a model with no container is not up, when it did not stop by
/// lmgw's hand: `start` for a failed start, else it stopped by itself.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Fault {
    start: bool,
    line: String,
}

/// The fault the models list reports for this row, a failed start first.
fn fault_of(mf: &ModelsFull, class: &str, id: &str) -> Option<Fault> {
    let failed = mf
        .failed_starts
        .iter()
        .find(|f| f.class == class && f.model_id == id);
    let ended = mf
        .stopped_by_itself
        .iter()
        .find(|f| f.class == class && f.model_id == id);
    failed
        .map(|f| Fault {
            start: true,
            line: f.line.clone(),
        })
        .or_else(|| {
            ended.map(|f| Fault {
                start: false,
                line: f.line.clone(),
            })
        })
}

fn class_lit(s: &str) -> &'static str {
    match s {
        "aux" => "aux",
        "audio" => "audio",
        "image" => "image",
        _ => "chat",
    }
}

fn class_rank(c: &str) -> u8 {
    match c {
        "chat" => 0,
        "aux" => 1,
        "image" => 3,
        _ => 2,
    }
}

fn class_title(c: &str) -> &'static str {
    match c {
        "chat" => "llama-server · chat",
        "aux" => "llama-server · embeddings, rerank + decisions",
        "image" => "stable-diffusion.cpp",
        _ => "audio.cpp",
    }
}

/// "chat 23 · aux 8 · audio 4 · image 2", in the class order.
fn class_counts(rows: &[ModelRow]) -> Vec<(&'static str, usize)> {
    let mut by: BTreeMap<(u8, &'static str), usize> = BTreeMap::new();
    for r in rows {
        *by.entry((class_rank(r.class), r.class)).or_default() += 1;
    }
    by.into_iter().map(|((_, c), n)| (c, n)).collect()
}

fn class_summary(rows: &[ModelRow]) -> String {
    class_counts(rows)
        .into_iter()
        .map(|(c, n)| format!("{c} {n}"))
        .collect::<Vec<_>>()
        .join(" · ")
}

/// Every model the page knows about: the registry's entries, plus each
/// enabled model the registry has none for.
fn model_rows(
    live: crate::live::LiveBus,
    models: LocalResource<crate::api::Result<ModelsFull>>,
) -> Memo<Vec<ModelRow>> {
    Memo::new(move |_| -> Vec<ModelRow> {
        let rt = live.runtime.get().unwrap_or_default();
        let mf = models.get().and_then(Result::ok);
        // (class, model id) → the exposed name, from the models list.
        let mut names: BTreeMap<(&'static str, String), String> = BTreeMap::new();
        if let Some(mf) = &mf {
            for l in &mf.local {
                names.insert(("chat", l.model.model_id.clone()), l.public_name.clone());
            }
            for a in &mf.aux {
                names.insert(("aux", a.model.model_id.clone()), a.public_name.clone());
            }
            for a in &mf.audio {
                names.insert(("audio", a.model.model_id.clone()), a.public_name.clone());
            }
            for i in &mf.image {
                names.insert(("image", i.model.model_id.clone()), i.public_name.clone());
            }
        }
        let name_of = |class: &'static str, id: &str| {
            names
                .get(&(class, id.to_string()))
                .filter(|n| !n.is_empty())
                .cloned()
                .unwrap_or_else(|| id.to_string())
        };
        let mut out: Vec<ModelRow> = rt
            .iter()
            .map(|r| {
                let class = class_lit(&r.class);
                ModelRow {
                    class,
                    model_id: r.model_id.clone(),
                    name: name_of(class, &r.model_id),
                    warm_start: false,
                    rt: Some(r.clone()),
                    download: false,
                    fault: None,
                    gpu: true,
                }
            })
            .collect();
        if let Some(mf) = &mf {
            let has_rt =
                |class: &str, mid: &str| rt.iter().any(|r| r.class == class && r.model_id == mid);
            let mut push = |class: &'static str, id: &str, enabled: bool, warm: bool, cpu: bool| {
                if enabled && !has_rt(class, id) {
                    out.push(ModelRow {
                        class,
                        model_id: id.to_string(),
                        name: name_of(class, id),
                        warm_start: warm,
                        rt: None,
                        download: false,
                        fault: fault_of(mf, class, id),
                        gpu: !cpu,
                    });
                }
            };
            // On the CPU as the gateway places its next start: an aux row by
            // its own backend (the class has none), an audio row by its own,
            // else its class's (the list's `runs_on`).
            let on_cpu = |b: &Option<String>| b.as_deref() == Some("cpu");
            for l in &mf.local {
                push(
                    "chat",
                    &l.model.model_id,
                    l.model.enabled,
                    l.model.warm_start,
                    false,
                );
            }
            for a in &mf.aux {
                push(
                    "aux",
                    &a.model.model_id,
                    a.model.enabled,
                    a.model.warm_start,
                    on_cpu(&a.model.backend),
                );
            }
            for a in &mf.audio {
                push(
                    "audio",
                    &a.model.model_id,
                    a.model.enabled,
                    a.model.warm_start,
                    a.runs_on == "cpu",
                );
            }
            for i in &mf.image {
                push(
                    "image",
                    &i.model.model_id,
                    i.model.enabled,
                    i.model.warm_start,
                    false,
                );
            }
        }
        // A start waiting for its download has no registry entry yet: the
        // row it would have is marked, or made when the list lacks it.
        let waiting = live.vram.with(|v| {
            v.as_ref()
                .map(crate::gpu_download::waiting)
                .unwrap_or_default()
        });
        for (class, model, _) in waiting {
            let class = class_lit(&class);
            let at = out
                .iter()
                .position(|r| r.class == class && r.model_id == model);
            match at {
                Some(i) if out[i].rt.is_none() => out[i].download = true,
                // A container is there already: the registry's word wins.
                Some(_) => {}
                None => out.push(ModelRow {
                    class,
                    name: name_of(class, &model),
                    model_id: model,
                    warm_start: false,
                    rt: None,
                    download: true,
                    fault: None,
                    gpu: true,
                }),
            }
        }
        out.sort_by(|a, b| {
            class_rank(a.class)
                .cmp(&class_rank(b.class))
                .then(a.name.cmp(&b.name))
        });
        out
    })
}

/// What is up right now: running, starting and stopping containers.
#[component]
fn RunningTable(
    rows: Memo<Vec<ModelRow>>,
    stopped: Memo<Vec<ModelRow>>,
    /// The starts waiting for their download: configured models too.
    fetching: Memo<Vec<ModelRow>>,
    /// The models list is in: only then can "nothing configured" be said.
    ready: Signal<bool>,
    err: Signal<Option<String>>,
    retry: Callback<()>,
    /// What clients can ask for: cloud models answer with nothing running
    /// here, so "nothing configured" waits for this too.
    connect: LocalResource<crate::api::Result<ConnectInfo>>,
) -> impl IntoView {
    let live = use_live();
    let held = Memo::new(move |_| {
        live.vram
            .with(|v| v.as_ref().is_some_and(|v| v.hold_active))
    });
    // A Release hold pressed here: the toggle of its section, which takes
    // the focus once the hold is off and the line (and its button) went.
    let released_from = StoredValue::new_local(None::<web_sys::HtmlElement>);
    Effect::new(move |prev: Option<bool>| {
        let h = held.get();
        if prev == Some(true) && !h {
            if let Some(to) = released_from.try_update_value(Option::take).flatten() {
                hand_focus::catch(to);
            }
        }
        h
    });
    view! {
        <Show
            when=move || rows.with(|r| !r.is_empty())
            fallback=move || {
                move || {
                    if let Some(e) = err.get() {
                        return models_err_line(e, retry).into_any();
                    }
                    let local = !stopped.with(Vec::is_empty) || !fetching.with(Vec::is_empty);
                    if !ready.get() {
                        return view! {
                            <div class="card pad0">
                                <Loading what="the configured models" retry=retry/>
                            </div>
                        }
                            .into_any();
                    }
                    if !local && matches!(cloud_of(connect.get()), Cloud::Loading) {
                        return view! {
                            <div class="card pad0">
                                <Loading
                                    what="the connection details"
                                    retry=Callback::new(move |()| connect.refetch())
                                />
                            </div>
                        }
                            .into_any();
                    }
                    let line = if local && held.get() {
                        // The owner's switch: what is paused, how to end it,
                        // and what answers meanwhile.
                        let cloud = match cloud_of(connect.get()) {
                            Cloud::Names(names) => {
                                Some(format!("Cloud models answer at once: {}", names.join(", ")))
                            }
                            _ => None,
                        };
                        view! {
                            <HeldLine released_from=released_from/>
                            {cloud.map(|c| view! { " · " {c} })}
                        }
                            .into_any()
                    } else if local {
                        "Nothing is running. A local model starts when a request names it, or from Stopped below."
                            .into_any()
                    } else {
                        match cloud_of(connect.get()) {
                            // Said above, before the line.
                            Cloud::Loading => ().into_any(),
                            Cloud::Failed => "Nothing runs on this computer.".into_any(),
                            Cloud::Names(names) => nothing_here(&names).into_any(),
                            Cloud::Nothing => nothing_configured().into_any(),
                        }
                    };
                    view! {
                        <div class="card pad0">
                            <div class="empty">{line}</div>
                        </div>
                    }
                        .into_any()
                }
            }
        >
            <div class="card pad0">
                <table class="data">
                    <thead>
                        <tr>
                            <th>"Class"</th>
                            <th>"Model"</th>
                            <th>"State"</th>
                            <th class="num-h col-p3">"Port"</th>
                            <th class="num-h col-p2">"In-flight"</th>
                            <th>"Uptime"</th>
                            <th class="col-p2">"Last used"</th>
                            <th></th>
                        </tr>
                    </thead>
                    <tbody>
                        <For
                            each=move || rows.get()
                            key=|r| {
                                (
                                    r.class,
                                    r.model_id.clone(),
                                    r.name.clone(),
                                    r.rt.as_ref().map(|rt| {
                                        (
                                            rt.state.clone(),
                                            rt.port,
                                            rt.in_flight,
                                            rt.started_at_age_seconds,
                                            rt.last_used_age_seconds,
                                        )
                                    }),
                                )
                            }
                            let:r
                        >
                            <RunningRow r=r/>
                        </For>
                    </tbody>
                </table>
            </div>
        </Show>
    }
}

/// With no local model configured, what clients can still ask for, from
/// the Connect read: its models (the aliases) and its passthrough catalogs.
enum Cloud {
    /// The read is out: nothing can be said yet.
    Loading,
    /// It failed: what answers is unknown, only that nothing runs here.
    Failed,
    /// It lists nothing: nothing is configured at all.
    Nothing,
    /// Every name it lists, a catalog as "<prefix>/…" (the Connect
    /// summary's form).
    Names(Vec<String>),
}

fn cloud_of(ci: Option<crate::api::Result<ConnectInfo>>) -> Cloud {
    match ci {
        None => Cloud::Loading,
        Some(Err(_)) => Cloud::Failed,
        Some(Ok(ci)) => {
            // The local classes' names are this computer's, not the cloud's.
            let names: Vec<String> = ci
                .models
                .into_iter()
                .filter(|m| !matches!(m.source.as_str(), "local" | "aux" | "audio" | "image"))
                .map(|m| m.name)
                .chain(ci.catalog_prefixes.iter().map(|p| format!("{p}/…")))
                .collect();
            if names.is_empty() {
                Cloud::Nothing
            } else {
                Cloud::Names(names)
            }
        }
    }
}

/// Under the GPU hold with nothing local running: "Models on the graphics
/// card are paused (GPU hold)." and the hold's Release beside it, the switch
/// the title bar's pill and Settings also flip. The press notes its
/// section's toggle in `released_from`, for the focus once the line goes.
#[component]
fn HeldLine(
    released_from: StoredValue<Option<web_sys::HtmlElement>, LocalStorage>,
) -> impl IntoView {
    let toasts = crate::widgets::use_toasts();
    let busy = RwSignal::new(false);
    let b = crate::widgets::Busy::new(busy);
    view! {
        "Models on the graphics card are paused (GPU hold). "
        <button
            type="button"
            class="link-btn"
            title="Let models on the graphics card start again"
            aria-disabled=b.aria_disabled()
            aria-busy=b.aria_busy()
            on:click=b.press(move |ev| {
                released_from.set_value(hand_focus::section_toggle(&ev));
                crate::model_ops::hold_set(toasts, busy, false)
            })
        >
            "Release hold"
        </button>
    }
}

/// "Nothing runs on this computer", and the cloud models that answer
/// meanwhile, every name the Connect panel lists.
fn nothing_here(names: &[String]) -> String {
    format!(
        "Nothing runs on this computer. Cloud models answer at once: {}",
        names.join(", ")
    )
}

/// No model of any class and nothing the Connect panel lists.
fn nothing_configured() -> impl IntoView {
    view! {
        "No models configured yet — add one from "
        <a href="/models">"Models"</a>
        "."
        <span class="ov-find">
            "Run a model on your graphics card · "
            <a href="/models/find">"Find a model by its name"</a>
        </span>
    }
}

#[component]
fn RunningRow(r: ModelRow) -> impl IntoView {
    let run_done = expect_context::<run_focus::RunDone>();
    let class = r.class;
    let model_id = r.model_id.clone();
    let state = r.rt.as_ref().map(|rt| rt.state.clone());
    let (chip_cls, chip_label) = match state.as_deref() {
        Some("ready") => ("chip ok", "ready"),
        Some("starting") => ("chip info", "starting"),
        Some("stopping") => ("chip info", "stopping"),
        _ => ("chip off", "stopped"),
    };
    let hue = hue_for(&r.name);
    // A narrow table drops Port, In-flight and Last used: the model's
    // tooltip carries them, so they stay a hover away (review par:PAR-6).
    let tip = {
        let mut parts = vec![if r.name == r.model_id {
            r.name.clone()
        } else {
            format!("{} · model id {}", r.name, r.model_id)
        }];
        if let Some(rt) = r.rt.as_ref() {
            if rt.port != 0 {
                parts.push(format!("port {}", rt.port));
            }
            parts.push(format!("{} in flight", rt.in_flight));
            parts.push(format!("up {}", age(rt.started_at_age_seconds)));
            parts.push(format!("last used {} ago", age(rt.last_used_age_seconds)));
            if let Some(p) = rt.llama_props.as_ref() {
                parts.push(llama_props_line(p));
            }
        }
        parts.join("\n")
    };
    // What a llama-server said about itself (llama egress design §4.2), or
    // why it could not: a start's warnings are this container's own.
    let warnings =
        r.rt.as_ref()
            .map(|rt| rt.warnings.clone())
            .unwrap_or_default();
    // Direct-endpoint link: llama-server (chat/aux) serves its own web UI on
    // its published port, and so do sd-server (image-generation §2.2) and
    // audio.cpp (its embedded WebUI, on by default when started with a
    // config). BackendInfo (the
    // pre-per-model-containers host/port lookup) is gone (WP7) — derive the
    // host the same way it did: the browser's own hostname, since the
    // container publishes on all interfaces (§3.5).
    let link = r.rt.as_ref().filter(|rt| rt.state == "ready").map(|rt| {
        let host = window()
            .location()
            .hostname()
            .unwrap_or_else(|_| "127.0.0.1".into());
        format!("http://{host}:{}/", rt.port)
    });
    view! {
        <tr>
            <td>
                <span class="type-badge" title=class_title(class)>
                    {class}
                </span>
            </td>
            // The name gives way in a narrow table, cut with an ellipsis: the
            // whole name is in the cell's tooltip.
            <td class="ov-name" title=tip>
                <i class="swatch" style=format!("--hue:{hue}")></i>
                {r.name.clone()}
            </td>
            <td class="ov-st">
                <span class=chip_cls>
                    <span class="dot"></span>
                    {chip_label}
                </span>
                // Ladder design §6: the rung this container runs (gguf file
                // name a hover away) and, while a climb is in progress, its
                // target and reason. Absent on a row without a ladder.
                {r.rt
                    .as_ref()
                    .and_then(|rt| rt.rung.clone())
                    .map(|rung| {
                        view! {
                            <span class="type-badge" title=rung.gguf>
                                {format!("rung {}/{}", rung.rung, rung.of)}
                            </span>
                        }
                    })}
                {r.rt
                    .as_ref()
                    .and_then(|rt| rt.llama_props.as_ref())
                    .map(|p| {
                        view! {
                            <span class="type-badge" title=llama_props_line(p)>
                                {llama_props_badge(p)}
                            </span>
                        }
                    })}
                {(!warnings.is_empty())
                    .then(|| {
                        view! {
                            <span class="chip warn" title=warnings.join("\n")>
                                {format!("{} warning{}", warnings.len(), if warnings.len() == 1 { "" } else { "s" })}
                            </span>
                        }
                    })}
                {r.rt
                    .as_ref()
                    .and_then(|rt| rt.climbing.clone())
                    .map(|c| {
                        view! {
                            <span class="type-badge climbing-badge" title=c.reason>
                                {format!("climbing to {}/{}", c.to, c.of)}
                            </span>
                        }
                    })}
                // Ownership (candidate-aliases design §4.4, §6): absent is
                // the owner's — the normal case, nothing to say about it.
                {r.rt
                    .as_ref()
                    .filter(|rt| rt.owner.as_deref() == Some("background"))
                    .map(|_| {
                        view! {
                            <span
                                class="type-badge"
                                title="Started by background traffic (a background candidate alias, or a request sent with x-lmgw-background: on); no ordinary request has claimed it since"
                            >
                                "background"
                            </span>
                        }
                    })}
                {r.rt
                    .as_ref()
                    .filter(|rt| rt.draining_for_owner)
                    .map(|_| {
                        view! {
                            <span
                                class="chip warn"
                                title="An ordinary request is waiting for GPU room, so no model takes new background work until it is served"
                            >
                                "owner waiting for room"
                            </span>
                        }
                    })}
            </td>
            <td class="num col-p3">
                {r.rt.as_ref().filter(|rt| rt.port != 0).map(|rt| rt.port.to_string()).unwrap_or_default()}
            </td>
            <td class="num col-p2">
                {r.rt.as_ref().map(|rt| rt.in_flight.to_string()).unwrap_or_default()}
            </td>
            <td class="dim mono-sm">
                {r.rt.as_ref().map(|rt| age(rt.started_at_age_seconds)).unwrap_or_default()}
            </td>
            <td class="dim mono-sm col-p2">
                {r.rt.as_ref().map(|rt| age(rt.last_used_age_seconds)).unwrap_or_default()}
            </td>
            <td class="actions">
                <div class="row-acts">
                    // An action, so it never folds away with the columns.
                    {link
                        .map(|url| {
                            view! {
                                <a href=url target="_blank" rel="noreferrer" title="The backend's own web UI, on its published port">
                                    "web UI ↗"
                                </a>
                            }
                        })}
                    <LogsButton class=class model_id=model_id.clone()/>
                    <ModelRunButtons
                        class=class
                        on_done=run_done.for_model(class, &model_id)
                        model_id=model_id
                        running=state
                    />
                </div>
            </td>
        </tr>
    }
}

/// The starts waiting for their download (D39): the model, and the
/// download's line with its bytes and bar. No Logs, Start or Stop: there
/// is no container yet. Keyed by the model, so a row keeps its bar while
/// the bytes move.
#[component]
fn WaitingTable(rows: Memo<Vec<ModelRow>>) -> impl IntoView {
    view! {
        <div class="card pad0">
            <table class="data">
                <thead>
                    <tr>
                        <th>"Class"</th>
                        <th>"Model"</th>
                        <th class="ov-dl-col">"Download"</th>
                    </tr>
                </thead>
                <tbody>
                    <For
                        each=move || rows.get()
                        key=|r| (r.class, r.model_id.clone(), r.name.clone())
                        let:r
                    >
                        {
                            let dl = crate::gpu_download::live_for(r.class.to_string(), r.model_id.clone());
                            let hue = hue_for(&r.name);
                            let tip = if r.name == r.model_id {
                                r.name.clone()
                            } else {
                                format!("{} · model id {}", r.name, r.model_id)
                            };
                            view! {
                                <tr>
                                    <td>
                                        <span class="type-badge" title=class_title(r.class)>
                                            {r.class}
                                        </span>
                                    </td>
                                    <td title=tip>
                                        <span class="model-chip" style=format!("--hue:{hue}")>
                                            <i></i>
                                            {r.name.clone()}
                                        </span>
                                    </td>
                                    <td class="ov-dl-cell">
                                        <crate::gpu_download::DlLine dl=Signal::derive(move || {
                                            dl.get().unwrap_or_default()
                                        })/>
                                    </td>
                                </tr>
                            }
                        }
                    </For>
                </tbody>
            </table>
        </div>
    }
}

/// What a llama-server said about itself in `GET /props`, in one line: its
/// build, one slot's context and what it takes in besides text. "unknown"
/// where it did not say — never a guess.
pub(crate) fn llama_props_line(p: &lmgw_api_types::LlamaProps) -> String {
    let yes_no = |v: Option<bool>| match v {
        Some(true) => "yes",
        Some(false) => "no",
        None => "unknown",
    };
    format!(
        "llama-server {} · slot context {} · vision {}, audio {}, video {}",
        p.build_info.as_deref().unwrap_or("build unknown"),
        p.n_ctx_slot
            .map_or("unknown".to_string(), |n| format!("{} tokens", grouped(n))),
        yes_no(p.vision),
        yes_no(p.audio),
        yes_no(p.video),
    )
}

/// [`llama_props_line`] as a badge: one slot's context, and the media the
/// server takes.
/// Its parts hold together (no-break spaces) and a narrow cell wraps it only
/// after a " · ".
pub(crate) fn llama_props_badge(p: &lmgw_api_types::LlamaProps) -> String {
    let mut out = p
        .n_ctx_slot
        .map_or("context\u{a0}unknown".to_string(), |n| {
            format!("{}\u{a0}context", grouped(n))
        });
    for (name, on) in [("vision", p.vision), ("audio", p.audio), ("video", p.video)] {
        if on == Some(true) {
            out.push_str("\u{a0}· ");
            out.push_str(name);
        }
    }
    out
}

/// The models list did not load: said where the model rows would be.
fn models_err_line(e: String, retry: Callback<()>) -> impl IntoView {
    view! { <LoadError what="the configured models" error=Signal::stored(Some(e)) retry=retry/> }
}

/// Every enabled model that is not up, with its Start — a facet per class,
/// because "is my embedder there" is a question about one class.
#[component]
fn StoppedTable(
    rows: Memo<Vec<ModelRow>>,
    ready: Signal<bool>,
    err: Signal<Option<String>>,
    retry: Callback<()>,
) -> impl IntoView {
    let query = RwSignal::new(String::new());
    let class = RwSignal::new(String::new());
    let facets = FacetSet {
        items: Signal::derive(move || {
            rows.with(|r| {
                class_counts(r)
                    .into_iter()
                    .map(|(c, n)| Facet {
                        id: c.to_string(),
                        label: c.to_string(),
                        count: n,
                    })
                    .collect()
            })
        }),
        active: class,
    };
    let shown = Memo::new(move |_| {
        let words = query.with(|q| filter_words(q));
        let want = class.get();
        rows.with(|r| {
            r.iter()
                .filter(|m| want.is_empty() || m.class == want)
                .filter(|m| {
                    words
                        .iter()
                        .all(|w| matches_word(&m.name, w) || matches_word(&m.model_id, w))
                })
                .cloned()
                .collect::<Vec<_>>()
        })
    });
    view! {
        <div class="ov-stopped">
            <FilterBar
                query=query
                placeholder="Filter stopped models"
                shown=Signal::derive(move || shown.with(Vec::len))
                total=Signal::derive(move || rows.with(Vec::len))
                noun="stopped models"
                facets=facets
                counts_known=ready
            />
            <div class="card pad0">
                // No head over a list that has not come (loading, or its read
                // failed): the line under it says so alone.
                <table
                    class="data"
                    hidden=move || {
                        shown.with(Vec::is_empty) && (err.with(Option::is_some) || !ready.get())
                    }
                >
                    <thead>
                        <tr>
                            <th>"Class"</th>
                            <th>"Model"</th>
                            <th></th>
                        </tr>
                    </thead>
                    <tbody>
                        <For
                            each=move || shown.get()
                            key=|r| (r.class, r.model_id.clone(), r.fault.clone())
                            let:r
                        >
                            <StoppedRow r=r/>
                        </For>
                    </tbody>
                </table>
                <Show when=move || shown.with(Vec::is_empty)>
                    {move || {
                        if let Some(e) = err.get() {
                            return models_err_line(e, retry).into_any();
                        }
                        if !ready.get() {
                            return view! { <Loading what="the configured models" retry=retry/> }
                                .into_any();
                        }
                        let line = if rows.with(Vec::is_empty) {
                            "Every enabled model is running."
                        } else {
                            "No stopped model matches."
                        };
                        view! { <div class="empty">{line}</div> }.into_any()
                    }}
                </Show>
            </div>
        </div>
    }
}

#[component]
fn StoppedRow(r: ModelRow) -> impl IntoView {
    let run_done = expect_context::<run_focus::RunDone>();
    let live = use_live();
    let held = Memo::new(move |_| {
        live.vram
            .with(|v| v.as_ref().is_some_and(|v| v.hold_active))
    });
    let gpu = r.gpu;
    let class = r.class;
    let hue = hue_for(&r.name);
    let model_id = r.model_id.clone();
    let tip = if r.name == r.model_id {
        r.name.clone()
    } else {
        format!("{} · model id {}", r.name, r.model_id)
    };
    view! {
        <tr>
            <td>
                <span class="type-badge" title=class_title(class)>
                    {class}
                </span>
            </td>
            <td class="clip" title=tip>
                <i class="swatch" style=format!("--hue:{hue}")></i>
                <span class="mono-sm">{r.name.clone()}</span>
                {r
                    .warm_start
                    .then(|| {
                        view! {
                            <span
                                class="dim"
                                title="Start with lmgw: loads the model when lmgw starts, so the first request does not wait"
                            >
                                " · starts with lmgw"
                            </span>
                        }
                    })}
            </td>
            <td class="actions">
                <div class="row-acts">
                    // Said as the Models list says it, the line a hover away; in
                    // the actions, which never fold away, beside its Logs.
                    {r
                        .fault
                        .clone()
                        .map(|f| {
                            let (dot, word) = if f.start {
                                (Dot::Error, "Failed to start")
                            } else {
                                (Dot::Warn, "Stopped by itself")
                            };
                            view! { <StateChip dot=dot word=word title=f.line/> }
                        })}
                    <LogsButton class=class model_id=model_id.clone()/>
                    // Under the GPU hold a GPU row cannot start: it says so
                    // in place of its Start.
                    {move || {
                        if gpu && held.get() {
                            view! {
                                <StateChip
                                    dot=Dot::Off
                                    word="On hold"
                                    title="The GPU is on hold: nothing new starts on it until you release the hold"
                                />
                            }
                                .into_any()
                        } else {
                            view! {
                                <ModelRunButtons
                                    class=class
                                    model_id=model_id.clone()
                                    running=None
                                    on_done=run_done.for_model(class, &model_id)
                                />
                            }
                                .into_any()
                        }
                    }}
                </div>
            </td>
        </tr>
    }
}

/// "http://127.0.0.1:8787 · auth off · 38 models + kilo/…, aistudio/…".
fn connect_summary(ci: Option<crate::api::Result<ConnectInfo>>) -> String {
    match ci {
        None => "…".into(),
        Some(Err(e)) => format!("could not load: {e}"),
        Some(Ok(ci)) => {
            let mut s = ci
                .bases
                .first()
                .map(|b| b.url.clone())
                .unwrap_or_else(|| "no listener".into());
            s.push_str(if ci.auth_enabled {
                " · auth on"
            } else {
                " · auth off"
            });
            s.push_str(&format!(
                " · {}",
                crate::fmt::count_of(ci.models.len(), "models")
            ));
            if !ci.catalog_prefixes.is_empty() {
                let p: Vec<String> = ci
                    .catalog_prefixes
                    .iter()
                    .map(|p| format!("{p}/…"))
                    .collect();
                s.push_str(&format!(" + {}", p.join(", ")));
            }
            s
        }
    }
}

#[component]
fn ConnectPanel(connect: LocalResource<crate::api::Result<ConnectInfo>>) -> impl IntoView {
    let catalog = crate::catalog::use_model_catalog();
    view! {
        <div class="card">
            {move || match connect.get() {
                None => {
                    view! {
                        <Loading
                            what="the connection details"
                            retry=Callback::new(move |()| connect.refetch())
                        />
                    }
                        .into_any()
                }
                Some(Err(e)) => {
                    let e = e.to_string();
                    view! {
                        <LoadError
                            what="the connection details"
                            error=Signal::stored(Some(e))
                            retry=Callback::new(move |()| connect.refetch())
                        />
                    }
                        .into_any()
                }
                Some(Ok(ci)) => {
                    let hint = if ci.auth_enabled {
                        view! {
                            "Auth on: use a client key from "
                            <a href="/usage/keys">"Usage → Keys"</a>
                        }
                            .into_any()
                    } else {
                        "Auth off: any key value works".into_any()
                    };
                    let auth_enabled = ci.auth_enabled;
                    let bases = ci.bases;
                    let models = ci.models;
                    let prefixes = ci.catalog_prefixes;
                    // Snippets are copy-paste-ready: real base URL, and the
                    // first exposed model rather than a <model> placeholder.
                    let base = bases
                        .first()
                        .map(|b| b.url.clone())
                        .unwrap_or_else(|| "http://127.0.0.1:8787".into());
                    let model = models
                        .first()
                        .map(|m| m.name.clone())
                        .unwrap_or_else(|| "<model>".into());
                    // Filed by class the way the pickers file them (the catalog
                    // knows each name's runtime); an alias is its own group,
                    // whatever it routes to.
                    let groups = Memo::new(move |_| {
                        let entries = catalog.entries.get();
                        let mut by: BTreeMap<(usize, String), Vec<String>> = BTreeMap::new();
                        for m in &models {
                            let key = if m.source == "alias" {
                                (90, "Aliases".to_string())
                            } else {
                                entries
                                    .iter()
                                    .find(|e| e.id == m.name)
                                    .map(|e| (e.group_rank(), e.group_label.clone()))
                                    .unwrap_or((80, "Local".to_string()))
                            };
                            by.entry(key).or_default().push(m.name.clone());
                        }
                        by.into_iter().map(|((_, label), names)| (label, names)).collect::<Vec<_>>()
                    });
                    view! {
                        <div class="connect-bases">
                            <div class="mini-head">"Base URLs · " {hint}</div>
                            <For each=move || bases.clone() key=|b| b.url.clone() let:b>
                                <div class="copy-line">
                                    <span class="mono-sm">{format!("{}/v1", b.url)}</span>
                                    <span class="dim">{format!(" ({})", b.label)}</span>
                                    <CopyBtn text=format!("{}/v1", b.url)/>
                                </div>
                            </For>
                        </div>
                        <div class="auto-grid connect-groups">
                            <For
                                each=move || groups.get()
                                key=|(label, names)| (label.clone(), names.len())
                                let:g
                            >
                                <div class="connect-group">
                                    <div class="mini-head">
                                        {g.0.clone()}
                                        <span class="count">{grouped(g.1.len() as u64)}</span>
                                    </div>
                                    {g
                                        .1
                                        .iter()
                                        .map(|name| {
                                            view! {
                                                <div class="copy-line" title=name.clone()>
                                                    <i
                                                        class="swatch"
                                                        style=format!("--hue:{}", hue_for(name))
                                                    ></i>
                                                    <span class="mono-sm cg-name">{name.clone()}</span>
                                                    <CopyBtn text=name.clone()/>
                                                </div>
                                            }
                                        })
                                        .collect_view()}
                                </div>
                            </For>
                            <Show when={
                                let has = !prefixes.is_empty();
                                move || has
                            }>
                                <div class="connect-group">
                                    <div class="mini-head">
                                        "Passthrough catalogs"
                                        <span class="count">{grouped(prefixes.len() as u64)}</span>
                                    </div>
                                    {prefixes
                                        .iter()
                                        .map(|p| {
                                            view! {
                                                <div class="copy-line">
                                                    <span class="type-badge" title="passthrough catalog">
                                                        {format!("{p}/…")}
                                                    </span>
                                                    <a class="dim" href="/models/catalog">
                                                        "browse"
                                                    </a>
                                                </div>
                                            }
                                        })
                                        .collect_view()}
                                </div>
                            </Show>
                        </div>
                        <Snippets base=base model=model auth_enabled=auth_enabled/>
                    }
                        .into_any()
                }
            }}
        </div>
    }
}

/// Collapsible copy-paste block: the three ways to point a client at the
/// gateway (raw curl, OpenAI SDK, Claude Code env). Ported from the old
/// dashboard's `<details>snippets</details>`, with a copy button per snippet.
#[component]
fn Snippets(base: String, model: String, auth_enabled: bool) -> impl IntoView {
    // With auth off the gateway ignores the key but clients still insist on
    // sending one — same convention the panel states above.
    let key = if auth_enabled {
        "<client key>"
    } else {
        "any-value"
    };
    let curl = format!(
        "curl {base}/v1/chat/completions \\\n  \
         -H 'Authorization: Bearer {key}' -H 'Content-Type: application/json' \\\n  \
         -d '{{\"model\":\"{model}\",\"messages\":[{{\"role\":\"user\",\"content\":\"hi\"}}]}}'"
    );
    let sdk = format!(
        "from openai import OpenAI\n\
         client = OpenAI(base_url=\"{base}/v1\", api_key=\"{key}\")"
    );
    let claude = format!("export ANTHROPIC_BASE_URL={base}\nexport ANTHROPIC_API_KEY={key}");
    view! {
        <details class="snippets">
            <summary>"Snippets"</summary>
            <div class="dim mini-note">
                {if auth_enabled {
                    view! { "Bearer token: a client key from " <a href="/usage/keys">"Usage → Keys"</a> "." }
                        .into_any()
                } else {
                    "Auth is off — any key value works, clients just need one.".into_any()
                }}
            </div>
            <Snippet label="curl" code=curl/>
            <Snippet label="OpenAI SDK" code=sdk/>
            <Snippet label="Claude Code via the gateway" code=claude/>
        </details>
    }
}

#[component]
fn Snippet(label: &'static str, code: String) -> impl IntoView {
    view! {
        <div class="snippet">
            <div class="snippet-head">
                <span class="preview-lang">{label}</span>
                <CopyBtn text=code.clone() title="Copy snippet"/>
            </div>
            <pre class="preset">{code}</pre>
        </div>
    }
}

#[component]
fn FeedRow(r: RequestRow) -> impl IntoView {
    let t = log_time(&r.ts);
    let ok = r.status < 400;
    let tokens = match (r.prompt_tokens, r.completion_tokens) {
        (Some(p), Some(c)) => format!(
            "{} + {}",
            grouped(p.max(0) as u64),
            grouped(c.max(0) as u64)
        ),
        (Some(p), None) => grouped(p.max(0) as u64),
        _ => "—".into(),
    };
    // The server stores `?` for a request that named no model.
    let no_model = r.ingress_proto != "mcp" && matches!(r.requested_alias.trim(), "" | "?");
    let name = if r.ingress_proto == "mcp" {
        r.mcp_tool
            .clone()
            .unwrap_or_else(|| r.requested_alias.clone())
    } else if no_model {
        "No model".to_string()
    } else {
        r.requested_alias.clone()
    };
    let hue = hue_for(&name);
    // Upstream and TTFB fold away on a narrow feed: the row's tooltip keeps
    // them, the name's too (its own title would shadow the row's).
    let mut tip = t.utc.clone();
    if let Some(u) = r.upstream_name.as_deref().filter(|u| !u.is_empty()) {
        tip.push_str(&format!(" · {u}"));
    }
    if let Some(v) = r.ttfb_ms {
        tip.push_str(&format!(" · TTFB {} ms", grouped(v.max(0) as u64)));
    }
    if let Some(m) = r.error_msg.as_deref() {
        tip.push_str(&format!(" · {m}"));
    }
    let name_tip = format!("{name}\n{tip}");
    view! {
        <tr title=tip>
            <td class="dim mono-sm">{t.time}</td>
            // A failed request has the red dot, as Traffic's list marks it.
            <td class="clip" title=name_tip>
                {(!ok).then(|| view! { <StateDot dot=Dot::Error/> })}
                {(!no_model).then(|| view! { <i class="swatch" style=format!("--hue:{hue}")></i> })}
                <span class="mono-sm" class:dim=no_model>{name.clone()}</span>
            </td>
            <td class="dim col-p3">{r.upstream_name.clone().unwrap_or_default()}</td>
            <td>
                <span class=if ok { "status-ok" } else { "status-err" }>{r.status}</span>
                {r.streamed
                    .then(|| {
                        view! {
                            <span class="stream-mark" title="Streamed">
                                <Icon ico=Ico::Stream class="stream-ico"/>
                            </span>
                        }
                    })}
            </td>
            <td class="num col-p2">{r.ttfb_ms.map(|v| format!("{} ms", grouped(v.max(0) as u64))).unwrap_or_default()}</td>
            <td class="num">{r.total_ms.map(|v| format!("{} ms", grouped(v.max(0) as u64))).unwrap_or_default()}</td>
            <td class="num">{tokens}</td>
        </tr>
    }
}
