//! Hugging Face — the intended way to get a model onto this box

use lmgw_api_types as dto;

use crate::hf;
use crate::jobs::{self, JobKind};
use crate::state::SharedState;
use crate::store::{self};

/// What a file in a GGUF repo is *for*.
///
/// A repo like `unsloth/Muse-Glimmer-30B-GGUF` ships three GGUFs that look
/// alike and are configured completely differently: the weights, a vision
/// projector, and a speculative drafter. Naming them is the difference between
/// a caller seeing three opaque paths and seeing a model it can serve.
///
/// Classification is by filename because the hub's tree API gives us nothing
/// else without downloading; [`crate::modelinfo::model_inspect`] re-derives it
/// authoritatively from GGUF metadata once a file is local.
///
/// `target` decides *which* vocabulary of roles is used, and the image one is
/// a separate function ([`classify_image_file`]) rather than three more arms:
/// the chat kinds (`weights` / `mmproj` / `drafter` / `imatrix`) describe one llama.cpp
/// repo, the image kinds (`diffusion` / `vae` / `text_encoder` / …) describe a
/// role inside a pipeline, and nothing sensible comes of running one set over
/// the other's files. A chat repo is never re-classified.
pub(crate) fn classify_repo_file(path: &str, target: &str) -> &'static str {
    if target == "image" {
        return classify_image_file(path, None);
    }
    let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    if !name.ends_with(".gguf") {
        return "other";
    }
    if name.starts_with("mmproj") || name.contains("mmproj") {
        return "mmproj";
    }
    // An importance matrix (`imatrix*.gguf`, `<model>.imatrix.gguf`): the
    // data a quantizer reads, which no server loads. The word elsewhere in
    // a name is an uploader's note on weights quantized with one
    // (`…-IQ4_XS-imatrix.gguf`), which are weights.
    if name.starts_with("imatrix") || name.ends_with(".imatrix.gguf") {
        return "imatrix";
    }
    // Only markers that cannot be part of a full model's name count anywhere
    // in it. `mtp` counts as a *prefix* only: a drafter is named for the head
    // it is (`mtp-gemma-4-…`), while `…-NEO-MTP-IQ4_XS` is a full model that
    // carries its own MTP layers. Plain `eagle` does not count at all — Eagle
    // is also a model family (RWKV's Eagle 7B); the drafter method is EAGLE-3.
    // Filing full models as drafters hid them from Wiring's "wire up" and had
    // `hf_add` pull every sibling quant along as a "companion".
    let prefix = ["mtp-", "mtp_"];
    let anywhere = ["dflash", "dspark", "draft", "eagle3", "eagle-3"];
    if prefix.iter().any(|m| name.starts_with(m)) || anywhere.iter().any(|m| name.contains(m)) {
        return "drafter";
    }
    "weights"
}

