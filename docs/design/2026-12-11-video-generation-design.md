# Video generation via stable-diffusion.cpp (lmgw) — Design

**Date:** 2026-12-11
**Status:** **Built 2026-12-11.** **Not yet run against a
graphics card:** every clip in its tests comes from a
stand-in for the image server, and the dashboard page was compiled but not driven in a browser.
§8 says what was run and what was not.

> Companion to [2026-09-21-image-generation-design.md](2026-09-21-image-generation-design.md)
> ("image §n" below), whose §13 left video as a follow-up,
> [2026-10-21-chat-media-tools-design.md](2026-10-21-chat-media-tools-design.md) ("media §n"),
> whose in-process image call this builds on, and
> [2026-10-16-labs-store-decision-lab-design.md](2026-10-16-labs-store-decision-lab-design.md)
> ("labs-store §n"), whose store keeps the clips.

## 1. Summary

stable-diffusion.cpp makes video with the same server that draws pictures: a row of the image
class whose pipeline is a video model answers `POST /sdcpp/v1/vid_gen` with a job, and the
finished job carries one encoded file. lmgw had the row schema for it (`modes` may name
`vid_gen`) and one recipe (Wan 2.1 T2V 1.3B), and nothing that made a clip.

This change adds:

- **recipes** for every video family upstream documents (§2);
- **a correct published capability** for a video row, and a route check that refuses what such a
  row cannot do (§3);
- **an in-process video call** (§4): the gateway's own path to a clip, with the key policy, the
  GPU hold, admission, cancel, progress and the log row an image call has;
- **the Video lab** (§5): a dashboard page on the lab store, the Image lab's sibling;
- **a load test** for a row that makes video and no still (§6).

It adds **no public route**. No client standard for video has settled (image §13 said so and it
still holds), and a route is a contract that is hard to take back. The in-process call is what
such a route would drive; §7 lists the decision as open.

## 2. Recipes

A recipe names the files of one pipeline and the flags its row starts with (image §7). Upstream
splits its own server recipes by weights: text-to-video and image-to-video weights that differ
are separate recipes, and one checkpoint that does both is one. lmgw's follow that split.

| Family | Recipe keys |
|---|---|
| Wan 2.1 | `wan2.1-t2v-1.3b` (shipped before), `wan2.1-t2v-14b`, `wan2.1-i2v-14b-480p`, `wan2.1-flf2v-14b-720p`, `wan2.1-vace-1.3b`, `wan2.1-vace-14b` |
| Wan 2.2 | `wan2.2-ti2v-5b`, `wan2.2-t2v-a14b`, `wan2.2-i2v-a14b`, `wan2.2-s2v-14b` |
| LTX-2 | `ltx-2.3-dev` |
| HunyuanVideo 1.5 | `hunyuan-video-1.5-t2v`, `hunyuan-video-1.5-i2v` |
| MiniMax-H3 | `minimax-h3-fl2va`, `minimax-h3-ref2va` |
| LingBot-Video | `lingbot-video-dense-1.3b` |

Every row has `modes = ["vid_gen"]`. The 15 new ones live in
`crates/lmgw-core/src/image_recipes/video.rs`.

**Where the values come from.** Every `(repo, file, size, gated)` was read from the Hugging Face
metadata API on 2026-12-11 with `scripts/hf-recipe-check.py`, and the module's literals were
written from those listings by a script. Every flag is from upstream's per-family documentation
at the fetched mainline (`9e2415c`). The existing Wan 1.3B row gains `fps = 16`: Wan's native rate
is 16 frames a second and the server's own default is 24, so the row without it played at one
and a half times its speed.

**No VRAM figures.** Each new recipe's note starts "Not measured yet." lmgw states a figure only
where it measured one, and none of these has been loaded.

**Left out, with the reason:**

- **LTX-2.5.** Its text encoder with the projection, its video VAE and its audio VAE are only in a
  repository the hub gates, and a recipe names un-gated files only.
- **Other weights of pipelines that are here** (Wan 2.1 I2V 720P, FastWan 2.2, Wan 2.2 VACE-Fun,
  the distilled LTX and HunyuanVideo weights, the smaller MiniMax-H3 encoders, LingBot-Video MoE
  30B): a row is edited to name them.
