//! A new thread's title from its first message: the first line with text,
//! whole, its leading markdown markers taken off (a heading's `#`, a quote's
//! `>`, a list's `-`, `*`, `+` or `1.`, and backticks or emphasis around the
//! whole line). The list and the thread's head shorten a long one where they
//! show it; the title is stored as the line is.

use crate::store::UNTITLED;

/// The title for a thread whose first message is `s`; [`UNTITLED`] when it
/// has no line with text.
pub(in crate::web) fn derive_title(s: &str) -> String {
    let first = s.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    let plain = plain_line(first);
    if plain.is_empty() {
        UNTITLED.to_string()
    } else {
        plain
    }
}

/// The title a model wrote for a thread ([`super::model_title`]), cleaned as
/// a first message's first line is, wrapping quotes off too and a closing
/// full stop dropped; `None` when no text is left. A long one is kept whole.
pub(super) fn cleaned_model_title(answer: &str) -> Option<String> {
    let first = answer.lines().find(|l| !l.trim().is_empty())?;
    let mut s = plain_line(first);
    loop {
        let before = s.clone();
        if let Some(rest) = s.strip_suffix('.') {
            s = rest.trim_end().to_string();
        }
        for (open, close) in [("\"", "\""), ("'", "'"), ("“", "”"), ("‘", "’"), ("«", "»")]
        {
            if s.len() >= open.len() + close.len() && s.starts_with(open) && s.ends_with(close) {
                s = plain_line(&s[open.len()..s.len() - close.len()]);
            }
        }
        if s == before {
            break;
        }
    }
    let s = s.trim().to_string();
    (!s.is_empty()).then_some(s)
}

/// `line` with its leading block markers and whole-line inline markers off.
fn plain_line(line: &str) -> String {
    let mut s = line.trim();
    // Block markers, any number deep: `> - # x` is `x`.
    loop {
        let before = s;
        s = s.trim_start();
        let hashes = s.trim_start_matches('#');
        if hashes.len() < s.len() && (hashes.is_empty() || hashes.starts_with([' ', '\t'])) {
            s = hashes;
        } else if let Some(rest) = s.strip_prefix('>') {
            s = rest;
        } else if let Some(rest) = ["- ", "* ", "+ "].iter().find_map(|m| s.strip_prefix(m)) {
            s = rest;
        } else if let Some(rest) = ordered_marker(s) {
            s = rest;
        }
        s = s.trim_start();
        if s == before {
            break;
        }
    }
    // Inline markers around the whole line: `` `x` ``, `**x**`, `*x*`, `_x_`.
    loop {
        let before = s;
        for m in ["**", "__", "`", "*", "_", "~~"] {
            if s.len() > 2 * m.len() && s.starts_with(m) && s.ends_with(m) {
                s = s[m.len()..s.len() - m.len()].trim();
            }
        }
        if s == before {
            break;
        }
    }
    s.trim().to_string()
}

/// The rest after an ordered list's `12.` or `12)`, when `s` starts with one.
fn ordered_marker(s: &str) -> Option<&str> {
    let digits = s.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 || digits > 9 {
        return None;
    }
    let rest = &s[digits..];
    rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_title_is_its_first_line_without_markers_quotes_or_full_stop() {
        assert_eq!(
            cleaned_model_title("\n# \"Gateway setup notes\".\nmore").as_deref(),
            Some("Gateway setup notes")
        );
        assert_eq!(
            cleaned_model_title("**`Tuning the KV cache`**").as_deref(),
            Some("Tuning the KV cache")
        );
        assert_eq!(
            cleaned_model_title("“Planning a trip”").as_deref(),
            Some("Planning a trip")
        );
        let long = "A title that is a good deal longer than six words and still kept whole";
        assert_eq!(cleaned_model_title(long).as_deref(), Some(long));
        assert_eq!(cleaned_model_title("  \n\"\"\n"), None);
        assert_eq!(cleaned_model_title("."), None);
    }

    #[test]
    fn markers_go_and_the_line_stays_whole() {
        assert_eq!(derive_title("# Heading one: a plan"), "Heading one: a plan");
        assert_eq!(
            derive_title("\n\n## **Bold** start\nmore"),
            "**Bold** start"
        );
        assert_eq!(derive_title("> quoted words"), "quoted words");
        assert_eq!(derive_title("- an item"), "an item");
        assert_eq!(derive_title("* an item"), "an item");
        assert_eq!(derive_title("+ an item"), "an item");
        assert_eq!(derive_title("1. first step"), "first step");
        assert_eq!(derive_title("12) twelfth"), "twelfth");
        assert_eq!(derive_title("`cargo build` fails"), "`cargo build` fails");
        assert_eq!(derive_title("`cargo build`"), "cargo build");
        assert_eq!(derive_title("**all bold**"), "all bold");
        assert_eq!(derive_title("_all emphasised_"), "all emphasised");
        assert_eq!(derive_title("> - # deep"), "deep");
        let long = "a".repeat(60) + " " + &"b".repeat(59);
        assert_eq!(long.chars().count(), 120);
        assert_eq!(derive_title(&long), long, "kept whole, no ellipsis");
        assert_eq!(derive_title(""), "New conversation");
        assert_eq!(derive_title("#\n"), "New conversation");
        // A `#` with no space after it is no heading, and numbers that are
        // no list marker stay.
        assert_eq!(derive_title("#hashtag"), "#hashtag");
        assert_eq!(derive_title("2024 in review"), "2024 in review");
        assert_eq!(derive_title("3.5 stars"), "3.5 stars");
    }
}