/// What a file in an image repo (or in the image models dir) is *for*:
/// `diffusion`, `checkpoint`, `vae`, `text_encoder`, `lora`, `upscaler`,
/// `other` — the `files` role it would most likely be filled into.
///
/// **These are heuristics and are labelled as such everywhere they surface**
/// (`role` on `lmgw__hf_repo`, `role_guess` on `lmgw__gguf_files`), because
/// nothing but the filename is available: a `.safetensors` has no header lmgw
/// reads, the hub's tree API returns names and sizes, and the same tensor set
/// ships under a dozen naming conventions. The editor lets the owner override
/// every one of them, and a wrong guess costs a pre-filled field, never a
/// stored value.
///
/// The ladder, strongest evidence first:
///
/// 1. **The directory** — `split_files/vae/`, `text_encoders/`,
///    `diffusion_models/`, `loras/`. Comfy-Org's layout says the role outright
///    and no filename rule beats it.
/// 2. **Unambiguous filename markers** — `clip_l`, `t5xxl`, `esrgan`, `_vae`.
/// 3. **The family name**, which is where `qwen` / `mistral` / `llm` have to
///    be resolved: they are the text-encoder markers §7 names, but
///    `Qwen_Image-Q4_K_M.gguf` is a *diffusion* model and
///    `Qwen3-4B-Instruct-2507-Q4_K_M.gguf` is the `--llm` encoder beside it.
///    A diffusion-family word in the name (`image`, `flux`, `diffusion`,
///    `dit`) wins over the vendor word; otherwise the vendor word means the
///    encoder. (Noted in the spec's §14 — §7's rule alone mis-files the whole
///    Qwen-Image family.)
/// 4. **A `-GGUF` repo or a `diffusion_models` directory** — §7's stated
///    fallback for the quantized DiTs.
/// 5. **A file at the repo root** (`sd_xl_base_1.0.safetensors`,
///    `v1-5-pruned-emaonly.ckpt`) — the all-in-one checkpoint shape, `-m`.
///
/// `repo` is passed when the caller knows it (`lmgw__hf_repo`, where paths are
/// repo-relative); when it is `None` the path is assumed to be the downloader's
/// own `<owner>/<repo>/<file>` layout and the repo is read back off it.
pub(crate) fn classify_image_file(path: &str, repo: Option<&str>) -> &'static str {
    if !hf::accepts_file("image", path) {
        return "other";
    }
    let (repo, rel) = match repo {
        Some(r) => (r.to_string(), path.to_string()),
        // `<owner>/<repo>/<file…>` — the layout `dest_rel_path` writes.
        None => match path.split('/').collect::<Vec<_>>() {
            parts if parts.len() >= 3 => (parts[..2].join("/"), parts[2..].join("/")),
            _ => (String::new(), path.to_string()),
        },
    };
    let name = rel.rsplit('/').next().unwrap_or(&rel).to_ascii_lowercase();
    let dir = rel.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    // Where the file sits, as one lowercase haystack: the repo id plus the
    // directories inside it.
    let scope = format!("{repo}/{dir}/").to_ascii_lowercase();
    let in_dir = |needle: &str| scope.contains(&format!("/{needle}/"));

    // 1. directory evidence
    if in_dir("loras") || in_dir("lora") {
        return "lora";
    }
    if in_dir("vae") {
        return "vae";
    }
    if in_dir("text_encoders") || in_dir("text_encoder") || in_dir("clip") {
        return "text_encoder";
    }
    if in_dir("upscalers") || in_dir("upscale_models") {
        return "upscaler";
    }
    // 2. unambiguous filename markers
    if name.contains("lora") {
        return "lora";
    }
    if ["esrgan", "upscal"].iter().any(|m| name.contains(m)) {
        return "upscaler";
    }
    if ["ae.", "_vae", "vae_", "vae."]
        .iter()
        .any(|m| name.contains(m))
    {
        return "vae";
    }
    if ["clip_l", "clip_g", "t5xxl", "umt5", "clip-l", "clip-g"]
        .iter()
        .any(|m| name.contains(m))
    {
        return "text_encoder";
    }
    // 3. family name before vendor name
    let diffusion_family = ["image", "flux", "diffusion", "-dit", "_dit", "unet"]
        .iter()
        .any(|m| name.contains(m));
    let encoder_vendor = [
        "clip", "t5", "qwen", "mistral", "llm", "gemma", "llama", "mmproj",
    ]
    .iter()
    .any(|m| name.contains(m));
    if !diffusion_family && encoder_vendor {
        return "text_encoder";
    }
    if diffusion_family || in_dir("diffusion_models") || scope.contains("-gguf") {
        return "diffusion";
    }
    // 5. an all-in-one checkpoint sits at the repo root
    if dir.is_empty() {
        return "checkpoint";
    }
    "other"
}

/// The quantization label embedded in a GGUF filename, [`hf::quant_label`]:
/// the projector rule (D121) reads it too, so it lives with the hub's names.
pub(super) use crate::hf::quant_label;

