//! The walk's header reads (find-a-model design D17 as revised 2026-12-11):
//! a model whose size says it doesn't fit is passed over only after its
//! upload's headers say so too, against a mock hub and CDN serving a
//! synthetic model shaped like Qwen4's, whose per-layer embedding table (in
//! the split file's second part) never goes on the card.
//!
//! - Too big by its count at 4 bits and by its smallest file, it fits by its
//!   header: the card, its pick and exact marks, the note of what stays off
//!   the card, and the file list's marks after it with the same note.
//! - Too big by its header too: `nothing_fits` after the read, with the
//!   header's bytes and what stays off the card.
//! - No listed count, its smallest file too big by size (step 4): the
//!   header decides.
//! - A header that can't be read: the size mark, and the notes say why.
//! - The hub's rate limit during the header reads: the walk stops there and
//!   keeps what it found, a fit read before the limit included.
//! - A metered connection: no header, the count passes the model over with
//!   no call, and the step says why.
//! - A later part's header that can't be read: never "too big by its own
//!   header", since what that part keeps off the card isn't known.
//! - The hub's own trouble on a header read: the next original isn't read
//!   for it again, and says why.
//! - Every file outside the band by its size: the headers decide.
//! - The cost: the header reader is asked once per original size rules
//!   out, and never for one that fits by its size.
//! - An original's uploads by size first: the maker's full-weights upload
//!   listed before one that fits by its size is never read.
//! - The rate limit met on an outside-band upload's headers doesn't stop
//!   the walk: a later original that fits by its size is the card, and one
//!   that needs a read stops it there.
//! - An address's file whose fit is an estimate the limit kept: the card's
//!   note says lmgw couldn't check it, never what its header says.
//!
//! The names are fake and nothing here reaches the network. Every test sets
//! `HF_ENDPOINT`, so each holds `common::process_env_lock`.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use lmgw_api_types::model_find::{FindAnswer, FitMark, FitMeasure, ModelFind};
use lmgw_core::gguf::synth;
use lmgw_core::modelinfo::fit::CardNow;
use lmgw_core::modelinfo::hub_fit;
use lmgw_core::state::SharedState;
use serde_json::{json, Value};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

use crate::plan_hub::{on_card, MIB};

const NGRAM: &str = "maker-demo/Demo-4-50M-A3M";
const NGRAM_UP: &str = "fan-demo/Demo-4-50M-A3M-GGUF";
const SMALL: &str = "maker-demo/Demo-4-1M";
const SMALL_UP: &str = "fan-demo/Demo-4-1M-GGUF";
const P1: &str = "Q4_K_M/Demo-4-50M-A3M-Q4_K_M-00001-of-00002.gguf";
const P2: &str = "Q4_K_M/Demo-4-50M-A3M-Q4_K_M-00002-of-00002.gguf";
/// A wider file of the n-gram upload, listed only (`Setup::wide`): its
/// header is never served whole.
const WIDE: &str = "Demo-4-50M-A3M-Q8_0.gguf";
/// The maker's own upload of the n-gram model, its full weights only
/// (`Setup::maker_bf16`): listed before the fan's, never served.
const MAKER_UP: &str = "maker-demo/Demo-4-50M-A3M-GGUF";
const COMMIT: &str = "2222222222222222222222222222222222222222";
const GIB: u64 = 1 << 30;

fn sha(bytes: &[u8]) -> String {
    use sha2::Digest;
    hex::encode(sha2::Sha256::digest(bytes))
}

/// A model shaped like Qwen4's GGUF, small: four Q4_K layers, an untied
/// head (so `token_embd.weight` stays on the host too), and the per-layer
/// embedding table alone in the second part, 36 MiB at IQ4_NL of a file of
/// about 50 MiB.
fn ngram_files() -> Vec<(String, Vec<u8>)> {
    let arch = "qwen4exp";
    let mut h = synth::chat(arch, 256);
    h.u32(&format!("{arch}.block_count"), 4)
        .u32(&format!("{arch}.embedding_length"), 1024)
        .u32(&format!("{arch}.attention.head_count"), 8)
        .u32(&format!("{arch}.attention.head_count_kv"), 8)
        .u32(&format!("{arch}.attention.key_length"), 128)
        .u32(&format!("{arch}.attention.value_length"), 128)
        .u64("split.no", 0)
        .u64("split.count", 2)
        .u64("split.tensors.count", 11);
    h.tensor_typed("token_embd.weight", &[1024, 4096], 12);
    for i in 0..4 {
        h.tensor_typed(&format!("blk.{i}.attn_norm.weight"), &[1024], 0)
            .tensor_typed(&format!("blk.{i}.ffn_up.weight"), &[1024, 4096], 12);
    }
    h.tensor_typed("output.weight", &[1024, 4096], 12);
    let mut later = synth::Header::default();
    later
        .u64("split.no", 1)
        .u64("split.count", 2)
        .u64("split.tensors.count", 11);
    later.tensor_typed("per_layer_token_embd.weight", &[128, 524_288], 20);
    vec![(P1.into(), h.bytes()), (P2.into(), later.bytes())]
}

