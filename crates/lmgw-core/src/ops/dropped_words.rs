//! The sentence a save or a delete answers when it dropped a model row's
//! container (a rename, a disable, a delete): "stopped and removed" only when
//! a container was there to stop, as the chat rows say it
//! (`local_model_set`). For the aux, audio and image rows.

/// The word that opens the sentence for a save's `verb`
/// ([`super::saved_verb`]'s) or for a delete.
pub(crate) fn done_word(verb: &str) -> &'static str {
    match verb {
        "enabled" => "Enabled",
        "disabled" => "Disabled",
        "deleted" => "Deleted",
        _ => "Saved",
    }
}

/// "<Done> <id>." and, when `had_container`, what became of its container;
/// `renamed_from` names the id the row had before a rename. `extra` is a
/// note that goes before the closing full stop ("; …"), empty for none.
pub(crate) fn dropped(
    verb: &str,
    model_id: &str,
    had_container: bool,
    renamed_from: Option<&str>,
    extra: &str,
) -> String {
    let done = done_word(verb);
    match (renamed_from, had_container) {
        (Some(old), true) => format!(
            "{done} {model_id}. It was renamed from {old}: that container was stopped and \
             removed, and the next request starts {model_id} fresh{extra}."
        ),
        (Some(old), false) => format!("{done} {model_id}. It was renamed from {old}{extra}."),
        (None, true) => {
            format!("{done} {model_id}. Its container was stopped and removed{extra}.")
        }
        (None, false) => format!("{done} {model_id}{extra}."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stopped_and_removed_is_said_only_when_a_container_was_there() {
        assert_eq!(
            dropped("deleted", "e", true, None, ""),
            "Deleted e. Its container was stopped and removed."
        );
        assert_eq!(dropped("deleted", "e", false, None, ""), "Deleted e.");
        assert_eq!(dropped("disabled", "e", false, None, ""), "Disabled e.");
        assert_eq!(
            dropped("updated", "n", true, Some("o"), ""),
            "Saved n. It was renamed from o: that container was stopped and removed, and the \
             next request starts n fresh."
        );
        assert_eq!(
            dropped("updated", "n", false, Some("o"), "; x"),
            "Saved n. It was renamed from o; x."
        );
    }
}