- **The video upscalers** (RelayVSR, SeedVR2). Upstream runs them only as DGL scripts, which lmgw
  does not send.

## 3. Capabilities and the route check

**What was wrong.** A row whose modes named only `vid_gen` published task `video_generation`
together with the endpoint `/v1/images/generations`. That endpoint never served it: the image
server answers a still request to a pipeline without `img_gen` with "current model does not
support img_gen" (read in upstream's source at every build lmgw has pinned). The published
endpoint was a route that always failed.

**What a row publishes now** (`capabilities::for_image`):

| `modes` | task | endpoints | output |
|---|---|---|---|
| `img_gen` (or none) | `image_generation` / `image_edit` | the images routes | `image` |
| `vid_gen` | `video_generation` | **none** | `video` |
| `img_gen`, `vid_gen` | `image_generation` / `image_edit` | the images routes | `image`, `video` |

"A video row" below is one whose modes name `vid_gen` and not `img_gen`
(`ImageModel::video_only`). `modes` is not checked when a row is saved, so a row whose modes name
neither word (an old `txt2img`, a typo) exists; it stays the image row it was published and
served as before this change.

A video row's notes say that no `/v1` route serves video yet, that its clips are made in the
Video lab, its clip defaults (`width`, `height`, `video-frames`, `fps`, `steps`, `cfg-scale`,
`flow-shift`), and, once its container was probed, the clip formats and video inputs its pipeline
reports (`output_formats_by_mode.vid_gen`, `features_by_mode.vid_gen`, both now kept from the
probe).

**The route check.** Two guards, both before admission, so no container is started for a request
that cannot be served:

- `image_route_guard` refuses the images routes for a local row without `img_gen`, in words that
  name the Video lab.
- `video_route_guard` (`RouteCheck::Video`) lets through only a local image row whose modes name
  `vid_gen`. A row of another class, a cloud route and a row that only draws are refused. A
  fallback under the GPU hold is checked the same way: the body is the image server's own, so
  nothing but another video row could answer it.

## 4. The call

`proxy::image_call::video::run` makes one clip inside the gateway. It is an image call's local
half (media §5) with another job, and shares that call's parts rather than copying them:

1. the caller's key policy for the alias;
2. the gate's resolve with `RouteCheck::Video`, which applies the GPU hold;
3. admission, with the stages of bringing the row in reported to the caller;
4. `POST /sdcpp/v1/vid_gen` on the row's container, then `GET /sdcpp/v1/jobs/{id}` until the job
   ends;
5. the clip decoded from `result.b64_json`, with `output_format`, `mime_type`, `fps` and
   `frame_count`;
6. one `request_logs` row of class `image`: zero tokens, one answered request, no `images_out`.

The job loop (`image_call::job`) is now generic over the job's kind: `submit` and `poll` take a
`JobKind { mode, noun, completed }`, with one constant for pictures and one for clips. Cancel
(native, restart or abandon, media §5.4), the stall rule, the one resubmit after a container
that died under the job, and what a partial VRAM grant learns from a finished or failed job are
the image call's own code.

**The body is the caller's.** `VideoCall::body` is the image server's native document. The call
adds only what following the job needs (`preview` and `preview_interval`, by the rule an image
job's preview is chosen with, unless the body names a `preview` itself) and reports what it added,
so a caller's record of the request is the request as sent.

**Progress.** Newer builds answer a poll with a `progress` object (`stage`, `detail`,
`completed`, `total`, `unit`) beside the older `preview` object. The steps are read from the
preview where it has them, else from `progress` when its unit is steps; the stage (`sampling ·
high_noise`, `vae_decode`, `encoding · video`) is passed on as the server's own word, to every
caller's progress, a picture's too. `ToolProgressFrame` gains the optional field `stage`.

**The stall rule reads a clip job differently from a picture job** (`pace::Reads`). A picture
job's pace is read as before this change: from its preview's steps and nothing else, so a
picture job without a preview still has no pace and is not judged. A clip job's pace also takes
its steps from `progress` where it has no preview, and counts a change of stage as the job
advancing, so the decode of a clip's frames and its encoding, which follow the last step and
take far longer than a picture's, each start a gap of their own instead of being measured
against one step. Reading picture jobs the new way would be a change to the image tools (a
preview-off job would become judged, and the bound of a slow stage would shrink); it was not
made.

**The time limit is the class's**, `image.request_timeout_seconds` (1800 unless changed; 0 sets
none), submit to end. A clip takes minutes where a picture takes seconds, and a long one on a
small card can need it raised: the timeout error names the setting and says so. A separate
setting for video was considered and not added, because one limit per class is what the owner
already tunes and nothing measured yet says the two need different values.

