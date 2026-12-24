//! Downloads — every tracked Hugging Face file, with live progress off the
//! shared jobs feed (§9c), update tracking (ETag drift → one-click
//! re-download), and the recovery path for wizard downloads that finished
//! after the window closed ("Plan & create").
//!
//! The files are boxed groups of rows (modern-sample.html): what is moving
//! (a bar under its name, Stop at its end) and what wants a hand (failed,
//! changed on Hugging Face, gone from the disk; Retry, Update, Download
//! again) first, then each repo's downloaded files, folded from its heading,
//! and the single-file repos together.
//!
//! The rows are the durable `hf_models` records; the bytes moving through
//! them are `hf_download` jobs on the `/api/events` `jobs` frame, so the list
//! is only re-fetched when a transfer starts or ends. What each file *is* and
//! who uses it comes from two other reads: the configured models (what a row
//! names as its weights, projector or drafter) and the models dirs' listings
//! (`/api/gguf-files`: size, users, the filename's role guess, and whether
//! the file is still on disk at all).

use std::collections::{BTreeMap, HashMap};

use leptos::prelude::*;
use leptos::task::spawn_local;
use lmgw_api_types::{
    DownloadRow, DownloadsView, GgufFile, GgufFiles, HfUpdatesChecked, JobRow, MessageAck,
    ModelsFull, PlanResult,
};
use serde_json::json;

mod name_breaks;
mod revision;

use super::wizard::{self, file_role, Planned};
use crate::catalog::use_model_catalog;
use crate::fmt::{fmt_bytes, grouped};
use crate::widgets::{
    filter_words, use_toasts, ConfirmDelete, Facet, FacetSet, FilterBar, Ico, Icon, LoadError,
    Loading, MenuItem, PageFrame, RowMenu, Toasts,
};

/// The four container targets, in the order the page lists them.
const TARGETS: [&str; 4] = ["chat", "aux", "audio", "image"];

/// What a row's `hf_set` press is called in its toast.
fn action_word(action: &str) -> &'static str {
    match action {
        "cancel" => "Cancelling the download",
        "retry" | "resume" => "Resuming the download",
        "redownload" => "Downloading again",
        "delete" => "Deleting the file",
        _ => "The download action",
    }
}

