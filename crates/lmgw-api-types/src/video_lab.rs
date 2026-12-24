//! The Video lab's request contract (video-generation design §5): the form
//! the page fills in, and the one function that turns it into the body
//! stable-diffusion.cpp's `POST /sdcpp/v1/vid_gen` receives.
//!
//! It lives in the shared crate for the reason the Image lab's does: the
//! page's "Request" panel is only worth reading if it shows what will be
//! sent, and what is sent is built on the server (`web::video_lab`). One
//! builder, [`VideoGenForm::native_body`], is used by both.
//!
//! Unlike the Image lab's, the body is not an OpenAI route's: no `/v1` route
//! serves video, so the lab's job goes to the image server's own route and
//! the document is its native one, field for field (api.md "`vid_gen`",
//! read at `c678dfe`, `a3c49b1` and `9e2415c`: `prompt`, `negative_prompt`,
//! `width`, `height`, `seed`, `video_frames`, `fps`, `sample_params`,
//! `high_noise_sample_params`, `lora`, `init_image`, `end_image`,
//! `ref_images`, `control_frames`, `output_format`, `output_compression`
//! are in all three; `ref_audios` is in the two later ones). An empty field
//! is left out, so the row's own default applies. What the form has no
//! field for goes in [`VideoGenForm::extra`], a JSON object merged over the
//! body last.

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::lab_store::{title_of, LabFileRef, LabGroupView};

/// The image server's route a clip's job is submitted on: what a kept run
/// names as its endpoint. Not a route of lmgw's.
pub const VID_GEN_ENDPOINT: &str = "/sdcpp/v1/vid_gen";

/// The plan's variant of a clip: one cell.
pub const GENERATE_VARIANT: &str = "generate";

/// One row of the optional LoRA table.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct VideoLoraRow {
    /// A name from the probed `loras` list, or a path the server can
    /// resolve under its `--lora-model-dir`.
    pub path: String,
    /// Blank leaves the server's own multiplier in place.
    pub multiplier: String,
    /// Applies to the high-noise stage only (`lora[].is_high_noise`): a Wan
    /// 2.2 A14B acceleration LoRA comes as a high-noise and a low-noise
    /// file.
    pub high_noise: bool,
}

/// Everything the lab's form collects, as typed. Numbers travel as the
/// strings the inputs hold: an empty field means "say nothing about this",
/// not zero, and a malformed one is reported as a message.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct VideoGenForm {
    /// The public alias of the image row (`image/<id>`). Not part of the
    /// body: the row's container is the one the job is submitted to.
    pub model: String,
    pub prompt: String,
    pub negative_prompt: String,
    pub width: String,
    pub height: String,
    /// `video_frames`: the length asked for, which the model aligns itself
    /// (Wan to 4n+1).
    pub frames: String,
    pub fps: String,
    pub steps: String,
    pub cfg_scale: String,
    /// `sample_params.flow_shift`.
    pub flow_shift: String,
    /// Blank says nothing; `-1` is the server's spelling for a new random
    /// seed on every run.
    pub seed: String,
    pub sampler: String,
    pub scheduler: String,
    /// `high_noise_sample_params.sample_steps`, for a pipeline with a
    /// high-noise model (Wan 2.2 A14B); `-1` lets `moe_boundary` split the
    /// steps.
    pub high_noise_steps: String,
    pub output_format: String,
    pub output_compression: String,
    pub loras: Vec<VideoLoraRow>,
    /// A JSON object merged over the body last, objects into objects:
    /// everything the form has no field for (`strength`, `moe_boundary`,
    /// `vace_strength`, `vae_tiling_params`, `cache_mode`, …). Blank adds
    /// nothing.
    pub extra: String,
}

/// An input slot of a clip's request: the native body's key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum VideoSlot {
    /// The clip's first frame (image to video).
    InitImage,
    /// Its last frame (first and last frame to video).
    EndImage,
    /// Reference pictures, in order (`<Picture 1>`, `<Picture 2>` in a
    /// MiniMax-H3 prompt).
    RefImages,
    /// The frames a VACE pipeline is steered by, in order.
    ControlFrames,
    /// Reference or driving audio, WAV (Wan 2.2 S2V, MiniMax-H3).
    RefAudios,
}

