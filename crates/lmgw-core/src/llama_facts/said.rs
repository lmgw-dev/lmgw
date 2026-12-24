//! What a managed chat row's llama-server said about its chat template,
//! remembered after its container stops (model-capabilities design §3.7).
//!
//! **Why remembered.** `/v1/models` answers the same whether or not a model
//! runs (§3.1), so it reads the template's text, and a text heuristic lags
//! every template it has not seen: Inkling 2 was published with `text` tool
//! calls and no effort levels while its llama-server returned structured
//! calls and took six levels. The server knows: it renders the template, and
//! says in `GET /props` what came of it (`chat_template_caps`). That answer
//! goes with the container (decision 13), so the last one of each row is
//! kept here, in memory and in the store (migration 0116), and the row's
//! capabilities are built from it from its first start on
//! ([`crate::capabilities::for_local_row_said`]). Until then, and wherever
//! the server did not say, the text is read as before.
//!
//! **Keyed, not reset** ([`template_key`]), like a learned residency: an
//! answer belongs to the chat template, the image and the row's own
//! arguments it was given under. A row edited to another of them keeps the
//! line until its next start replaces it, and is published from the text
//! meanwhile. The key is the **started** container's, worked out once from
//! the template as it was when its start began, read ahead of the
//! container's own read (`LlamaEntry::template_key`): an edit of the
//! template file or the weights' header while it runs changes what
//! `/v1/models` keys on, never the key its answer is filed under, so a
//! container still running a previous configuration never answers for the
//! new one. A container boot adopted has no such key (what its template was
//! at its start is not known), and nothing is remembered of it.
//!
//! **Only the template's part.** Modalities, the slot's context and the
//! build are the server's too, but the first two come from the row and its
//! projector's header, which say them without a start; the build is kept to
//! name who said it.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::egress::llama_cpp::props::LlamaFacts;
use crate::state::SharedState;

/// The template's part of one `/props` answer (module doc).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateSaid {
    /// `chat_template_caps`' booleans. Never empty: a server that sent none
    /// (ik_llama.cpp's `{}`) said nothing, and nothing is kept of it.
    pub caps: BTreeMap<String, bool>,
    /// [`LlamaFacts::effort_levels`]; `None` where the build sends no list.
    #[serde(default)]
    pub effort_levels: Option<Vec<String>>,
    /// [`LlamaFacts::effort_rejected`].
    #[serde(default)]
    pub effort_rejected: Option<Vec<String>>,
    /// The build that said it, for the note that names it.
    #[serde(default)]
    pub build_info: Option<String>,
}

impl TemplateSaid {
    /// The template's part of `facts`; `None` where the server sent no
    /// template booleans.
    pub fn of(facts: &LlamaFacts) -> Option<Self> {
        let caps = facts.caps.clone().filter(|c| !c.is_empty())?;
        Some(Self {
            caps,
            effort_levels: facts.effort_levels.clone(),
            effort_rejected: facts.effort_rejected.clone(),
            build_info: facts.build_info.clone(),
        })
    }

    /// One `chat_template_caps` boolean, `None` when the server did not say.
    pub fn cap(&self, name: &str) -> Option<bool> {
        self.caps.get(name).copied()
    }

    /// Whether the template took `value` as a `reasoning_effort`.
    pub fn took_effort(&self, value: &str) -> bool {
        self.effort_levels
            .as_ref()
            .is_some_and(|l| l.iter().any(|x| x == value))
    }

    /// Whether the template raised on `value` as a `reasoning_effort`.
    pub fn refused_effort(&self, value: &str) -> bool {
        self.effort_rejected
            .as_ref()
            .is_some_and(|l| l.iter().any(|x| x == value))
    }
}

