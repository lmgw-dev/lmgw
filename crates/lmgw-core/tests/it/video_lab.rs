//! The Video lab's mini-API (`/video-lab/api/*`, video-generation design
//! §5), with wiremock standing in for sd-server with a video pipeline
//! loaded.
//!
//! No `/v1` route serves video, so what this file proves is the lab's own
//! path: the model list (the rows whose modes name `vid_gen`), the group a
//! form and its input files become, the `vid_gen` job its run submits on the
//! row's image server (the form's body, each kept file a `data:` URL), the
//! clip kept as an output artifact under the type the image server named,
//! the job's progress while it runs, the one `class = image` log row, and
//! the error envelope a failed job or a refused route is kept as.

use std::time::Duration;

use base64::Engine as _;
use lmgw_core::state::SharedState;
use lmgw_core::store;
use serde_json::{json, Value};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::common::patience::until_async;
use crate::common::Gw;
use crate::image_lab::{image_row, setup_local, text_json};

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

/// The clip a completed job carries: bytes that start as a WebM does. Its
/// type is the image server's word, never sniffed (a WebM sniffs as audio).
const CLIP: &[u8] = b"\x1a\x45\xdf\xa3\x9f\x42\x86\x81\x01 a clip";

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// A row whose pipeline makes video and no still.
fn video_row(model_id: &str) -> store::NewImageModel {
    let mut row = image_row(model_id, false);
    row.modes = vec!["vid_gen".into()];
    row.args.insert("width".into(), json!(832));
    row.args.insert("height".into(), json!(480));
    row.args.insert("video_frames".into(), json!(33));
    row.args.insert("fps".into(), json!(16));
    row
}

/// A clip job's poll in `status`, as sd-server answers it.
fn job(status: &str) -> Value {
    let mut v = json!({
        "id": "job_1", "kind": "vid_gen", "status": status, "created": 1000,
        "started": 1000, "completed": null, "queue_position": 0,
        "result": null, "error": null,
    });
    match status {
        "generating" => {
            v["preview"] = json!({"pass": 1, "step": 3, "total_steps": 8, "b64_json": "QUJD"});
            v["progress"] = json!({
                "stage": "sampling", "detail": "high_noise", "pass": 1,
                "completed": 3, "total": 8, "unit": "steps",
            });
        }
        "completed" => {
            v["completed"] = json!(13237);
            v["result"] = json!({
                "output_format": "webm", "mime_type": "video/webm", "fps": 16,
                "frame_count": 33, "b64_json": b64(CLIP),
            });
        }
        "failed" => {
            v["error"] =
                json!({"code": "generation_failed", "message": "CUDA error: out of memory"});
        }
        _ => {}
    }
    v
}

/// sd-server with a video pipeline loaded: its capabilities and a clip
/// job's submit.
async fn mount_sd(sd: &MockServer) {
    Mock::given(method("GET"))
        .and(path("/sdcpp/v1/capabilities"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "supported_modes": ["vid_gen"],
            "current_mode": "vid_gen",
            "limits": {"min_width": 64, "max_width": 4096, "min_height": 64, "max_height": 4096},
            "samplers": ["euler", "unipc"],
            "schedulers": ["discrete", "simple"],
            "preview_modes": ["none", "proj", "tae", "vae"],
            "output_formats_by_mode": {"vid_gen": ["webm", "webp", "avi"]},
            "features_by_mode": {"vid_gen": {
                "init_image": true, "end_image": false, "lora": true, "cancel_generating": true,
            }},
        })))
        .mount(sd)
        .await;
    Mock::given(method("POST"))
        .and(path("/sdcpp/v1/vid_gen"))
        .respond_with(ResponseTemplate::new(202).set_body_json(json!({
            "id": "job_1", "kind": "vid_gen", "status": "queued", "created": 1000,
            "poll_url": "/sdcpp/v1/jobs/job_1",
        })))
        .mount(sd)
        .await;
}