/// List a Hugging Face repo's files, classified by role and grouped by quant.
///
/// `target` decides both which file kinds are listed and which role vocabulary
/// names them (§7.1): GGUF-only with weights/mmproj/drafter for the three
/// llama.cpp-shaped classes, and the whole stable-diffusion.cpp set with the
/// pipeline roles for `image`.
///
/// `fit` marks every listed `weights` file with its fit on the graphics card
/// and names the recommended one (find-a-model design §3.3,
/// [`crate::modelinfo::hub_fit::marks`]), reading file headers from the hub:
/// one, the files near the card's edge and the pick's candidates, 1 to 16 MiB
/// each; with [`dto::RepoFit::UnlessMetered`] on a metered connection none,
/// and every mark is by size (D68). The chat and aux classes only; the
/// others say why in `fit_notes`.
pub async fn hf_repo(
    state: &SharedState,
    repo: &str,
    search: Option<&str>,
    target: &str,
    fit: dto::RepoFit,
) -> Result<dto::RepoFiles, String> {
    let target = hf::normalize_target(target)?;
    let snap = state.snapshot();
    let files = hf::list_repo_files(&state.hub_http, &snap.settings.hf_token, repo).await?;
    let needle = search.map(str::to_ascii_lowercase);

    let mut out: Vec<dto::RepoFile> = Vec::new();
    let mut seen_parts: Vec<String> = Vec::new();
    for f in &files {
        if !hf::accepts_file(target, &f.path) {
            continue;
        }
        if let Some(n) = &needle {
            if !f.path.to_ascii_lowercase().contains(n.as_str()) {
                continue;
            }
        }
        // A split GGUF is one logical file; list the first part and say how
        // many there are, since selecting any part downloads all of them.
        let parts = hf::expand_parts(&f.path, &files);
        if parts.len() > 1 {
            if seen_parts.contains(&parts[0]) {
                continue;
            }
            seen_parts.push(parts[0].clone());
        }
        let total: u64 = if parts.len() > 1 {
            files
                .iter()
                .filter(|x| parts.contains(&x.path))
                .filter_map(|x| x.size)
                .sum()
        } else {
            f.size.unwrap_or(0)
        };
        out.push(dto::RepoFile {
            file: if parts.len() > 1 {
                parts[0].clone()
            } else {
                f.path.clone()
            },
            role: match target {
                "image" => classify_image_file(&f.path, Some(repo)),
                _ => classify_repo_file(&f.path, target),
            }
            .to_string(),
            quant: quant_label(&f.path),
            parts: parts.len() as u32,
            size_bytes: total,
            size: hf::fmt_bytes(total),
            ..Default::default()
        });
    }
    let marks = match fit {
        dto::RepoFit::No => None,
        fit => {
            use crate::modelinfo::hub_fit::marks::{repo_marks, Reads};
            let weights: Vec<String> = out
                .iter()
                .filter(|f| f.role == "weights")
                .map(|f| f.file.clone())
                .collect();
            // The page's own ask reads nothing on a metered connection
            // (D123); an explicit one reads (D59).
            let reads = match fit {
                dto::RepoFit::UnlessMetered => {
                    match crate::machine::connection_metered(state).await {
                        crate::machine::Metered::Yes(how) => Reads::Metered(how),
                        _ => Reads::Headers,
                    }
                }
                _ => Reads::Headers,
            };
            Some(repo_marks(state, repo, &files, &weights, Some(target), reads).await)
        }
    };
    // Nothing to list is an answer, not a refusal: the repo exists, the
    // request was valid, and the empty `files` says so.
    let nothing = out.is_empty();
    let filter = if search.is_some_and(|s| !s.trim().is_empty()) {
        " matching that search"
    } else {
        ""
    };
    let mut answer = dto::RepoFiles {
        repo: repo.to_string(),
        target: target.to_string(),
        files: out,
        note: if nothing {
            format!(
                "Nothing matched: no {} files in {repo}{filter}.",
                hf::accepted_extensions_phrase(target)
            )
        } else {
            match target {
                "image" => {
                    "Roles are filename heuristics, not facts read out of the files: \
                        'diffusion' / 'checkpoint' is what loads the pipeline, 'vae', \
                        'text_encoder', 'lora' and 'upscaler' are its components. One image \
                        pipeline spans several repos, so prefer lmgw__image_recipes — it \
                        names every component of a known family with its repo, file and \
                        size — and use lmgw__hf_add target=image for a file a recipe does \
                        not cover."
                }
                _ => {
                    "Pass one 'weights' file to lmgw__hf_add; its mmproj companion \
                  (and, for target=chat, its drafter) is fetched with it by default."
                }
            }
            .to_string()
        },
        ..Default::default()
    };
    if let Some(m) = marks {
        // Nothing measured (a class whose files aren't, or no weights
        // listed): no picks to name.
        let measured = !m.files.is_empty();
        for marked in m.files {
            if let Some(f) = answer.files.iter_mut().find(|f| f.file == marked.file) {
                f.fit = Some(marked.fit);
                f.estimated_from = marked.estimated_from;
            }
        }
        answer.recommended = m.recommended;
        answer.picks = measured.then_some(dto::RepoPicks {
            whole_card: m.whole_card,
            beside: m.beside,
        });
        answer.card = m.card;
        answer.header_bytes_read = m.header_bytes_read;
        answer.fit_notes = m.notes;
        answer.metered = m.metered;
    }
    Ok(answer)
}

