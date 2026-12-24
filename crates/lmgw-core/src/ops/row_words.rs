//! The checks a row's save makes on what a person typed, before anything is
//! written, worded for that person: the field by its label on the form, never
//! by its config key, and the database's own constraint text never.

use crate::config::Snapshot;

/// "1 container", "2 containers": a count with its noun, never "container(s)".
pub(crate) fn counted(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// "A base URL is needed": `what` is the field's label with its article.
pub(crate) fn needed(what: &str) -> String {
    let mut s = what.to_string();
    if let Some(first) = s.get_mut(0..1) {
        first.make_ascii_uppercase();
    }
    format!("{s} is needed")
}

/// `raw` must be an `http://` or `https://` address with a host. `label` is
/// the field's label as the form shows it ("Base URL", "URL").
pub(crate) fn web_address(label: &str, raw: &str) -> Result<(), String> {
    let ok = url::Url::parse(raw.trim()).ok().is_some_and(|u| {
        matches!(u.scheme(), "http" | "https") && u.host_str().is_some_and(|h| !h.is_empty())
    });
    if ok {
        Ok(())
    } else {
        Err(format!(
            "{label} '{}' is not an http:// or https:// address",
            raw.trim()
        ))
    }
}

/// "An upstream named 'x' exists already: pick another name". `noun` is the
/// row's kind with its article ("an upstream", "an MCP server").
pub(crate) fn name_taken(noun: &str, name: &str) -> String {
    let mut s = noun.to_string();
    if let Some(first) = s.get_mut(0..1) {
        first.make_ascii_uppercase();
    }
    format!("{s} named '{name}' exists already: pick another name")
}

/// An upstream other than `own` already holds `name`. The column is unique as
/// written (SQLite's default `BINARY` collation), so is this.
pub(crate) fn upstream_name_taken(
    snap: &Snapshot,
    name: &str,
    own: Option<i64>,
) -> Result<(), String> {
    if snap
        .upstreams
        .values()
        .any(|u| u.name == name && Some(u.id) != own)
    {
        return Err(name_taken("an upstream", name));
    }
    Ok(())
}

/// An MCP server other than `own` already holds `name` (unique as written,
/// like the upstreams' column).
pub(crate) fn mcp_server_name_taken(
    snap: &Snapshot,
    name: &str,
    own: Option<i64>,
) -> Result<(), String> {
    if snap
        .mcp_servers
        .values()
        .any(|s| s.name == name && Some(s.id) != own)
    {
        return Err(name_taken("an MCP server", name));
    }
    Ok(())
}

/// A model row of the class other than `own` already holds `model_id`
/// (`rows`: each row's id and model id): the `name_taken` refusal of its
/// "Model id" field, for a create (`own` `None`) and a rename alike, said
/// before the write rather than as the database's constraint.
pub(crate) fn model_id_taken<'a>(
    mut rows: impl Iterator<Item = (i64, &'a str)>,
    model_id: &str,
    own: Option<i64>,
) -> Result<(), crate::principal::Refusal> {
    if rows.any(|(id, m)| m == model_id && Some(id) != own) {
        return Err(crate::principal::Refusal::taken(
            "model_id",
            format!("A model with the id '{model_id}' exists already: pick another one"),
        ));
    }
    Ok(())
}

/// A plain alias other than `own` already holds `name` (unique as written).
pub(crate) fn alias_name_taken(
    snap: &Snapshot,
    name: &str,
    own: Option<i64>,
) -> Result<(), String> {
    if snap.aliases.get(name).is_some_and(|a| Some(a.id) != own) {
        return Err(name_taken("an alias", name));
    }
    Ok(())
}

/// The sentence for a UNIQUE constraint a write ran into, from the
/// constraint's `table.column` as SQLite names it (`UNIQUE constraint failed:
/// upstreams.name`). The checks before each write name the clash with its
/// value; this is what a write that raced them, or one without such a check,
/// answers instead of the database's text. `None` for every other unique
/// column, the ones a person never types (a key's hash, a device's id, an
/// agent's key, a built-in profile's tag, a response id): such a clash stays
/// the internal error it is. A constraint over several columns is matched by
/// the column a person typed (`lab_presets.name` among `lab`, `kind`).
pub(crate) fn unique_violation(db_message: &str) -> Option<String> {
    let cols = db_message
        .split_once("constraint failed:")
        .map(|(_, c)| c.trim())
        .unwrap_or_default();
    let names = |col: &str| cols.split(',').any(|c| c.trim() == col);
    let what = [
        ("upstreams.name", "An upstream with this name"),
        ("models.alias", "An alias with this name"),
        (
            "candidate_aliases.alias",
            "A candidate alias with this name",
        ),
        ("local_models.model_id", "A model with this id"),
        ("aux_models.model_id", "A model with this id"),
        ("audio_models.model_id", "A model with this id"),
        ("image_models.model_id", "A model with this id"),
        ("mcp_servers.name", "An MCP server with this name"),
        ("api_keys.name", "A key with this name"),
        ("chat_profiles.name", "A profile with this name"),
        ("builds.slug", "A build with this slug"),
        ("accounts.login", "An account with this login"),
        ("lab_presets.name", "A preset with this name"),
    ]
    .into_iter()
    .find(|(col, _)| names(col))?
    .1;
    Some(format!("{what} exists already: pick another one"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_address_takes_http_and_https_with_a_host_only() {
        assert!(web_address("Base URL", "https://api.example/v1").is_ok());
        assert!(web_address("Base URL", "http://127.0.0.1:9082/v1").is_ok());
        for bad in [
            "not a url",
            "ftp://x.example",
            "api.example/v1",
            "http://",
            "file:///etc",
        ] {
            let e = web_address("Base URL", bad).unwrap_err();
            assert_eq!(
                e,
                format!("Base URL '{bad}' is not an http:// or https:// address")
            );
        }
    }

    #[test]
    fn sentences_start_with_a_capital_and_name_no_key() {
        assert_eq!(needed("a base URL"), "A base URL is needed");
        assert_eq!(
            name_taken("an upstream", "My OpenAI"),
            "An upstream named 'My OpenAI' exists already: pick another name"
        );
    }

    #[test]
    fn a_unique_violation_names_the_row_kind_and_no_table() {
        let m = unique_violation(
            "error returned from database: (code: 2067) UNIQUE constraint failed: upstreams.name",
        );
        assert_eq!(
            m.as_deref(),
            Some("An upstream with this name exists already: pick another one")
        );
        let m = unique_violation(
            "UNIQUE constraint failed: lab_presets.lab, lab_presets.kind, lab_presets.name",
        );
        assert_eq!(
            m.as_deref(),
            Some("A preset with this name exists already: pick another one")
        );
        assert_eq!(
            unique_violation("UNIQUE constraint failed: native_responses.id"),
            None
        );
        // A unique column of a named table that nobody types is no name.
        for other in [
            "UNIQUE constraint failed: api_keys.key_hash",
            "UNIQUE constraint failed: api_keys.agent_id",
            "UNIQUE constraint failed: mcp_servers.device_key_id",
            "UNIQUE constraint failed: chat_profiles.builtin",
        ] {
            assert_eq!(unique_violation(other), None, "{other}");
        }
    }
}