/// [`mount_sd`], and the job's polls answered with `polls` in order (the
/// last one repeats).
async fn mount_job(sd: &MockServer, polls: &[Value]) {
    mount_sd(sd).await;
    let last = polls.len().saturating_sub(1);
    for (i, p) in polls.iter().enumerate() {
        let m = Mock::given(method("GET"))
            .and(path("/sdcpp/v1/jobs/job_1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(p.clone()))
            .with_priority((i + 1) as u8);
        let m = if i == last { m } else { m.up_to_n_times(1) };
        m.mount(sd).await;
    }
}

/// The JSON bodies sd-server was sent at `/sdcpp/v1/vid_gen`.
async fn submitted(sd: &MockServer) -> Vec<Value> {
    sd.received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.method.as_str() == "POST" && r.url.path() == "/sdcpp/v1/vid_gen")
        .map(|r| serde_json::from_slice(&r.body).expect("a JSON body"))
        .collect()
}

/// An upload of `form` and no file.
fn upload(form: &Value) -> reqwest::multipart::Form {
    reqwest::multipart::Form::new().text("form", form.to_string())
}

/// A file part named `name` of type `mime`.
fn part(name: &str, mime: &str, bytes: Vec<u8>) -> reqwest::multipart::Part {
    reqwest::multipart::Part::bytes(bytes)
        .file_name(name.to_string())
        .mime_str(mime)
        .unwrap()
}

/// `POST /video-lab/api/groups` → (status, body).
async fn make_group(gw: &Gw, upload: reqwest::multipart::Form) -> (u16, Value) {
    let resp = gw
        .client()
        .post(format!("{gw}/video-lab/api/groups"))
        .multipart(upload)
        .send()
        .await
        .unwrap();
    (
        resp.status().as_u16(),
        resp.json().await.unwrap_or(Value::Null),
    )
}

/// `POST /video-lab/api/groups/{id}/run` → (status, body).
async fn run_group(gw: &Gw, id: i64) -> (u16, Value) {
    let resp = gw
        .client()
        .post(format!("{gw}/video-lab/api/groups/{id}/run"))
        .send()
        .await
        .unwrap();
    (
        resp.status().as_u16(),
        resp.json().await.unwrap_or(Value::Null),
    )
}

/// A group of `upload` made and run: the run route's answer.
async fn generate(gw: &Gw, upload: reqwest::multipart::Form) -> Value {
    let (status, g) = make_group(gw, upload).await;
    assert_eq!(status, 200, "{g}");
    assert!(g["runs"].as_array().unwrap().is_empty(), "no run yet: {g}");
    let (status, answer) = run_group(gw, g["id"].as_i64().unwrap()).await;
    assert_eq!(status, 200, "{answer}");
    answer
}

/// `GET /video-lab/api/groups/{id}/progress`.
async fn progress(gw: &Gw, id: i64) -> Value {
    gw.client()
        .get(format!("{gw}/video-lab/api/groups/{id}/progress"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

async fn logs(state: &SharedState) -> Vec<store::RequestLogRow> {
    store::query_logs(&state.db, &store::LogFilter::default())
        .await
        .unwrap()
}

// ---------------------------------------------------------------------------
// The model list
// ---------------------------------------------------------------------------

/// The picker holds the enabled rows whose modes name `vid_gen`, with the
/// flags the form reads its defaults out of and, once a container is up,
/// what its pipeline reports for video.
#[tokio::test]
async fn the_model_list_holds_the_rows_that_make_video() {
    let sd = MockServer::start().await;
    mount_job(&sd, &[job("completed")]).await;
    let mut both = image_row("both", false);
    both.modes = vec!["img_gen".into(), "vid_gen".into()];
    let mut off = video_row("off");
    off.enabled = false;
    let (_state, gw) = setup_local(
        &sd,
        &[
            image_row("z-image-turbo", false),
            video_row("wan"),
            both,
            off,
        ],
    )
    .await;

    let list = |gw: Gw| async move {
        let v: Value = gw
            .client()
            .get(format!("{gw}/video-lab/api/models"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        v
    };
    let v = list(gw.clone()).await;
    let models = v["models"].as_array().unwrap();
    let names: Vec<&str> = models.iter().map(|m| m["name"].as_str().unwrap()).collect();
    assert_eq!(names.len(), 2, "{v}");
    assert!(
        names.contains(&"image/wan") && names.contains(&"image/both"),
        "{v}"
    );
    assert_eq!(v["timeout_seconds"], 1800, "the class's ceiling: {v}");

    let wan = models.iter().find(|m| m["name"] == "image/wan").unwrap();
    assert_eq!(wan["model_id"], "wan");
    assert_eq!(wan["task"], "video_generation");
    assert_eq!(wan["modes"], json!(["vid_gen"]));
    assert_eq!(wan["args"]["video_frames"], 33);
    assert_eq!(wan["files"], json!(["diffusion_model"]));
    assert!(wan["state"].is_null(), "nothing has started: {wan}");
    assert!(wan["image_capabilities"].is_null());
    assert!(
        wan["notes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n.as_str().unwrap().contains("Video lab")),
        "{wan}"
    );

    // Once its container is up, the pipeline's own answer shapes the form.
    generate(
        &gw,
        upload(&json!({"model": "image/wan", "prompt": "a cat walks"})),
    )
    .await;
    let v = list(gw.clone()).await;
    let wan = v["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["name"] == "image/wan")
        .unwrap();
    assert_eq!(wan["state"], "ready");
    let caps = &wan["image_capabilities"];
    assert_eq!(caps["supported_modes"], json!(["vid_gen"]));
    assert_eq!(
        caps["output_formats_by_mode"]["vid_gen"],
        json!(["webm", "webp", "avi"])
    );
    assert_eq!(caps["features_by_mode"]["vid_gen"]["init_image"], true);
    assert_eq!(caps["features_by_mode"]["vid_gen"]["end_image"], false);
}

// ---------------------------------------------------------------------------
// A clip
// ---------------------------------------------------------------------------

/// The form becomes the image server's own `vid_gen` body, the job is
/// followed to its end, and the clip is kept under the type the image
/// server named, served back as its bytes.
#[tokio::test]
async fn a_clip_is_made_as_a_job_and_kept() {
    let sd = MockServer::start().await;
    mount_job(&sd, &[job("queued"), job("generating"), job("completed")]).await;
    let (state, gw) = setup_local(&sd, &[video_row("wan")]).await;

    let answer = generate(
        &gw,
        upload(&json!({
            "model": "image/wan", "prompt": "a cat walks\nthrough snow",
            "negative_prompt": "blurry", "width": "832", "height": "480",
            "frames": "33", "fps": "16", "steps": "8", "cfg_scale": "5",
            "flow_shift": "3", "seed": "7", "sampler": "unipc",
            "output_format": "webm",
            "loras": [{"path": "lightx2v", "multiplier": "0.8", "high_noise": true}],
            "extra": "{\"moe_boundary\": 0.9, \"sample_params\": {\"eta\": 0.5}}",
        })),
    )
    .await;
    assert!(answer["store_error"].is_null(), "{answer}");
    let group = &answer["group"];
    assert_eq!(group["lab"], "video");
    assert_eq!(group["title"], "a cat walks");
    assert_eq!(
        group["plan"],
        json!([{"model": "image/wan", "variant": "generate"}])
    );

    // What the image server was sent: the form's body, and the preview the
    // call asked for to follow the job.
    let sent = submitted(&sd).await;
    assert_eq!(sent.len(), 1, "{sent:?}");
    let want = json!({
        "prompt": "a cat walks\nthrough snow", "negative_prompt": "blurry",
        "width": 832, "height": 480, "video_frames": 33, "fps": 16, "seed": 7,
        "sample_params": {
            "sample_steps": 8, "sample_method": "unipc", "flow_shift": 3.0,
            "guidance": {"txt_cfg": 5.0}, "eta": 0.5,
        },
        "lora": [{"path": "lightx2v", "multiplier": 0.8, "is_high_noise": true}],
        "output_format": "webm", "moe_boundary": 0.9,
        "preview": "proj", "preview_interval": 1,
    });
    assert_eq!(sent[0], want);

    let run = &group["runs"][0];
    assert_eq!(run["http_status"], 200, "{run}");
    assert_eq!(run["endpoint"], "/sdcpp/v1/vid_gen");
    assert_eq!(run["variant"], "generate");
    assert_eq!(run["model_asked"], "image/wan");
    assert_eq!(run["answered_by"], "image/wan");
    // The request is kept as it was submitted.
    assert_eq!(text_json(&run["request"]), want);

    // The answer is the job's result, the clip named where its base64 was.
    let art = &run["artifacts"][0];
    assert_eq!(art["mime"], "video/webm", "{art}");
    assert_eq!(art["name"], "image-wan.webm");
    assert_eq!(art["size"], CLIP.len());
    let result = text_json(&run["response"]);
    assert_eq!(
        result,
        json!({
            "output_format": "webm", "mime_type": "video/webm", "fps": 16.0,
            "frame_count": 33, "job_ms": 12237,
            "b64_json": format!("lab-artifact:{}", art["id"]),
        })
    );

    // Served back as the bytes the job made, under the type it was kept as.
    let href = art["href"].as_str().unwrap();
    let resp = gw.client().get(format!("{gw}{href}")).send().await.unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers()["content-type"], "video/webm");
    assert_eq!(resp.bytes().await.unwrap().to_vec(), CLIP);

    // The history has it under its own lab.
    let page: Value = gw
        .client()
        .get(format!("{gw}/labs/api/video/groups"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(page["total"], 1, "{page}");
    assert_eq!(page["groups"][0]["runs"][0]["artifacts"][0]["href"], href);

    // One row in Logs: the lab is not a client that logs differently.
    let l = logs(&state).await;
    assert_eq!(l.len(), 1, "{l:?}");
    assert_eq!(l[0].class, Some("image".to_string()));
    assert_eq!(l[0].requested_alias, "image/wan");
    assert_eq!(l[0].status, 200);

    // Its run is in: nothing runs, and a second run of the group is the 409.
    assert_eq!(
        progress(&gw, group["id"].as_i64().unwrap()).await,
        json!({"running": false, "progress": null})
    );
    let (status, again) = run_group(&gw, group["id"].as_i64().unwrap()).await;
    assert_eq!(status, 409, "{again}");
    assert_eq!(again["error"]["code"], "cell_answered");
    assert_eq!(submitted(&sd).await.len(), 1);
}

/// Input files go out as `data:` URLs in the slots they were uploaded for,
/// are kept as the group's inputs, and stand in the kept request as their
/// refs; a kept file is sent again by its ref, without an upload.
#[tokio::test]
async fn input_files_go_out_as_data_urls_and_are_kept_as_refs() {
    let sd = MockServer::start().await;
    mount_job(&sd, &[job("completed")]).await;
    let (_state, gw) = setup_local(&sd, &[video_row("wan")]).await;
    let png = lmgw_core::bench::png::solid_red();
    let data_url = format!("data:image/png;base64,{}", b64(&png));
    let mut other = png.clone();
    other.extend_from_slice(b"another");

    let form = json!({"model": "image/wan", "prompt": "the cat turns its head"});
    let answer = generate(
        &gw,
        upload(&form)
            .part("ref_images", part("a.png", "image/png", png.clone()))
            .part("init_image", part("start.png", "image/png", png.clone()))
            .part("ref_images", part("b.png", "image/png", other.clone())),
    )
    .await;
    let sent = submitted(&sd).await;
    assert_eq!(sent[0]["init_image"], data_url, "{}", sent[0]);
    assert_eq!(
        sent[0]["ref_images"],
        json!([data_url, format!("data:image/png;base64,{}", b64(&other))]),
        "a list slot keeps the upload's order"
    );

    let group = &answer["group"];
    let inputs = group["artifacts"].as_array().unwrap();
    assert_eq!(inputs.len(), 3, "{group}");
    let files = group["form"]["files"].as_array().unwrap();
    assert_eq!(files.len(), 3, "{group}");
    assert_eq!(files[0]["slot"], "init_image");
    assert_eq!(files[0]["name"], "start.png");
    let start = files[0]["id"].as_i64().unwrap();
    assert!(inputs.iter().any(|a| a["id"] == start), "{group}");
    let kept = text_json(&group["runs"][0]["request"]);
    assert_eq!(kept["init_image"], format!("lab-artifact:{start}"));
    assert_eq!(
        kept["ref_images"],
        json!([
            format!("lab-artifact:{}", files[1]["id"]),
            format!("lab-artifact:{}", files[2]["id"]),
        ])
    );
    assert!(
        !group["runs"][0]["request"]
            .as_str()
            .unwrap()
            .contains(&b64(&png)),
        "no file is kept as text"
    );

    // The kept start picture again, by its ref.
    let mut again = form.clone();
    again["files"] = json!([{"slot": "init_image", "id": start, "name": "whatever"}]);
    let answer = generate(&gw, upload(&again)).await;
    let sent = submitted(&sd).await;
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[1]["init_image"], data_url);
    assert!(sent[1].get("ref_images").is_none(), "{}", sent[1]);
    assert_eq!(
        answer["group"]["form"]["files"][0]["name"], "start.png",
        "the kept file's own name, not the page's label"
    );

    // A ref must name a file of its slot's kind: the clip is no picture.
    let clip = answer["group"]["runs"][0]["artifacts"][0]["id"]
        .as_i64()
        .unwrap();
    let mut wrong = form.clone();
    wrong["files"] = json!([{"slot": "end_image", "id": clip, "name": "clip"}]);
    let (status, refusal) = make_group(&gw, upload(&wrong)).await;
    assert_eq!(status, 400, "{refusal}");
    assert_eq!(refusal["error"]["code"], "video_lab_form");
    let message = refusal["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("end_image") && message.contains("video/webm"),
        "{message}"
    );
}

/// A form that does not describe a request never leaves the lab: a 400 in
/// the gateway's envelope, and no group.
#[tokio::test]
async fn a_form_that_does_not_read_is_refused_before_anything_is_kept() {
    let sd = MockServer::start().await;
    mount_job(&sd, &[job("completed")]).await;
    let (_state, gw) = setup_local(&sd, &[video_row("wan")]).await;
    let png = lmgw_core::bench::png::solid_red();

    let two_starts = upload(&json!({"model": "image/wan", "prompt": "a cat"}))
        .part("init_image", part("a.png", "image/png", png.clone()))
        .part("init_image", part("b.png", "image/png", png.clone()));
    for (what, upload, needle) in [
        (
            "no prompt",
            upload(&json!({"model": "image/wan"})),
            "prompt is needed",
        ),
        (
            "frames",
            upload(&json!({"model": "image/wan", "prompt": "a cat", "frames": "many"})),
            "Frames",
        ),
        (
            "half a size",
            upload(&json!({"model": "image/wan", "prompt": "a cat", "width": "832"})),
            "Width and height",
        ),
        (
            "extra",
            upload(&json!({"model": "image/wan", "prompt": "a cat", "extra": "[1]"})),
            "More fields",
        ),
        ("two start images", two_starts, "init_image: one file"),
        (
            "a picture as audio",
            upload(&json!({"model": "image/wan", "prompt": "a cat"}))
                .part("ref_audios", part("a.png", "image/png", png.clone())),
            "ref_audios: a.png is image/png, not audio",
        ),
        (
            "no form",
            reqwest::multipart::Form::new().text("other", "x"),
            "no `form` field",
        ),
    ] {
        let (status, v) = make_group(&gw, upload).await;
        assert_eq!(status, 400, "{what}: {v}");
        assert_eq!(v["error"]["code"], "video_lab_form", "{what}: {v}");
        let message = v["error"]["message"].as_str().unwrap();
        assert!(message.contains(needle), "{what}: {message}");
    }

    let page: Value = gw
        .client()
        .get(format!("{gw}/labs/api/video/groups"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(page["total"], 0, "{page}");
    assert!(submitted(&sd).await.is_empty());

    let (status, v) = run_group(&gw, 4711).await;
    assert_eq!(status, 404, "{v}");
}

// ---------------------------------------------------------------------------
// What a job can come to
// ---------------------------------------------------------------------------

/// A job the image server fails is kept as the gateway's error envelope
/// with its status: 200 with the group all the same (labs-store Decision
/// 20).
#[tokio::test]
async fn a_failed_job_is_kept_as_the_gateways_error() {
    let sd = MockServer::start().await;
    mount_job(&sd, &[job("failed")]).await;
    let (state, gw) = setup_local(&sd, &[video_row("wan")]).await;

    let answer = generate(
        &gw,
        upload(&json!({"model": "image/wan", "prompt": "a cat walks"})),
    )
    .await;
    let run = &answer["group"]["runs"][0];
    assert_eq!(run["http_status"], 502, "{run}");
    assert_eq!(run["endpoint"], "/sdcpp/v1/vid_gen");
    assert!(run["artifacts"].as_array().unwrap().is_empty());
    let message = run["error_message"].as_str().unwrap();
    assert!(
        message.contains("could not make the clip") && message.contains("out of memory"),
        "{message}"
    );
    let envelope = text_json(&run["response"]);
    assert_eq!(envelope["error"]["message"], message);

    let l = logs(&state).await;
    assert_eq!(l.len(), 1, "{l:?}");
    assert_eq!(l[0].status, 502);
}

/// The route check lets only a row whose modes name `vid_gen` through: a
/// row that draws stills is refused before anything is submitted, and the
/// refusal is the group's run.
#[tokio::test]
async fn a_row_that_makes_no_video_is_refused_by_the_route_check() {
    let sd = MockServer::start().await;
    mount_job(&sd, &[job("completed")]).await;
    let (_state, gw) =
        setup_local(&sd, &[image_row("z-image-turbo", false), video_row("wan")]).await;

    for model in ["image/z-image-turbo", "image/nothing"] {
        let answer = generate(&gw, upload(&json!({"model": model, "prompt": "a cat"}))).await;
        let run = &answer["group"]["runs"][0];
        let status = run["http_status"].as_u64().unwrap();
        assert!((400..500).contains(&status), "{model}: {run}");
        assert!(!run["error_message"].is_null(), "{model}: {run}");
    }
    assert!(submitted(&sd).await.is_empty(), "nothing was submitted");

    // And the images route refuses the video row, naming where its clips
    // are made, before the request reaches the container.
    let resp = gw
        .client()
        .post(format!("{gw}/v1/images/generations"))
        .json(&json!({"model": "image/wan", "prompt": "a cat"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);
    let v: Value = resp.json().await.unwrap();
    let message = v["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("makes video and no still picture") && message.contains("Video lab"),
        "{message}"
    );
    assert!(
        sd.received_requests().await.unwrap().is_empty(),
        "the container was never started for either refusal"
    );
}

// ---------------------------------------------------------------------------
// While the job runs
// ---------------------------------------------------------------------------

/// The page reads where the job stands while its run is out: the steps,
/// the image server's stage and the latest preview. A request the page
/// drops takes the job with it, and the group has no run.
#[tokio::test]
async fn the_progress_route_reports_the_running_job_and_a_stop_leaves_no_run() {
    let sd = MockServer::start().await;
    // A job that never ends by itself.
    mount_job(&sd, &[job("generating")]).await;
    let (_state, gw) = setup_local(&sd, &[video_row("wan")]).await;
    let (status, g) = make_group(
        &gw,
        upload(&json!({"model": "image/wan", "prompt": "a cat walks"})),
    )
    .await;
    assert_eq!(status, 200, "{g}");
    let id = g["id"].as_i64().unwrap();
    assert_eq!(
        progress(&gw, id).await,
        json!({"running": false, "progress": null}),
        "not run yet"
    );

    let client = {
        let gw = gw.clone();
        tokio::spawn(async move { run_group(&gw, id).await })
    };
    until_async("the job's steps on the progress route", || async {
        progress(&gw, id).await["progress"]["step"] == 3
    })
    .await;
    let p = progress(&gw, id).await;
    assert_eq!(p["running"], true, "{p}");
    let frame = &p["progress"];
    assert_eq!(frame["phase"], "generating", "{p}");
    assert_eq!(frame["pass"], 1, "{p}");
    assert_eq!(frame["total_steps"], 8, "{p}");
    assert_eq!(frame["stage"], "sampling · high_noise", "{p}");
    assert_eq!(frame["preview"], "QUJD", "{p}");

    // The group reads as in flight in the history meanwhile.
    let read = |gw: Gw| async move {
        let v: Value = gw
            .client()
            .get(format!("{gw}/labs/api/video/groups/{id}"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        v
    };
    assert_eq!(read(gw.clone()).await["in_flight"], true);

    // The page stops: its request goes away.
    client.abort();
    let _ = client.await;
    until_async("the dropped run to leave the progress route", || async {
        progress(&gw, id).await["running"] == false
    })
    .await;
    // Long enough for the claim to go with the handler.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let g = read(gw.clone()).await;
    assert_eq!(g["in_flight"], false, "{g}");
    assert!(g["runs"].as_array().unwrap().is_empty(), "{g}");
}