/// Download a repo file and, by default, its companions.
///
/// This is the intended entry point for adding a model. The file-path route
/// (`lmgw__local_model_set` with a `gguf_path`) still exists for files lmgw
/// did not download, but it cannot fetch anything and gives no companion
/// discovery.
#[allow(clippy::too_many_arguments)]
pub async fn hf_add(
    state: &SharedState,
    repo: &str,
    file: Option<&str>,
    quant: Option<&str>,
    target: &str,
    companions: bool,
) -> Result<dto::HfAddResult, String> {
    hf::validate_repo(repo)?;
    let target = hf::normalize_target(target)?;
    // Refused before the hub is asked, like an unset models dir.
    hf::models_dir_to_write(state, target)?;
    let snap = state.snapshot();
    let available = hf::list_repo_files(&state.hub_http, &snap.settings.hf_token, repo).await?;
    let ggufs: Vec<&hf::HfFile> = available
        .iter()
        .filter(|f| hf::accepts_file(target, &f.path))
        .collect();
    // What "the model file" means per class: the chat classes have one
    // `weights` GGUF, an image repo has the diffusion model or the all-in-one
    // checkpoint that `-m` / `--diffusion-model` takes.
    let is_primary = |path: &str| match target {
        "image" => matches!(
            classify_image_file(path, Some(repo)),
            "diffusion" | "checkpoint"
        ),
        _ => classify_repo_file(path, target) == "weights",
    };

    // Resolve which weights file to fetch: explicit name, else by quant label.
    let chosen: String = match (file.map(str::trim).filter(|s| !s.is_empty()), quant) {
        (Some(f), _) => {
            if !available.iter().any(|a| a.path == f) {
                return Err(format!(
                    "{f} not found in {repo} — call lmgw__hf_repo to list it"
                ));
            }
            // The file is in the repo, but not every file in a repo is one
            // this class can load: a `.safetensors` written into the chat
            // models dir is a file llama-server will never open, discovered
            // as a missing GGUF at the first start.
            if !hf::accepts_file(target, f) {
                return Err(format!(
                    "{f} is not a file the {target} class loads — target={target} accepts {}. \
                     A stable-diffusion.cpp pipeline's files go to target=image.",
                    hf::accepted_extensions_phrase(target)
                ));
            }
            f.to_string()
        }
        (None, Some(q)) => {
            let q = q.to_ascii_uppercase();
            let hit = ggufs
                .iter()
                .filter(|f| is_primary(&f.path))
                .find(|f| f.path.to_ascii_uppercase().contains(&q))
                .ok_or_else(|| {
                    // The same per-target kind refusal the explicit `file=`
                    // branch gives: when this repo holds nothing the target
                    // can load, the quant is not what went wrong, and
                    // "available: (none)" sends the caller hunting for a
                    // label that does not exist.
                    if ggufs.is_empty() {
                        return format!(
                            "{repo} has no file the {target} class loads — target={target} \
                             accepts {}. A stable-diffusion.cpp pipeline's files go to \
                             target=image.",
                            hf::accepted_extensions_phrase(target)
                        );
                    }
                    let have: Vec<String> = ggufs
                        .iter()
                        .filter(|f| is_primary(&f.path))
                        .filter_map(|f| quant_label(&f.path))
                        .collect();
                    format!(
                        "no weights file matching quant '{q}'; available: {}",
                        have.join(", ")
                    )
                })?;
            hit.path.clone()
        }
        (None, None) => {
            let weights: Vec<String> = ggufs
                .iter()
                .filter(|f| is_primary(&f.path))
                .filter_map(|f| quant_label(&f.path))
                .collect();
            return Err(format!(
                "Pass file or quant — this repo has these quants: {}",
                if weights.is_empty() {
                    "(none found)".into()
                } else {
                    weights.join(", ")
                }
            ));
        }
    };

    // Companions are a llama.cpp repo's shape — a projector and a drafter
    // beside the weights. An image pipeline's components live in *other*
    // repos (§2.7), so there is nothing here to pull along and the recipe
    // verbs are what fetch a whole pipeline.
    let (wanted, extras) = match companions && target != "image" {
        true => with_companions(&available, &chosen, target),
        false => (vec![chosen.clone()], Vec::new()),
    };

    // The rows the queueing itself wrote, with their ids and destination
    // paths: without them a caller can only re-list every download ever
    // tracked and diff it to find its own.
    let queued_rows = crate::web::hf::queue_files(state, repo, &wanted, target).await?;
    // A sharded `.safetensors` is not a split GGUF: sd-server opens one file
    // and has no loader that reassembles shards, and lmgw will not guess the
    // sibling names for a format whose index it does not read. What was asked
    // for is queued, and the response says what that is worth.
    let mut warnings: Vec<String> = Vec::new();
    if let Some((n, total)) = hf::safetensors_shard(&chosen) {
        warnings.push(format!(
            "'{chosen}' is shard {n} of {total} of a sharded .safetensors — only this shard \
             was queued. stable-diffusion.cpp loads a single file per component and cannot \
             reassemble shards, so look for a single-file or GGUF conversion of this \
             component (lmgw__image_recipes names one for every family it ships)"
        ));
    }
    let n = queued_rows.len();
    // What the files' models run in, when it is not here: fetched too, and
    // nothing started (machine-check design §5, D16).
    let engine = crate::web::hf::engine::fetch(state, target).await;
    let message = match target {
            "aux" => format!(
                "queued {n} file(s) into the aux (embedding / rerank / decision) models dir; poll \
                 lmgw__hf_downloads with ids = the queued ids in 'downloads' until status is \
                 'done', then call lmgw__local_model_plan \
                 with gguf_path '{repo}/{chosen}' and target=aux — it returns the parameters \
                 lmgw__aux_model_set action=create takes"
            ),
            "audio" => format!(
                "queued {n} file(s) into the audio models dir; poll lmgw__hf_downloads \
                 with ids = the queued ids in 'downloads' until status is 'done', then configure the model on the dashboard's Audio \
                 page (audio.cpp models need a family and task)"
            ),
            "image" => format!(
                "queued {n} file(s) into the image models dir as '{repo}/{chosen}'; poll \
                 lmgw__hf_downloads with ids = the queued ids in 'downloads' until status \
                 is 'done'. An image pipeline needs more than \
                 this one file — its VAE and text encoders live in other repos — so either \
                 run lmgw__image_recipe_add for a known family (it queues every component and \
                 hands back a prefilled row) or call lmgw__local_model_plan target=image on \
                 this path to see which components a matching recipe still wants"
            ),
            _ => format!(
                "queued {n} file(s); poll lmgw__hf_downloads with ids = the queued ids \
                 in 'downloads' until status is 'done', then call lmgw__local_model_plan with gguf_path \
                 '{repo}/{chosen}' to get ready-to-apply parameters"
            ),
    };
    Ok(dto::HfAddResult {
        ok: true,
        repo: repo.to_string(),
        weights: chosen.clone(),
        companions: extras,
        files_queued: n as u32,
        downloads: queued_rows,
        warnings,
        gguf_path: hf::dest_rel_path(repo, &chosen).unwrap_or_default(),
        dest_prefix: format!("{repo}/"),
        target: target.to_string(),
        message,
        engine,
    })
}