/// What the mock hub serves beside the n-gram model.
#[derive(Clone, Default)]
struct Setup {
    /// The listing's parameter count of the n-gram model; `None` lists none.
    count: Option<u64>,
    /// What the n-gram upload's header reads answer instead of the file:
    /// a status, with `RateLimit` on a 429.
    resolve: Option<u16>,
    /// The small model is in the search too, liked less.
    small: bool,
    /// The small model's listed count, when not 1 M.
    small_count: Option<u64>,
    /// The n-gram upload lists `WIDE` too, twice the split file's bytes.
    wide: bool,
    /// The n-gram upload's header reads answer this many, then `resolve`.
    resolve_after: Option<usize>,
    /// What the read of the split file's second part answers instead.
    later_part: Option<u16>,
    /// The maker's own upload of the n-gram model, a BF16 file four times
    /// the split file's bytes, comes first; its header reads answer 429.
    maker_bf16: bool,
}

/// What the mock hub serves.
#[derive(Clone)]
struct Hub {
    files: Arc<Vec<(String, Vec<u8>)>>,
    cdn: String,
    setup: Setup,
    resolves: Arc<AtomicUsize>,
    asked: Arc<Mutex<Vec<String>>>,
}

fn original(id: &str, likes: u64, count: Option<u64>) -> Value {
    let mut o = json!({
        "id": id, "author": "maker-demo", "likes": likes, "downloads": 9000,
        "gated": false, "private": false, "pipeline_tag": "text-generation",
        "tags": ["safetensors", "conversational", "license:apache-2.0"],
    });
    match count {
        Some(c) => o["safetensors"] = json!({ "total": c }),
        // Weights of its own with no count: a `pytorch` repo (D15).
        None => o["tags"] = json!(["pytorch", "conversational", "license:apache-2.0"]),
    }
    o
}

fn upload(id: &str, of: &str) -> Value {
    let author = id.split('/').next().unwrap_or_default();
    json!({
        "id": id, "author": author, "likes": 50, "downloads": 70000,
        "gated": false, "private": false, "tags": ["gguf"],
        "pipeline_tag": "text-generation",
        "baseModels": {"relation": "quantized", "models": [{"id": of}]}
    })
}

impl Hub {
    fn listing(&self) -> Value {
        let mut all: Vec<Value> = self
            .files
            .iter()
            .map(|(p, b)| {
                json!({"type": "file", "path": p, "size": b.len(),
                       "lfs": {"oid": sha(b), "size": b.len()}})
            })
            .collect();
        if self.setup.wide {
            let size: usize = self.files.iter().map(|(_, b)| b.len()).sum::<usize>() * 2;
            all.push(json!({"type": "file", "path": WIDE, "size": size,
                            "lfs": {"oid": sha(WIDE.as_bytes()), "size": size}}));
        }
        Value::Array(all)
    }

    fn answer(&self, r: &Request) -> ResponseTemplate {
        let path = r.url.path().to_string();
        self.asked.lock().unwrap().push(path.clone());
        let q: Vec<(String, String)> = r.url.query_pairs().into_owned().collect();
        let has = |k: &str, v: &str| q.iter().any(|(a, b)| a == k && b == v);
        let ok = |v: Value| {
            ResponseTemplate::new(200)
                .set_body_json(v)
                .insert_header("ratelimit", "\"api\";r=400;t=200")
        };
        let quantized = |of: &str| has("filter", &format!("base_model:quantized:{of}"));
        match path.as_str() {
            "/api/models" if q.iter().any(|(k, _)| k == "search") => {
                if has("filter", "gguf") {
                    return ok(json!([upload(NGRAM_UP, NGRAM)]));
                }
                let mut list = vec![original(NGRAM, 900, self.setup.count)];
                if self.setup.small {
                    let count = self.setup.small_count.unwrap_or(1_000_000);
                    list.push(original(SMALL, 10, Some(count)));
                }
                ok(Value::Array(list))
            }
            "/api/models" if quantized(NGRAM) => {
                let mut list = vec![upload(NGRAM_UP, NGRAM)];
                if self.setup.maker_bf16 {
                    list.push(upload(MAKER_UP, NGRAM));
                }
                ok(Value::Array(list))
            }
            p if p == format!("/api/models/{MAKER_UP}/tree/main") => {
                let size = self.files.iter().map(|(_, b)| b.len()).sum::<usize>() * 4;
                ok(
                    json!([{"type": "file", "path": "Demo-4-50M-A3M-BF16.gguf", "size": size,
                           "lfs": {"oid": sha(b"bf16"), "size": size}}]),
                )
            }
            p if p.starts_with(&format!("/{MAKER_UP}/resolve/")) => {
                ResponseTemplate::new(429).insert_header("ratelimit", "\"resolvers\";r=0;t=60")
            }
            // An address's repo and the model it is made from (D77).
            p if p == format!("/api/models/{NGRAM_UP}") => ok(upload(NGRAM_UP, NGRAM)),
            p if p == format!("/api/models/{NGRAM}") => ok(original(NGRAM, 900, self.setup.count)),
            "/api/models" if quantized(SMALL) => ok(json!([upload(SMALL_UP, SMALL)])),
            p if p == format!("/api/models/{NGRAM_UP}/tree/main") => ok(self.listing()),
            p if p == format!("/api/models/{SMALL_UP}/tree/main") => ok(json!([
                {"type": "file", "path": "Demo-4-1M-Q8_0.gguf", "size": MIB}
            ])),
            p if p.starts_with(&format!("/{NGRAM_UP}/resolve/main/")) => {
                let file = p.trim_start_matches(&format!("/{NGRAM_UP}/resolve/main/"));
                let n = self.resolves.fetch_add(1, Ordering::SeqCst);
                let resolve = match self.setup.resolve_after {
                    Some(ok) if n < ok => None,
                    _ => self.setup.resolve,
                };
                let resolve = match (file, self.setup.later_part) {
                    (P2, Some(status)) => Some(status),
                    _ => resolve,
                };
                match (resolve, self.files.iter().find(|(f, _)| f == file)) {
                    (Some(429), _) => ResponseTemplate::new(429)
                        .insert_header("ratelimit", "\"resolvers\";r=0;t=60"),
                    (Some(status), _) => ResponseTemplate::new(status),
                    (None, Some((_, b))) => ResponseTemplate::new(302)
                        .insert_header("x-repo-commit", COMMIT)
                        .insert_header("x-linked-etag", format!("\"{}\"", sha(b)).as_str())
                        .insert_header("x-linked-size", b.len().to_string().as_str())
                        .insert_header("location", format!("{}/cdn/{file}", self.cdn).as_str()),
                    (None, None) => ResponseTemplate::new(404),
                }
            }
            "/api/organizations/maker-demo/overview" => ResponseTemplate::new(404),
            "/api/users/maker-demo/overview" => ok(json!({"fullname": "Maker Demo"})),
            _ => ResponseTemplate::new(404),
        }
    }

