//! What answers a local model's requests while the GPU hold keeps it from
//! starting, and whether an alias takes its name first: the gateway's static
//! walk (`Snapshot::resolve_for_request`, openai egress design §14.3)
//! mirrored from `/api/models/full`, so the list's "On hold" line says what
//! a request really gets.
//!
//! From the row's own fallback, hop by hop: an enabled plain alias on an
//! upstream that is on, a passthrough name and a row on the CPU answer; a
//! local row on the GPU is held too and hands on to its own fallback; a
//! disabled row or alias, and an alias whose upstream is off
//! (`AliasView::upstream_enabled`), hands on to its own; a name that
//! resolves to nothing, a candidate alias (no fallback may be one yet) and a
//! hop met again end the walk, and the request is refused.

use lmgw_api_types::ModelsFull;

use super::Class;

/// A hop's identity along the walk: a loop is a hop met again.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Key {
    Alias(i64),
    Local(Class, String),
}

/// A configured fallback as the walk meets it.
#[derive(Debug, PartialEq, Eq)]
enum Hop {
    /// It answers under the hold.
    Answers,
    /// It cannot answer now (a GPU row under the hold, a disabled row or
    /// alias): its own fallback is tried next.
    HandsOn(Key, Option<String>),
    /// No request can be handed to it: the walk ends.
    Ends,
}

/// An alias that takes the requests for a local model's own name before the
/// model (`Snapshot::resolve`: aliases first).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Shadow {
    /// A candidate alias (else a plain one).
    pub candidate: bool,
    pub name: String,
    /// Where a plain alias sends them: "upstream · model".
    pub to: Option<String>,
}

impl Shadow {
    /// "the alias x" / "the candidate alias x".
    pub fn what(&self) -> String {
        let kind = if self.candidate {
            "candidate alias"
        } else {
            "alias"
        };
        format!("the {kind} {}", self.name)
    }

    /// The list's short line.
    pub fn line(&self) -> String {
        format!("requests for this name go to {}", self.what())
    }

    /// The whole sentence, for the hero and the tooltip.
    pub fn sentence(&self, own: &str) -> String {
        let kind = if self.candidate {
            "A candidate alias"
        } else {
            "An alias"
        };
        let to = self
            .to
            .as_deref()
            .map(|t| format!(" ({t})"))
            .unwrap_or_default();
        format!(
            "{kind} has this model's name, so requests for {own} go to {}{to} and never reach \
             this model",
            self.what()
        )
    }
}

/// The alias that takes `name`'s requests, if one does: an enabled candidate
/// alias of that name (case-blind, as the gateway looks them up), else an
/// enabled plain alias of exactly that name.
pub(super) fn shadow_of(full: &ModelsFull, name: &str) -> Option<Shadow> {
    let lower = name.to_lowercase();
    if let Some(c) = full
        .candidate_aliases
        .iter()
        .find(|c| c.enabled && c.alias.to_lowercase() == lower)
    {
        return Some(Shadow {
            candidate: true,
            name: c.alias.clone(),
            to: None,
        });
    }
    full.aliases
        .iter()
        .find(|a| a.enabled && a.alias == name)
        .map(|a| Shadow {
            candidate: false,
            name: a.alias.clone(),
            to: Some(format!(
                "{} · {}",
                a.upstream_name
                    .clone()
                    .unwrap_or_else(|| format!("upstream #{}", a.upstream_id)),
                a.upstream_model_id
            )),
        })
}

/// The hop that answers for the local row `model_id` of `class` while the
/// hold is on, by the name a request is handed to; `None`: the request is
/// refused.
pub(super) fn answers_under_hold(
    full: &ModelsFull,
    class: Class,
    model_id: &str,
) -> Option<String> {
    let start = Key::Local(class, model_id.to_string());
    let mut seen = vec![start.clone()];
    let mut next = fallback_of(full, &start);
    loop {
        let name = next?.trim().to_string();
        if name.is_empty() {
            return None;
        }
        match hop(full, &name) {
            Hop::Answers => return Some(name),
            Hop::Ends => return None,
            Hop::HandsOn(key, fb) => {
                if seen.contains(&key) {
                    return None;
                }
                seen.push(key);
                next = fb;
            }
        }
    }
}

