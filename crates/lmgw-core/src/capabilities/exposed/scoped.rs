//! An entry's notes as a key with a model scope is shown them
//! (usage-analytics design §4.2). Two notes name other models: a candidate
//! alias's names its candidates, and an alias whose upstream's catalog does
//! not list its target names that target. A key that may not ask for such a
//! name is told that there is one, and how many, but not which: the list
//! shows a key exactly the names it may use.

use super::ExposedEntry;
use crate::config::Snapshot;

/// What the first note of an entry names of other models, in its parts, so
/// it can be said again for a caller ([`ExposedEntry::fit_to_scope`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Named {
    /// A candidate alias's candidates in preference order (the first is the
    /// primary): each row's id, as the note names it, and the name a client
    /// asks for it by, which a scope is matched against.
    Candidates {
        candidates: Vec<(String, String)>,
        background: bool,
    },
    /// An alias whose upstream's catalog does not list its target, or could
    /// not be read: the upstream row, the model there, and the name a client
    /// would ask for that model by (the upstream's prefix and the id).
    Unlisted {
        upstream: String,
        model_id: String,
        asked_as: String,
    },
}

impl Named {
    /// The note, naming only the models whose client-side name `shown`
    /// admits. With everything admitted it is the note every caller without
    /// a scope reads.
    pub fn note(&self, shown: &dyn Fn(&str) -> bool) -> String {
        match self {
            Self::Candidates {
                candidates,
                background,
            } => {
                let primary = match candidates.first() {
                    Some((id, asked)) if shown(asked) => format!("primary '{id}'"),
                    Some(_) => "a primary this key cannot use by name".to_string(),
                    None => "primary '?'".to_string(),
                };
                let alternates = candidates.get(1..).unwrap_or_default();
                let named: Vec<&str> = alternates
                    .iter()
                    .filter(|(_, asked)| shown(asked))
                    .map(|(id, _)| id.as_str())
                    .collect();
                let hidden = alternates.len() - named.len();
                let alternates = match (named.is_empty(), hidden) {
                    (true, 0) => String::new(),
                    (false, 0) => format!(", alternates {}", named.join(", ")),
                    (false, n) => format!(
                        ", alternates {} and {n} more this key cannot use by name",
                        named.join(", ")
                    ),
                    (true, 1) => ", 1 alternate this key cannot use by name".to_string(),
                    (true, n) => format!(", {n} alternates this key cannot use by name"),
                };
                let background = if *background { ", background" } else { "" };
                format!("Candidate alias: {primary}{alternates}{background}.")
            }
            Self::Unlisted {
                upstream,
                model_id,
                asked_as,
            } => {
                let target = if shown(asked_as) {
                    format!("'{model_id}' there")
                } else {
                    "the model this alias names there, which this key cannot use by name"
                        .to_string()
                };
                format!(
                    "The upstream catalog of '{upstream}' does not list this model, so nothing \
                     about its capabilities could be read; requests are still forwarded to \
                     {target}."
                )
            }
        }
    }
}

impl ExposedEntry {
    /// This entry as the key named `key` is shown it: its first note names
    /// only the models that key may ask for by name ([`crate::policy::in_scope`],
    /// the request gate's own check). An unscoped key, the owner and a
    /// request with no key read the note as it was built.
    pub fn fit_to_scope(&mut self, snap: &Snapshot, key: Option<&str>) {
        let (Some(named), Some(first)) = (&self.named, self.notes.first_mut()) else {
            return;
        };
        *first = named.note(&|name| crate::policy::in_scope(snap, key, name));
    }
}

#[cfg(test)]
mod tests {
    use super::Named;

    fn candidates(ids: &[&str], background: bool) -> Named {
        Named::Candidates {
            candidates: ids
                .iter()
                .map(|id| (id.to_string(), id.to_string()))
                .collect(),
            background,
        }
    }

    #[test]
    fn a_candidate_note_names_only_what_the_key_may_ask_for() {
        let all = |_: &str| true;
        let n = candidates(&["a", "b", "c"], false);
        assert_eq!(
            n.note(&all),
            "Candidate alias: primary 'a', alternates b, c."
        );
        assert_eq!(
            n.note(&|id| id == "b"),
            "Candidate alias: a primary this key cannot use by name, alternates b and 1 more \
             this key cannot use by name."
        );
        assert_eq!(
            n.note(&|id| id == "a"),
            "Candidate alias: primary 'a', 2 alternates this key cannot use by name."
        );
        assert_eq!(
            candidates(&["a", "b"], true).note(&|_| false),
            "Candidate alias: a primary this key cannot use by name, 1 alternate this key \
             cannot use by name, background."
        );
        assert_eq!(
            candidates(&["a"], true).note(&all),
            "Candidate alias: primary 'a', background."
        );
    }

    #[test]
    fn an_unlisted_target_is_named_only_to_a_key_that_may_ask_for_it() {
        let n = Named::Unlisted {
            upstream: "kilo".into(),
            model_id: "openai/gpt-5-mini".into(),
            asked_as: "kilo/openai/gpt-5-mini".into(),
        };
        assert_eq!(
            n.note(&|_| true),
            "The upstream catalog of 'kilo' does not list this model, so nothing about its \
             capabilities could be read; requests are still forwarded to 'openai/gpt-5-mini' \
             there."
        );
        let hidden = n.note(&|name| name != "kilo/openai/gpt-5-mini");
        assert!(!hidden.contains("gpt-5-mini"), "{hidden}");
    }
}