/// The files `hf_add` fetches for `chosen` with its companions: the file
/// itself, and beside it (in the same directory, shared by every quant
/// there) the projector the one rule picks (find-a-model design D121, bug
/// H1) and, for the chat class, the drafters. An aux row has no drafter (an
/// encoder, a reranker or a decision model does not speculate), so aux
/// takes the projector only (decision-models design §3.2). Get it
/// (`model_get`) fetches the same files.
pub(crate) fn with_companions(
    available: &[hf::HfFile],
    chosen: &str,
    target: &str,
) -> (Vec<String>, Vec<dto::HfCompanion>) {
    let dir = chosen.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    let wanted = vec![chosen.to_string()];
    let beside: Vec<&hf::HfFile> = available
        .iter()
        .filter(|f| hf::accepts_file(target, &f.path))
        .filter(|f| f.path.rsplit_once('/').map(|(d, _)| d).unwrap_or("") == dir)
        .filter(|f| !wanted.contains(&f.path))
        .collect();
    // One projector: llama-server loads one, and a repo often ships it
    // in two or three widths. The others stay in the file list, choosable
    // by name.
    let projector = hf::pick_projector(
        beside
            .iter()
            .filter(|f| classify_repo_file(&f.path, target) == "mmproj")
            .map(|f| (f.path.as_str(), f.size.unwrap_or(u64::MAX))),
    );
    let mut wanted = wanted;
    let mut extras: Vec<dto::HfCompanion> = Vec::new();
    for f in &beside {
        let role = classify_repo_file(&f.path, target);
        let companion = match role {
            "mmproj" => projector == Some(f.path.as_str()),
            "drafter" => target != "aux",
            _ => false,
        };
        if companion {
            wanted.push(f.path.clone());
            extras.push(dto::HfCompanion {
                file: f.path.clone(),
                role: role.to_string(),
            });
        }
    }
    (wanted, extras)
}

