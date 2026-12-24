//! The shipped recipes of the video pipelines (video-generation design §2):
//! every family stable-diffusion.cpp documents as a video model, one row per
//! pipeline that loads different weights, the way upstream's own server
//! recipes split them (`examples/server/recipes/README.md`: separate
//! text-to-video and image-to-video weights are separate recipes, one
//! checkpoint that does both is one).
//!
//! | Family | Rows |
//! |---|---|
//! | Wan 2.1 | T2V 1.3B (in the parent module, the first one shipped), T2V 14B, I2V 14B 480P, FLF2V 14B 720P, VACE 1.3B, VACE 14B |
//! | Wan 2.2 | TI2V 5B, T2V A14B, I2V A14B, S2V 14B |
//! | LTX-2 | LTX-2.3 dev |
//! | HunyuanVideo 1.5 | T2V, I2V |
//! | MiniMax-H3 | FL2VA, Ref2VA |
//! | LingBot-Video | Dense 1.3B |
//!
//! **What is not here, and why.** LTX-2.5: its Gemma 4 encoder with the
//! projection, its conv video VAE and its audio VAE are only in
//! `Lightricks/LTX-2.5`, which the hub gates (`gated: auto`), and a recipe
//! names un-gated files only. The Wan 2.1 I2V 720P model, FastWan 2.2,
//! Wan 2.2 VACE-Fun, the distilled LTX and HunyuanVideo weights, the
//! MiniMax-H3 4B encoders and LingBot-Video MoE 30B are other weights of
//! pipelines that are here: a row is edited to name them. The video
//! upscalers (RelayVSR, SeedVR2) run only as DGL scripts, which lmgw does not
//! send.
//!
//! **Every `(repo, file, size_bytes, gated)`** was read from the hub's public
//! metadata API on **2026-12-11** with `scripts/hf-recipe-check.py`, and
//! this file's literals were written from those listings by a script, not by
//! hand. **Every `args` value** is from upstream's per-family docs
//! (`docs/models/wan.md`, `ltx2.md`, `hunyuan_video.md`, `minimax_h3.md`,
//! `lingbot_video.md`, read at `9e2415c`), the example command of the
//! variant, and only where it departs from sd-server's own defaults; `fps
//! 16` on the Wan 2.1 and Wan 2.2 14B rows is from upstream's server recipes
//! (`examples/server/recipes/wan21-t2v.json` and its siblings), because the
//! examples set none and sd-server's default is 24. Every flag is in the
//! embedded `c678dfe` help, so the rows load on every build lmgw has pinned.
//!
//! **Nothing here was run.** No row's VRAM, speed or output was measured:
//! each note says so, and the first run on a card is the measurement.

use lmgw_api_types::chat_media::PromptStyle;

use super::{ImageRecipe, ImageRecipeAlternative, ImageRecipeComponent, RecipeArg, QWEN25_VL_LLM};