/// A state word that stands alone starts upper case ("Downloading").
fn upper_first(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

/// A target's class, as a sentence names it.
fn target_label(t: &str) -> &str {
    match t {
        "aux" => "embedding",
        other => other,
    }
}

/// "chat", "chat and audio", "chat, audio and image".
fn and_list(items: &[&str]) -> String {
    match items {
        [] => String::new(),
        [one] => (*one).to_string(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// Jobs feed key of the transfer for one tracked download row.
fn job_key(id: i64) -> String {
    format!("hf:{id}")
}

fn urlenc(s: &str) -> String {
    js_sys::encode_uri_component(s).into()
}

/// "644.2 MiB" back to bytes, for a file the listing no longer has; `None`
/// when the size was never known.
fn parse_size(s: &str) -> Option<u64> {
    let (num, unit) = s.trim().split_once(' ')?;
    let n: f64 = num.parse().ok()?;
    let mult = match unit {
        "B" => 1.0,
        "KiB" => 1024.0,
        "MiB" => 1024.0 * 1024.0,
        "GiB" => 1024.0 * 1024.0 * 1024.0,
        "TiB" => 1024.0_f64.powi(4),
        _ => return None,
    };
    Some((n * mult) as u64)
}

/// The server's filename guess, for a file its listing does not have (it is
/// gone from disk): the same ladder `classify_repo_file` climbs.
fn name_guess(path: &str) -> &'static str {
    let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    if !name.ends_with(".gguf") {
        return "other";
    }
    if name.contains("mmproj") {
        return "mmproj";
    }
    // `mtp` only as a prefix: `…-NEO-MTP-IQ4_XS` is a full model with its own
    // MTP layers. Plain `eagle` is also a model family.
    let prefix = ["mtp-", "mtp_"];
    let anywhere = ["dflash", "dspark", "draft", "eagle3", "eagle-3"];
    if prefix.iter().any(|m| name.starts_with(m)) || anywhere.iter().any(|m| name.contains(m)) {
        return "drafter";
    }
    "weights"
}

/// A target's own primary role: what it downloads on its own rather than as
/// a companion. Every image file is picked deliberately.
fn is_primary(target: &str, role: &str) -> bool {
    target == "image" || role == "weights"
}

/// The targets whose finished weights "Plan & create" turns into a row, as
/// the wizard does: a chat file, and an aux file planned with `target=aux`
/// (its kind and five fields read from its header). Audio and image rows
/// need details one file does not carry.
fn planable_target(target: &str) -> bool {
    matches!(target, "chat" | "aux")
}

/// One tracked file, with what the page knows about it, flattened for its
/// row.
#[derive(Clone, PartialEq, Eq, Hash)]
struct FileItem {
    id: i64,
    repo: String,
    file: String,
    /// `repo/file`: the path under the target's models dir.
    rel: String,
    target: String,
    status: String,
    error: Option<String>,
    size: String,
    size_bytes: Option<u64>,
    /// What it is: the role a configured model gives it, else the
    /// filename's guess.
    role: String,
    /// The role came from a model that uses it, not from the filename.
    role_known: bool,
    used_by: Vec<String>,
    /// `None` when the target's listing did not load: nothing is claimed.
    on_disk: Option<bool>,
    /// A finished chat or aux weights file no model serves yet
    /// ([`planable_target`]).
    planable: bool,
    companion: bool,
    /// The revision it was asked at and the commit it came from: the short
    /// text beside the name, the sentence for its title
    /// ([`revision::revision_note`]).
    revision: (String, String),
    /// What a transfer that isn't running left in its `.part` for the next
    /// one (find-a-model design D135).
    kept_bytes: Option<u64>,
}

impl FileItem {
    fn matches(&self, words: &[String]) -> bool {
        if words.is_empty() {
            return true;
        }
        let hay = format!(
            "{} {} {} {}",
            self.rel,
            self.role,
            self.target,
            self.used_by.join(" ")
        )
        .to_lowercase();
        words.iter().all(|w| hay.contains(w.as_str()))
    }

    fn section(&self, running: bool) -> Section {
        // A row claiming to transfer with no job behind it (cut off, or
        // paused) needs a Resume: it is under Needs attention, as the failed
        // facet counts it.
        if running {
            Section::Moving
        } else if self.in_flight()
            || matches!(self.status.as_str(), "failed" | "update_available")
            || self.on_disk == Some(false)
        {
            Section::Attention
        } else {
            Section::Done
        }
    }

    fn in_flight(&self) -> bool {
        matches!(self.status.as_str(), "queued" | "downloading")
    }

    fn facet(&self, f: &str, running: bool) -> bool {
        match f {
            "" => true,
            "downloading" => running || self.in_flight(),
            "failed" => self.status == "failed" || (self.in_flight() && !running),
            "updates" => self.status == "update_available",
            "unused" => self.used_by.is_empty() && self.on_disk != Some(false),
            "missing" => self.on_disk == Some(false),
            t => self.target == t,
        }
    }
}

/// Which configured model uses a path, and as what.
fn uses_of(m: &ModelsFull) -> HashMap<String, (String, Vec<String>)> {
    let mut out: HashMap<String, (String, Vec<String>)> = HashMap::new();
    let mut add = |path: &str, role: &str, who: &str| {
        if path.is_empty() {
            return;
        }
        let e = out
            .entry(path.to_string())
            .or_insert_with(|| (role.to_string(), Vec::new()));
        e.1.push(who.to_string());
    };
    for v in &m.local {
        let l = &v.model;
        add(&l.gguf_path, "weights", &l.model_id);
        if let Some(p) = &l.params.mmproj_path {
            add(p, "mmproj", &l.model_id);
        }
        if let Some(p) = &l.params.draft_gguf_path {
            add(p, "drafter", &l.model_id);
        }
    }
    for v in &m.aux {
        add(&v.model.gguf_path, "weights", &v.model.model_id);
        if let Some(p) = &v.model.mmproj_path {
            add(p, "mmproj", &v.model.model_id);
        }
    }
    for v in &m.image {
        for (role, p) in &v.model.files {
            if let Some(p) = p.as_str() {
                add(p, role, &v.model.model_id);
            }
        }
    }
    out
}

/// Where a file stands, which is the group it is listed in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Section {
    /// Transferring, or waiting to go on (paused, cut off).
    Moving,
    /// Failed, changed on Hugging Face, or gone from the disk.
    Attention,
    Done,
}

/// What a group of the page is.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Kind {
    Moving,
    Attention,
    /// One repo's downloaded files.
    Repo,
    /// The downloaded files of every repo with one file.
    Singles,
}

/// One repo's files, in list order: what it downloads on its own first,
/// then the companions hanging off it. Or, `singles`, every repo that has
/// one file: a band of its own over each of those was two rows per file,
/// and a file row out of any band would read as the band above's (review
/// ux:U-19). Those rows name their repo instead.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Group {
    kind: Kind,
    repo: String,
    singles: bool,
    files: Vec<FileItem>,
    /// Before the filter.
    total: usize,
    bytes: u64,
    users: Vec<String>,
}

/// The page's reads, refetched into place: a status change updates rows,
/// it never rebuilds the page under the owner's scroll position.
#[derive(Clone, Copy)]
struct DlData {
    rows: RwSignal<Option<Vec<DownloadRow>>>,
    error: RwSignal<Option<String>>,
    models: RwSignal<Option<ModelsFull>>,
    /// Per target: the models dir's listing, or why it did not load.
    disk: RwSignal<HashMap<&'static str, Result<Vec<GgufFile>, String>>>,
    generation: StoredValue<u64>,
}

impl DlData {
    fn new() -> Self {
        let d = Self {
            rows: RwSignal::new(None),
            error: RwSignal::new(None),
            models: RwSignal::new(None),
            disk: RwSignal::new(HashMap::new()),
            generation: StoredValue::new(0),
        };
        d.load();
        d
    }

    fn load(&self) {
        let this = *self;
        // Called from an op's continuation too, which can land after the
        // page is gone: then there is nothing to load into.
        let Some(gen) = this.generation.try_get_value().map(|g| g + 1) else {
            return;
        };
        this.generation.set_value(gen);
        let current = move || this.generation.try_get_value() == Some(gen);
        spawn_local(async move {
            let res = crate::api::get::<DownloadsView>("/api/hf/downloads").await;
            if !current() {
                return;
            }
            match res {
                Ok(v) => {
                    this.rows.set(Some(v.downloads));
                    this.error.set(None);
                }
                Err(e) => this.error.set(Some(e.to_string())),
            }
        });
        spawn_local(async move {
            if let Ok(m) = crate::api::get::<ModelsFull>("/api/models/full").await {
                if current() {
                    this.models.set(Some(m));
                }
            }
        });
        for t in TARGETS {
            spawn_local(async move {
                let res = crate::api::get::<GgufFiles>(format!("/api/gguf-files?target={t}")).await;
                if current() {
                    this.disk.update(|d| {
                        d.insert(t, res.map(|g| g.files).map_err(|e| e.to_string()));
                    });
                }
            });
        }
    }
}