/// The configured fallback of `key`.
fn fallback_of(full: &ModelsFull, key: &Key) -> Option<String> {
    match key {
        Key::Alias(id) => full.aliases.iter().find(|a| a.id == *id)?.fallback.clone(),
        Key::Local(class, m) => match class {
            Class::Chat => full
                .local
                .iter()
                .find(|v| &v.model.model_id == m)?
                .model
                .fallback
                .clone(),
            Class::Aux => full
                .aux
                .iter()
                .find(|v| &v.model.model_id == m)?
                .model
                .fallback
                .clone(),
            Class::Audio => full
                .audio
                .iter()
                .find(|v| &v.model.model_id == m)?
                .model
                .fallback
                .clone(),
            Class::Image => full
                .image
                .iter()
                .find(|v| &v.model.model_id == m)?
                .model
                .fallback
                .clone(),
            Class::Alias | Class::Candidate => None,
        },
    }
    .filter(|f| !f.trim().is_empty())
}

/// A local row reached by `name` (its public name; a chat row only when it
/// is listed), `enabled` or not: its key and whether the hold stops it.
fn local_named(full: &ModelsFull, name: &str, enabled: bool) -> Option<(Key, bool)> {
    let key = |class, id: &str| Key::Local(class, id.to_string());
    if let Some(v) = full
        .local
        .iter()
        .find(|v| v.model.enabled == enabled && v.model.public && v.public_name == name)
    {
        return Some((key(Class::Chat, &v.model.model_id), true));
    }
    if let Some(v) = full
        .aux
        .iter()
        .find(|v| v.model.enabled == enabled && v.public_name == name)
    {
        let gpu = v.model.backend.as_deref() != Some("cpu");
        return Some((key(Class::Aux, &v.model.model_id), gpu));
    }
    if let Some(v) = full
        .audio
        .iter()
        .find(|v| v.model.enabled == enabled && v.public_name == name)
    {
        return Some((key(Class::Audio, &v.model.model_id), v.runs_on != "cpu"));
    }
    full.image
        .iter()
        .find(|v| v.model.enabled == enabled && v.public_name == name)
        .map(|v| (key(Class::Image, &v.model.model_id), true))
}

/// An expose-all upstream's model: a bare catalog takes any name, a prefixed
/// one `<prefix>/<id>`.
fn passthrough(full: &ModelsFull, name: &str) -> bool {
    full.passthrough.iter().any(|p| match p.prefix.as_str() {
        "" => true,
        pfx => name
            .strip_prefix(pfx)
            .and_then(|r| r.strip_prefix('/'))
            .is_some_and(|r| !r.is_empty()),
    })
}