    /// The reads of the n-gram model's headers it was asked for.
    fn header_reads(&self) -> usize {
        self.asked
            .lock()
            .unwrap()
            .iter()
            .filter(|p| p.contains("/resolve/"))
            .count()
    }

    fn asked_for(&self, what: &str) -> bool {
        self.asked.lock().unwrap().iter().any(|p| p.contains(what))
    }
}

/// The mock hub and its CDN, set as `HF_ENDPOINT`.
async fn serve(
    count: Option<u64>,
    resolve: Option<u16>,
    small: bool,
) -> (Hub, MockServer, MockServer) {
    serve_with(Setup {
        count,
        resolve,
        small,
        ..Setup::default()
    })
    .await
}

async fn serve_with(setup: Setup) -> (Hub, MockServer, MockServer) {
    let files = Arc::new(ngram_files());
    let cdn_server = MockServer::start().await;
    let served = files.clone();
    Mock::given(wiremock::matchers::method("GET"))
        .respond_with(move |r: &Request| {
            let file = r.url.path().strip_prefix("/cdn/").unwrap_or_default();
            match served.iter().find(|(p, _)| p == file) {
                Some((_, b)) => ResponseTemplate::new(206)
                    .insert_header("accept-ranges", "bytes")
                    .insert_header(
                        "content-range",
                        format!("bytes 0-{}/{}", b.len() - 1, b.len()).as_str(),
                    )
                    .set_body_bytes(b.clone()),
                None => ResponseTemplate::new(404),
            }
        })
        .mount(&cdn_server)
        .await;
    let hub = Hub {
        files,
        cdn: cdn_server.uri(),
        setup,
        resolves: Default::default(),
        asked: Default::default(),
    };
    let server = MockServer::start().await;
    let h = hub.clone();
    Mock::given(wiremock::matchers::method("GET"))
        .respond_with(move |r: &Request| h.answer(r))
        .mount(&server)
        .await;
    std::env::set_var("HF_ENDPOINT", server.uri());
    (hub, server, cdn_server)
}

/// The n-gram model's file: its listed bytes, and what it puts on a whole
/// roomy card by its header.
struct Sizes {
    file: u64,
    card: u64,
}

async fn sizes() -> Sizes {
    let state = on_card(4 * GIB, 0, false).await;
    let files = ngram_files();
    let listing: Vec<lmgw_core::hf::HfFile> =
        lmgw_core::hf::list_repo_files(&state.http, "", NGRAM_UP)
            .await
            .unwrap();
    let fit = hub_fit::file_fit(&state, NGRAM_UP, P1, &listing, Some("chat")).await;
    assert_eq!(fit.fit.whole_card.mark, FitMark::Fits, "{fit:?}");
    Sizes {
        file: files.iter().map(|(_, b)| b.len() as u64).sum(),
        card: fit.fit.whole_card.uses_bytes,
    }
}

