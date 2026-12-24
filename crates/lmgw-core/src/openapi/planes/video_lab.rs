//! `/video-lab/api/*`, the Video lab: the model list its form is built from,
//! the route that keeps a form and its input files as a group, the one that
//! runs a kept group as a `vid_gen` job on its row's image server and keeps
//! the clip, and the read of a running job's progress. The shapes are
//! `lmgw-api-types`' `video_lab` module, the types the handlers read and
//! write. Admin routes (`Cap::Admin`), so they appear in the admin document
//! only.

use lmgw_api_types::video_lab as lab;
use schemars::generate::SchemaGenerator;
use schemars::Schema;

use super::super::registry::{Dialect, DocRoute, Req, Resp};
use super::super::schemas;

fn route(
    method: &'static str,
    path: &'static str,
    summary: &'static str,
    description: &'static str,
) -> DocRoute {
    DocRoute {
        method,
        path,
        tag: "video-lab",
        summary,
        description,
        tool: None,
        query: None,
        path_ints: &[],
        request: Req::None,
        response: Resp::NoContent,
        dialect: Dialect::Dashboard,
        endpoints: &[],
        model_task: None,
        confirm_note: None,
        writes: None,
        errors: &[],
        example: None,
    }
}

fn group_request(g: &mut SchemaGenerator) -> Schema {
    let form = g.subschema_for::<lab::VideoLabForm>().to_value();
    let file = |what: &str| {
        serde_json::json!({
            "type": "string",
            "format": "binary",
            "description": what,
        })
    };
    schemas::named(
        g,
        "VideoLabGroupRequest",
        schemars::json_schema!({
            "type": "object",
            "required": ["form"],
            "properties": {
                "form": {
                    "type": "string",
                    "contentMediaType": "application/json",
                    "description": "The form as a JSON string: the VideoGenForm's fields, \
                        and optionally `files` naming kept files ({slot, id, name}, an \
                        artifact the lab store keeps) in place of uploads.",
                    "contentSchema": form
                },
                "init_image": file("The clip's first frame; stands in for the form's \
                    `init_image` ref. One file."),
                "end_image": file("The clip's last frame; stands in for the form's \
                    `end_image` ref. One file."),
                "ref_images": file("A reference picture; the part repeats, in order, after \
                    the form's `ref_images` refs."),
                "control_frames": file("A control frame; the part repeats, in order, after \
                    the form's `control_frames` refs."),
                "ref_audios": file("Reference or driving audio (WAV); the part repeats, in \
                    order, after the form's `ref_audios` refs.")
            },
            "description": "multipart/form-data. The body size is not limited."
        }),
    )
}