impl VideoSlot {
    pub const ALL: [Self; 5] = [
        Self::InitImage,
        Self::EndImage,
        Self::RefImages,
        Self::ControlFrames,
        Self::RefAudios,
    ];

    /// The native body's key, and the name of the upload's part.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InitImage => "init_image",
            Self::EndImage => "end_image",
            Self::RefImages => "ref_images",
            Self::ControlFrames => "control_frames",
            Self::RefAudios => "ref_audios",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }

    /// Whether the slot takes several files (an array in the body).
    pub fn many(self) -> bool {
        matches!(
            self,
            Self::RefImages | Self::ControlFrames | Self::RefAudios
        )
    }

    /// Whether its files are audio; pictures otherwise.
    pub fn audio(self) -> bool {
        self == Self::RefAudios
    }

    /// The slot in the form's words.
    pub fn label(self) -> &'static str {
        match self {
            Self::InitImage => "Start image",
            Self::EndImage => "End image",
            Self::RefImages => "Reference images",
            Self::ControlFrames => "Control frames",
            Self::RefAudios => "Audio",
        }
    }
}

/// What goes where the body names a file, per slot: a `data:` URL when the
/// body is sent, `lab-artifact:<id>` when it is kept, a file's name when the
/// page previews it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VideoInputs {
    pub init_image: Option<String>,
    pub end_image: Option<String>,
    pub ref_images: Vec<String>,
    pub control_frames: Vec<String>,
    pub ref_audios: Vec<String>,
}

impl VideoInputs {
    /// Put `value` in `slot`: a single slot keeps the last one given.
    pub fn put(&mut self, slot: VideoSlot, value: String) {
        match slot {
            VideoSlot::InitImage => self.init_image = Some(value),
            VideoSlot::EndImage => self.end_image = Some(value),
            VideoSlot::RefImages => self.ref_images.push(value),
            VideoSlot::ControlFrames => self.control_frames.push(value),
            VideoSlot::RefAudios => self.ref_audios.push(value),
        }
    }
}

/// Parse a number out of a form field, naming the field when it does not.
fn num<T: std::str::FromStr>(label: &str, raw: &str) -> Result<Option<T>, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    raw.parse::<T>()
        .map(Some)
        .map_err(|_| format!("{label}: '{raw}' is not a number"))
}

fn text(raw: &str) -> Option<&str> {
    let raw = raw.trim();
    (!raw.is_empty()).then_some(raw)
}

/// `over` merged into `base`: an object into an object key by key, anything
/// else replacing what was there.
fn merge(base: &mut Map<String, Value>, over: Map<String, Value>) {
    for (k, v) in over {
        match (base.get_mut(&k), v) {
            (Some(Value::Object(b)), Value::Object(o)) => merge(b, o),
            (_, v) => {
                base.insert(k, v);
            }
        }
    }
}

impl VideoGenForm {
    /// `(width, height)`, or `None` when the form says nothing. Both or
    /// neither: lmgw has no number to fill a missing half with.
    pub fn size(&self) -> Result<Option<(i64, i64)>, String> {
        let w: Option<i64> = num("Width", &self.width)?;
        let h: Option<i64> = num("Height", &self.height)?;
        match (w, h) {
            (Some(w), Some(h)) => Ok(Some((w, h))),
            (None, None) => Ok(None),
            _ => Err("Width and height go together: set both or neither".into()),
        }
    }

    /// [`Self::extra`] as the object it is, `None` when blank.
    pub fn extra_object(&self) -> Result<Option<Map<String, Value>>, String> {
        let Some(raw) = text(&self.extra) else {
            return Ok(None);
        };
        match serde_json::from_str::<Value>(raw) {
            Ok(Value::Object(m)) => Ok(Some(m)),
            Ok(_) => Err(
                "More fields: a JSON object is needed, e.g. {\"moe_boundary\": 0.9}".to_string(),
            ),
            Err(e) => Err(format!("More fields: not valid JSON ({e})")),
        }
    }