#[component]
pub fn Downloads() -> impl IntoView {
    let toasts = use_toasts();
    let catalog = use_model_catalog();
    let data = DlData::new();
    let confirm = RwSignal::new(None::<FileItem>);
    // Back after an outage: everything is read again.
    let reconnect = crate::live::use_reconnect();
    Effect::new(move |prev: Option<u64>| {
        let n = reconnect.get();
        if prev.is_some() {
            data.load();
        }
        n
    });

    // Re-fetch the durable rows when a transfer starts or ends; the bytes in
    // between arrive on the feed, so there is nothing to poll for.
    let live = crate::live::use_live();
    let job_ids = Memo::new(move |_| {
        let mut ids: Vec<i64> = live
            .jobs
            .get()
            .unwrap_or_default()
            .iter()
            .filter(|j| j.kind == "hf_download")
            .map(|j| j.id)
            .collect();
        ids.sort_unstable();
        ids
    });
    Effect::new(move |prev: Option<Vec<i64>>| {
        let now = job_ids.get();
        if prev.is_some_and(|p| p != now) {
            data.load();
        }
        now
    });
    // Rows with a transfer running right now, by download id.
    let running = Memo::new(move |_| {
        live.jobs.with(|j| {
            j.as_deref()
                .unwrap_or_default()
                .iter()
                .filter_map(|j| j.key.as_deref()?.strip_prefix("hf:")?.parse::<i64>().ok())
                .collect::<Vec<_>>()
        })
    });

    let items = Memo::new(move |_| {
        let Some(rows) = data.rows.get() else {
            return Vec::new();
        };
        let uses = data
            .models
            .with(|m| m.as_ref().map(uses_of).unwrap_or_default());
        let served = |rel: &str| uses.get(rel).is_some_and(|(r, _)| r != "other");
        data.disk.with(|disk| {
            rows.into_iter()
                .map(|d| {
                    let rel = format!("{}/{}", d.repo, d.file);
                    let listing = disk.get(d.target.as_str());
                    let listed = listing
                        .and_then(|l| l.as_ref().ok())
                        .and_then(|l| l.iter().find(|f| f.path == rel));
                    let on_disk = match listing {
                        Some(Ok(_)) => Some(listed.is_some()),
                        _ => None,
                    };
                    let (role, role_known) = match uses.get(&rel) {
                        Some((r, _)) => (r.clone(), true),
                        None => {
                            let guess =
                                listed.map_or_else(|| name_guess(&rel), |f| f.role_guess.as_str());
                            (file_role(&rel, guess).to_string(), false)
                        }
                    };
                    let used_by = listed
                        .map(|f| f.used_by.clone())
                        .filter(|u| !u.is_empty())
                        .or_else(|| uses.get(&rel).map(|(_, who)| who.clone()))
                        .unwrap_or_default();
                    let planable = planable_target(&d.target)
                        && d.status == "done"
                        && rel.to_lowercase().ends_with(".gguf")
                        && role == "weights"
                        && !served(&rel)
                        && on_disk != Some(false);
                    let revision = revision::revision_note(&d);
                    FileItem {
                        revision,
                        kept_bytes: d.kept_bytes,
                        id: d.id,
                        size_bytes: listed
                            .map(|f| f.size_bytes)
                            .or_else(|| d.size.as_deref().and_then(parse_size)),
                        size: d.size.clone().unwrap_or_default(),
                        companion: !is_primary(&d.target, &role),
                        repo: d.repo,
                        file: d.file,
                        target: d.target,
                        status: d.status,
                        error: d.error,
                        role,
                        role_known,
                        used_by,
                        on_disk,
                        planable,
                        rel,
                    }
                })
                .collect::<Vec<_>>()
        })
    });

    let query = crate::url_state::use_query_signal("q");
    let facet = crate::url_state::use_query_signal("show");
    let narrowed = Signal::derive(move || {
        !query.with(|q| q.trim().is_empty()) || !facet.with(String::is_empty)
    });

    let groups = Memo::new(move |_| {
        let words = filter_words(&query.get());
        let f = facet.get();
        let run = running.get();
        let mut by_repo: BTreeMap<String, (Vec<FileItem>, usize)> = BTreeMap::new();
        // What is moving, and what wants a hand, lead; what sits on the disk
        // follows, by its repo.
        let (mut moving, mut moving_total) = (Vec::new(), 0);
        let (mut attention, mut attention_total) = (Vec::new(), 0);
        items.with(|all| {
            for it in all {
                let shown = it.matches(&words) && it.facet(&f, run.contains(&it.id));
                let (list, total) = match it.section(run.contains(&it.id)) {
                    Section::Moving => (&mut moving, &mut moving_total),
                    Section::Attention => (&mut attention, &mut attention_total),
                    Section::Done => {
                        let e = by_repo
                            .entry(it.repo.clone())
                            .or_insert_with(|| (Vec::new(), 0));
                        e.1 += 1;
                        if shown {
                            e.0.push(it.clone());
                        }
                        continue;
                    }
                };
                *total += 1;
                if shown {
                    list.push(it.clone());
                }
            }
        });
        let group = |kind: Kind, repo: String, mut files: Vec<FileItem>, total: usize| {
            let singles = kind != Kind::Repo;
            files.sort_by(|a, b| {
                let key = |f: &FileItem| {
                    (
                        singles.then(|| f.repo.to_lowercase()),
                        f.companion,
                        f.role.clone(),
                        f.file.clone(),
                    )
                };
                key(a).cmp(&key(b))
            });
            let bytes = files.iter().filter_map(|f| f.size_bytes).sum();
            let mut users: Vec<String> = files.iter().flat_map(|f| f.used_by.clone()).collect();
            users.sort();
            users.dedup();
            Group {
                kind,
                repo,
                singles,
                files,
                total,
                bytes,
                users,
            }
        };
        let (mut singles, mut singles_total) = (Vec::new(), 0);
        let mut out: Vec<Group> = Vec::new();
        if !moving.is_empty() {
            out.push(group(Kind::Moving, String::new(), moving, moving_total));
        }
        if !attention.is_empty() {
            out.push(group(
                Kind::Attention,
                String::new(),
                attention,
                attention_total,
            ));
        }
        // A repo is a single-file one by all its files, wherever they are
        // listed: its downloaded projector beside weights still in flight
        // stays under the repo's own heading.
        let per_repo: HashMap<String, usize> = items.with(|all| {
            let mut m = HashMap::new();
            for it in all {
                *m.entry(it.repo.clone()).or_default() += 1;
            }
            m
        });
        let mut repos: Vec<Group> = Vec::new();
        for (repo, (files, total)) in by_repo {
            if per_repo.get(&repo).copied().unwrap_or(total) == 1 {
                singles_total += 1;
                singles.extend(files);
            } else if !files.is_empty() {
                repos.push(group(Kind::Repo, repo, files, total));
            }
        }
        repos.sort_by_key(|g| g.repo.to_lowercase());
        out.extend(repos);
        if !singles.is_empty() {
            out.push(group(Kind::Singles, String::new(), singles, singles_total));
        }
        out
    });
    let shown =
        Signal::derive(move || groups.with(|g| g.iter().map(|g| g.files.len()).sum::<usize>()));
    let total = Signal::derive(move || items.with(Vec::len));

    let facets = Signal::derive(move || {
        let run = running.get();
        let active = facet.get();
        items.with(|all| {
            let count = |id: &str| {
                all.iter()
                    .filter(|i| i.facet(id, run.contains(&i.id)))
                    .count()
            };
            [
                ("chat", "Chat"),
                // The short name: the filter row has no room for the class's whole
                // name ("Embeddings, rerank and decisions") at 800 px.
                ("aux", "Embeddings"),
                ("audio", "Audio"),
                ("image", "Image"),
            ]
            .into_iter()
            .chain([
                ("downloading", "Downloading"),
                ("failed", "Failed"),
                ("updates", "Updates"),
                ("unused", "Unused"),
                ("missing", "Missing"),
            ])
            .map(|(id, label)| Facet {
                id: id.into(),
                label: label.into(),
                count: count(id),
            })
            // An empty facet is only noise; the summary line says the
            // zeros. One that is on stays, so it can be seen and cleared.
            .filter(|f| f.count > 0 || f.id == active)
            .collect::<Vec<_>>()
        })
    });

    // The downloads for the graphics card (machine-check design §5, D41):
    // the header counts them with the files, as the sidebar does.
    let pulling = Memo::new(move |_| {
        live.jobs
            .with(|j| crate::gpu_download::pull_count(j.as_deref().unwrap_or_default()))
    });
    let summary = move || {
        let run = running.get();
        let pulling = pulling.get();
        items.with(|all| {
            if data.rows.with(Option::is_none) {
                return "tracked Hugging Face files".to_string();
            }
            let repos = all
                .iter()
                .map(|i| i.repo.as_str())
                .collect::<std::collections::BTreeSet<_>>()
                .len();
            let bytes: u64 = all
                .iter()
                .filter(|i| i.on_disk != Some(false))
                .filter_map(|i| i.size_bytes)
                .sum();
            let n = |id: &str| {
                all.iter()
                    .filter(|i| i.facet(id, run.contains(&i.id)))
                    .count()
            };
            format!(
                "{} {} from {} {} · {} on disk · {} downloading · {} failed · {} {}",
                grouped(all.len() as u64),
                if all.len() == 1 { "file" } else { "files" },
                grouped(repos as u64),
                if repos == 1 { "repo" } else { "repos" },
                fmt_bytes(bytes),
                n("downloading") + pulling,
                n("failed"),
                n("updates"),
                if n("updates") == 1 {
                    "update"
                } else {
                    "updates"
                },
            )
        })
    };

    let checking = RwSignal::new(false);
    let check_updates = move |_| {
        if checking.get_untracked() {
            return;
        }
        checking.set(true);
        spawn_local(async move {
            let mut found = 0u64;
            let mut errs: Vec<String> = Vec::new();
            for target in TARGETS {
                match crate::api::post::<HfUpdatesChecked, _>(
                    "/api/op/hf_set",
                    &json!({ "action": "check_updates", "target": target }),
                )
                .await
                {
                    Ok(checked) => {
                        found += checked.updates_available;
                        errs.extend(checked.errors);
                    }
                    Err(e) => errs.push(e.to_string()),
                }
            }
            checking.set(false);
            data.load();
            if !errs.is_empty() {
                toasts.err(format!("Update check failed: {}", errs.join("; ")));
            } else if found > 0 {
                toasts.ok(format!(
                    "{} available — re-download to fetch",
                    crate::fmt::count_of(found as usize, "updates")
                ));
            } else {
                toasts.ok("Everything is current");
            }
        });
    };

    let ctx = RowCtx {
        toasts,
        data,
        confirm,
        catalog_refresh: Callback::new(move |()| catalog.refresh()),
    };

    let render_group = move |g: Group| {
        let persist = match g.kind {
            Kind::Singles => Some("open.downloads.singles".to_string()),
            Kind::Repo => Some(format!("open.downloads.repo.{}", g.repo)),
            Kind::Moving | Kind::Attention => None,
        };
        let open = match &persist {
            Some(p) => crate::prefs::persisted_bool(p, true),
            None => RwSignal::new(true),
        };
        let foldable = persist.is_some();
        let count = if g.files.len() == g.total {
            grouped(g.total as u64)
        } else {
            format!("{} of {}", g.files.len(), g.total)
        };
        let meta = match g.kind {
            Kind::Moving => "transferring, or waiting to go on".to_string(),
            Kind::Attention => "failed, changed on Hugging Face, or gone from the disk".to_string(),
            Kind::Singles => format!(
                "{} · one file each, its repo named on the row",
                fmt_bytes(g.bytes)
            ),
            Kind::Repo => {
                let users = if g.users.is_empty() {
                    "unused".to_string()
                } else {
                    format!("used by {}", g.users.join(", "))
                };
                format!("{} · {users}", fmt_bytes(g.bytes))
            }
        };
        let label = match g.kind {
            Kind::Moving => "In progress".to_string(),
            Kind::Attention => "Needs attention".to_string(),
            Kind::Singles => "Single-file repos".to_string(),
            Kind::Repo => g.repo.clone(),
        };
        let singles = g.singles;
        let kind = g.kind;
        let files = StoredValue::new(g.files);
        let meta_title = meta.clone();
        let toggle = move |_| {
            if foldable {
                open.update(|o| *o = !*o);
            }
        };
        view! {
            <section class="pref-group dl-group" class:dl-moving=kind == Kind::Moving class:dl-attn=kind == Kind::Attention>
                <div class="pref-head dl-head">
                    <button
                        type="button"
                        class="dl-fold"
                        class:foldable=foldable
                        disabled=!foldable
                        aria-expanded=move || (open.get() || narrowed.get()).to_string()
                        title=if foldable { "Fold or unfold this repo's files" } else { "" }
                        on:click=toggle
                    >
                        {foldable.then(|| view! { <Icon ico=Ico::Right class="dl-caret"/> })}
                        <h2 class:mono=kind == Kind::Repo title=label.clone()>{label.clone()}</h2>
                        <span class="dl-count">{count}</span>
                    </button>
                </div>
                <p class="pref-desc dl-meta" title=meta_title>{meta}</p>
                <Show when=move || open.get() || narrowed.get()>
                    <div class="boxed dl-box">
                        <For each=move || files.get_value() key=|f| f.clone() let:f>
                            <FileRow f=f ctx=ctx with_repo=singles/>
                        </For>
                    </div>
                </Show>
            </section>
        }
    };
    let check_title = move || {
        if checking.get() {
            "Checking every tracked file against Hugging Face…"
        } else {
            "Check for updates: compare every tracked file with Hugging Face"
        }
    };

    view! {
        <PageFrame
            title="Downloads"
            sub=summary
            class="downloads"
            actions=move || {
                view! {
                    <button
                        type="button"
                        class="icon-btn"
                        title=check_title
                        aria-label=check_title
                        disabled=move || checking.get()
                        on:click=check_updates
                    >
                        <Icon ico=Ico::Refresh/>
                    </button>
                }
            }
            toolbar=move || {
                view! {
                    <FilterBar
                        query=query
                        placeholder="Filter by repo, file, role or model"
                        shown=shown
                        total=total
                        noun="files"
                        facets=FacetSet { items: facets, active: facet }
                        counts_known=Signal::derive(move || data.rows.with(Option::is_some))
                    />
                }
            }
        >
            <div class="detail-flow dl-flow">
                <LoadError
                    what=move || {
                        if data.rows.with(Option::is_some) {
                            "the downloads again (the list shows the last read)"
                        } else {
                            "the downloads"
                        }
                    }
                    error=Signal::derive(move || data.error.get())
                    retry=Callback::new(move |()| data.load())
                />
                // A directory that could not be listed is a consequence when
                // the list itself failed: said only beside a list that loaded,
                // and once for every class whose directory failed.
                {move || {
                    if data.error.with(Option::is_some) || data.rows.with(Option::is_none) {
                        return None;
                    }
                    let failed = data.disk.with(|d| {
                        let mut v: Vec<(&'static str, String)> = d
                            .iter()
                            .filter_map(|(t, r)| r.as_ref().err().map(|e| (*t, e.clone())))
                            .collect();
                        v.sort_by_key(|(t, _)| TARGETS.iter().position(|x| x == t));
                        v
                    });
                    if failed.is_empty() {
                        return None;
                    }
                    let classes =
                        and_list(&failed.iter().map(|(t, _)| target_label(t)).collect::<Vec<_>>());
                    let detail = failed
                        .iter()
                        .map(|(t, e)| format!("{}: {e}", target_label(t)))
                        .collect::<Vec<_>>()
                        .join("\n");
                    let mut errors = failed.iter().map(|(_, e)| e.as_str()).collect::<Vec<_>>();
                    errors.dedup();
                    let why = if errors.len() == 1 {
                        errors[0].to_string()
                    } else {
                        "each says why in this line's tooltip".to_string()
                    };
                    Some(view! {
                        <div class="notice warn" title=detail>
                            {format!(
                                "Could not list the {classes} models {}, so those files show no size, users or on-disk state: {why}",
                                if failed.len() == 1 { "directory" } else { "directories" },
                            )}
                        </div>
                    })
                }}
                // What the models run in, downloading for the graphics card
                // (machine-check design §5, D16): a model download fetches it
                // too, and so does a first start.
                <crate::gpu_download::GpuPulls/>
                <Show when=move || data.rows.with(Option::is_none) && data.error.with(Option::is_none)>
                    <Loading what="the download list" retry=Callback::new(move |()| data.load())/>
                </Show>
                <Show when=move || data.rows.with(|r| r.as_ref().is_some_and(Vec::is_empty))>
                    <div class="dl-empty">
                        "Nothing tracked yet: files added from Hugging Face (Models → Add from Hugging Face) appear here."
                    </div>
                </Show>
                <Show when=move || {
                    data.rows.with(|r| r.as_ref().is_some_and(|r| !r.is_empty()))
                        && groups.with(Vec::is_empty)
                }>
                    <div class="dl-empty">"No file matches the filter."</div>
                </Show>
                <For each=move || groups.get() key=|g| g.clone() let:g>
                    {render_group(g)}
                </For>
            </div>
            <DeleteModal confirm=confirm ctx=ctx/>
        </PageFrame>
    }
}

/// What a row reaches, captured at render: handlers run without an owner to
/// look context up in.
#[derive(Clone, Copy)]
struct RowCtx {
    toasts: Toasts,
    data: DlData,
    confirm: RwSignal<Option<FileItem>>,
    catalog_refresh: Callback<()>,
}

impl RowCtx {
    fn hf_set(self, action: &'static str, f: &FileItem, ok: &'static str) {
        let body = json!({ "action": action, "id": f.id, "target": f.target });
        spawn_local(async move {
            match crate::api::post::<MessageAck, _>("/api/op/hf_set", &body).await {
                Ok(_) => {
                    self.toasts.ok_for(action_word(action), ok);
                    self.data.load();
                }
                Err(e) => self.toasts.err_for(action_word(action), e),
            }
        });
    }
}

/// The live job wins when one is running; otherwise the durable status decides,
/// including the derived *interrupted* state — a row that claims to be
/// transferring with no job behind it is one the last shutdown cut off.
fn status_chip(f: &FileItem, job: Option<&JobRow>) -> AnyView {
    if let Some(j) = job {
        // A resumed transfer reads what it kept before it asks for the rest
        // (find-a-model design D130): its share is of the kept bytes.
        let checking = if j.stage == "checking" {
            "checking "
        } else {
            ""
        };
        let label = j
            .percent
            .map(|p| format!("{checking}{p}%"))
            .unwrap_or_else(|| {
                // No Content-Length: show what it is doing rather than a fake bar.
                if j.stage.is_empty() {
                    "downloading".into()
                } else {
                    j.stage.clone()
                }
            });
        let label = upper_first(&label);
        return view! {
            <span class="chip info"><span class="dot"></span>{label}</span>
        }
        .into_any();
    }
    if f.in_flight() {
        // A row the boot left waiting says why (find-a-model design D122):
        // the connection is metered, and Resume goes on from its `.part`.
        if let Some(why) = f.error.clone().filter(|e| !e.is_empty()) {
            let label = match why.starts_with("Paused: metered connection") {
                true => "Paused: metered connection",
                false => "Paused",
            };
            return view! {
                <span class="chip off" title=why>
                    <span class="dot"></span>
                    {label}
                </span>
            }
            .into_any();
        }
        return view! {
            <span class="chip err" title="No transfer is running for it: the last shutdown cut it off">
                <span class="dot"></span>
                "Interrupted"
            </span>
        }
        .into_any();
    }
    match f.status.as_str() {
        "done" if f.on_disk == Some(false) => view! {
            <span class="chip err" title="Tracked as downloaded, but the file is not in the models directory any more">
                <span class="dot"></span>
                "Missing"
            </span>
        }
        .into_any(),
        "done" => view! { <span class="chip ok"><span class="dot"></span>"Done"</span> }.into_any(),
        "failed" => view! {
            <span class="chip err" title=f.error.clone().unwrap_or_default()>
                <span class="dot"></span>
                "Failed"
            </span>
        }
        .into_any(),
        "update_available" => view! {
            <span class="chip info" title="the file changed on Hugging Face">
                <span class="dot"></span>
                "Update available"
            </span>
        }
        .into_any(),
        other => {
            view! { <span class="chip off"><span class="dot"></span>{upper_first(other)}</span> }
                .into_any()
        }
    }
}

/// The size column: the file's size, or what a transfer that isn't running
/// kept for the next one, in words (D135): "9.2 GiB kept for Retry".
fn size_cell(f: &FileItem) -> AnyView {
    match f.kept_bytes.filter(|_| f.size.is_empty()) {
        Some(kept) => {
            let next = match f.status.as_str() {
                "failed" => "Retry",
                _ => "Resume",
            };
            let title = format!(
                "{} of this file are on the disk already; {next} goes on from there instead of \
                 downloading them again",
                fmt_bytes(kept)
            );
            view! { <span class="dim" title=title>{format!("{} kept for {next}", fmt_bytes(kept))}</span> }
                .into_any()
        }
        None => f.size.clone().into_any(),
    }
}

/// `with_repo`: the row stands for its whole repo (a single-file one), so the
/// file name leads with the repo, dimmed.
#[component]
fn FileRow(f: FileItem, ctx: RowCtx, #[prop(optional)] with_repo: bool) -> impl IntoView {
    let id = f.id;
    // This row's transfer, straight off the shared feed.
    let bus = crate::live::use_live();
    let job = Memo::new(move |_| {
        let key = job_key(id);
        bus.jobs
            .get()
            .unwrap_or_default()
            .into_iter()
            .find(|j| j.key.as_deref() == Some(key.as_str()))
    });
    let running = move || job.with(Option::is_some);
    let item = StoredValue::new(f.clone());

    // The one action the row's state asks for, if any; the rest are in "⋯".
    let redl_label = match f.status.as_str() {
        "update_available" => Some("Update"),
        "failed" => Some("Retry"),
        // Nothing is transferring it and the row says it is: cut off mid-flight.
        "queued" | "downloading" => Some("Resume"),
        _ if f.on_disk == Some(false) => Some("Download again"),
        _ => None,
    };

    let redl_icon = match redl_label {
        Some("Resume") => Ico::Play,
        Some("Download again") => Ico::Download,
        _ => Ico::Refresh,
    };

    let planning = RwSignal::new(false);
    let plan_create = move |_| {
        if planning.get_untracked() {
            return;
        }
        planning.set(true);
        let (rel, target) = item.with_value(|f| (f.rel.clone(), f.target.clone()));
        spawn_local(async move {
            // Planned and created as the wizard does (`super::wizard`): an
            // aux file with target=aux, the header's kind and five fields.
            let plan = match crate::api::get::<PlanResult>(wizard::plan_url(&target, &urlenc(&rel)))
                .await
            {
                Ok(p) => p,
                Err(e) => {
                    planning.set(false);
                    ctx.toasts.err_for("Planning", e);
                    return;
                }
            };
            let body = match wizard::planned(&plan, &rel) {
                Planned::Create(body) => body,
                Planned::AlreadyServed => {
                    planning.set(false);
                    ctx.toasts
                        .ok(format!("a model already serves '{rel}' — nothing created"));
                    ctx.data.load();
                    return;
                }
            };
            let res = wizard::post_create(&target, &body).await;
            planning.set(false);
            match res {
                Ok(_) => {
                    let warn = match plan.warnings.len() {
                        0 => String::new(),
                        n => format!(
                            " ({}: {})",
                            crate::fmt::count_of(n, "planner warnings"),
                            plan.warnings.join("; ")
                        ),
                    };
                    ctx.toasts.ok(format!(
                        "{} created from the planned parameters{warn} — start it from Models \
                         when ready",
                        wizard::created_name(&plan, &target)
                    ));
                    ctx.catalog_refresh.try_run(());
                    ctx.data.load();
                }
                Err(e) => ctx.toasts.err_for("Creating the model", e),
            }
        });
    };

    let primary = move || {
        if running() {
            return Some(
                view! {
                    <button
                        type="button"
                        class="icon-btn"
                        title="Stop this transfer; the entry stays and can be resumed"
                        aria-label="Stop"
                        on:click=move |_| item.with_value(|f| ctx.hf_set("cancel", f, "Cancel requested"))
                    >
                        <Icon ico=Ico::Stop/>
                    </button>
                }
                .into_any(),
            );
        }
        if let Some(label) = redl_label {
            return Some(
                view! {
                    <button
                        type="button"
                        class="icon-btn"
                        title=label
                        aria-label=label
                        on:click=move |_| item.with_value(|f| ctx.hf_set("redownload", f, "Download started"))
                    >
                        <Icon ico=redl_icon/>
                    </button>
                }
                .into_any(),
            );
        }
        None
    };

    // "Plan & create" sits before the state chip, not in the action's slot,
    // so a row that has it keeps the size, the slot and the menu where the
    // other rows have them.
    let plan_btn = move || {
        if running() || redl_label.is_some() {
            return None;
        }
        item.with_value(|f| f.planable).then(|| {
            view! {
                <button
                    class="btn sm"
                    disabled=move || planning.get()
                    title="Read the GGUF metadata and create a configured model from it"
                    on:click=plan_create
                >
                    {move || {
                        if planning.get() {
                            "Planning…"
                        } else {
                            "Plan & create"
                        }
                    }}
                </button>
            }
            .into_any()
        })
    };

    let menu = Signal::derive(move || {
        let busy = running();
        let mut v = Vec::new();
        if redl_label.is_none() && item.with_value(|f| f.status == "done") {
            v.push(
                MenuItem::new("Re-download", move || {
                    item.with_value(|f| ctx.hf_set("redownload", f, "Download started"))
                })
                .disabled(busy)
                .title("Fetch the file again from Hugging Face"),
            );
        }
        // A row that waits with nothing transferring it (paused on a
        // metered connection, or cut off): Cancel ends it as it ends a
        // running one, its kept bytes deleted.
        if !busy && item.with_value(FileItem::in_flight) {
            v.push(
                MenuItem::new("Cancel download", move || {
                    item.with_value(|f| ctx.hf_set("cancel", f, "Download cancelled"))
                })
                .title("Don't go on with it; the bytes kept for Resume are deleted"),
            );
        }
        v.push(
            MenuItem::new("Copy path", move || {
                let rel = item.with_value(|f| f.rel.clone());
                let _ = window().navigator().clipboard().write_text(&rel);
            })
            .title("Its path under the models directory, as a model's file field takes it"),
        );
        v.push(
            MenuItem::new("Delete file…", move || {
                ctx.confirm.set(Some(item.get_value()))
            })
            .disabled(busy)
            .title(if busy {
                "Cancel the transfer first"
            } else {
                "Untrack it and delete the file from disk"
            }),
        );
        v
    });

    let chip = move || item.with_value(|f| status_chip(f, job.get().as_ref()));
    let users = match f.used_by.as_slice() {
        [] => None,
        [one] => Some(one.clone()),
        [first, rest @ ..] => Some(format!("{first} +{}", rest.len())),
    };
    let users_title = f.used_by.join(", ");
    let role_title = if f.role_known {
        "what the model that uses it names it as"
    } else {
        "guessed from the filename"
    };
    let name = f.rel.rsplit('/').next().unwrap_or(&f.rel).to_string();
    let menu_name = name.clone();
    let sub = f.file.strip_suffix(&name).unwrap_or("").to_string();
    let sub = if with_repo {
        format!("{}/{sub}", f.repo)
    } else {
        sub
    };
    // The users column is the first to go on a narrow table; the name's
    // tooltip keeps them.
    let file_title = if f.used_by.is_empty() {
        format!("{}\nused by no model", f.rel)
    } else {
        format!("{}\nused by {}", f.rel, f.used_by.join(", "))
    };
    let file_title = if with_repo {
        format!("{}\n{file_title}", f.repo)
    } else {
        file_title
    };
    let (rev_short, rev_long) = f.revision.clone();
    let file_title = match rev_long.is_empty() {
        true => file_title,
        false => format!("{file_title}\n{rev_long}"),
    };
    // The bar: the job's share, or a segment travelling while the total
    // is not known.
    let bar = move || {
        job.get().map(|j| {
            let known = j.percent.is_some();
            let width = j.percent.unwrap_or(0).min(100);
            let words = match j.total {
                Some(t) if t > 0 => format!("{} of {}", fmt_bytes(j.done), fmt_bytes(t)),
                _ if j.done > 0 => format!("{} so far", fmt_bytes(j.done)),
                _ => String::new(),
            };
            view! {
                <div class="dl-bar">
                    <div class="progress" class:indeterminate=!known>
                        <i style=known.then(|| format!("width:{width}%"))></i>
                    </div>
                    <span class="dl-bytes">{words}</span>
                </div>
            }
        })
    };
    let role = f.role.clone();
    let target = f.target.clone();
    let users_line = users.unwrap_or_else(|| "Unused".to_string());
    view! {
        <div class="prow dl-row" class:companion=f.companion>
            <div class="prow-text">
                <span class="prow-title dl-name" title=file_title>
                    {(!sub.is_empty())
                        .then(|| view! { <span class="pfx">{name_breaks::breakable(&sub)}</span> })}
                    {name_breaks::breakable(&name)}
                    {(!rev_short.is_empty()).then(|| view! { <span class="dim">" " {rev_short}</span> })}
                </span>
                <span class="prow-sub dl-sub">
                    <span class="type-badge" title=role_title>{role}</span>
                    <span>{target}</span>
                    <span class="dl-users" title=users_title>{users_line}</span>
                </span>
                {bar}
            </div>
            <div class="prow-end dl-end">
                {plan_btn}
                {chip}
                <span class="dl-size">{size_cell(&f)}</span>
                // A row with no icon action keeps its width, so the sizes end on one line.
                {move || {
                    primary()
                        .or_else(|| {
                            Some(view! { <span class="icon-btn-slot" aria-hidden="true"></span> }.into_any())
                        })
                }}
                <RowMenu items=menu for_name=menu_name/>
            </div>
        </div>
    }
}

/// The one delete question for the page: untracking removes the file from
/// disk, and a file a model still uses leaves that model unable to start.
/// The dialog stays open, its button busy, until the answer: a failure is
/// said in it.
#[component]
fn DeleteModal(confirm: RwSignal<Option<FileItem>>, ctx: RowCtx) -> impl IntoView {
    let open = RwSignal::new(false);
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    // The file asked about; kept while the dialog closes.
    let asked = RwSignal::new(None::<FileItem>);
    Effect::new(move |_| {
        let want = confirm.get();
        if let Some(f) = &want {
            asked.set(Some(f.clone()));
        }
        if open.get_untracked() != want.is_some() {
            open.set(want.is_some());
        }
    });
    Effect::new(move |_| {
        if !open.get() && confirm.with_untracked(Option::is_some) {
            confirm.set(None);
        }
    });
    let name = Signal::derive(move || {
        asked
            .with(|f| f.as_ref().map(|f| f.rel.clone()))
            .unwrap_or_default()
    });
    let consequence = Signal::derive(move || {
        asked.with(|f| {
            let Some(f) = f else { return String::new() };
            let mut text = "It is untracked and removed from disk.".to_string();
            if !f.used_by.is_empty() {
                text.push_str(&format!(
                    " Used by {}: it will not start until the file is back.",
                    f.used_by.join(", ")
                ));
            }
            text
        })
    });
    let delete = Callback::new(move |()| {
        let Some(f) = asked.get_untracked() else {
            return;
        };
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        let body = json!({ "action": "delete", "id": f.id, "target": f.target });
        spawn_local(async move {
            let res = crate::api::post::<MessageAck, _>("/api/op/hf_set", &body).await;
            busy.try_set(false);
            match res {
                Ok(_) => {
                    open.try_set(false);
                    ctx.toasts
                        .ok_for(action_word("delete"), "Untracked and removed from disk");
                    ctx.data.load();
                }
                Err(e) => {
                    error.try_set(Some(crate::widgets::err_line(action_word("delete"), e)));
                }
            }
        });
    });
    view! {
        <ConfirmDelete
            open=open
            kind="downloaded file"
            name=name
            consequence=consequence
            busy=busy
            error=error
            on_confirm=delete
        />
    }
}

#[cfg(test)]
mod tests {
    use super::{fmt_bytes, name_guess, parse_size, planable_target};

    #[test]
    fn sizes_round_trip_through_their_label() {
        assert_eq!(parse_size("644.2 MiB"), Some(675_492_659));
        assert_eq!(
            parse_size("15.9 GiB").map(fmt_bytes).as_deref(),
            Some("15.9 GiB")
        );
        assert_eq!(parse_size(""), None);
        assert_eq!(fmt_bytes(512), "512 B");
    }

    /// "Plan & create" finishes what the wizard would have: chat and aux.
    #[test]
    fn chat_and_aux_weights_are_planable() {
        assert!(planable_target("chat"));
        assert!(planable_target("aux"));
        assert!(!planable_target("audio"));
        assert!(!planable_target("image"));
    }

    #[test]
    fn a_missing_file_is_guessed_like_the_server_does() {
        assert_eq!(name_guess("r/mtp-gemma-4-26B-A4B-it.gguf"), "drafter");
        assert_eq!(name_guess("r/mmproj-BF16.gguf"), "mmproj");
        assert_eq!(name_guess("r/model-Q4_K_M.gguf"), "weights");
        assert_eq!(
            name_guess("r/Qwen3.6-27B-NEO-MAX-NEO-MTP-IQ4_XS.gguf"),
            "weights"
        );
        assert_eq!(name_guess("r/vae/ae.safetensors"), "other");
    }
}