/// Whether a download row still needs attention: `queued`, `downloading` or
/// `failed`. `done` and `update_available` (the file is on disk, a newer one
/// exists upstream) are finished.
fn hf_status_is_active(status: &str) -> bool {
    matches!(status, "queued" | "downloading" | "failed")
}

/// Tracked downloads with live byte progress.
///
/// The rows are the durable `hf_models` records; the live columns come from the
/// `hf_download` jobs currently running (§9c). The shape is unchanged from when
/// downloads had their own registry — `lmgw__hf_downloads` is a documented
/// agent workflow ("poll until status is 'done'") and it keeps working
/// verbatim. `job_id` is additive, for cancelling.
///
/// `ids` keeps only those rows; `active` keeps only the rows that still need
/// attention (see [`hf_status_is_active`]). Both given: a row must pass both.
/// Neither: every row ever recorded, as before. A poller passes the ids its
/// `hf_add` returned, so the history is not re-sent on every poll.
pub async fn hf_downloads(
    state: &SharedState,
    ids: Option<&[i64]>,
    active: bool,
) -> Result<dto::DownloadsView, String> {
    let rows = store::list_hf_models(&state.db)
        .await
        .map_err(|e| e.to_string())?;
    let rows: Vec<_> = rows
        .into_iter()
        .filter(|r| ids.is_none_or(|ids| ids.contains(&r.id)))
        .filter(|r| !active || hf_status_is_active(&r.status))
        .collect();
    let active = state.jobs.live_of_kind(JobKind::HfDownload);
    let settings = state.snapshot().settings.clone();
    let mut items: Vec<dto::DownloadRow> = Vec::with_capacity(rows.len());
    for r in &rows {
        let key = jobs::hf_download::job_key(r.id);
        let live = active
            .iter()
            .find(|j| j.key.as_deref() == Some(key.as_str()));
        // What a transfer that isn't running left for the next one (D135).
        let kept_bytes = match (live, r.status.as_str()) {
            (None, "failed" | "queued" | "downloading") => {
                kept_part(
                    &hf::models_dir_for_target(&settings, &r.target),
                    &r.dest_path,
                )
                .await
            }
            _ => None,
        };
        items.push(dto::DownloadRow {
            id: r.id,
            repo: r.repo.clone(),
            file: r.file.clone(),
            dest_path: r.dest_path.clone(),
            target: r.target.clone(),
            status: r.status.clone(),
            error: r.error.clone(),
            size: r.size_bytes.map(|b| hf::fmt_bytes(b.max(0) as u64)),
            downloaded_at: r.downloaded_at.clone(),
            received_bytes: live.map(|j| j.done),
            percent: live.and_then(|j| j.percent),
            job_id: live.map(|j| j.id),
            // What the download asked for and what it got; null on a row
            // from before lmgw recorded them (unknown, not guessed).
            requested_revision: r.requested_revision.clone(),
            resolved_commit: r.resolved_commit.clone(),
            kept_bytes,
        });
    }
    Ok(dto::DownloadsView { downloads: items })
}