    /// The body without its prompt and inputs: every number checked, the
    /// extra object merged last. What a preset must be able to build.
    fn settings(&self) -> Result<Map<String, Value>, String> {
        let mut body = Map::new();
        if let Some(np) = text(&self.negative_prompt) {
            body.insert("negative_prompt".into(), json!(np));
        }
        if let Some((w, h)) = self.size()? {
            body.insert("width".into(), json!(w));
            body.insert("height".into(), json!(h));
        }
        if let Some(n) = num::<i64>("Frames", &self.frames)? {
            body.insert("video_frames".into(), json!(n));
        }
        if let Some(n) = num::<i64>("FPS", &self.fps)? {
            body.insert("fps".into(), json!(n));
        }
        if let Some(seed) = num::<i64>("Seed", &self.seed)? {
            body.insert("seed".into(), json!(seed));
        }

        let mut sample = Map::new();
        if let Some(steps) = num::<i64>("Steps", &self.steps)? {
            sample.insert("sample_steps".into(), json!(steps));
        }
        if let Some(m) = text(&self.sampler) {
            sample.insert("sample_method".into(), json!(m));
        }
        if let Some(s) = text(&self.scheduler) {
            sample.insert("scheduler".into(), json!(s));
        }
        if let Some(shift) = num::<f64>("Flow shift", &self.flow_shift)? {
            sample.insert("flow_shift".into(), json!(shift));
        }
        if let Some(cfg) = num::<f64>("CFG scale", &self.cfg_scale)? {
            sample.insert("guidance".into(), json!({ "txt_cfg": cfg }));
        }
        if !sample.is_empty() {
            body.insert("sample_params".into(), Value::Object(sample));
        }
        if let Some(steps) = num::<i64>("High-noise steps", &self.high_noise_steps)? {
            body.insert(
                "high_noise_sample_params".into(),
                json!({ "sample_steps": steps }),
            );
        }

        let mut loras: Vec<Value> = Vec::new();
        for row in &self.loras {
            let Some(path) = text(&row.path) else {
                continue;
            };
            let mut l = Map::new();
            l.insert("path".into(), json!(path));
            if let Some(mult) = num::<f64>("A LoRA's multiplier", &row.multiplier)? {
                l.insert("multiplier".into(), json!(mult));
            }
            if row.high_noise {
                l.insert("is_high_noise".into(), json!(true));
            }
            loras.push(Value::Object(l));
        }
        if !loras.is_empty() {
            body.insert("lora".into(), Value::Array(loras));
        }

        if let Some(f) = text(&self.output_format) {
            body.insert("output_format".into(), json!(f));
        }
        if let Some(c) = num::<i64>("Compression", &self.output_compression)? {
            body.insert("output_compression".into(), json!(c));
        }
        if let Some(extra) = self.extra_object()? {
            merge(&mut body, extra);
        }
        Ok(body)
    }

    /// The exact `POST /sdcpp/v1/vid_gen` document, `inputs` where the body
    /// names its files. A slot the extra object also sets is the extra
    /// object's: it merges last.
    pub fn native_body(&self, inputs: &VideoInputs) -> Result<Map<String, Value>, String> {
        if self.model.trim().is_empty() {
            return Err("A model is needed".into());
        }
        let prompt = self.prompt.trim();
        if prompt.is_empty() {
            return Err("A prompt is needed".into());
        }
        let mut body = Map::new();
        body.insert("prompt".into(), json!(prompt));
        if let Some(v) = &inputs.init_image {
            body.insert("init_image".into(), json!(v));
        }
        if let Some(v) = &inputs.end_image {
            body.insert("end_image".into(), json!(v));
        }
        for (key, list) in [
            ("ref_images", &inputs.ref_images),
            ("control_frames", &inputs.control_frames),
            ("ref_audios", &inputs.ref_audios),
        ] {
            if !list.is_empty() {
                body.insert(key.into(), json!(list));
            }
        }
        // After the prompt and the inputs, so the settings (and the extra
        // object at their end) read in the order the form shows them and win
        // where they name the same key.
        merge(&mut body, self.settings()?);
        Ok(body)
    }

    /// What the form says that does not read, without asking for a model or
    /// a prompt: what a saved preset must not hold.
    pub fn check_fields(&self) -> Result<(), String> {
        self.settings().map(|_| ())
    }

    /// The group's title: the prompt's first line.
    pub fn title(&self) -> String {
        title_of(&self.prompt).unwrap_or_else(|| "(no prompt)".into())
    }
}