## 5. The Video lab

A dashboard page (`/video-lab`, sidebar Labs › Video) with its server at `/video-lab/api/*`
(admin, like every lab):

| Route | What it does |
|---|---|
| `GET /video-lab/api/models` | the enabled rows whose modes name `vid_gen`, with their flags, file roles, notes, container state and probed capabilities |
| `POST /video-lab/api/groups` | keeps the form and its input files as a group of one cell; sends nothing |
| `POST /video-lab/api/groups/{id}/run` | runs the group's cell through §4 and keeps the answer |
| `GET /video-lab/api/groups/{id}/progress` | where the running job stands |

**The form** (`lmgw_api_types::video_lab::VideoGenForm`) has the fields of the native body:
prompt, negative prompt, width, height, frames, fps, steps, CFG scale, flow shift, seed, sampler,
scheduler, high-noise steps, output format and compression, LoRA rows with a high-noise flag, and
"More fields", a JSON object merged over the body last for everything without a field
(`strength`, `moe_boundary`, `vace_strength`, `vae_tiling_params`, …). One function,
`native_body`, builds the document for the server and for the page's request panel. An empty
field is left out, so the row's own default applies; the page prefills from the row's flags and
invents no number.

**Input files** go in five slots, named as the native body names them: `init_image`,
`end_image`, `ref_images`, `control_frames`, `ref_audios`. The upload is multipart: `form` as
JSON and one part per file, named by its slot. A file is kept as the group's input and sent to
the image server as a `data:` URL; the kept request holds its `lab-artifact:<id>` instead. A
re-opened group or a preset names kept files by reference, so nothing is uploaded twice. A
single slot holds one file; a list slot holds its kept files, then its uploads.

**The clip is kept under the image server's word for its type.** The store's sniffer reads a
WebM as `audio/webm` (the EBML header does not say which), so a clip is stored with a declared
type (`NewArtifact::Typed`), and only the four the image server makes are accepted: `video/webm`,
`image/webp`, `video/x-msvideo`, `video/mp4`. Anything else is kept as plain bytes. Global
sniffing was left alone, because changing it would change what the Audio lab's uploads are kept
as.

**The run's record** follows labs-store Decision 20: the run route answers 200 with the group
whatever came of the job. A clip is an output artifact and the answer is the job's `result` with
the clip's reference where its base64 was. A failed job or a refused route is kept as the
gateway's error envelope with its status. The run's endpoint is `/sdcpp/v1/vid_gen`: the image
server's route, since no route of lmgw's was called.

**Progress** is read by the page once a second while its run is out. Only the latest report of
each running group is held, in memory, and it goes when the run's handler ends. A lab store table
for it was not added: the report is worth nothing once the job has ended.

**Stop** aborts the page's request. The handler is dropped, the call with it, and the job is
cancelled by its guard. The group then has no run and can be opened in the form again.

**What the lab store gained:** lab kind `video` (migration 0123), preset kind `video_prompt`, a
CSV export with the clip's columns, and the files export for clips.

## 6. The load test

`local_model_test` on an image row whose modes name `vid_gen` and not `img_gen` makes one clip
through §4: 256×256, 5 frames, 4 steps, seed 42. It answers `ModelTest::VideoPassed` with the
frames asked for and made, the rate, the format, the bytes, the job's time and the whole time.
Before this change such a row was refused by the test ("does not serve `img_gen`"), so nothing
proved that it loads. A row that names both modes is tested with a still, as before. Five frames
is on Wan's, HunyuanVideo's and LingBot's grid (4n+1) and MiniMax-H3's (17n+5); LTX rounds it to
its own (8n+1). **The size and the frame count have not been run on a pipeline**, and a family
that refuses them needs its own values here.