pub(crate) fn routes() -> Vec<DocRoute> {
    vec![
        DocRoute {
            response: Resp::Json(|g| g.root_schema_for::<lab::VideoLabModels>()),
            ..route(
                "GET",
                "/video-lab/api/models",
                "List the video models",
                "Every enabled local `image/<id>` row whose `modes` name `vid_gen`, with \
                 what the form needs to shape itself: the flags its container is started \
                 with, which are the form's size, frame, rate, step, CFG and flow-shift \
                 defaults (the lab invents none), the roles of the files it names, its \
                 notes as GET /v1/models publishes them, its container's state, and, once \
                 the container has been probed, the capabilities it reported: what the \
                 loaded pipeline takes for video (`features_by_mode.vid_gen`: a start \
                 image, an end image, control frames, …), its clip formats \
                 (`output_formats_by_mode.vid_gen`, the first its default), the sampler and \
                 scheduler lists, the size bounds and the LoRAs on disk. `hold` says the \
                 GPU hold is on; `timeout_seconds` is the image class's request timeout, \
                 which bounds a clip's job (0 = none). No cloud model is listed: lmgw makes \
                 video only on its own stable-diffusion.cpp rows.",
            )
        },
        DocRoute {
            request: Req::Multipart(group_request),
            response: Resp::Json(|g| {
                g.root_schema_for::<lmgw_api_types::lab_store::LabGroupView>()
            }),
            dialect: Dialect::OpenAi,
            ..route(
                "POST",
                "/video-lab/api/groups",
                "Keep a clip's form and input files as a group",
                "The dashboard's form and its input files as parts of one multipart upload \
                 (`form` as JSON, and a file part per input named by the slot it fills: \
                 `init_image`, `end_image`, `ref_images`, `control_frames`, `ref_audios`), \
                 checked to build the image server's `vid_gen` body and kept in the lab \
                 store as a group of one cell (variant `generate`), answered with no run \
                 yet: nothing is sent. The files are the group's input artifacts, in the \
                 order they are sent; the form may name kept ones instead of uploading them \
                 (`files`: {slot, id, name}). A single slot holds one file, an uploaded \
                 part standing in for a ref; a list slot holds its refs, then its uploaded \
                 parts. The form's fields are the strings the inputs hold (an empty one \
                 says nothing about that setting, so the row's own default applies); \
                 `extra` is a JSON object merged over the body last, objects into objects, \
                 for everything the form has no field for. A form that is no request (no \
                 prompt, no model, a malformed number, only half of the size, an `extra` \
                 that is no JSON object), a missing `form`, two files for a single slot, a \
                 ref the store does not keep and a ref to a file of the wrong kind (its \
                 type named) are a 400 with code video_lab_form; a store that cannot keep \
                 the group a 500 with code lab_store. The body size is not limited.",
            )
        },
        DocRoute {
            path_ints: &["id"],
            response: Resp::Json(|g| g.root_schema_for::<lab::VideoLabAnswer>()),
            dialect: Dialect::OpenAi,
            ..route(
                "POST",
                "/video-lab/api/groups/{id}/run",
                "Run a kept group",
                "The group's one cell: claimed (the group is in flight until its run is \
                 in), its `vid_gen` body built from the stored form with each kept input \
                 file as a data URL, and made by the gateway's video call in process: the \
                 key policy, the GPU hold, the route check (a local image row whose modes \
                 name vid_gen, nothing else), admission, a job submitted on the row's image \
                 server (POST /sdcpp/v1/vid_gen) and followed to its end, and one class \
                 `image` row in the request log. No /v1 route is involved: none serves \
                 video. The request answers when the job ended, which takes minutes; the \
                 job's progress is read on /video-lab/api/groups/{id}/progress meanwhile, \
                 and the image class's request timeout bounds it. The answer is 200 \
                 whatever came of the job: the group, its run inside with the body as \
                 `request` (each input file as `lab-artifact:<id>`, and the `preview` and \
                 `preview_interval` the call added to follow the job), endpoint \
                 `/sdcpp/v1/vid_gen`, the status, code and message of a failure in the \
                 gateway's envelope, the x-lmgw-* headers of a fallback, and on success the \
                 job's result as text (VideoLabResult: `output_format`, `mime_type`, `fps`, \
                 `frame_count`, `job_ms`, and `b64_json` replaced by `lab-artifact:<id>`, \
                 the clip, which /labs/api/artifacts/{id} serves with byte ranges). The \
                 answer is kept even when the client goes away once the job ended; a client \
                 that goes away before cancels the job (the image server's own cancel where \
                 its build has one, else the row's container is stopped when this is its \
                 only request) and leaves the group with no run. `store_error` says why a \
                 run was not kept: it is then there with no id, its clip inline as base64. \
                 No body. 404 not_found for a group that is not the Video lab's, 409 \
                 cell_answered for one that has its run or is being answered (a re-ask is \
                 a new group), 500 cell_unbuilt for a stored form that no longer builds a \
                 request, 404 file_missing for a kept input whose file is gone.",
            )
        },
        DocRoute {
            path_ints: &["id"],
            response: Resp::Json(|g| g.root_schema_for::<lab::VideoLabProgress>()),
            dialect: Dialect::OpenAi,
            ..route(
                "GET",
                "/video-lab/api/groups/{id}/progress",
                "Read a running group's progress",
                "Where the group's job stands while its run route has not answered: \
                 `running`, and the latest report as the Chat's media progress frame \
                 (`phase`: downloading the engine image, unloading another model, loading, \
                 waiting for room, queued, generating; for generating the sampling `pass`, \
                 `step` and `total_steps`, the image server's own `stage` word where its \
                 build reports one, the latest `preview` as a base64 PNG, and what a cancel \
                 would do now). Only the latest report is held, and only while the run \
                 lives: a group that is not running answers `running: false` and no \
                 report, whether it has its run, was stopped or does not exist. 400 \
                 bad_request for an id that is no number.",
            )
        },
    ]
}