/// One model the Video lab can make a clip with: an enabled image row whose
/// `modes` name `vid_gen`. `C` is the shape of the probed capabilities, as
/// in [`ImageLabModel`](crate::image_lab::ImageLabModel).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(rename = "VideoLabModel"))]
pub struct VideoLabModel<C = crate::status::ImageCapabilities> {
    /// The alias the lab asks (`image/<id>`).
    #[serde(default)]
    pub name: String,
    /// The row's model id.
    #[serde(default)]
    pub model_id: String,
    /// The model's task, as `GET /v1/models` reports it.
    #[serde(default)]
    pub task: String,
    /// The row's pipelines (`vid_gen`, or `img_gen` and `vid_gen`), as the
    /// operator declared them.
    #[serde(default)]
    pub modes: Vec<String>,
    /// The flags the row's container is started with (`width`, `height`,
    /// `video_frames`, `fps`, `steps`, `cfg_scale`, `flow_shift`,
    /// `sampling_method`, `scheduler` are the form's defaults when set).
    #[serde(default)]
    pub args: serde_json::Map<String, Value>,
    /// The `files` keys the row names (`diffusion_model`,
    /// `high_noise_diffusion_model`, `clip_vision`, `audio_encoder`, …):
    /// what the pipeline was given, by role.
    #[serde(default)]
    pub files: Vec<String>,
    /// What the gateway noticed about the model, one sentence each.
    #[serde(default)]
    pub notes: Vec<String>,
    /// The row's container state (`starting`, `ready`, `stopping`); `null`
    /// when it has none running.
    #[serde(default)]
    pub state: Option<String>,
    /// Non-fatal problems the running container's start found.
    #[serde(default)]
    pub warnings: Vec<String>,
    /// What the running container reported about its loaded pipeline;
    /// `null` until a container has been probed.
    #[serde(default)]
    pub image_capabilities: Option<C>,
}

/// `GET /video-lab/api/models`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(rename = "VideoLabModels"))]
pub struct VideoLabModels<C = crate::status::ImageCapabilities> {
    #[serde(default)]
    pub models: Vec<VideoLabModel<C>>,
    /// The image models directory on the gateway's host.
    #[serde(default)]
    pub models_dir: String,
    /// The GPU hold is on: local image models are paused.
    #[serde(default)]
    pub hold: bool,
    /// The image class's request timeout in seconds, which bounds a clip's
    /// job from submit to end; 0 = none.
    #[serde(default)]
    pub timeout_seconds: u64,
}

/// One kept input of a group: the slot it fills and the file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct VideoLabFile {
    pub slot: VideoSlot,
    /// The artifact (`/labs/api/artifacts/{id}`).
    pub id: i64,
    /// The upload's file name.
    pub name: String,
}

impl VideoLabFile {
    pub fn file(&self) -> LabFileRef {
        LabFileRef {
            id: self.id,
            name: self.name.clone(),
        }
    }
}

/// A group's form: the page's form and its input files as kept files, in
/// the order they are sent. Also what the upload's `form` part takes, so a
/// re-opened group names its kept files instead of uploading them again; an
/// uploaded part of a single slot stands in for the ref, and one of a list
/// slot is added after the refs.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct VideoLabForm {
    #[serde(flatten)]
    pub form: VideoGenForm,
    #[serde(default)]
    pub files: Vec<VideoLabFile>,
}

/// What a kept run's answer is when the clip was made: the image server's
/// `result` of the job, with the clip's kept file named where its base64
/// was.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct VideoLabResult {
    /// `webm`, `webp` (animated), `avi`, `mp4`.
    pub output_format: String,
    pub mime_type: String,
    /// The playback rate the clip was encoded with.
    pub fps: Option<f64>,
    /// The frames in the clip, after the model's own alignment.
    pub frame_count: Option<u64>,
    /// The job's own time on the image server: generation and encoding,
    /// without its queue and without loading the model.
    pub job_ms: Option<u64>,
    /// `lab-artifact:<id>` of the kept clip; the clip itself as base64 in a
    /// run the store could not keep.
    pub b64_json: String,
}

