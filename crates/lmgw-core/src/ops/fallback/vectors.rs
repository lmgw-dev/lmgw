//! The save note for an embedding model's fallback (openai egress design
//! §14.2 item 4): a fallback is used for every reason its owner cannot
//! answer, and an embedding it answers is another model's vector, which does
//! not compare with the owner's. Saved all the same; the note says so, with
//! each model's vector width where lmgw can read it (a local row's GGUF
//! header).

use crate::config::{HopKey, Snapshot};
use crate::runtime::Class;
use crate::state::SharedState;

use super::{ModelType, Owner};

/// The note, when the owner or its fallback is an embedding model.
pub(super) async fn note(
    state: &SharedState,
    snap: &Snapshot,
    owner: &Owner,
    target: Option<&ModelType>,
    fallback: &str,
) -> Option<String> {
    let embedding = ModelType::aux(crate::config::AuxKind::Embed);
    if owner.facts.ty.as_ref() != Some(&embedding) && target != Some(&embedding) {
        return None;
    }
    let owner_width = match owner.width {
        Some(w) => Some(w),
        None => match &owner.key {
            Some(k) => width_of_key(state, snap, k).await,
            None => None,
        },
    };
    let fallback_width = match snap.any_hop_key(fallback) {
        Some(k) => width_of_key(state, snap, &k).await,
        None => None,
    };
    let dims = |w: Option<u64>| w.map(|w| format!(" ({w} dimensions)")).unwrap_or_default();
    Some(format!(
        "The fallback '{fallback}'{} answers with its own vectors: when it answers for '{}'{}, the \
         embedding comes from another model and does not compare with the ones '{}' gave, so a \
         client that stores vectors should check x-lmgw-fallback on each answer (lmgw's own \
         knowledge bases and document corpora never take a fallback's vectors)",
        dims(fallback_width),
        owner.name,
        dims(owner_width),
        owner.name,
    ))
}

/// The vector width of the local aux row `key` names, from its GGUF
/// header's `embedding_length`; `None` for any other name, or a header that
/// does not say.
async fn width_of_key(state: &SharedState, snap: &Snapshot, key: &HopKey) -> Option<u64> {
    let HopKey::Local(Class::Aux, id) = key else {
        return None;
    };
    let row = snap.aux_models.iter().find(|m| m.model_id == *id)?;
    width_of_file(state, &snap.settings.aux_router.models_dir, &row.gguf_path).await
}

/// The vector width of the aux models dir's `gguf_path`, from its header.
pub(crate) async fn width_of_file(
    state: &SharedState,
    models_dir: &str,
    gguf_path: &str,
) -> Option<u64> {
    let (_, full) = crate::modelinfo::resolve(models_dir, gguf_path, Class::Aux).ok()?;
    let summary = state.gguf_cache.summarize_cached(&full).await.ok()?;
    summary.embedding_length
}