/// The bytes of `<dir>/<dest_path>.part`, when there are some.
async fn kept_part(dir: &str, dest_path: &str) -> Option<u64> {
    if dir.trim().is_empty() {
        return None;
    }
    let part = format!(
        "{}.part",
        std::path::Path::new(dir).join(dest_path).display()
    );
    tokio::fs::metadata(part)
        .await
        .ok()
        .filter(|m| m.is_file())
        .map(|m| m.len())
        .filter(|n| *n > 0)
}

/// Background jobs (§9c) — the poll half of the live feed. `limit <= 0` returns
/// everything retention has kept.
pub async fn jobs_list(
    state: &SharedState,
    kind: Option<&str>,
    active_only: bool,
    limit: i64,
) -> Result<dto::JobsView, String> {
    let kind = match kind.map(str::trim).filter(|k| !k.is_empty()) {
        Some(k) => Some(JobKind::parse(k).ok_or_else(|| {
            format!(
                "Unknown job kind '{k}' (expected {})",
                JobKind::ALL
                    .iter()
                    .map(|k| k.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })?),
        None => None,
    };
    let items = jobs::list(state, kind, active_only, limit).await?;
    Ok(dto::JobsView {
        jobs: items.into_iter().map(crate::knowledge::wire::job).collect(),
    })
}

/// Ask a running job to stop (§9c). Cooperative — the executor finishes on its
/// own terms, so this reports the request, not the completion.
pub async fn job_cancel(state: &SharedState, id: i64) -> Result<dto::MessageAck, String> {
    Ok(dto::MessageAck::new(jobs::cancel(state, id).await?))
}

/// Re-fetch, untrack or update-check a tracked download.
pub async fn hf_set(
    state: &SharedState,
    action: &str,
    id: Option<i64>,
    target: &str,
) -> Result<dto::HfSetAnswer, String> {
    let need_id = || id.ok_or_else(|| format!("'{action}' requires id (see lmgw__hf_downloads)"));
    match action {
        "redownload" => {
            let file = crate::web::hf::redownload(state, need_id()?).await?;
            Ok(dto::HfSetAnswer::Done(dto::MessageAck::new(format!(
                "re-downloading {file}"
            ))))
        }
        "delete" => {
            crate::web::hf::delete_tracked(state, need_id()?).await?;
            Ok(dto::HfSetAnswer::Done(dto::MessageAck::new(
                "entry untracked and file removed",
            )))
        }
        "cancel" => {
            let message = crate::web::hf::cancel_download(state, need_id()?).await?;
            Ok(dto::HfSetAnswer::Done(dto::MessageAck::new(message)))
        }
        "check_updates" => {
            let (n, errors) =
                crate::web::hf::check_updates(state, hf::normalize_target(target)?).await;
            Ok(dto::HfSetAnswer::Checked(dto::HfUpdatesChecked {
                ok: errors.is_empty(),
                updates_available: n as u64,
                errors,
            }))
        }
        other => Err(format!(
            "Unknown action '{other}' (redownload|cancel|delete|check_updates)"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::classify_repo_file;

    #[test]
    fn an_importance_matrix_is_no_weights() {
        for f in [
            "noctrex/Some-7B-GGUF/imatrix.gguf",
            "acme/x/Some-7B.imatrix.gguf",
            "imatrix_unsloth.gguf",
        ] {
            assert_eq!(classify_repo_file(f, "chat"), "imatrix", "{f}");
        }
        for w in [
            "acme/x/Some-7B-Q4_K_M.gguf",
            "acme/x/Some-7B-imatrix-Q4_K_M.gguf",
            "acme/x/Some-7B-IQ4_XS-imatrix.gguf",
        ] {
            assert_eq!(classify_repo_file(w, "chat"), "weights", "{w}");
        }
        assert_eq!(
            classify_repo_file("acme/x/mmproj-Some-7B-F16.gguf", "chat"),
            "mmproj"
        );
    }
}