/// What an answer belongs to (module doc): the first 12 hex digits of the
/// SHA-256 over the chat template in effect, the image and the row's own
/// arguments.
///
/// - `template`: the text llama-server renders, the row's
///   `chat_template_file` when it has one, else the template in the weights'
///   header; `None` for a header without one (llama-server then takes its
///   built-in default, the same for every such file).
/// - `image`: the image in effect, the row's own or the class's. A rebuilt
///   image under the same tag is not detected; the row's next start reads
///   the answer again.
/// - `args`: the row's freeform arguments, any of which may change what is
///   rendered (`--chat-template`, `--no-jinja`).
///
/// Out, because they change nothing the template's booleans say: the
/// weights themselves, the context, the slots, the projector, the row's
/// reasoning defaults.
pub fn template_key(template: Option<&str>, image: &str, args: &[String]) -> String {
    let mut h = Sha256::new();
    for part in [template.unwrap_or(""), image] {
        h.update((part.len() as u64).to_le_bytes());
        h.update(part.as_bytes());
    }
    h.update([u8::from(template.is_some())]);
    for a in args {
        h.update((a.len() as u64).to_le_bytes());
        h.update(a.as_bytes());
    }
    hex::encode(&h.finalize()[..6])
}

#[derive(Debug, Clone)]
struct Kept {
    key: String,
    said: Arc<TemplateSaid>,
}

#[derive(Debug, Default)]
struct Inner {
    /// Whether the store was read ([`Remembered::load_once`]).
    loaded: bool,
    rows: HashMap<String, Kept>,
}

/// Every chat row's remembered answer, by model id (module doc). Lives on
/// the state, beside the external rows' facts.
#[derive(Debug, Default)]
pub struct Remembered {
    inner: Mutex<Inner>,
}

impl Remembered {
    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Read the stored answers once (the first capabilities read). An
    /// answer noted meanwhile is newer than its stored line and stays.
    pub async fn load_once(&self, db: &sqlx::SqlitePool) {
        if self.inner().loaded {
            return;
        }
        match crate::store::list_llama_template_said(db).await {
            Ok(rows) => {
                let mut inner = self.inner();
                for (model_id, key, said) in rows {
                    let Ok(said) = serde_json::from_str::<TemplateSaid>(&said) else {
                        continue;
                    };
                    inner.rows.entry(model_id).or_insert(Kept {
                        key,
                        said: Arc::new(said),
                    });
                }
                inner.loaded = true;
            }
            Err(e) => tracing::debug!(
                "what the chat models' servers said about their templates could not be read: \
                 {e}; their capabilities come from the templates' text until it is"
            ),
        }
    }

    /// Row `model_id`'s remembered answer, if it was given under `key`.
    pub fn get(&self, model_id: &str, key: &str) -> Option<Arc<TemplateSaid>> {
        self.inner()
            .rows
            .get(model_id)
            .filter(|k| k.key == key)
            .map(|k| k.said.clone())
    }

    /// Take `said` as row `model_id`'s answer under `key`. `true` when it
    /// is not what was kept, and so has to be stored.
    pub fn note(&self, model_id: &str, key: &str, said: TemplateSaid) -> bool {
        let mut inner = self.inner();
        if inner
            .rows
            .get(model_id)
            .is_some_and(|k| k.key == key && *k.said == said)
        {
            return false;
        }
        inner.rows.insert(
            model_id.to_string(),
            Kept {
                key: key.to_string(),
                said: Arc::new(said),
            },
        );
        true
    }
}