/// A state whose whole card leaves `room` bytes past what admission keeps
/// beside a start: a 4 GiB card with other programs holding the rest.
async fn state_with_room(room: u64) -> SharedState {
    let free = on_card(4 * GIB, 0, false).await;
    let snap = free.snapshot();
    let c = CardNow::of(&free, &snap).await.unwrap();
    let base = c.room(FitMeasure::WholeCard) - c.keep(FitMeasure::WholeCard);
    let state = on_card(4 * GIB, base - room, false).await;
    let snap = state.snapshot();
    let c = CardNow::of(&state, &snap).await.unwrap();
    assert_eq!(
        c.room(FitMeasure::WholeCard) - c.keep(FitMeasure::WholeCard),
        room
    );
    state
}

async fn find(state: &SharedState) -> ModelFind {
    super::op::find(state, json!({"query": "demo 4"})).await
}

/// The listing's count for a file of `file` bytes: its whole-file width
/// 4.4 bits, in the band, and its 4 bits at 10/11 of the file.
fn count_of(file: u64) -> u64 {
    file * 8 * 10 / 44
}

/// Over the card by its count at 4 bits and by its smallest file, it fits
/// by its header: the card, with the pick and the header's marks, the note
/// of what stays off the card, and no step passing it over. The file list
/// read after it marks the file the same way, with the same note.
#[tokio::test]
async fn a_model_too_big_by_size_that_fits_by_its_header_is_the_card() {
    let _env = crate::common::process_env_lock().await;
    let (hub, _s, _c) = serve(None, None, false).await;
    let s = sizes().await;
    let at_floor = count_of(s.file) / 2;
    assert!(s.card < at_floor, "{} {at_floor}", s.card);
    let room = (s.card + at_floor) / 2;
    let (hub, _s, _c) = {
        drop(hub);
        serve(Some(count_of(s.file)), None, false).await
    };
    let state = state_with_room(room).await;
    let found = find(&state).await;
    assert_eq!(found.answer, FindAnswer::Card, "{found:?}");
    let card = found.card.unwrap();
    assert_eq!(card.origin, NGRAM);
    assert_eq!(card.upload, NGRAM_UP);
    assert_eq!(card.file, P1);
    assert_eq!(card.fit.mark, FitMark::Fits, "{:?}", card.fit);
    assert_eq!(card.fit.uses_bytes, s.card);
    assert!(card.why.contains("lmgw "), "{}", card.why);
    assert!(
        card.why
            .contains("since by its size alone no file of it would fit"),
        "{}",
        card.why
    );
    let off = |notes: &[String]| {
        notes.iter().any(|n| {
            n.contains("stay in the computer's memory or on disk, not on the graphics card")
        })
    };
    assert!(off(&card.fit.notes), "{:?}", card.fit.notes);
    assert!(
        !found.notes.iter().any(|n| n.contains("passed over")),
        "{:?}",
        found.notes
    );
    assert!(hub.header_reads() > 0);

    // The file list after it: the same mark and note, its header read
    // already.
    let listed = lmgw_core::ops::hf_repo(
        &state,
        NGRAM_UP,
        None,
        "chat",
        lmgw_api_types::RepoFit::Headers,
    )
    .await
    .unwrap();
    let row = listed.files.iter().find(|f| f.file == P1).unwrap();
    let fit = row.fit.as_ref().unwrap();
    assert_eq!(fit.whole_card.mark, FitMark::Fits);
    assert!(off(&fit.whole_card.notes), "{:?}", fit.whole_card.notes);
    assert_eq!(listed.header_bytes_read, 0, "read during the walk");
}

/// Too big by its header too: passed over after the read, the
/// `nothing_fits` card saying what the header says it needs on the card,
/// and the step how much of the file stays off it.
#[tokio::test]
async fn a_model_too_big_by_its_header_too_says_the_headers_bytes() {
    let _env = crate::common::process_env_lock().await;
    let (hub, _s, _c) = serve(None, None, false).await;
    let s = sizes().await;
    drop(hub);
    let (_hub, _s, _c) = serve(Some(count_of(s.file)), None, false).await;
    let state = state_with_room(s.card * 3 / 4).await;
    let found = find(&state).await;
    assert_eq!(found.answer, FindAnswer::NothingFits, "{found:?}");
    let card = found.card.unwrap();
    assert_eq!(card.file, P1);
    assert_eq!(card.fit.mark, FitMark::DoesNotFit, "{:?}", card.fit);
    assert!(
        found
            .sentence
            .contains("on the graphics card with the headroom by the header lmgw read"),
        "{}",
        found.sentence
    );
    let step = found
        .notes
        .iter()
        .find(|n| n.starts_with(NGRAM))
        .unwrap_or_else(|| panic!("{:?}", found.notes));
    assert!(step.contains("by its own header"), "{step}");
    assert!(
        step.contains("stay in the computer's memory or on disk, which its size counted"),
        "{step}"
    );
    assert!(
        step.contains("since by its size alone it wouldn't fit"),
        "{step}"
    );
}

