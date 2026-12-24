//! A file path drawn with line-break chances after its separators (`/`, `_`,
//! `.`, `-`), so a name too long for its row breaks between its parts
//! rather than inside a word.

use leptos::prelude::*;

/// `text` cut after each separator; the pieces put back together are `text`.
pub(super) fn pieces(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    for (i, c) in text.char_indices() {
        if matches!(c, '/' | '_' | '.' | '-') {
            let end = i + c.len_utf8();
            out.push(&text[start..end]);
            start = end;
        }
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

/// `text` with a `<wbr>` after each separator.
pub(super) fn breakable(text: &str) -> impl IntoView {
    pieces(text)
        .into_iter()
        .map(|p| view! { {p.to_string()} <wbr/> })
        .collect_view()
}

#[cfg(test)]
mod tests {
    use super::pieces;

    #[test]
    fn a_path_is_cut_after_its_separators() {
        assert_eq!(
            pieces("GGUF/video_preprocessor_config.json"),
            ["GGUF/", "video_", "preprocessor_", "config.", "json"]
        );
        assert_eq!(pieces("Q4-"), ["Q4-"]);
        assert_eq!(pieces("plain"), ["plain"]);
        assert!(pieces("").is_empty());
    }
}