/// Remember what chat container `generation` of row `model_id` said about
/// its template (module doc), or whichever container of the row runs now
/// for `None`: after its start or a climb settled, and after a local model
/// test read its `/props` again. Filed under the key worked out at its
/// start, so an edit of the row's template since then never takes this
/// answer. Nothing is remembered of a container whose start key is not
/// known (an adopted one), nor of a ladder rung that loads other weights
/// than the row's own: the one line per row is the base file's, which
/// `/v1/models` reads. The answer is remembered when this returns; one that
/// is new is stored in the background, and one that could not be stored
/// stays remembered for this process.
pub async fn remember(state: &SharedState, model_id: &str, generation: Option<u64>) {
    let Some((gguf_path, key, said)) = state.runtime().template_said(model_id, generation) else {
        return;
    };
    let base = state
        .snapshot()
        .local_models
        .iter()
        .any(|m| m.model_id == model_id && m.gguf_path == gguf_path);
    if !base {
        return;
    }
    if !state.llama_said.note(model_id, &key, said.clone()) {
        return;
    }
    let state = state.clone();
    let model_id = model_id.to_string();
    tokio::spawn(async move {
        let text = match serde_json::to_string(&said) {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!("chat/{model_id}: its template's answer is not kept: {e}");
                return;
            }
        };
        let now = chrono::Utc::now().timestamp();
        match crate::store::put_llama_template_said(&state.db, &model_id, &key, &text, now).await {
            Ok(()) => tracing::info!(
                "chat/{model_id}: its llama-server{} said what its chat template takes; \
                 /v1/models publishes that from now on",
                said.build_info
                    .as_deref()
                    .map(|b| format!(" ({b})"))
                    .unwrap_or_default()
            ),
            Err(e) => tracing::warn!(
                "chat/{model_id}: what its llama-server said about its chat template is \
                 remembered until lmgw stops, but could not be stored: {e}"
            ),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(tools: bool) -> TemplateSaid {
        TemplateSaid {
            caps: [("supports_tools".to_string(), tools)].into(),
            effort_levels: Some(vec!["none".into(), "low".into()]),
            effort_rejected: Some(vec!["max".into()]),
            build_info: Some("b12648-44d50873b".into()),
        }
    }

    /// An answer belongs to the template, the image and the arguments it
    /// was given under: another of any of them is another key, and a header
    /// without a template is not one with an empty template.
    #[test]
    fn the_key_names_the_template_the_image_and_the_arguments() {
        let args = ["--jinja".to_string()];
        let k = template_key(Some("{{ a }}"), "img:1", &args);
        assert_eq!(k.len(), 12);
        assert_eq!(k, template_key(Some("{{ a }}"), "img:1", &args));
        for other in [
            template_key(Some("{{ b }}"), "img:1", &args),
            template_key(Some("{{ a }}"), "img:2", &args),
            template_key(Some("{{ a }}"), "img:1", &[]),
            template_key(None, "img:1", &args),
        ] {
            assert_ne!(k, other);
        }
        assert_ne!(
            template_key(None, "img", &[]),
            template_key(Some(""), "img", &[])
        );
        // The parts do not run into each other.
        assert_ne!(
            template_key(Some("ab"), "c", &[]),
            template_key(Some("a"), "bc", &[])
        );
    }

    /// Nothing is kept of a server that sent no template booleans (ik's
    /// `{}`), and what is kept is read back by name.
    #[test]
    fn only_a_server_that_spoke_is_remembered() {
        let ik = LlamaFacts {
            caps: Some(Default::default()),
            ..Default::default()
        };
        assert_eq!(TemplateSaid::of(&ik), None);
        assert_eq!(TemplateSaid::of(&LlamaFacts::default()), None);
        let official = LlamaFacts {
            caps: Some([("supports_tools".to_string(), true)].into()),
            effort_levels: Some(vec!["none".into(), "low".into()]),
            effort_rejected: Some(vec!["max".into()]),
            build_info: Some("b12648-44d50873b".into()),
            vision: Some(true),
            ..Default::default()
        };
        let s = TemplateSaid::of(&official).expect("it spoke");
        assert_eq!(s, said(true));
        assert_eq!(s.cap("supports_tools"), Some(true));
        assert_eq!(s.cap("supports_reasoning_effort"), None);
        assert!(s.took_effort("none") && !s.took_effort("max"));
        assert!(s.refused_effort("max") && !s.refused_effort("low"));
    }

    /// A row's answer is read only under the key it was given under, and
    /// only a new answer asks to be stored.
    #[test]
    fn an_answer_is_read_under_its_key_and_stored_when_new() {
        let r = Remembered::default();
        assert_eq!(r.get("m", "k1"), None);
        assert!(r.note("m", "k1", said(true)));
        assert!(!r.note("m", "k1", said(true)), "the same answer again");
        assert_eq!(r.get("m", "k1").as_deref(), Some(&said(true)));
        assert_eq!(r.get("m", "k2"), None, "another configuration's");
        assert_eq!(r.get("other", "k1"), None);
        // The row's next start under another configuration replaces it.
        assert!(r.note("m", "k2", said(false)));
        assert_eq!(r.get("m", "k1"), None);
        assert_eq!(r.get("m", "k2").as_deref(), Some(&said(false)));
    }

    /// What was stored by an lmgw that knew fewer fields still reads.
    #[test]
    fn a_stored_answer_without_the_newer_fields_reads() {
        let s: TemplateSaid = serde_json::from_str(r#"{"caps":{"supports_tools":true}}"#).unwrap();
        assert_eq!(s.cap("supports_tools"), Some(true));
        assert_eq!((s.effort_levels, s.build_info), (None, None));
    }
}