/// No listed count: its smallest file over the card by size (§4.3 step 4)
/// is read, and fits by its header.
#[tokio::test]
async fn the_smallest_file_too_big_by_size_is_read() {
    let _env = crate::common::process_env_lock().await;
    let (_hub, _s, _c) = serve(None, None, false).await;
    let s = sizes().await;
    let state = state_with_room((s.card + s.file) / 2).await;
    let found = find(&state).await;
    assert_eq!(found.answer, FindAnswer::Card, "{found:?}");
    let card = found.card.unwrap();
    assert_eq!(card.file, P1);
    assert_eq!(card.fit.mark, FitMark::Fits);
}

/// A header that can't be read (the hub answers 404 for the file): the
/// mark stays by size (D8), and the step and the card's notes say the
/// headers couldn't be read and why.
#[tokio::test]
async fn a_header_that_cant_be_read_leaves_the_size_mark_and_says_so() {
    let _env = crate::common::process_env_lock().await;
    let (hub, _s, _c) = serve(None, None, false).await;
    let s = sizes().await;
    drop(hub);
    let (_hub, _s, _c) = serve(Some(count_of(s.file)), Some(404), false).await;
    let state = state_with_room((s.card + count_of(s.file) / 2) / 2).await;
    let found = find(&state).await;
    assert_eq!(found.answer, FindAnswer::NothingFits, "{found:?}");
    let card = found.card.unwrap();
    assert_eq!(card.fit.mark, FitMark::DoesNotFitBySize, "{:?}", card.fit);
    assert!(
        card.fit.notes.iter().any(|n| n.contains(&format!(
            "lmgw couldn't read the headers of {NGRAM_UP}'s files"
        ))),
        "{:?}",
        card.fit.notes
    );
    // No header measured it: the sentence says lmgw couldn't check, never
    // that it doesn't fit.
    assert!(
        found
            .sentence
            .starts_with("lmgw couldn't check whether Demo 4 50M A3M fits your graphics card"),
        "{}",
        found.sentence
    );
    assert!(
        !found.sentence.contains("doesn't fit"),
        "{}",
        found.sentence
    );
    assert!(
        found
            .notes
            .iter()
            .any(|n| n.starts_with(NGRAM) && n.contains("lmgw couldn't read the headers")),
        "{:?}",
        found.notes
    );
    // Its "why" says it is the smallest file, over the card by its size,
    // and that the read failed: never "fits by its size", never "not read
    // yet".
    assert!(
        card.why
            .contains("the smallest file of at least 4 bits per weight")
            && card.why.contains("lmgw couldn't read it (")
            && !card.why.contains("fits by its size")
            && !card.why.contains("hasn't read"),
        "{}",
        card.why
    );
}

/// The hub's rate limit during the header reads: the walk stops there, the
/// model it read is the `nothing_fits` card by its size, the next model is
/// listed, unasked, and a note says the limit ran out on the headers.
#[tokio::test]
async fn a_rate_limit_during_the_header_reads_keeps_what_was_found() {
    let _env = crate::common::process_env_lock().await;
    let (hub, _s, _c) = serve(None, None, false).await;
    let s = sizes().await;
    drop(hub);
    let (hub, _s, _c) = serve(Some(count_of(s.file)), Some(429), true).await;
    let state = state_with_room((s.card + count_of(s.file) / 2) / 2).await;
    let found = find(&state).await;
    assert_eq!(found.answer, FindAnswer::NothingFits, "{found:?}");
    let card = found.card.as_ref().unwrap();
    assert_eq!(card.origin, NGRAM);
    assert_eq!(card.fit.mark, FitMark::DoesNotFitBySize);
    assert!(!hub.asked_for(&format!("base_model:quantized:{SMALL}")));
    assert!(!hub.asked_for(SMALL_UP));
    assert_eq!(found.others_total, 1);
    assert_eq!(found.others[0].origin, SMALL);
    assert!(
        found.notes.iter().any(|n| n
            .starts_with("Hugging Face's limit on requests ran out while lmgw read file headers")
            && n.contains("lmgw checked 1 of the 2 models")
            && n.ends_with("It resets in about a minute.")),
        "{:?}",
        found.notes
    );
}

/// On a metered connection the walk reads no header (D68): the count
/// passes the model over with no call, and the step says why.
#[tokio::test]
async fn a_metered_connection_reads_no_header_and_says_so() {
    let _env = crate::common::process_env_lock().await;
    let (hub, _s, _c) = serve(None, None, false).await;
    let s = sizes().await;
    drop(hub);
    let (hub, _s, _c) = serve(Some(count_of(s.file)), None, false).await;
    let state = state_with_room((s.card + count_of(s.file) / 2) / 2).await;
    state.machine.set_machine(
        crate::hf_resume::metered_machine(),
        Arc::new(|| None::<Result<Vec<lmgw_core::vram::GpuMemory>, String>>),
    );
    let found = find(&state).await;
    assert_eq!(found.answer, FindAnswer::NothingFits, "{found:?}");
    assert_eq!(hub.header_reads(), 0);
    assert!(!hub.asked_for(NGRAM_UP));
    assert!(
        found.notes.iter().any(|n| n.starts_with(NGRAM)
            && n.contains("passed the model over without asking for its files")
            && n.contains("if all of them went on the graphics card")
            && n.contains("the connection is metered (eth0: yes (guessed))")),
        "{:?}",
        found.notes
    );
    let card = found.card.unwrap();
    assert!(
        card.why.contains("the connection is metered"),
        "{}",
        card.why
    );
}