/// What `POST /video-lab/api/groups/{id}/run` answers once the job was
/// asked for, whatever came of it (labs-store Decision 20): the kept group
/// with its run. Only the lab's own refusals keep their status.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct VideoLabAnswer {
    /// The group, its one run inside. A run the store could not keep is
    /// there with no `id` and its clip inline as `b64_json`.
    pub group: LabGroupView,
    /// Why the run was not kept. The answer is the job's all the same.
    pub store_error: Option<String>,
}

/// `GET /video-lab/api/groups/{id}/progress`: where the group's job stands.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct VideoLabProgress {
    /// The group's request is out: its run route has not answered yet.
    pub running: bool,
    /// The latest report of the running job: its stage, its steps, its
    /// preview. `null` before the first, and once the run is in.
    pub progress: Option<crate::chat_media::ToolProgressFrame>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> VideoGenForm {
        VideoGenForm {
            model: "image/wan2.1-t2v-1.3b".into(),
            prompt: "a lovely cat".into(),
            ..Default::default()
        }
    }

    #[test]
    fn a_bare_form_sends_the_prompt_and_nothing_else() {
        let body = base().native_body(&VideoInputs::default()).unwrap();
        assert_eq!(Value::Object(body), json!({"prompt": "a lovely cat"}));
    }

    #[test]
    fn every_field_lands_under_its_native_key() {
        let f = VideoGenForm {
            negative_prompt: "blurry".into(),
            width: "832".into(),
            height: "480".into(),
            frames: "33".into(),
            fps: "16".into(),
            steps: "20".into(),
            cfg_scale: "6".into(),
            flow_shift: "3.0".into(),
            seed: "42".into(),
            sampler: "euler".into(),
            scheduler: "simple".into(),
            high_noise_steps: "-1".into(),
            output_format: "webm".into(),
            output_compression: "90".into(),
            loras: vec![
                VideoLoraRow {
                    path: "lightx2v_high".into(),
                    multiplier: "1".into(),
                    high_noise: true,
                },
                VideoLoraRow {
                    path: "  ".into(),
                    multiplier: "1".into(),
                    high_noise: false,
                },
                VideoLoraRow {
                    path: "lightx2v_low".into(),
                    multiplier: String::new(),
                    high_noise: false,
                },
            ],
            ..base()
        };
        let body = Value::Object(f.native_body(&VideoInputs::default()).unwrap());
        assert_eq!(
            body,
            json!({
                "prompt": "a lovely cat",
                "negative_prompt": "blurry",
                "width": 832,
                "height": 480,
                "video_frames": 33,
                "fps": 16,
                "seed": 42,
                "sample_params": {
                    "sample_steps": 20,
                    "sample_method": "euler",
                    "scheduler": "simple",
                    "flow_shift": 3.0,
                    "guidance": {"txt_cfg": 6.0},
                },
                "high_noise_sample_params": {"sample_steps": -1},
                "lora": [
                    {"path": "lightx2v_high", "multiplier": 1.0, "is_high_noise": true},
                    {"path": "lightx2v_low"},
                ],
                "output_format": "webm",
                "output_compression": 90,
            })
        );
        // The model is the row asked, never a field of the image server's
        // body.
        assert!(body.get("model").is_none());
    }

    #[test]
    fn inputs_go_where_the_body_names_its_files() {
        let mut inputs = VideoInputs::default();
        inputs.put(VideoSlot::InitImage, "lab-artifact:1".into());
        inputs.put(VideoSlot::InitImage, "lab-artifact:2".into());
        inputs.put(VideoSlot::EndImage, "lab-artifact:3".into());
        inputs.put(VideoSlot::RefImages, "lab-artifact:4".into());
        inputs.put(VideoSlot::RefImages, "lab-artifact:5".into());
        inputs.put(VideoSlot::ControlFrames, "lab-artifact:6".into());
        inputs.put(VideoSlot::RefAudios, "lab-artifact:7".into());
        let body = Value::Object(base().native_body(&inputs).unwrap());
        assert_eq!(body["init_image"], "lab-artifact:2", "a single slot's last");
        assert_eq!(body["end_image"], "lab-artifact:3");
        assert_eq!(
            body["ref_images"],
            json!(["lab-artifact:4", "lab-artifact:5"])
        );
        assert_eq!(body["control_frames"], json!(["lab-artifact:6"]));
        assert_eq!(body["ref_audios"], json!(["lab-artifact:7"]));
        for slot in VideoSlot::ALL {
            assert_eq!(VideoSlot::parse(slot.as_str()), Some(slot));
            assert!(body.get(slot.as_str()).is_some(), "{}", slot.as_str());
        }
        assert_eq!(VideoSlot::parse("mask_image"), None);
        assert!(!VideoSlot::InitImage.many() && VideoSlot::ControlFrames.many());
        assert!(VideoSlot::RefAudios.audio() && !VideoSlot::RefImages.audio());
    }

    #[test]
    fn the_extra_object_merges_last_objects_into_objects() {
        let f = VideoGenForm {
            steps: "20".into(),
            cfg_scale: "5".into(),
            extra: r#"{"moe_boundary": 0.9,
                       "sample_params": {"eta": 0.5, "sample_steps": 4,
                                         "guidance": {"img_cfg": 2.0}},
                       "vae_tiling_params": {"enabled": true, "temporal_tiling": true}}"#
                .into(),
            ..base()
        };
        let body = Value::Object(f.native_body(&VideoInputs::default()).unwrap());
        assert_eq!(body["moe_boundary"], 0.9);
        // Merged into what the fields built, and winning where both say.
        assert_eq!(
            body["sample_params"],
            json!({"sample_steps": 4, "eta": 0.5,
                   "guidance": {"txt_cfg": 5.0, "img_cfg": 2.0}})
        );
        assert_eq!(body["vae_tiling_params"]["temporal_tiling"], true);

        for (extra, want) in [("[1, 2]", "JSON object"), ("{\"a\": ", "not valid JSON")] {
            let f = VideoGenForm {
                extra: extra.into(),
                ..base()
            };
            let e = f.native_body(&VideoInputs::default()).unwrap_err();
            assert!(e.contains("More fields") && e.contains(want), "{e}");
        }
    }

    #[test]
    fn half_a_size_a_bad_number_and_a_missing_prompt_are_named() {
        let none = VideoInputs::default();
        let f = VideoGenForm {
            width: "832".into(),
            ..base()
        };
        assert!(f
            .native_body(&none)
            .unwrap_err()
            .contains("both or neither"));
        let f = VideoGenForm {
            frames: "many".into(),
            ..base()
        };
        assert!(f.native_body(&none).unwrap_err().contains("Frames"));
        let f = VideoGenForm {
            prompt: "   ".into(),
            ..base()
        };
        assert!(f.native_body(&none).unwrap_err().contains("prompt"));
        let f = VideoGenForm {
            model: String::new(),
            ..base()
        };
        assert!(f.native_body(&none).unwrap_err().contains("model"));
    }

    #[test]
    fn a_preset_needs_no_model_or_prompt_but_its_fields_must_read() {
        assert!(VideoGenForm::default().check_fields().is_ok());
        let f = VideoGenForm {
            fps: "fast".into(),
            ..Default::default()
        };
        assert!(f.check_fields().unwrap_err().contains("FPS"));
        let f = VideoGenForm {
            extra: "nope".into(),
            ..Default::default()
        };
        assert!(f.check_fields().is_err());
        assert_eq!(
            VideoGenForm {
                prompt: "\n a cat \n on a mat".into(),
                ..Default::default()
            }
            .title(),
            "a cat"
        );
    }

    #[test]
    fn a_group_form_keeps_the_fields_flat_and_its_files_by_slot() {
        let f = VideoLabForm {
            form: base(),
            files: vec![VideoLabFile {
                slot: VideoSlot::InitImage,
                id: 4,
                name: "cat.png".into(),
            }],
        };
        let v = serde_json::to_value(&f).unwrap();
        assert_eq!(v["prompt"], "a lovely cat", "the form's fields stay flat");
        assert_eq!(
            v["files"],
            json!([{"slot": "init_image", "id": 4, "name": "cat.png"}])
        );
        let back: VideoLabForm = serde_json::from_value(v).unwrap();
        assert_eq!(back, f);
        assert_eq!(back.files[0].file().id, 4);
        let plain: VideoLabForm =
            serde_json::from_str(r#"{"model":"image/wan","prompt":"a cat"}"#).unwrap();
        assert!(plain.files.is_empty());
    }
}