/// The video rows, after the parent module's.
pub(super) const RECIPES: &[ImageRecipe] = &[
    // -----------------------------------------------------------------------
    ImageRecipe {
        key: "wan2.1-t2v-14b",
        display_name: "Wan 2.1 T2V 14B",
        description: "A prompt to a clip, with the large Wan 2.1 transformer: the same pipeline \
                      as the 1.3B row with ten times the parameters, for a card that holds it.",
        components: &[
            ImageRecipeComponent {
                role: "diffusion_model",
                repo: "city96/Wan2.1-T2V-14B-gguf",
                file: "wan2.1-t2v-14b-Q8_0.gguf",
                size_bytes: 15_879_461_504,
                gated: false,
                note: "the 14B transformer at the quant upstream's example uses; the smaller \
                       quants trade quality for room",
                alternatives: &[
                    ImageRecipeAlternative {
                        file: "wan2.1-t2v-14b-Q4_K_M.gguf",
                        size_bytes: 10_124_581_504,
                        label: "Q4_K_M",
                    },
                    ImageRecipeAlternative {
                        file: "wan2.1-t2v-14b-Q5_K_M.gguf",
                        size_bytes: 11_264_907_904,
                        label: "Q5_K_M",
                    },
                    ImageRecipeAlternative {
                        file: "wan2.1-t2v-14b-Q6_K.gguf",
                        size_bytes: 12_476_504_704,
                        label: "Q6_K",
                    },
                ],
            },
            ImageRecipeComponent {
                role: "vae",
                repo: "Comfy-Org/Wan_2.1_ComfyUI_repackaged",
                file: "split_files/vae/wan_2.1_vae.safetensors",
                size_bytes: 253_815_318,
                gated: false,
                note: "the Wan 2.1 autoencoder, which every Wan model but the 2.2 TI2V 5B \
                       decodes with, shared by those rows; upstream warns it is the VRAM-hungry \
                       part of the pipeline, and files.taesd is the escape hatch if it does not \
                       fit",
                alternatives: &[],
            },
            ImageRecipeComponent {
                role: "t5xxl",
                repo: "city96/umt5-xxl-encoder-gguf",
                file: "umt5-xxl-encoder-Q8_0.gguf",
                size_bytes: 6_043_068_256,
                gated: false,
                note: "umT5, the prompt encoder every Wan pipeline loads through --t5xxl, shared \
                       by all the Wan rows",
                alternatives: &[
                    ImageRecipeAlternative {
                        file: "umt5-xxl-encoder-Q4_K_M.gguf",
                        size_bytes: 3_655_145_312,
                        label: "Q4_K_M",
                    },
                    ImageRecipeAlternative {
                        file: "umt5-xxl-encoder-Q5_K_M.gguf",
                        size_bytes: 4_145_878_880,
                        label: "Q5_K_M",
                    },
                    ImageRecipeAlternative {
                        file: "umt5-xxl-encoder-Q6_K.gguf",
                        size_bytes: 4_667_283_296,
                        label: "Q6_K",
                    },
                    ImageRecipeAlternative {
                        file: "umt5-xxl-encoder-F16.gguf",
                        size_bytes: 11_368_687_456,
                        label: "F16",
                    },
                ],
            },
        ],
        args: &[
            ("cfg_scale", RecipeArg::Float(6.0)),
            ("flow_shift", RecipeArg::Float(3.0)),
            ("video_frames", RecipeArg::Int(33)),
            ("fps", RecipeArg::Int(16)),
            ("width", RecipeArg::Int(832)),
            ("height", RecipeArg::Int(480)),
            ("offload_to_cpu", RecipeArg::Switch),
        ],
        modes: &["vid_gen"],
        edit: false,
        prompt_style: PromptStyle::Natural,
        vram_note: "Not measured yet. 20.7 GiB of files. The args are upstream's 14B example (33 \
                    frames at 832×480, cfg-scale 6.0, flow-shift 3.0, offload-to-cpu); fps 16 is \
                    Wan's own rate, which upstream's server recipe sets where sd-server's \
                    default is 24. The example also passes a long Chinese negative prompt a row \
                    cannot carry: set it per request in the Video lab.",
    },
    // -----------------------------------------------------------------------
    ImageRecipe {
        key: "wan2.1-i2v-14b-480p",
        display_name: "Wan 2.1 I2V 14B 480P",
        description: "A start image and a prompt to a clip: the picture becomes the first frame. \
                      The 480P model; the 720P one is the same pipeline with its own weights \
                      (city96/Wan2.1-I2V-14B-720P-gguf).",
        components: &[
            ImageRecipeComponent {
                role: "diffusion_model",
                repo: "city96/Wan2.1-I2V-14B-480P-gguf",
                file: "wan2.1-i2v-14b-480p-Q8_0.gguf",
                size_bytes: 18_144_640_384,
                gated: false,
                note: "the image-to-video transformer at the quant upstream's example uses",
                alternatives: &[
                    ImageRecipeAlternative {
                        file: "wan2.1-i2v-14b-480p-Q4_K_M.gguf",
                        size_bytes: 11_341_184_384,
                        label: "Q4_K_M",
                    },
                    ImageRecipeAlternative {
                        file: "wan2.1-i2v-14b-480p-Q5_K_M.gguf",
                        size_bytes: 12_743_654_784,
                        label: "Q5_K_M",
                    },
                    ImageRecipeAlternative {
                        file: "wan2.1-i2v-14b-480p-Q6_K.gguf",
                        size_bytes: 14_233_779_584,
                        label: "Q6_K",
                    },
                ],
            },
            ImageRecipeComponent {
                role: "vae",
                repo: "Comfy-Org/Wan_2.1_ComfyUI_repackaged",
                file: "split_files/vae/wan_2.1_vae.safetensors",
                size_bytes: 253_815_318,
                gated: false,
                note: "the Wan 2.1 autoencoder, which every Wan model but the 2.2 TI2V 5B \
                       decodes with, shared by those rows; upstream warns it is the VRAM-hungry \
                       part of the pipeline, and files.taesd is the escape hatch if it does not \
                       fit",
                alternatives: &[],
            },
            ImageRecipeComponent {
                role: "t5xxl",
                repo: "city96/umt5-xxl-encoder-gguf",
                file: "umt5-xxl-encoder-Q8_0.gguf",
                size_bytes: 6_043_068_256,
                gated: false,
                note: "umT5, the prompt encoder every Wan pipeline loads through --t5xxl, shared \
                       by all the Wan rows",
                alternatives: &[
                    ImageRecipeAlternative {
                        file: "umt5-xxl-encoder-Q4_K_M.gguf",
                        size_bytes: 3_655_145_312,
                        label: "Q4_K_M",
                    },
                    ImageRecipeAlternative {
                        file: "umt5-xxl-encoder-Q5_K_M.gguf",
                        size_bytes: 4_145_878_880,
                        label: "Q5_K_M",
                    },
                    ImageRecipeAlternative {
                        file: "umt5-xxl-encoder-Q6_K.gguf",
                        size_bytes: 4_667_283_296,
                        label: "Q6_K",
                    },
                    ImageRecipeAlternative {
                        file: "umt5-xxl-encoder-F16.gguf",
                        size_bytes: 11_368_687_456,
                        label: "F16",
                    },
                ],
            },
            ImageRecipeComponent {
                role: "clip_vision",
                repo: "Comfy-Org/Wan_2.1_ComfyUI_repackaged",
                file: "split_files/clip_vision/clip_vision_h.safetensors",
                size_bytes: 1_264_219_396,
                gated: false,
                note: "the CLIP vision encoder a Wan 2.1 image-to-video model reads its start \
                       image through; Wan 2.2 does not use it",
                alternatives: &[],
            },
        ],
        args: &[
            ("cfg_scale", RecipeArg::Float(6.0)),
            ("flow_shift", RecipeArg::Float(3.0)),
            ("video_frames", RecipeArg::Int(33)),
            ("fps", RecipeArg::Int(16)),
            ("width", RecipeArg::Int(832)),
            ("height", RecipeArg::Int(480)),
            ("offload_to_cpu", RecipeArg::Switch),
        ],
        modes: &["vid_gen"],
        edit: false,
        prompt_style: PromptStyle::Natural,
        vram_note: "Not measured yet. 23.9 GiB of files. The args are upstream's I2V example \
                    (cfg-scale 6.0, flow-shift 3.0, 33 frames, offload-to-cpu) at 832×480 where \
                    the example is portrait for its portrait picture: sd-server does not take \
                    the size from the start image, so set it to the picture's shape per request. \
                    fps 16 is Wan's own rate.",
    },
    // -----------------------------------------------------------------------
    ImageRecipe {
        key: "wan2.1-flf2v-14b-720p",
        display_name: "Wan 2.1 FLF2V 14B 720P",
        description: "A first and a last frame and a prompt to the clip between them.",
        components: &[
            ImageRecipeComponent {
                role: "diffusion_model",
                repo: "city96/Wan2.1-FLF2V-14B-720P-gguf",
                file: "wan2.1-flf2v-14b-720p-Q8_0.gguf",
                size_bytes: 18_147_272_128,
                gated: false,
                note: "the first-and-last-frame transformer at the quant upstream's example uses",
                alternatives: &[
                    ImageRecipeAlternative {
                        file: "wan2.1-flf2v-14b-720p-Q4_K_M.gguf",
                        size_bytes: 11_343_816_128,
                        label: "Q4_K_M",
                    },
                    ImageRecipeAlternative {
                        file: "wan2.1-flf2v-14b-720p-Q5_K_M.gguf",
                        size_bytes: 12_746_286_528,
                        label: "Q5_K_M",
                    },
                    ImageRecipeAlternative {
                        file: "wan2.1-flf2v-14b-720p-Q6_K.gguf",
                        size_bytes: 14_236_411_328,
                        label: "Q6_K",
                    },
                ],
            },
            ImageRecipeComponent {
                role: "vae",
                repo: "Comfy-Org/Wan_2.1_ComfyUI_repackaged",
                file: "split_files/vae/wan_2.1_vae.safetensors",
                size_bytes: 253_815_318,
                gated: false,
                note: "the Wan 2.1 autoencoder, which every Wan model but the 2.2 TI2V 5B \
                       decodes with, shared by those rows; upstream warns it is the VRAM-hungry \
                       part of the pipeline, and files.taesd is the escape hatch if it does not \
                       fit",
                alternatives: &[],
            },
            ImageRecipeComponent {
                role: "t5xxl",
                repo: "city96/umt5-xxl-encoder-gguf",
                file: "umt5-xxl-encoder-Q8_0.gguf",
                size_bytes: 6_043_068_256,
                gated: false,
                note: "umT5, the prompt encoder every Wan pipeline loads through --t5xxl, shared \
                       by all the Wan rows",
                alternatives: &[
                    ImageRecipeAlternative {
                        file: "umt5-xxl-encoder-Q4_K_M.gguf",
                        size_bytes: 3_655_145_312,
                        label: "Q4_K_M",
                    },
                    ImageRecipeAlternative {
                        file: "umt5-xxl-encoder-Q5_K_M.gguf",
                        size_bytes: 4_145_878_880,
                        label: "Q5_K_M",
                    },
                    ImageRecipeAlternative {
                        file: "umt5-xxl-encoder-Q6_K.gguf",
                        size_bytes: 4_667_283_296,
                        label: "Q6_K",
                    },
                    ImageRecipeAlternative {
                        file: "umt5-xxl-encoder-F16.gguf",
                        size_bytes: 11_368_687_456,
                        label: "F16",
                    },
                ],
            },
            ImageRecipeComponent {
                role: "clip_vision",
                repo: "Comfy-Org/Wan_2.1_ComfyUI_repackaged",
                file: "split_files/clip_vision/clip_vision_h.safetensors",
                size_bytes: 1_264_219_396,
                gated: false,
                note: "the CLIP vision encoder a Wan 2.1 image-to-video model reads its start \
                       image through; Wan 2.2 does not use it",
                alternatives: &[],
            },
        ],
        args: &[
            ("cfg_scale", RecipeArg::Float(6.0)),
            ("flow_shift", RecipeArg::Float(3.0)),
            ("video_frames", RecipeArg::Int(33)),
            ("fps", RecipeArg::Int(16)),
            ("width", RecipeArg::Int(832)),
            ("height", RecipeArg::Int(480)),
            ("offload_to_cpu", RecipeArg::Switch),
        ],
        modes: &["vid_gen"],
        edit: false,
        prompt_style: PromptStyle::Natural,
        vram_note: "Not measured yet. 23.9 GiB of files. The args are upstream's FLF2V example \
                    (cfg-scale 6.0, flow-shift 3.0, 33 frames, offload-to-cpu) at 832×480 where \
                    the example is portrait; a request needs both a start and an end image. fps \
                    16 is Wan's own rate.",
    },
    // -----------------------------------------------------------------------
    ImageRecipe {
        key: "wan2.1-vace-1.3b",
        display_name: "Wan 2.1 VACE 1.3B",
        description: "Wan's all-in-one editing model, small: a prompt alone, a reference image, \
                      or control frames (a depth or pose sequence) steering the clip.",
        components: &[
            ImageRecipeComponent {
                role: "diffusion_model",
                repo: "Comfy-Org/Wan_2.1_ComfyUI_repackaged",
                file: "split_files/diffusion_models/wan2.1_vace_1.3B_fp16.safetensors",
                size_bytes: 4_309_519_800,
                gated: false,
                note: "the small VACE transformer, from the repo the 1.3B text-to-video row \
                       downloads from",
                alternatives: &[],
            },
            ImageRecipeComponent {
                role: "vae",
                repo: "Comfy-Org/Wan_2.1_ComfyUI_repackaged",
                file: "split_files/vae/wan_2.1_vae.safetensors",
                size_bytes: 253_815_318,
                gated: false,
                note: "the Wan 2.1 autoencoder, which every Wan model but the 2.2 TI2V 5B \
                       decodes with, shared by those rows; upstream warns it is the VRAM-hungry \
                       part of the pipeline, and files.taesd is the escape hatch if it does not \
                       fit",
                alternatives: &[],
            },
            ImageRecipeComponent {
                role: "t5xxl",
                repo: "city96/umt5-xxl-encoder-gguf",
                file: "umt5-xxl-encoder-Q8_0.gguf",
                size_bytes: 6_043_068_256,
                gated: false,
                note: "umT5, the prompt encoder every Wan pipeline loads through --t5xxl, shared \
                       by all the Wan rows",
                alternatives: &[
                    ImageRecipeAlternative {
                        file: "umt5-xxl-encoder-Q4_K_M.gguf",
                        size_bytes: 3_655_145_312,
                        label: "Q4_K_M",
                    },
                    ImageRecipeAlternative {
                        file: "umt5-xxl-encoder-Q5_K_M.gguf",
                        size_bytes: 4_145_878_880,
                        label: "Q5_K_M",
                    },
                    ImageRecipeAlternative {
                        file: "umt5-xxl-encoder-Q6_K.gguf",
                        size_bytes: 4_667_283_296,
                        label: "Q6_K",
                    },
                    ImageRecipeAlternative {
                        file: "umt5-xxl-encoder-F16.gguf",
                        size_bytes: 11_368_687_456,
                        label: "F16",
                    },
                ],
            },
        ],
        args: &[
            ("cfg_scale", RecipeArg::Float(6.0)),
            ("video_frames", RecipeArg::Int(33)),
            ("fps", RecipeArg::Int(16)),
            ("width", RecipeArg::Int(832)),
            ("height", RecipeArg::Int(480)),
        ],
        modes: &["vid_gen"],
        edit: false,
        prompt_style: PromptStyle::Natural,
        vram_note: "Not measured yet. 9.9 GiB of files. The args are upstream's VACE 1.3B \
                    examples (cfg-scale 6.0, 33 frames, 832×480, no flow-shift). A reference \
                    image goes in the start image slot, and a control video as control frames in \
                    order; vace_strength is a request field. fps 16 is Wan's own rate.",
    },
    // -----------------------------------------------------------------------
    ImageRecipe {
        key: "wan2.1-vace-14b",
        display_name: "Wan 2.1 VACE 14B",
        description: "Wan's all-in-one editing model, large: a prompt alone, a reference image, \
                      or control frames steering the clip.",
        components: &[
            ImageRecipeComponent {
                role: "diffusion_model",
                repo: "QuantStack/Wan2.1_14B_VACE-GGUF",
                file: "Wan2.1_14B_VACE-Q8_0.gguf",
                size_bytes: 18_663_274_400,
                gated: false,
                note: "the large VACE transformer at the quant upstream's example uses",
                alternatives: &[
                    ImageRecipeAlternative {
                        file: "Wan2.1_14B_VACE-Q4_K_M.gguf",
                        size_bytes: 11_639_453_600,
                        label: "Q4_K_M",
                    },
                    ImageRecipeAlternative {
                        file: "Wan2.1_14B_VACE-Q5_K_M.gguf",
                        size_bytes: 13_037_336_480,
                        label: "Q5_K_M",
                    },
                    ImageRecipeAlternative {
                        file: "Wan2.1_14B_VACE-Q6_K.gguf",
                        size_bytes: 14_522_587_040,
                        label: "Q6_K",
                    },
                ],
            },
            ImageRecipeComponent {
                role: "vae",
                repo: "Comfy-Org/Wan_2.1_ComfyUI_repackaged",
                file: "split_files/vae/wan_2.1_vae.safetensors",
                size_bytes: 253_815_318,
                gated: false,
                note: "the Wan 2.1 autoencoder, which every Wan model but the 2.2 TI2V 5B \
                       decodes with, shared by those rows; upstream warns it is the VRAM-hungry \
                       part of the pipeline, and files.taesd is the escape hatch if it does not \
                       fit",
                alternatives: &[],
            },
            ImageRecipeComponent {
                role: "t5xxl",
                repo: "city96/umt5-xxl-encoder-gguf",
                file: "umt5-xxl-encoder-Q8_0.gguf",
                size_bytes: 6_043_068_256,
                gated: false,
                note: "umT5, the prompt encoder every Wan pipeline loads through --t5xxl, shared \
                       by all the Wan rows",
                alternatives: &[
                    ImageRecipeAlternative {
                        file: "umt5-xxl-encoder-Q4_K_M.gguf",
                        size_bytes: 3_655_145_312,
                        label: "Q4_K_M",
                    },
                    ImageRecipeAlternative {
                        file: "umt5-xxl-encoder-Q5_K_M.gguf",
                        size_bytes: 4_145_878_880,
                        label: "Q5_K_M",
                    },
                    ImageRecipeAlternative {
                        file: "umt5-xxl-encoder-Q6_K.gguf",
                        size_bytes: 4_667_283_296,
                        label: "Q6_K",
                    },
                    ImageRecipeAlternative {
                        file: "umt5-xxl-encoder-F16.gguf",
                        size_bytes: 11_368_687_456,
                        label: "F16",
                    },
                ],
            },
        ],
        args: &[
            ("cfg_scale", RecipeArg::Float(6.0)),
            ("video_frames", RecipeArg::Int(33)),
            ("fps", RecipeArg::Int(16)),
            ("width", RecipeArg::Int(832)),
            ("height", RecipeArg::Int(480)),
            ("offload_to_cpu", RecipeArg::Switch),
        ],
        modes: &["vid_gen"],
        edit: false,
        prompt_style: PromptStyle::Natural,
        vram_note: "Not measured yet. 23.2 GiB of files. The args are upstream's VACE 14B \
                    examples (cfg-scale 6.0, 33 frames, 832×480, offload-to-cpu). fps 16 is \
                    Wan's own rate.",
    },
    // -----------------------------------------------------------------------
    ImageRecipe {
        key: "wan2.2-ti2v-5b",
        display_name: "Wan 2.2 TI2V 5B",
        description: "Text to video and image to video in one 5B model: a prompt alone, or a \
                      start image with it. The one Wan with its own autoencoder.",
        components: &[
            ImageRecipeComponent {
                role: "diffusion_model",
                repo: "QuantStack/Wan2.2-TI2V-5B-GGUF",
                file: "Wan2.2-TI2V-5B-Q8_0.gguf",
                size_bytes: 5_400_179_040,
                gated: false,
                note: "the 5B transformer; upstream's example loads the fp16 safetensors, \
                       this is its Q8_0",
                alternatives: &[
                    ImageRecipeAlternative {
                        file: "Wan2.2-TI2V-5B-Q4_K_M.gguf",
                        size_bytes: 3_433_116_000,
                        label: "Q4_K_M",
                    },
                    ImageRecipeAlternative {
                        file: "Wan2.2-TI2V-5B-Q5_K_M.gguf",
                        size_bytes: 3_810_603_360,
                        label: "Q5_K_M",
                    },
                    ImageRecipeAlternative {
                        file: "Wan2.2-TI2V-5B-Q6_K.gguf",
                        size_bytes: 4_211_683_680,
                        label: "Q6_K",
                    },
                ],
            },
            ImageRecipeComponent {
                role: "vae",
                repo: "Comfy-Org/Wan_2.2_ComfyUI_Repackaged",
                file: "split_files/vae/wan2.2_vae.safetensors",
                size_bytes: 1_409_400_960,
                gated: false,
                note: "the Wan 2.2 autoencoder, for this model only: every other Wan row uses \
                       the 2.1 one, and the two are not interchangeable",
                alternatives: &[],
            },
            ImageRecipeComponent {
                role: "t5xxl",
                repo: "city96/umt5-xxl-encoder-gguf",
                file: "umt5-xxl-encoder-Q8_0.gguf",
                size_bytes: 6_043_068_256,
                gated: false,
                note: "umT5, the prompt encoder every Wan pipeline loads through --t5xxl, shared \
                       by all the Wan rows",
                alternatives: &[
                    ImageRecipeAlternative {
                        file: "umt5-xxl-encoder-Q4_K_M.gguf",
                        size_bytes: 3_655_145_312,
                        label: "Q4_K_M",
                    },
                    ImageRecipeAlternative {
                        file: "umt5-xxl-encoder-Q5_K_M.gguf",
                        size_bytes: 4_145_878_880,
                        label: "Q5_K_M",
                    },
                    ImageRecipeAlternative {
                        file: "umt5-xxl-encoder-Q6_K.gguf",
                        size_bytes: 4_667_283_296,
                        label: "Q6_K",
                    },
                    ImageRecipeAlternative {
                        file: "umt5-xxl-encoder-F16.gguf",
                        size_bytes: 11_368_687_456,
                        label: "F16",
                    },
                ],
            },
        ],
        args: &[
            ("cfg_scale", RecipeArg::Float(6.0)),
            ("flow_shift", RecipeArg::Float(3.0)),
            ("video_frames", RecipeArg::Int(33)),
            ("width", RecipeArg::Int(832)),
            ("height", RecipeArg::Int(480)),
            ("offload_to_cpu", RecipeArg::Switch),
        ],
        modes: &["vid_gen"],
        edit: false,
        prompt_style: PromptStyle::Natural,
        vram_note: "Not measured yet. 12.0 GiB of files. The args are upstream's TI2V 5B \
                    examples (cfg-scale 6.0, flow-shift 3.0, 33 frames, offload-to-cpu) at \
                    832×480 where the examples are portrait. The model is trained for 1280×704 \
                    at 24 fps, sd-server's default rate, so the row sets no fps; its sizes are \
                    multiples of 32.",
    },
    // -----------------------------------------------------------------------
    ImageRecipe {
        key: "wan2.2-t2v-a14b",
        display_name: "Wan 2.2 T2V A14B",
        description: "A prompt to a clip with Wan 2.2's two experts: a high-noise transformer \
                      lays the clip out, a low-noise one finishes it.",
        components: &[
            ImageRecipeComponent {
                role: "diffusion_model",
                repo: "QuantStack/Wan2.2-T2V-A14B-GGUF",
                file: "LowNoise/Wan2.2-T2V-A14B-LowNoise-Q8_0.gguf",
                size_bytes: 15_404_970_496,
                gated: false,
                note: "the low-noise expert, which finishes the clip; the quant picker changes \
                       this file only, so pick the matching high-noise file in the editor when \
                       you change it",
                alternatives: &[
                    ImageRecipeAlternative {
                        file: "LowNoise/Wan2.2-T2V-A14B-LowNoise-Q4_K_M.gguf",
                        size_bytes: 9_650_090_496,
                        label: "Q4_K_M",
                    },
                    ImageRecipeAlternative {
                        file: "LowNoise/Wan2.2-T2V-A14B-LowNoise-Q5_K_M.gguf",
                        size_bytes: 10_790_416_896,
                        label: "Q5_K_M",
                    },
                    ImageRecipeAlternative {
                        file: "LowNoise/Wan2.2-T2V-A14B-LowNoise-Q6_K.gguf",
                        size_bytes: 12_002_013_696,
                        label: "Q6_K",
                    },
                ],
            },
            ImageRecipeComponent {
                role: "high_noise_diffusion_model",
                repo: "QuantStack/Wan2.2-T2V-A14B-GGUF",
                file: "HighNoise/Wan2.2-T2V-A14B-HighNoise-Q8_0.gguf",
                size_bytes: 15_404_970_496,
                gated: false,
                note: "the high-noise expert, which starts the clip: Wan 2.2 A14B is two 14B \
                       transformers run one after the other",
                alternatives: &[
                    ImageRecipeAlternative {
                        file: "HighNoise/Wan2.2-T2V-A14B-HighNoise-Q4_K_M.gguf",
                        size_bytes: 9_650_090_496,
                        label: "Q4_K_M",
                    },
                    ImageRecipeAlternative {
                        file: "HighNoise/Wan2.2-T2V-A14B-HighNoise-Q5_K_M.gguf",
                        size_bytes: 10_790_416_896,
                        label: "Q5_K_M",
                    },
                    ImageRecipeAlternative {
                        file: "HighNoise/Wan2.2-T2V-A14B-HighNoise-Q6_K.gguf",
                        size_bytes: 12_002_013_696,
                        label: "Q6_K",
                    },
                ],
            },
            ImageRecipeComponent {
                role: "vae",
                repo: "Comfy-Org/Wan_2.1_ComfyUI_repackaged",
                file: "split_files/vae/wan_2.1_vae.safetensors",
                size_bytes: 253_815_318,
                gated: false,
                note: "the Wan 2.1 autoencoder, which every Wan model but the 2.2 TI2V 5B \
                       decodes with, shared by those rows; upstream warns it is the VRAM-hungry \
                       part of the pipeline, and files.taesd is the escape hatch if it does not \
                       fit",
                alternatives: &[],
            },
            ImageRecipeComponent {
                role: "t5xxl",
                repo: "city96/umt5-xxl-encoder-gguf",
                file: "umt5-xxl-encoder-Q8_0.gguf",
                size_bytes: 6_043_068_256,
                gated: false,
                note: "umT5, the prompt encoder every Wan pipeline loads through --t5xxl, shared \
                       by all the Wan rows",
                alternatives: &[
                    ImageRecipeAlternative {
                        file: "umt5-xxl-encoder-Q4_K_M.gguf",
                        size_bytes: 3_655_145_312,
                        label: "Q4_K_M",
                    },
                    ImageRecipeAlternative {
                        file: "umt5-xxl-encoder-Q5_K_M.gguf",
                        size_bytes: 4_145_878_880,
                        label: "Q5_K_M",
                    },
                    ImageRecipeAlternative {
                        file: "umt5-xxl-encoder-Q6_K.gguf",
                        size_bytes: 4_667_283_296,
                        label: "Q6_K",
                    },
                    ImageRecipeAlternative {
                        file: "umt5-xxl-encoder-F16.gguf",
                        size_bytes: 11_368_687_456,
                        label: "F16",
                    },
                ],
            },
        ],
        args: &[
            ("cfg_scale", RecipeArg::Float(3.5)),
            ("steps", RecipeArg::Int(10)),
            ("high_noise_steps", RecipeArg::Int(8)),
            ("flow_shift", RecipeArg::Float(3.0)),
            ("video_frames", RecipeArg::Int(33)),
            ("fps", RecipeArg::Int(16)),
            ("width", RecipeArg::Int(832)),
            ("height", RecipeArg::Int(480)),
            ("offload_to_cpu", RecipeArg::Switch),
        ],
        modes: &["vid_gen"],
        edit: false,
        prompt_style: PromptStyle::Natural,
        vram_note: "Not measured yet. 34.6 GiB of files, two transformers of 14 GiB each among \
                    them: offload_to_cpu is what lets a 24 GiB card run them, one resident at a \
                    time. The args are upstream's T2V A14B example (cfg-scale 3.5, 10 low-noise \
                    steps after 8 high-noise steps, flow-shift 3.0, 33 frames at 832×480); fps \
                    16 is Wan's own rate. high_noise_steps -1 lets moe_boundary split steps \
                    instead.",
    },
    // -----------------------------------------------------------------------
    ImageRecipe {
        key: "wan2.2-i2v-a14b",
        display_name: "Wan 2.2 I2V A14B",
        description: "A start image and a prompt to a clip with Wan 2.2's two experts; with an \
                      end image too it runs first-and-last-frame.",
        components: &[
            ImageRecipeComponent {
                role: "diffusion_model",
                repo: "QuantStack/Wan2.2-I2V-A14B-GGUF",
                file: "LowNoise/Wan2.2-I2V-A14B-LowNoise-Q8_0.gguf",
                size_bytes: 15_406_608_896,
                gated: false,
                note: "the low-noise expert, which finishes the clip; the quant picker changes \
                       this file only, so pick the matching high-noise file in the editor when \
                       you change it",
                alternatives: &[
                    ImageRecipeAlternative {
                        file: "LowNoise/Wan2.2-I2V-A14B-LowNoise-Q4_K_M.gguf",
                        size_bytes: 9_651_728_896,
                        label: "Q4_K_M",
                    },
                    ImageRecipeAlternative {
                        file: "LowNoise/Wan2.2-I2V-A14B-LowNoise-Q5_K_M.gguf",
                        size_bytes: 10_792_055_296,
                        label: "Q5_K_M",
                    },
                    ImageRecipeAlternative {
                        file: "LowNoise/Wan2.2-I2V-A14B-LowNoise-Q6_K.gguf",
                        size_bytes: 12_003_652_096,
                        label: "Q6_K",
                    },
                ],
            },
            ImageRecipeComponent {
                role: "high_noise_diffusion_model",
                repo: "QuantStack/Wan2.2-I2V-A14B-GGUF",
                file: "HighNoise/Wan2.2-I2V-A14B-HighNoise-Q8_0.gguf",
                size_bytes: 15_406_608_896,
                gated: false,
                note: "the high-noise expert, which starts the clip: Wan 2.2 A14B is two 14B \
                       transformers run one after the other",
                alternatives: &[
                    ImageRecipeAlternative {
                        file: "HighNoise/Wan2.2-I2V-A14B-HighNoise-Q4_K_M.gguf",
                        size_bytes: 9_651_728_896,
                        label: "Q4_K_M",
                    },
                    ImageRecipeAlternative {
                        file: "HighNoise/Wan2.2-I2V-A14B-HighNoise-Q5_K_M.gguf",
                        size_bytes: 10_792_055_296,
                        label: "Q5_K_M",
                    },
                    ImageRecipeAlternative {
                        file: "HighNoise/Wan2.2-I2V-A14B-HighNoise-Q6_K.gguf",
                        size_bytes: 12_003_652_096,
                        label: "Q6_K",
                    },
                ],
            },
            ImageRecipeComponent {
                role: "vae",
                repo: "Comfy-Org/Wan_2.1_ComfyUI_repackaged",
                file: "split_files/vae/wan_2.1_vae.safetensors",
                size_bytes: 253_815_318,
                gated: false,
                note: "the Wan 2.1 autoencoder, which every Wan model but the 2.2 TI2V 5B \
                       decodes with, shared by those rows; upstream warns it is the VRAM-hungry \
                       part of the pipeline, and files.taesd is the escape hatch if it does not \
                       fit",
                alternatives: &[],
            },
            ImageRecipeComponent {
                role: "t5xxl",
                repo: "city96/umt5-xxl-encoder-gguf",
                file: "umt5-xxl-encoder-Q8_0.gguf",
                size_bytes: 6_043_068_256,
                gated: false,
                note: "umT5, the prompt encoder every Wan pipeline loads through --t5xxl, shared \
                       by all the Wan rows",
                alternatives: &[
                    ImageRecipeAlternative {
                        file: "umt5-xxl-encoder-Q4_K_M.gguf",
                        size_bytes: 3_655_145_312,
                        label: "Q4_K_M",
                    },
                    ImageRecipeAlternative {
                        file: "umt5-xxl-encoder-Q5_K_M.gguf",
                        size_bytes: 4_145_878_880,
                        label: "Q5_K_M",
                    },
                    ImageRecipeAlternative {
                        file: "umt5-xxl-encoder-Q6_K.gguf",
                        size_bytes: 4_667_283_296,
                        label: "Q6_K",
                    },
                    ImageRecipeAlternative {
                        file: "umt5-xxl-encoder-F16.gguf",
                        size_bytes: 11_368_687_456,
                        label: "F16",
                    },
                ],
            },
        ],
        args: &[
            ("cfg_scale", RecipeArg::Float(3.5)),
            ("steps", RecipeArg::Int(10)),
            ("high_noise_steps", RecipeArg::Int(8)),
            ("flow_shift", RecipeArg::Float(3.0)),
            ("video_frames", RecipeArg::Int(33)),
            ("fps", RecipeArg::Int(16)),
            ("width", RecipeArg::Int(832)),
            ("height", RecipeArg::Int(480)),
            ("offload_to_cpu", RecipeArg::Switch),
        ],
        modes: &["vid_gen"],
        edit: false,
        prompt_style: PromptStyle::Natural,
        vram_note: "Not measured yet. 34.6 GiB of files, two transformers of 14 GiB each among \
                    them: offload_to_cpu is what lets a 24 GiB card run them, one resident at a \
                    time. The args are upstream's I2V A14B example (cfg-scale 3.5, 10 low-noise \
                    steps after 8 high-noise steps, flow-shift 3.0, 33 frames at 832×480); fps \
                    16 is Wan's own rate. No CLIP vision encoder: Wan 2.2 does not use one.",
    },
    // -----------------------------------------------------------------------
    ImageRecipe {
        key: "wan2.2-s2v-14b",
        display_name: "Wan 2.2 S2V 14B",
        description: "Speech to video: a start image, a recording and a prompt to a clip that \
                      moves with the sound.",
        components: &[
            ImageRecipeComponent {
                role: "diffusion_model",
                repo: "QuantStack/Wan2.2-S2V-14B-GGUF",
                file: "Wan2.2-S2V-14B-Q8_0.gguf",
                size_bytes: 19_616_577_120,
                gated: false,
                note: "the speech-to-video transformer at the quant upstream's example uses",
                alternatives: &[
                    ImageRecipeAlternative {
                        file: "Wan2.2-S2V-14B-Q4_K_M.gguf",
                        size_bytes: 13_861_697_120,
                        label: "Q4_K_M",
                    },
                    ImageRecipeAlternative {
                        file: "Wan2.2-S2V-14B-Q5_K_M.gguf",
                        size_bytes: 15_002_023_520,
                        label: "Q5_K_M",
                    },
                    ImageRecipeAlternative {
                        file: "Wan2.2-S2V-14B-Q6_K.gguf",
                        size_bytes: 16_213_620_320,
                        label: "Q6_K",
                    },
                ],
            },
            ImageRecipeComponent {
                role: "audio_encoder",
                repo: "Comfy-Org/Wan_2.2_ComfyUI_Repackaged",
                file: "split_files/audio_encoders/wav2vec2_large_english_fp16.safetensors",
                size_bytes: 630_997_322,
                gated: false,
                note: "the wav2vec2 encoder the model hears the recording through (English)",
                alternatives: &[],
            },
            ImageRecipeComponent {
                role: "vae",
                repo: "Comfy-Org/Wan_2.1_ComfyUI_repackaged",
                file: "split_files/vae/wan_2.1_vae.safetensors",
                size_bytes: 253_815_318,
                gated: false,
                note: "the Wan 2.1 autoencoder, which every Wan model but the 2.2 TI2V 5B \
                       decodes with, shared by those rows; upstream warns it is the VRAM-hungry \
                       part of the pipeline, and files.taesd is the escape hatch if it does not \
                       fit",
                alternatives: &[],
            },
            ImageRecipeComponent {
                role: "t5xxl",
                repo: "city96/umt5-xxl-encoder-gguf",
                file: "umt5-xxl-encoder-Q8_0.gguf",
                size_bytes: 6_043_068_256,
                gated: false,
                note: "umT5, the prompt encoder every Wan pipeline loads through --t5xxl, shared \
                       by all the Wan rows",
                alternatives: &[
                    ImageRecipeAlternative {
                        file: "umt5-xxl-encoder-Q4_K_M.gguf",
                        size_bytes: 3_655_145_312,
                        label: "Q4_K_M",
                    },
                    ImageRecipeAlternative {
                        file: "umt5-xxl-encoder-Q5_K_M.gguf",
                        size_bytes: 4_145_878_880,
                        label: "Q5_K_M",
                    },
                    ImageRecipeAlternative {
                        file: "umt5-xxl-encoder-Q6_K.gguf",
                        size_bytes: 4_667_283_296,
                        label: "Q6_K",
                    },
                    ImageRecipeAlternative {
                        file: "umt5-xxl-encoder-F16.gguf",
                        size_bytes: 11_368_687_456,
                        label: "F16",
                    },
                ],
            },
        ],
        args: &[
            ("cfg_scale", RecipeArg::Float(6.0)),
            ("flow_shift", RecipeArg::Float(3.0)),
            ("video_frames", RecipeArg::Int(81)),
            ("fps", RecipeArg::Int(16)),
            ("width", RecipeArg::Int(832)),
            ("height", RecipeArg::Int(480)),
            ("offload_to_cpu", RecipeArg::Switch),
            ("vae_tiling", RecipeArg::Switch),
        ],
        modes: &["vid_gen"],
        edit: false,
        prompt_style: PromptStyle::Natural,
        vram_note: "Not measured yet. 24.7 GiB of files. The args are upstream's S2V example \
                    (cfg-scale 6.0, flow-shift 3.0, 81 frames at 832×480, offload-to-cpu, \
                    vae-tiling). The model runs at a fixed 16 fps. A request needs a start image \
                    and the recording as a WAV in the audio slot.",
    },
    // -----------------------------------------------------------------------
    ImageRecipe {
        key: "ltx-2.3-dev",
        display_name: "LTX-2.3 dev",
        description: "Lightricks' 22B audio-video model: a prompt, optionally a start image or a \
                      start and an end image, to a clip with sound.",
        components: &[
            ImageRecipeComponent {
                role: "diffusion_model",
                repo: "unsloth/LTX-2.3-GGUF",
                file: "ltx-2.3-22b-dev-UD-Q4_K_M.gguf",
                size_bytes: 16_506_438_688,
                gated: false,
                note: "the 22B transformer at the quant upstream's example uses",
                alternatives: &[
                    ImageRecipeAlternative {
                        file: "ltx-2.3-22b-dev-Q4_K_M.gguf",
                        size_bytes: 14_326_856_736,
                        label: "Q4_K_M",
                    },
                    ImageRecipeAlternative {
                        file: "ltx-2.3-22b-dev-UD-Q5_K_M.gguf",
                        size_bytes: 18_274_719_776,
                        label: "UD-Q5_K_M",
                    },
                    ImageRecipeAlternative {
                        file: "ltx-2.3-22b-dev-Q6_K.gguf",
                        size_bytes: 17_774_906_400,
                        label: "Q6_K",
                    },
                    ImageRecipeAlternative {
                        file: "ltx-2.3-22b-dev-Q8_0.gguf",
                        size_bytes: 22_755_540_000,
                        label: "Q8_0",
                    },
                ],
            },
            ImageRecipeComponent {
                role: "vae",
                repo: "unsloth/LTX-2.3-GGUF",
                file: "vae/ltx-2.3-22b-dev_video_vae.safetensors",
                size_bytes: 1_452_256_522,
                gated: false,
                note: "LTX-2.3's video autoencoder",
                alternatives: &[],
            },
            ImageRecipeComponent {
                role: "audio_vae",
                repo: "unsloth/LTX-2.3-GGUF",
                file: "vae/ltx-2.3-22b-dev_audio_vae.safetensors",
                size_bytes: 364_853_140,
                gated: false,
                note: "LTX-2.3's audio autoencoder: without it the clip has no sound",
                alternatives: &[],
            },
            ImageRecipeComponent {
                role: "llm",
                repo: "unsloth/gemma-3-12b-it-GGUF",
                file: "gemma-3-12b-it-Q4_K_M.gguf",
                size_bytes: 7_300_778_336,
                gated: false,
                note: "Gemma 3 12B, the prompt encoder LTX-2.3 loads through --llm",
                alternatives: &[],
            },
            ImageRecipeComponent {
                role: "embeddings_connectors",
                repo: "unsloth/LTX-2.3-GGUF",
                file: "text_encoders/ltx-2.3-22b-dev_embeddings_connectors.safetensors",
                size_bytes: 2_312_144_712,
                gated: false,
                note: "the connectors that turn Gemma's states into LTX-2.3's video and audio \
                       conditions",
                alternatives: &[],
            },
        ],
        args: &[
            ("cfg_scale", RecipeArg::Float(6.0)),
            ("video_frames", RecipeArg::Int(33)),
            ("width", RecipeArg::Int(1280)),
            ("height", RecipeArg::Int(720)),
            ("offload_to_cpu", RecipeArg::Switch),
        ],
        modes: &["vid_gen"],
        edit: false,
        prompt_style: PromptStyle::Natural,
        vram_note: "Not measured yet. 26.0 GiB of files. The args are upstream's LTX-2.3 dev \
                    example (cfg-scale 6.0, 33 frames at 1280×720, offload-to-cpu) at \
                    sd-server's default 24 fps; LTX aligns the frame count to 8n+1. LTX-2.5 has \
                    no row: its Gemma 4 encoder and its VAEs are only in a licence-gated repo \
                    (Lightricks/LTX-2.5), and no un-gated mirror of them was found on \
                    2026-12-11.",
    },
    // -----------------------------------------------------------------------
    ImageRecipe {
        key: "hunyuan-video-1.5-t2v",
        display_name: "HunyuanVideo 1.5 T2V",
        description: "Tencent's 8B video model, text to video at 720p.",
        components: &[
            ImageRecipeComponent {
                role: "diffusion_model",
                repo: "Comfy-Org/HunyuanVideo_1.5_repackaged",
                file: "split_files/diffusion_models/hunyuanvideo1.5_720p_t2v_fp16.safetensors",
                size_bytes: 16_653_368_128,
                gated: false,
                note: "the 720p text-to-video transformer upstream's example loads; the 480p one \
                       is the alternative",
                alternatives: &[ImageRecipeAlternative {
                    file: "split_files/diffusion_models/hunyuanvideo1.5_480p_t2v_fp16.safetensors",
                    size_bytes: 16_653_368_128,
                    label: "480p fp16",
                }],
            },
            ImageRecipeComponent {
                role: "vae",
                repo: "Comfy-Org/HunyuanVideo_1.5_repackaged",
                file: "split_files/vae/hunyuanvideo15_vae_fp16.safetensors",
                size_bytes: 2_521_292_758,
                gated: false,
                note: "HunyuanVideo 1.5's causal video autoencoder",
                alternatives: &[],
            },
            QWEN25_VL_LLM,
            ImageRecipeComponent {
                role: "t5xxl",
                repo: "Comfy-Org/HunyuanVideo_1.5_repackaged",
                file: "split_files/text_encoders/byt5_small_glyphxl_fp16.safetensors",
                size_bytes: 438_643_184,
                gated: false,
                note: "ByT5 Small GlyphXL, the second encoder, for text drawn in the clip; it \
                       goes under --t5xxl",
                alternatives: &[],
            },
        ],
        args: &[
            ("cfg_scale", RecipeArg::Float(6.0)),
            ("video_frames", RecipeArg::Int(33)),
            ("width", RecipeArg::Int(1280)),
            ("height", RecipeArg::Int(720)),
            ("offload_to_cpu", RecipeArg::Switch),
            ("vae_tiling", RecipeArg::Switch),
        ],
        modes: &["vid_gen"],
        edit: false,
        prompt_style: PromptStyle::Natural,
        vram_note: "Not measured yet. 22.6 GiB of files, the Qwen2.5-VL encoder among them, \
                    which the Qwen-Image rows share. The args are upstream's HunyuanVideo 1.5 \
                    example (cfg-scale 6.0, 33 frames at 1280×720, offload-to-cpu, vae-tiling) \
                    at sd-server's default 24 fps.",
    },
    // -----------------------------------------------------------------------
    ImageRecipe {
        key: "hunyuan-video-1.5-i2v",
        display_name: "HunyuanVideo 1.5 I2V",
        description: "Tencent's 8B video model, a start image and a prompt to a clip at 720p.",
        components: &[
            ImageRecipeComponent {
                role: "diffusion_model",
                repo: "Comfy-Org/HunyuanVideo_1.5_repackaged",
                file: "split_files/diffusion_models/hunyuanvideo1.5_720p_i2v_fp16.safetensors",
                size_bytes: 16_653_368_128,
                gated: false,
                note: "the 720p image-to-video transformer: text-to-video and image-to-video are \
                       separate weights in this family; the 480p one is the alternative",
                alternatives: &[ImageRecipeAlternative {
                    file: "split_files/diffusion_models/hunyuanvideo1.5_480p_i2v_fp16.safetensors",
                    size_bytes: 16_653_368_128,
                    label: "480p fp16",
                }],
            },
            ImageRecipeComponent {
                role: "vae",
                repo: "Comfy-Org/HunyuanVideo_1.5_repackaged",
                file: "split_files/vae/hunyuanvideo15_vae_fp16.safetensors",
                size_bytes: 2_521_292_758,
                gated: false,
                note: "HunyuanVideo 1.5's causal video autoencoder",
                alternatives: &[],
            },
            QWEN25_VL_LLM,
            ImageRecipeComponent {
                role: "t5xxl",
                repo: "Comfy-Org/HunyuanVideo_1.5_repackaged",
                file: "split_files/text_encoders/byt5_small_glyphxl_fp16.safetensors",
                size_bytes: 438_643_184,
                gated: false,
                note: "ByT5 Small GlyphXL, the second encoder, for text drawn in the clip; it \
                       goes under --t5xxl",
                alternatives: &[],
            },
        ],
        args: &[
            ("cfg_scale", RecipeArg::Float(6.0)),
            ("video_frames", RecipeArg::Int(33)),
            ("width", RecipeArg::Int(1280)),
            ("height", RecipeArg::Int(720)),
            ("offload_to_cpu", RecipeArg::Switch),
            ("vae_tiling", RecipeArg::Switch),
        ],
        modes: &["vid_gen"],
        edit: false,
        prompt_style: PromptStyle::Natural,
        vram_note: "Not measured yet. 22.6 GiB of files, the Qwen2.5-VL encoder among them, \
                    which the Qwen-Image rows share. The args are upstream's HunyuanVideo 1.5 \
                    example (cfg-scale 6.0, 33 frames at 1280×720, offload-to-cpu, vae-tiling) \
                    at sd-server's default 24 fps.",
    },
    // -----------------------------------------------------------------------
    ImageRecipe {
        key: "minimax-h3-fl2va",
        display_name: "MiniMax-H3 FL2VA",
        description: "MiniMax's audio-video model: a prompt, optionally a first or a first and a \
                      last frame, to a clip with sound.",
        components: &[
            ImageRecipeComponent {
                role: "diffusion_model",
                repo: "leejet/MiniMax-H3-GGUF",
                file: "minimax_h3_fl2va-Q4_K_M.gguf",
                size_bytes: 18_779_848_448,
                gated: false,
                note: "the first-and-last-frame transformer at the quant upstream's example \
                       uses; the pruned one is smaller",
                alternatives: &[ImageRecipeAlternative {
                    file: "minimax_h3_fl2va_pruned-Q4_K_M.gguf",
                    size_bytes: 11_420_663_904,
                    label: "pruned Q4_K_M",
                }],
            },
            ImageRecipeComponent {
                role: "vae",
                repo: "Comfy-Org/MiniMax-H3",
                file: "vae/minimax_h3_video_vae_fp16.safetensors",
                size_bytes: 5_207_808_496,
                gated: false,
                note: "MiniMax-H3's video autoencoder, shared by both MiniMax-H3 rows",
                alternatives: &[],
            },
            ImageRecipeComponent {
                role: "audio_vae",
                repo: "Comfy-Org/MiniMax-H3",
                file: "vae/minimax_h3_audio_vae_fp32.safetensors",
                size_bytes: 605_254_808,
                gated: false,
                note: "MiniMax-H3's audio autoencoder, which the pipeline requires: every clip \
                       has sound",
                alternatives: &[],
            },
            ImageRecipeComponent {
                role: "llm",
                repo: "leejet/MiniMax-H3-GGUF",
                file: "qwen3vl_32b_minimax_h3-Q4_K_M.gguf",
                size_bytes: 18_218_065_024,
                gated: false,
                note: "the MiniMax-H3 build of Qwen3-VL 32B (50 language layers, no final norm): \
                       a stock Qwen3-VL is not a substitute",
                alternatives: &[],
            },
        ],
        args: &[
            ("cfg_scale", RecipeArg::Float(1.0)),
            ("video_frames", RecipeArg::Int(56)),
            ("width", RecipeArg::Int(864)),
            ("height", RecipeArg::Int(480)),
            ("rng", RecipeArg::Text("cpu")),
            ("offload_to_cpu", RecipeArg::Switch),
        ],
        modes: &["vid_gen"],
        edit: false,
        prompt_style: PromptStyle::Natural,
        vram_note: "Not measured yet. 39.9 GiB of files: the largest rows here, and \
                    offload_to_cpu is what lets a 24 GiB card run them. The args are upstream's \
                    MiniMax-H3 example (cfg-scale 1.0, 56 frames at 864×480, rng cpu, \
                    offload-to-cpu). The model runs at a fixed 24 fps and aligns the frame count \
                    to 17n+5 and the size to multiples of 32. Reference images belong to the \
                    Ref2VA row, not this one.",
    },
    // -----------------------------------------------------------------------
    ImageRecipe {
        key: "minimax-h3-ref2va",
        display_name: "MiniMax-H3 Ref2VA",
        description: "MiniMax's audio-video model conditioned on reference images, which the \
                      prompt names as <Picture 1>, <Picture 2>, to a clip with sound.",
        components: &[
            ImageRecipeComponent {
                role: "diffusion_model",
                repo: "leejet/MiniMax-H3-GGUF",
                file: "minimax_h3_ref2va_pruned-Q4_K_M.gguf",
                size_bytes: 11_420_663_904,
                gated: false,
                note: "the reference-conditioned transformer upstream's example loads, the \
                       pruned one",
                alternatives: &[
                    ImageRecipeAlternative {
                        file: "minimax_h3_ref2va-Q4_K_M.gguf",
                        size_bytes: 18_779_848_448,
                        label: "Q4_K_M",
                    },
                    ImageRecipeAlternative {
                        file: "minimax_h3_ref2va_pruned-Q2_K_M.gguf",
                        size_bytes: 6_724_190_304,
                        label: "pruned Q2_K_M",
                    },
                ],
            },
            ImageRecipeComponent {
                role: "vae",
                repo: "Comfy-Org/MiniMax-H3",
                file: "vae/minimax_h3_video_vae_fp16.safetensors",
                size_bytes: 5_207_808_496,
                gated: false,
                note: "MiniMax-H3's video autoencoder, shared by both MiniMax-H3 rows",
                alternatives: &[],
            },
            ImageRecipeComponent {
                role: "audio_vae",
                repo: "Comfy-Org/MiniMax-H3",
                file: "vae/minimax_h3_audio_vae_fp32.safetensors",
                size_bytes: 605_254_808,
                gated: false,
                note: "MiniMax-H3's audio autoencoder, which the pipeline requires: every clip \
                       has sound",
                alternatives: &[],
            },
            ImageRecipeComponent {
                role: "llm",
                repo: "leejet/MiniMax-H3-GGUF",
                file: "qwen3vl_32b_minimax_h3-Q4_K_M.gguf",
                size_bytes: 18_218_065_024,
                gated: false,
                note: "the MiniMax-H3 build of Qwen3-VL 32B (50 language layers, no final norm): \
                       a stock Qwen3-VL is not a substitute",
                alternatives: &[],
            },
        ],
        args: &[
            ("cfg_scale", RecipeArg::Float(1.0)),
            ("video_frames", RecipeArg::Int(56)),
            ("width", RecipeArg::Int(864)),
            ("height", RecipeArg::Int(480)),
            ("rng", RecipeArg::Text("cpu")),
            ("offload_to_cpu", RecipeArg::Switch),
        ],
        modes: &["vid_gen"],
        edit: false,
        prompt_style: PromptStyle::Natural,
        vram_note: "Not measured yet. 33.0 GiB of files: the largest rows here, and \
                    offload_to_cpu is what lets a 24 GiB card run them. The args are upstream's \
                    MiniMax-H3 example (cfg-scale 1.0, 56 frames at 864×480, rng cpu, \
                    offload-to-cpu). The model runs at a fixed 24 fps and aligns the frame count \
                    to 17n+5 and the size to multiples of 32. Reference images cannot be \
                    combined with a start or an end image, and this pipeline takes no control \
                    frames.",
    },
    // -----------------------------------------------------------------------
    ImageRecipe {
        key: "lingbot-video-dense-1.3b",
        display_name: "LingBot-Video Dense 1.3B",
        description: "Robbyant's small video model, text to video, with a start image as the \
                      first frame when one is given. Its prompts are structured JSON captions; \
                      upstream's example shows one.",
        components: &[
            ImageRecipeComponent {
                role: "diffusion_model",
                repo: "robbyant/lingbot-video-dense-1.3b",
                file: "transformer/diffusion_pytorch_model.safetensors",
                size_bytes: 2_791_967_328,
                gated: false,
                note: "the 1.3B transformer, as its own repo ships it",
                alternatives: &[],
            },
            ImageRecipeComponent {
                role: "vae",
                repo: "Comfy-Org/Wan_2.1_ComfyUI_repackaged",
                file: "split_files/vae/wan_2.1_vae.safetensors",
                size_bytes: 253_815_318,
                gated: false,
                note: "the Wan 2.1 autoencoder, which every Wan model but the 2.2 TI2V 5B \
                       decodes with, shared by those rows; upstream warns it is the VRAM-hungry \
                       part of the pipeline, and files.taesd is the escape hatch if it does not \
                       fit",
                alternatives: &[],
            },
            ImageRecipeComponent {
                role: "llm",
                repo: "Qwen/Qwen3-VL-4B-Instruct-GGUF",
                file: "Qwen3VL-4B-Instruct-Q4_K_M.gguf",
                size_bytes: 2_497_281_664,
                gated: false,
                note: "Qwen3-VL 4B, the prompt encoder LingBot-Video loads through --llm",
                alternatives: &[ImageRecipeAlternative {
                    file: "Qwen3VL-4B-Instruct-Q8_0.gguf",
                    size_bytes: 4_280_406_144,
                    label: "Q8_0",
                }],
            },
        ],
        args: &[
            ("cfg_scale", RecipeArg::Float(3.0)),
            ("video_frames", RecipeArg::Int(33)),
            ("offload_to_cpu", RecipeArg::Switch),
        ],
        modes: &["vid_gen"],
        edit: false,
        prompt_style: PromptStyle::Natural,
        vram_note: "Not measured yet. 5.2 GiB of files. The args are upstream's LingBot-Video \
                    example (cfg-scale 3, 33 frames, offload-to-cpu), which sets no size: \
                    sd-server's default applies until a request sets one. Frame counts align as \
                    Wan's do (33, 49, 81).",
    },
];