/// The hub's rate limit after a fit was read (D17, D76): the split file is
/// the reference and fits by its header, the band's read of the wider file
/// meets the limit. The walk keeps the fit it found: the card, its line
/// saying a file not read could be better, and no note of a stop.
#[tokio::test]
async fn a_rate_limit_after_a_fit_was_read_keeps_the_fit() {
    let _env = crate::common::process_env_lock().await;
    let (hub, _s, _c) = serve(None, None, false).await;
    let s = sizes().await;
    drop(hub);
    let at_floor = count_of(s.file) / 2;
    let (hub, _s, _c) = serve_with(Setup {
        count: Some(count_of(s.file)),
        resolve: Some(429),
        resolve_after: Some(2),
        wide: true,
        small: true,
        ..Setup::default()
    })
    .await;
    let state = state_with_room((s.card + at_floor) / 2).await;
    let found = find(&state).await;
    assert_eq!(found.answer, FindAnswer::Card, "{found:?}");
    let card = found.card.unwrap();
    assert_eq!(card.origin, NGRAM);
    assert_eq!(card.file, P1);
    assert_eq!(card.fit.mark, FitMark::Fits, "{:?}", card.fit);
    assert!(
        card.why
            .contains("so a file not read could still be a better one"),
        "{}",
        card.why
    );
    // Both parts of the split file, then the wider file's 429.
    assert_eq!(hub.header_reads(), 3);
    assert!(!hub.asked_for(SMALL_UP));
}

/// A split file whose later part can't be read (D17, D61): what that part
/// keeps off the card isn't known, so its header never says the model is
/// too big; the mark stays by size and the step says which part and why.
#[tokio::test]
async fn a_later_part_that_cant_be_read_never_says_too_big_by_its_header() {
    let _env = crate::common::process_env_lock().await;
    let (hub, _s, _c) = serve(None, None, false).await;
    let s = sizes().await;
    drop(hub);
    let at_floor = count_of(s.file) / 2;
    let (_hub, _s, _c) = serve_with(Setup {
        count: Some(count_of(s.file)),
        later_part: Some(404),
        ..Setup::default()
    })
    .await;
    let state = state_with_room((s.card + at_floor) / 2).await;
    let found = find(&state).await;
    assert_eq!(found.answer, FindAnswer::NothingFits, "{found:?}");
    let card = found.card.unwrap();
    assert_eq!(card.fit.mark, FitMark::DoesNotFitBySize, "{:?}", card.fit);
    let step = found
        .notes
        .iter()
        .find(|n| n.starts_with(NGRAM))
        .unwrap_or_else(|| panic!("{:?}", found.notes));
    assert!(
        step.contains(&format!(
            "the header of {P2}, a later part of the file, couldn't be read"
        )),
        "{step}"
    );
    assert!(!step.contains("by its own header"), "{step}");
    assert!(
        !found.sentence.contains("doesn't fit"),
        "{}",
        found.sentence
    );

    // The file list says the same: a mark by size, not the header's word,
    // with the header's figures and the part's note.
    let listed = lmgw_core::ops::hf_repo(
        &state,
        NGRAM_UP,
        None,
        "chat",
        lmgw_api_types::RepoFit::Headers,
    )
    .await
    .unwrap();
    let fit = listed
        .files
        .iter()
        .find(|f| f.file == P1)
        .and_then(|f| f.fit.clone())
        .unwrap();
    assert_eq!(fit.whole_card.mark, FitMark::DoesNotFitBySize, "{fit:?}");
    assert!(fit.whole_card.terms.kv_cache_bytes > 0, "{fit:?}");
    assert!(
        fit.whole_card
            .notes
            .iter()
            .any(|n| n.contains("a later part of the file, couldn't be read")),
        "{:?}",
        fit.whole_card.notes
    );
}

/// The hub's own trouble on a header read (a 5xx here; a stall or no
/// connection alike): the walk remembers it, so the next original over the
/// card by its count is passed over with no call, saying why, instead of
/// meeting it again.
#[tokio::test]
async fn the_hubs_trouble_on_a_header_read_isnt_met_again() {
    let _env = crate::common::process_env_lock().await;
    let (hub, _s, _c) = serve(None, None, false).await;
    let s = sizes().await;
    drop(hub);
    let at_floor = count_of(s.file) / 2;
    let (hub, _s, _c) = serve_with(Setup {
        count: Some(count_of(s.file)),
        resolve: Some(503),
        small: true,
        small_count: Some(count_of(s.file) * 10),
        ..Setup::default()
    })
    .await;
    let state = state_with_room((s.card + at_floor) / 2).await;
    let found = find(&state).await;
    assert_eq!(found.answer, FindAnswer::NothingFits, "{found:?}");
    assert_eq!(found.card.as_ref().unwrap().origin, NGRAM);
    assert!(!hub.asked_for(&format!("base_model:quantized:{SMALL}")));
    assert!(!hub.asked_for(SMALL_UP));
    assert!(
        found.notes.iter().any(|n| n.starts_with(SMALL)
            && n.contains("Hugging Face failed a header read earlier in this search")
            && n.contains("passed the model over without asking for its files")),
        "{:?}",
        found.notes
    );
}

