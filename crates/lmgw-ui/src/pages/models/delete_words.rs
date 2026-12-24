//! What the delete dialog says about the rows a model's delete leaves
//! changed: the rows that fall back to it, and the candidate aliases that
//! list it (read from the list as the page holds it). The knowledge corpora,
//! chat profiles and settings that name a model are not read by this page,
//! so the dialog does not name them yet.

use lmgw_api_types::ModelsFull;

/// "a", "a and b", "a, b and c".
fn names(list: &[String]) -> String {
    match list {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// "gemma4-12b falls back to cloud-mini: it has no working fallback after
/// this." for the rows whose fallback is `name`; none when there are none.
pub(super) fn dependents_sentence(dependents: &[String], name: &str) -> Option<String> {
    match dependents {
        [] => None,
        [one] => Some(format!(
            "{one} falls back to {name}: it has no working fallback after this."
        )),
        _ => Some(format!(
            "{} fall back to {name}: they have no working fallback after this.",
            names(dependents)
        )),
    }
}

/// The candidate aliases that list the local chat model `model_id`, by
/// name, and whether it is their only candidate.
pub(super) fn listing(full: &ModelsFull, model_id: &str) -> Vec<(String, bool)> {
    let mut out: Vec<(String, bool)> = full
        .candidate_aliases
        .iter()
        .filter(|c| c.candidates.iter().any(|m| m == model_id))
        .map(|c| (c.alias.clone(), c.candidates.len() == 1))
        .collect();
    out.sort();
    out
}

/// What a delete does to the candidate aliases that list the model
/// ([`listing`]): which keep their other candidates and which are left with
/// none, so answer nothing.
pub(super) fn candidates_sentence(listing: &[(String, bool)]) -> Option<String> {
    if listing.is_empty() {
        return None;
    }
    let all: Vec<String> = listing.iter().map(|(n, _)| n.clone()).collect();
    let empty: Vec<String> = listing
        .iter()
        .filter(|(_, last)| *last)
        .map(|(n, _)| n.clone())
        .collect();
    let one = all.len() == 1;
    let head = format!(
        "{} {} it as a candidate",
        names(&all),
        if one { "lists" } else { "list" }
    );
    Some(match (empty.len(), one) {
        (0, true) => format!("{head}; it keeps its other candidates."),
        (0, false) => format!("{head}; they keep their other candidates."),
        (1, true) => format!("{head}: it has no candidate left after this, so it answers nothing."),
        (n, false) if n == all.len() => {
            format!("{head}: they have no candidate left after this, so they answer nothing.")
        }
        (1, false) => format!(
            "{head}; {} has no candidate left after this, so it answers nothing.",
            names(&empty)
        ),
        _ => format!(
            "{head}; {} have no candidate left after this, so they answer nothing.",
            names(&empty)
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn l(v: &[(&str, bool)]) -> Vec<(String, bool)> {
        v.iter().map(|(n, b)| (n.to_string(), *b)).collect()
    }

    #[test]
    fn the_fallback_rows_are_named() {
        assert_eq!(dependents_sentence(&[], "m"), None);
        assert_eq!(
            dependents_sentence(&["a".into()], "m").as_deref(),
            Some("a falls back to m: it has no working fallback after this.")
        );
        assert_eq!(
            dependents_sentence(&["a".into(), "b".into(), "c".into()], "m").as_deref(),
            Some("a, b and c fall back to m: they have no working fallback after this.")
        );
    }

    #[test]
    fn the_candidate_aliases_say_which_are_left_empty() {
        assert_eq!(candidates_sentence(&[]), None);
        assert_eq!(
            candidates_sentence(&l(&[("rv", true)])).as_deref(),
            Some("rv lists it as a candidate: it has no candidate left after this, so it answers nothing.")
        );
        assert_eq!(
            candidates_sentence(&l(&[("rv", false)])).as_deref(),
            Some("rv lists it as a candidate; it keeps its other candidates.")
        );
        assert_eq!(
            candidates_sentence(&l(&[("a", true), ("b", false)])).as_deref(),
            Some("a and b list it as a candidate; a has no candidate left after this, so it answers nothing.")
        );
        assert_eq!(
            candidates_sentence(&l(&[("a", true), ("b", true)])).as_deref(),
            Some("a and b list it as a candidate: they have no candidate left after this, so they answer nothing.")
        );
        assert_eq!(
            candidates_sentence(&l(&[("a", true), ("b", true), ("c", false)])).as_deref(),
            Some("a, b and c list it as a candidate; a and b have no candidate left after this, so they answer nothing.")
        );
    }
}