/// The fallback `name` as the gateway names it a hop
/// (`Snapshot::fallback_named`): a candidate alias ends the walk, a disabled
/// row or alias that nothing enabled shadows hands on, then the name
/// resolves as a request's model does (alias, local row, passthrough).
fn hop(full: &ModelsFull, name: &str) -> Hop {
    let lower = name.to_lowercase();
    if full
        .candidate_aliases
        .iter()
        .any(|c| c.alias.to_lowercase() == lower)
    {
        return Hop::Ends;
    }
    let alias = |enabled: bool| {
        full.aliases
            .iter()
            .find(|a| a.enabled == enabled && a.alias == name)
    };
    // An enabled alias takes the name whatever its upstream says; on an
    // upstream that is off it answers nothing and hands on, as a disabled
    // alias does (`Snapshot::disabled_key`).
    if let Some(a) = alias(true) {
        if a.upstream_enabled {
            return Hop::Answers;
        }
        let key = Key::Alias(a.id);
        let fb = fallback_of(full, &key);
        return Hop::HandsOn(key, fb);
    }
    if let Some((key, gpu)) = local_named(full, name, true) {
        if !gpu {
            return Hop::Answers;
        }
        let fb = fallback_of(full, &key);
        return Hop::HandsOn(key, fb);
    }
    if passthrough(full, name) {
        return Hop::Answers;
    }
    let disabled = alias(false)
        .map(|a| Key::Alias(a.id))
        .or_else(|| local_named(full, name, false).map(|(k, _)| k));
    match disabled {
        Some(key) => {
            let fb = fallback_of(full, &key);
            Hop::HandsOn(key, fb)
        }
        None => Hop::Ends,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn full(v: Value) -> ModelsFull {
        let mut base = json!({"aliases": [], "local": [], "aux": [], "audio": []});
        base.as_object_mut()
            .unwrap()
            .extend(v.as_object().unwrap().clone());
        serde_json::from_value(base).unwrap()
    }

    fn chat(id: &str, fallback: Option<&str>) -> Value {
        json!({"public_name": id, "model": {
            "id": 1, "model_id": id, "gguf_path": "demo/m.gguf",
            "idle_seconds": 300, "enabled": true, "public": true, "fallback": fallback
        }})
    }

    fn alias(id: i64, name: &str, fallback: Option<&str>, enabled: bool) -> Value {
        json!({"id": id, "alias": name, "upstream_id": 7, "upstream_name": "Mock",
               "upstream_model_id": "mini", "enabled": enabled, "upstream_enabled": true,
               "fallback": fallback})
    }

    /// An enabled alias whose upstream is switched off.
    fn alias_upstream_off(id: i64, name: &str, fallback: Option<&str>) -> Value {
        let mut a = alias(id, name, fallback, true);
        a["upstream_enabled"] = json!(false);
        a
    }

    /// An enabled alias whose upstream row is not there: no name, and
    /// `upstream_enabled` false, as the gateway sends it.
    fn alias_upstream_gone(id: i64, name: &str, fallback: Option<&str>) -> Value {
        let mut a = alias_upstream_off(id, name, fallback);
        a["upstream_name"] = Value::Null;
        a["upstream_id"] = json!(99);
        a
    }

    #[test]
    fn an_alias_whose_upstream_is_gone_hands_on_as_on_one_that_is_off() {
        let f = full(json!({
            "local": rows(&[chat("big", Some("cloud"))]),
            "aliases": [alias_upstream_gone(3, "cloud", Some("other")),
                        alias(4, "other", None, true)],
        }));
        assert_eq!(
            answers_under_hold(&f, Class::Chat, "big").as_deref(),
            Some("other")
        );
    }

    fn aux(id: &str, backend: Option<&str>, fallback: Option<&str>) -> Value {
        json!({"public_name": format!("embed/{id}"), "model": {
            "id": 1, "model_id": id, "gguf_path": "e.gguf", "kind": "embed",
            "idle_seconds": 300, "enabled": true, "backend": backend, "fallback": fallback
        }, "threads_in_effect": null, "threads_source": "llama_server"})
    }

    fn rows(v: &[Value]) -> Value {
        Value::Array(v.to_vec())
    }

    #[test]
    fn a_held_fallback_is_no_answer() {
        let f = full(json!({"local": rows(&[chat("big", Some("small")), chat("small", None)])}));
        assert_eq!(answers_under_hold(&f, Class::Chat, "big"), None);
    }

    #[test]
    fn a_two_hop_chain_ends_in_the_cloud() {
        let f = full(json!({
            "local": rows(&[chat("big", Some("small")), chat("small", Some("cloud"))]),
            "aliases": [alias(3, "cloud", None, true)],
        }));
        assert_eq!(
            answers_under_hold(&f, Class::Chat, "big").as_deref(),
            Some("cloud")
        );
        assert_eq!(
            answers_under_hold(&f, Class::Chat, "small").as_deref(),
            Some("cloud")
        );
    }

    #[test]
    fn a_cycle_is_refused() {
        let f = full(json!({"local": rows(&[chat("a", Some("b")), chat("b", Some("a"))])}));
        assert_eq!(answers_under_hold(&f, Class::Chat, "a"), None);
    }

    #[test]
    fn a_missing_hop_is_refused() {
        let f = full(json!({"local": rows(&[chat("a", Some("gone"))])}));
        assert_eq!(answers_under_hold(&f, Class::Chat, "a"), None);
        let f = full(json!({"local": rows(&[chat("a", None)])}));
        assert_eq!(answers_under_hold(&f, Class::Chat, "a"), None);
    }

    #[test]
    fn a_cpu_hop_answers_and_a_gpu_one_hands_on() {
        let f = full(json!({"aux": rows(&[
            aux("big", None, Some("embed/gpu")),
            aux("gpu", None, Some("embed/cpu")),
            aux("cpu", Some("cpu"), None),
        ])}));
        assert_eq!(
            answers_under_hold(&f, Class::Aux, "big").as_deref(),
            Some("embed/cpu")
        );
        let f = full(
            json!({"aux": rows(&[aux("big", None, Some("embed/gpu")), aux("gpu", None, None)])}),
        );
        assert_eq!(answers_under_hold(&f, Class::Aux, "big"), None);
    }

    #[test]
    fn a_disabled_hop_hands_on_to_its_own_fallback() {
        let f = full(json!({
            "local": rows(&[chat("a", Some("off"))]),
            "aliases": [alias(1, "off", Some("cloud"), false), alias(2, "cloud", None, true)],
        }));
        assert_eq!(
            answers_under_hold(&f, Class::Chat, "a").as_deref(),
            Some("cloud")
        );
        let f = full(json!({
            "local": rows(&[chat("a", Some("off"))]),
            "aliases": [alias(1, "off", None, false)],
        }));
        assert_eq!(answers_under_hold(&f, Class::Chat, "a"), None);
    }

    #[test]
    fn an_alias_on_an_upstream_that_is_off_hands_on() {
        let f = full(json!({
            "local": rows(&[chat("a", Some("off-up"))]),
            "aliases": [alias_upstream_off(1, "off-up", Some("cloud")),
                        alias(2, "cloud", None, true)],
        }));
        assert_eq!(
            answers_under_hold(&f, Class::Chat, "a").as_deref(),
            Some("cloud")
        );
        let f = full(json!({
            "local": rows(&[chat("a", Some("off-up"))]),
            "aliases": [alias_upstream_off(1, "off-up", None)],
        }));
        assert_eq!(answers_under_hold(&f, Class::Chat, "a"), None);
        // It still takes the name before a local row of the same spelling.
        let f = full(json!({
            "local": rows(&[chat("a", Some("small")), chat("small", None)]),
            "aliases": [alias_upstream_off(1, "small", None)],
        }));
        assert_eq!(answers_under_hold(&f, Class::Chat, "a"), None);
    }

    #[test]
    fn passthrough_names_answer_and_candidate_aliases_end_the_walk() {
        let f = full(json!({
            "local": rows(&[chat("a", Some("openai/gpt-mini")), chat("b", Some("Pick"))]),
            "passthrough": [{"upstream": "OpenAI", "id": 4, "prefix": "openai"}],
            "candidate_aliases": [{"id": 1, "alias": "pick", "candidates": ["a"],
                "background": false, "fallback": null, "capabilities_disabled": [],
                "enabled": true, "notes": "", "enabled_facets": [], "common_facets": [],
                "routable_candidates": ["a"], "problems": [], "advisories": [],
                "fallback_usable": false, "context_length": null, "max_output_tokens": null}],
        }));
        assert_eq!(
            answers_under_hold(&f, Class::Chat, "a").as_deref(),
            Some("openai/gpt-mini")
        );
        assert_eq!(answers_under_hold(&f, Class::Chat, "b"), None);
    }

    #[test]
    fn an_alias_of_the_same_name_takes_the_requests() {
        let f = full(json!({
            "local": rows(&[chat("gemma", None)]),
            "aliases": [alias(1, "gemma", None, true)],
        }));
        let s = shadow_of(&f, "gemma").unwrap();
        assert_eq!(s.line(), "requests for this name go to the alias gemma");
        assert_eq!(
            s.sentence("gemma"),
            "An alias has this model's name, so requests for gemma go to the alias gemma \
             (Mock · mini) and never reach this model"
        );
        let f = full(json!({
            "local": rows(&[chat("gemma", None)]),
            "aliases": [alias(1, "gemma", None, false)],
        }));
        assert_eq!(shadow_of(&f, "gemma"), None);
    }
}
