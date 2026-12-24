//! What the delete question says goes with an upstream: its aliases, the
//! models it offers under its prefix when its whole catalog is exposed, and
//! how many fallbacks name one of those and stop working (the gateway's own
//! rule: a fallback whose owner goes too is not counted).

use lmgw_api_types::ModelsFull;

use crate::fmt::count_of;

/// An upstream that offers its whole catalog: its prefix (empty: the
/// models keep their own ids) and how many models its catalog read listed.
pub(super) struct Passthrough {
    pub prefix: String,
    pub models: Option<usize>,
}

/// The question's consequence for upstream `id`.
pub(super) fn consequence(full: &ModelsFull, id: i64, passthrough: Option<&Passthrough>) -> String {
    let aliases: Vec<&str> = full
        .aliases
        .iter()
        .filter(|a| a.upstream_id == id)
        .map(|a| a.alias.as_str())
        .collect();
    let mut out = Vec::new();
    match aliases.len() {
        0 if passthrough.is_none() => out.push("No alias uses it.".to_string()),
        0 => {}
        1 => out.push(format!("Its alias {} is removed with it.", aliases[0])),
        n => out.push(format!(
            "Its {n} aliases are removed with it: {}.",
            aliases.join(", ")
        )),
    }
    if let Some(p) = passthrough {
        let under = if p.prefix.is_empty() {
            "under their own names".to_string()
        } else {
            format!("as {}/…", p.prefix)
        };
        out.push(match p.models {
            Some(1) => format!(
                "The model it offers {} leaves the model list.",
                under.replace("their own names", "its own name")
            ),
            Some(n) if n > 1 => format!(
                "The {} it offers {under} leave the model list.",
                count_of(n, "models")
            ),
            _ => format!("The models it offers {under} leave the model list."),
        });
    }
    match lost_fallbacks(full, id, &aliases, passthrough) {
        0 => {}
        1 => out.push("1 fallback names what goes with it and stops working.".to_string()),
        n => out.push(format!(
            "{n} fallbacks name what goes with it and stop working."
        )),
    }
    out.join(" ")
}

/// How many fallbacks of the models and aliases that stay name one of
/// `aliases` or a model under the passthrough prefix.
fn lost_fallbacks(
    full: &ModelsFull,
    id: i64,
    aliases: &[&str],
    passthrough: Option<&Passthrough>,
) -> usize {
    let fold = |s: &str| s.trim().to_lowercase();
    let aliases: Vec<String> = aliases.iter().map(|a| fold(a)).collect();
    let head = passthrough
        .filter(|p| !p.prefix.is_empty())
        .map(|p| format!("{}/", fold(&p.prefix)));
    let gone = |target: &str| {
        let t = fold(target);
        aliases.contains(&t) || head.as_deref().is_some_and(|h| t.starts_with(h))
    };
    let staying = full
        .aliases
        .iter()
        .filter(|a| a.upstream_id != id)
        .map(|a| &a.fallback)
        .chain(full.candidate_aliases.iter().map(|a| &a.fallback))
        .chain(full.local.iter().map(|m| &m.model.fallback))
        .chain(full.aux.iter().map(|m| &m.model.fallback))
        .chain(full.audio.iter().map(|m| &m.model.fallback))
        .chain(full.image.iter().map(|m| &m.model.fallback));
    staying.flatten().filter(|f| gone(f)).count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use lmgw_api_types::{AliasView, CandidateAliasView};

    fn alias(name: &str, upstream: i64, fallback: Option<&str>) -> AliasView {
        AliasView {
            alias: name.into(),
            upstream_id: upstream,
            fallback: fallback.map(str::to_string),
            ..Default::default()
        }
    }

    fn candidate(fallback: &str) -> CandidateAliasView {
        CandidateAliasView {
            fallback: Some(fallback.into()),
            ..Default::default()
        }
    }

    fn kilo(models: Option<usize>) -> Passthrough {
        Passthrough {
            prefix: "kilo".into(),
            models,
        }
    }

    #[test]
    fn a_row_without_aliases_or_catalog_says_no_alias_uses_it() {
        assert_eq!(
            consequence(&ModelsFull::default(), 2, None),
            "No alias uses it."
        );
    }

    #[test]
    fn a_whole_catalog_row_says_its_models_go_never_no_alias() {
        let full = ModelsFull::default();
        assert_eq!(
            consequence(&full, 2, Some(&kilo(Some(12)))),
            "The 12 models it offers as kilo/… leave the model list."
        );
        assert_eq!(
            consequence(&full, 2, Some(&kilo(Some(1)))),
            "The model it offers as kilo/… leaves the model list."
        );
        assert_eq!(
            consequence(&full, 2, Some(&kilo(None))),
            "The models it offers as kilo/… leave the model list."
        );
        let own = Passthrough {
            prefix: String::new(),
            models: Some(3),
        };
        assert_eq!(
            consequence(&full, 2, Some(&own)),
            "The 3 models it offers under their own names leave the model list."
        );
    }

    #[test]
    fn fallbacks_naming_its_models_or_aliases_are_counted_unless_they_go_too() {
        let full = ModelsFull {
            aliases: vec![
                alias("fast", 2, Some("kilo/other")),
                alias("smart", 7, Some("KILO/gemma")),
                alias("cheap", 7, Some("fast")),
                alias("plain", 7, Some("kilogram/x")),
            ],
            candidate_aliases: vec![candidate("kilo/gemma"), candidate("gemma4-12b")],
            ..Default::default()
        };
        assert_eq!(
            consequence(&full, 2, Some(&kilo(Some(4)))),
            "Its alias fast is removed with it. The 4 models it offers as kilo/… leave the \
             model list. 3 fallbacks name what goes with it and stop working."
        );
        // Without the catalog exposed only the alias counts.
        assert_eq!(
            consequence(&full, 2, None),
            "Its alias fast is removed with it. 1 fallback names what goes with it and stops \
             working."
        );
    }
}