/// Every file outside the band by its size (D71): the listing's count
/// makes the split file 13 bits per weight, the full weights' width by
/// size, while its header says its layers are 4.5 bits and it fits. The
/// headers decide, so it is the card.
#[tokio::test]
async fn every_file_outside_the_band_by_its_size_has_its_headers_read() {
    let _env = crate::common::process_env_lock().await;
    let (hub, _s, _c) = serve(None, None, false).await;
    let s = sizes().await;
    drop(hub);
    let (hub, _s, _c) = serve(Some(s.file * 8 / 13), None, false).await;
    let state = state_with_room(s.file * 2).await;
    let found = find(&state).await;
    assert_eq!(found.answer, FindAnswer::Card, "{found:?}");
    let card = found.card.unwrap();
    assert_eq!(card.file, P1);
    assert_eq!(card.fit.mark, FitMark::Fits, "{:?}", card.fit);
    assert!(
        card.why
            .contains("every file of it is outside 4 to 8.5 bits"),
        "{}",
        card.why
    );
    assert!(hub.header_reads() > 0);
    assert!(
        !found.notes.iter().any(|n| n.contains("by itself")),
        "{:?}",
        found.notes
    );

    // Too big by its header too: outside the band, the sizes' reason and
    // the headers' both said (D71).
    let small = state_with_room(s.card * 3 / 4).await;
    let found = find(&small).await;
    assert_eq!(found.answer, FindAnswer::NoFileInBand, "{found:?}");
    assert!(
        found
            .sentence
            .contains("every file is the full 16- or 32-bit weights")
            && found.sentence.contains("by its size. lmgw "),
        "{}",
        found.sentence
    );

    // On a metered connection no header is read: outside the band, by size.
    state.machine.set_machine(
        crate::hf_resume::metered_machine(),
        Arc::new(|| None::<Result<Vec<lmgw_core::vram::GpuMemory>, String>>),
    );
    let found = find(&state).await;
    assert_eq!(found.answer, FindAnswer::NoFileInBand, "{found:?}");
    assert!(
        found.sentence.contains("by its size") && found.sentence.contains("metered"),
        "{}",
        found.sentence
    );
}

/// A reader that counts which uploads the walk asked about.
struct Counting<'s> {
    live: lmgw_core::ops::LiveHeaders<'s>,
    asked: Mutex<Vec<String>>,
}

impl lmgw_core::find::Headers for Counting<'_> {
    async fn unread(&self) -> Option<String> {
        self.live.unread().await
    }

    async fn marks(
        &self,
        upload: &str,
        tree: &[lmgw_core::hf::HfFile],
        weights: &[String],
        target: &str,
    ) -> lmgw_core::modelinfo::hub_fit::marks::RepoMarks {
        self.asked.lock().unwrap().push(upload.to_string());
        self.live.marks(upload, tree, weights, target).await
    }
}

/// The walk's cost (D17): the header reader is asked once for an original
/// that size rules out, and never for one that fits by its size.
#[tokio::test]
async fn headers_are_read_once_per_original_size_rules_out_and_never_else() {
    let _env = crate::common::process_env_lock().await;
    let (hub, _s, _c) = serve(None, None, false).await;
    let s = sizes().await;
    drop(hub);
    let (_hub, _s, _c) = serve(Some(count_of(s.file)), None, true).await;
    for (room, answer, asked) in [
        // Too big by its header too: read once, then the small model fits
        // by its size and is read for nothing.
        (s.card * 3 / 4, SMALL, vec![NGRAM_UP.to_string()]),
        // Fits by its size: no header read at all.
        (s.file * 2, NGRAM, vec![]),
    ] {
        let state = state_with_room(room).await;
        let counting = Counting {
            live: lmgw_core::ops::LiveHeaders::of(&state),
            asked: Mutex::default(),
        };
        let card = CardNow::of(&state, &state.snapshot()).await;
        let found = lmgw_core::find::find(
            &lmgw_core::hf::search::LiveHub::of(&state),
            &counting,
            "demo 4",
            None,
            lmgw_core::find::card::Inputs::room(card.as_ref()),
        )
        .await
        .unwrap();
        assert_eq!(found.answer, FindAnswer::Card, "{:?}", found.notes);
        assert_eq!(found.origin.unwrap().id(), answer);
        assert_eq!(*counting.asked.lock().unwrap(), asked);
    }
}