## 7. Open, and out of scope

**Open decisions:**

0. **The five-second bound on a submit.** Every submit and every poll of a job must be answered
   within `vram::CONTROL_TIMEOUT` (5 s), or the image server counts as one that stopped working
   and, when the call is its only request, its container is stopped. The image server decodes a
   request's input files before it answers the submit (read in upstream's `routes_sdcpp.cpp` at
   `9e2415c`). A text-to-video request has none. One with many control frames or long audio
   carries tens of megabytes as `data:` URLs, and nothing here measured how long that submit
   takes. If it comes near five seconds, a clip's submit needs a bound of its own, and the
   question is which (a fixed longer one, or one that grows with the body). To be measured on the
   first run with a VACE or S2V pipeline.
1. **A public video route.** Not built. If one is wanted, the questions are its shape (OpenAI's
   `/v1/videos` job contract, or lmgw's own), where a finished clip lives until it is fetched, and
   what a key may spend on it. §4 is the call it would drive.
2. **A Chat tool** (`video__generate`, beside the image tools of media §4). Not built: a turn
   that waits minutes for a clip needs a decision on how the thread behaves meanwhile.
3. **A unit for cost.** A clip's log row counts one answered request. A price per clip or per
   second of video would need a billable unit (billable-units design).

**Known limits of the lab as built:**

- **A run is one HTTP request that stays silent until the clip is made**, as an image request
  is, but for minutes. A proxy between the browser and lmgw that cuts an idle request drops the
  run and with it the job. A run that goes on without its request (answered at once, followed by
  the progress route, stopped by a route of its own) is the alternative; it was not built,
  because the other labs' runs and the `/v1` image routes have the same shape today.
- **A run that is dropped leaves no log row** (a Stop, a closed page): the call's row is written
  when the call ends, and a dropped handler ends before it. The image call behaves the same;
  only the abandoned-request counter moves.
- **A row whose preview mode is `vae`** decodes the latent at every step for the preview. On a
  clip that is every frame, so such a row is slow in the lab. The default (`proj`) is not.

**Out of scope here:** the video upscalers and LTX-2.5 (§2); `ref_videos` and `ref_video_audios`,
input slots upstream's mainline lists (`9e2415c`), reachable through "More fields" as `data:`
URLs but without file pickers; measured VRAM figures for the new recipes.

## 8. What was run

On a test machine without a graphics card, a browser or a wasm toolchain:

- `cargo clippy -D warnings`, all targets, for `lmgw-core`, `lmgw-api-types`, and for `lmgw-ui`
  and `lmgw-ui-kit` built for the host;
- every unit test of `lmgw-api-types`, `lmgw-ui` and `lmgw-ui-kit` (host), and `lmgw-core`'s unit
  tests under the filters `image_call`, `capabilities`, `labs`, `image_recipes`, `openapi`,
  `video`, `modelinfo`, `web::`, `mcp::ingress::progress`, `config::` and `ops::`;
- the integration modules `video_lab`, `image_backend`, `image_recipes`, `migrations`,
  `models_endpoint`, `capabilities_*`, `media_tools`, `image_lab`, `labs_*`, `lab_presets*`,
  `openapi_*`, `web_pages`, `route_walk`, `router`, `self_admin*`, `mcp_selfadmin`,
  `runtime_registry` and `models_full_wire`;
- one independent review of the diff. What it found is fixed (a row whose modes name neither
  word stays an image row, §3; a picture job's stall rule is read as before, §4; an uploaded
  file is held to its slot's kind; a caller's `preview_interval` is kept) or listed in §7.

**Not run:** a clip on a real pipeline of any family; the dashboard page in a browser; the wasm
build of the dashboard; `lmgw-core`'s whole unit suite (its document-conversion tests need the
reader executable that only a workspace build makes); the workspace gate; the Windows compile
check.

The first run on a graphics card should confirm, per family tried: that the recipe's files load,
that the load test's 256×256 five-frame clip is accepted, which clip formats the build reports,
how long a submit with input files takes (§7, item 0), and what the pipeline needs in VRAM, so
the recipe's note can state a figure.
