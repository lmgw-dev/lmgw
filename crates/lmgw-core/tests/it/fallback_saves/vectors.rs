//! An embedding model's fallback is saved with a note that its answers are
//! another model's vectors, naming both models and, where a local row's
//! weights say, both widths; a reranker's or a chat model's gets none.

use lmgw_core::gguf::synth;
use serde_json::json;

use super::{save, update};
use crate::support::fallback_world::world;

/// The note among `notes` that says a fallback answers with its own vectors.
fn vectors_note(notes: &[String]) -> Option<&String> {
    notes
        .iter()
        .find(|n| n.contains("answers with its own vectors"))
}

#[tokio::test]
async fn an_embedding_fallback_is_saved_with_the_vectors_note() {
    let w = world().await;
    // A local embedder onto a cloud one.
    let p = update(&w, "aux", "bge", json!({"fallback": "cloud-embed"})).await;
    let notes = save(&w, "aux", p).await.unwrap();
    let note = vectors_note(&notes).unwrap_or_else(|| panic!("{notes:?}"));
    assert!(
        note.starts_with(
            "The fallback 'cloud-embed' answers with its own vectors: when it answers \
             for 'embed/bge', the embedding comes from another model"
        ),
        "{note}"
    );
    assert!(note.contains("check x-lmgw-fallback"), "{note}");
    assert!(!note.contains("dimensions"), "no width is known: {note}");
    assert_eq!(
        w.fallback("aux_models", "bge").await.as_deref(),
        Some("cloud-embed"),
        "saved all the same"
    );
    // A cloud embedder onto a local one.
    let p = update(&w, "aux", "bge", json!({"clear": "fallback"})).await;
    save(&w, "aux", p).await.unwrap();
    let p = update(&w, "alias", "cloud-embed", json!({"fallback": "embed/bge"})).await;
    let notes = save(&w, "alias", p).await.unwrap();
    let note = vectors_note(&notes).unwrap_or_else(|| panic!("{notes:?}"));
    assert!(
        note.starts_with(
            "The fallback 'embed/bge' answers with its own vectors: when it answers \
             for 'cloud-embed'"
        ),
        "{note}"
    );
    // A reranker's fallback says nothing about vectors.
    let p = update(&w, "aux", "bge-rr", json!({"fallback": "bare"})).await;
    let notes = save(&w, "aux", p).await.unwrap();
    assert!(vectors_note(&notes).is_none(), "{notes:?}");
}

#[tokio::test]
async fn the_note_names_both_widths_where_the_weights_say() {
    let w = world().await;
    let dir = w.state.snapshot().settings.aux_router.models_dir.clone();
    let dir = std::path::Path::new(&dir);
    synth::embedding("bert", 1, 512).write_to(&dir.join("small.gguf"));
    let mut wide = synth::Header::default();
    wide.str("general.architecture", "qwen3")
        .u32("qwen3.context_length", 32768)
        .u32("qwen3.block_count", 4)
        .u32("qwen3.embedding_length", 1024)
        .u32("qwen3.pooling_type", 3);
    wide.write_to(&dir.join("wide.gguf"));
    let create = |id: &str, file: &str| json!({"action": "create", "model_id": id, "gguf_path": file, "kind": "embed"});
    save(&w, "aux", create("wide", "wide.gguf")).await.unwrap();
    let mut p = create("small", "small.gguf");
    p["fallback"] = json!("embed/wide");
    let notes = save(&w, "aux", p).await.unwrap();
    let note = vectors_note(&notes).unwrap_or_else(|| panic!("{notes:?}"));
    assert!(
        note.starts_with(
            "The fallback 'embed/wide' (1024 dimensions) answers with its own \
             vectors: when it answers for 'embed/small' (64 dimensions)"
        ),
        "{note}"
    );
    // An update reads the row's own weights.
    let p = update(&w, "aux", "wide", json!({"fallback": "embed/bge"})).await;
    let notes = save(&w, "aux", p).await.unwrap();
    let note = vectors_note(&notes).unwrap_or_else(|| panic!("{notes:?}"));
    assert!(
        note.contains("when it answers for 'embed/wide' (1024 dimensions)"),
        "{note}"
    );
}