/// An original's uploads by their sizes first (D17 revised): the maker's
/// own upload, full weights only, comes first in D16's order, and the fan's
/// fits by its size. The fan's is the card, the maker's is never read (its
/// reads would meet the limit), and the step says why it was passed.
#[tokio::test]
async fn an_upload_that_fits_by_size_goes_before_full_weights_header_reads() {
    let _env = crate::common::process_env_lock().await;
    let (hub, _s, _c) = serve(None, None, false).await;
    let s = sizes().await;
    drop(hub);
    let (hub, _s, _c) = serve_with(Setup {
        count: Some(count_of(s.file)),
        maker_bf16: true,
        ..Setup::default()
    })
    .await;
    let state = state_with_room(s.file * 2).await;
    let found = find(&state).await;
    assert_eq!(found.answer, FindAnswer::Card, "{found:?}");
    let card = found.card.as_ref().unwrap();
    assert_eq!(card.upload, NGRAM_UP);
    assert!(hub.asked_for(&format!("/api/models/{MAKER_UP}/tree/main")));
    assert!(!hub.asked_for(&format!("/{MAKER_UP}/resolve/")));
    assert_eq!(hub.header_reads(), 0);
    assert!(
        found.notes.iter().any(|n| n.starts_with(NGRAM)
            && n.contains(&format!("lmgw picks no file of {MAKER_UP} by itself"))
            && n.contains(&format!(
                "read none of its headers, since {NGRAM_UP} has files"
            ))),
        "{:?}",
        found.notes
    );
}

/// The hub's limit met on the headers of an upload all of whose files are
/// outside the band (D17 revised, D76): it doesn't stop the walk there. The
/// next original, which fits by its size, is the card; where the next one
/// would need a read instead, the walk stops at it.
#[tokio::test]
async fn a_limit_on_an_outside_band_upload_keeps_walking() {
    let _env = crate::common::process_env_lock().await;
    let (hub, _s, _c) = serve(None, None, false).await;
    let s = sizes().await;
    drop(hub);
    // 13 bits per weight by size: outside the band.
    let (hub, _s, _c) = serve_with(Setup {
        count: Some(s.file * 8 / 13),
        resolve: Some(429),
        small: true,
        ..Setup::default()
    })
    .await;
    let state = state_with_room(s.file * 2).await;
    let found = find(&state).await;
    assert_eq!(found.answer, FindAnswer::Card, "{found:?}");
    assert_eq!(found.card.as_ref().unwrap().origin, SMALL);
    assert_eq!(hub.header_reads(), 1, "the one read that met the limit");
    assert!(
        found.notes.iter().any(|n| n.starts_with(NGRAM)
            && n.contains("lmgw picks no file of")
            && n.contains("lmgw couldn't read the headers")),
        "{:?}",
        found.notes
    );
    drop(hub);

    // The next original over the card by its count: no read now, so the
    // walk stops there and says the limit ran out on the headers.
    let (hub, _s, _c) = serve_with(Setup {
        count: Some(s.file * 8 / 13),
        resolve: Some(429),
        small: true,
        small_count: Some(s.file * 100),
        ..Setup::default()
    })
    .await;
    let found = find(&state).await;
    assert_eq!(found.answer, FindAnswer::RateLimited, "{found:?}");
    assert!(!hub.asked_for(SMALL_UP));
    assert!(
        found.notes.iter().any(|n| n
            .starts_with("Hugging Face's limit on requests ran out while lmgw read file headers")
            && n.contains("lmgw checked 1 of the 2 models")),
        "{:?}",
        found.notes
    );
}

/// An address names the wider file, over the card by its size; the split
/// file is read and fits, and the wider file's own read meets the limit, so
/// its mark is the estimate from the split file's header. The card shows
/// the split file and says lmgw couldn't check the named one by its own
/// header and why, never what its header says it needs.
#[tokio::test]
async fn a_named_file_left_at_its_estimate_isnt_said_to_need_its_headers_bytes() {
    let _env = crate::common::process_env_lock().await;
    let (hub, _s, _c) = serve(None, None, false).await;
    let s = sizes().await;
    drop(hub);
    let at_floor = count_of(s.file) / 2;
    let (hub, _s, _c) = serve_with(Setup {
        count: Some(count_of(s.file)),
        resolve: Some(429),
        resolve_after: Some(2),
        wide: true,
        ..Setup::default()
    })
    .await;
    let state = state_with_room((s.card + at_floor) / 2).await;
    let found = super::op::find(
        &state,
        json!({"query": format!("https://huggingface.co/{NGRAM_UP}/blob/main/{WIDE}")}),
    )
    .await;
    assert_eq!(found.answer, FindAnswer::Card, "{found:?}");
    let card = found.card.unwrap();
    assert_eq!(card.file, P1);
    assert_eq!(
        hub.header_reads(),
        3,
        "both parts, then the wider file's 429"
    );
    let note = card
        .fit
        .notes
        .iter()
        .find(|n| n.starts_with(&format!("{WIDE}, the file the address names")))
        .unwrap_or_else(|| panic!("{:?}", card.fit.notes));
    assert!(!note.contains("by its header, and"), "{note}");
    assert!(
        note.contains(&format!("by an estimate from the header of {P1}"))
            && note.contains("lmgw couldn't check it by its own header")
            && note.contains("Hugging Face stopped the header reads"),
        "{note}"
    );
}
