//! What each chat image's llama-server is, for the graph a sparse-attention
//! indexer is charged by ([`crate::vram::compute::qsa::engine`]): its
//! source, build and GPU backend, read from the image's labels.
//!
//! **Read.** By every admission decision of a chat row that runs in a
//! container, beside its `--help` vocabulary ([`super::fit_vocab`]): one
//! `podman image inspect`, kept here per image reference for the reads that
//! cannot ask podman (the ledger, status polls, the plan). Until one was
//! read the row is charged the larger graph, and its footprint's note says
//! why. A failed read keeps what was read before.
//!
//! **Native.** The native launcher (Windows) runs an official llama.cpp
//! release lmgw installs, whose build directory names the build and the
//! backend (`b12244-cuda13`).
//!
//! **The row's environment.** A container whose run args set
//! `LLAMA_KV_ROWS_DISABLE` builds no row lists (llama.cpp reads only
//! whether it is set).

use std::collections::HashMap;
use std::sync::Mutex;

use crate::config::Snapshot;
use crate::runtime::Class;
use crate::state::SharedState;
use crate::vram::compute::qsa::Engine;

use super::VramScheduler;

/// What each image reference's labels said ([`Engine::of_labels`]).
#[derive(Debug, Default)]
pub(super) struct QsaEngines(Mutex<HashMap<String, Engine>>);

/// The run args set `LLAMA_KV_ROWS_DISABLE` (module doc).
fn rows_disabled(extra_run_args: &[String]) -> bool {
    extra_run_args
        .iter()
        .any(|a| a.contains("LLAMA_KV_ROWS_DISABLE"))
}

impl VramScheduler {
    /// Remember what image `image`'s labels said (module doc).
    pub(crate) fn note_qsa_engine(&self, image: &str, engine: Engine) {
        self.qsa_engines
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(image.to_string(), engine);
    }

    fn known_engine(&self, image: &str, extra_run_args: &[String]) -> Engine {
        if let Some(build) = self.engine_build(Class::Chat) {
            return Engine::of_native(&build);
        }
        self.qsa_engines
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(image)
            .copied()
            .unwrap_or_default()
            .rows_disabled(rows_disabled(extra_run_args))
    }

    /// The llama-server chat row `model_id` runs, as last read.
    pub(crate) fn qsa_engine(&self, snap: &Snapshot, model_id: &str) -> Engine {
        match crate::runtime::descriptor::model_runtime(snap, Class::Chat, model_id) {
            Some(rt) => self.known_engine(&rt.image, &rt.extra_run_args),
            None => self.known_engine("", &[]),
        }
    }

    /// The llama-server a new chat row of the class would run (the plan),
    /// as last read.
    pub(crate) fn class_qsa_engine(&self, snap: &Snapshot) -> Engine {
        let r = &snap.settings.router;
        self.known_engine(&r.image, &r.extra_run_args)
    }

    /// Read image `image`'s labels (module doc).
    async fn read_qsa_engine_of(&self, state: &SharedState, image: &str) {
        match state.runtime().image_labels(image).await {
            Ok(labels) => {
                let engine = Engine::of_labels(|k| labels.get(k).cloned());
                self.note_qsa_engine(image, engine);
            }
            Err(e) => tracing::debug!(
                "VRAM admission: which llama-server '{image}' runs is not known: {e}"
            ),
        }
    }

    /// Read chat row `model_id`'s image's labels for a decision, where it
    /// runs in a container (module doc).
    pub(crate) async fn read_qsa_engine(
        &self,
        state: &SharedState,
        snap: &Snapshot,
        model_id: &str,
    ) {
        if self.engine_build(Class::Chat).is_some() {
            return;
        }
        if let Some(rt) = crate::runtime::descriptor::model_runtime(snap, Class::Chat, model_id) {
            self.read_qsa_engine_of(state, &rt.image).await;
        }
    }

    /// Read the chat class's image's labels where they were not read yet,
    /// for a plan of a new chat row.
    pub(crate) async fn read_class_qsa_engine(&self, state: &SharedState, snap: &Snapshot) {
        let image = &snap.settings.router.image;
        let known = self
            .qsa_engines
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(image);
        if !known && self.engine_build(Class::Chat).is_none() {
            self.read_qsa_engine_of(state, image).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rows_switch_is_read_from_the_run_args() {
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(rows_disabled(&args(&["-e", "LLAMA_KV_ROWS_DISABLE=1"])));
        assert!(rows_disabled(&args(&["--env=LLAMA_KV_ROWS_DISABLE"])));
        assert!(!rows_disabled(&args(&["-e", "CUDA_VISIBLE_DEVICES=0"])));
    }
}
