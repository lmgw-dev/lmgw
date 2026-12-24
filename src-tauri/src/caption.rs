//! The main window's caption, from the page's `document.title`
//! ("gemma4-12b — Models — lmgw"), as the desktop shows it in the title bar,
//! the task switcher and the taskbar. The same on every platform.
//!
//! The title holds names the page did not write (a record's own name, a
//! name from a provider's or a server's catalog), and the caption leaves the
//! page for the desktop, where no element of the page contains it. So each
//! part between the page's " — " separators is cleaned and set apart:
//!
//! - Control characters (C0, DEL, C1) go: a line break or a tab is a space,
//!   any other is dropped, and the whitespace is collapsed (so U+2028 and
//!   U+2029, a line and a paragraph break, are a space too).
//! - The explicit bidi controls go (U+202A–U+202E: the embeddings, the
//!   overrides and their pop; U+2066–U+2069: the isolates and their pop).
//!   An unclosed RIGHT-TO-LEFT OVERRIDE in a name would reverse the rest of
//!   the caption, " — Models — lmgw" included, and a stray POP DIRECTIONAL
//!   ISOLATE would close the isolate below early.
//! - A part that is not plain ASCII is wrapped in FIRST STRONG ISOLATE …
//!   POP DIRECTIONAL ISOLATE: a right-to-left name keeps its own direction
//!   inside it and no longer turns the caption around it (or decides the
//!   direction of the whole caption, which a desktop takes from its first
//!   strong character). ASCII parts cannot do either and stay as they are,
//!   so a caption of ASCII names is the page's title unchanged.

const FSI: char = '\u{2068}';
const PDI: char = '\u{2069}';

/// The page's separator between the parts of its title.
const SEPARATOR: &str = " \u{2014} ";

/// The window's caption for the page's `document.title` (module doc), or
/// "lmgw" while the page has none.
pub(crate) fn caption(title: &str) -> String {
    let parts: Vec<String> = title
        .split(SEPARATOR)
        .map(part)
        .filter(|p| !p.is_empty())
        .collect();
    if parts.is_empty() {
        return "lmgw".to_string();
    }
    parts.join(SEPARATOR)
}

/// One part of the title, cleaned and, unless it is ASCII, isolated.
fn part(text: &str) -> String {
    let cleaned: String = text
        .chars()
        .filter_map(|c| match c {
            c if is_bidi_control(c) => None,
            c if c.is_control() => c.is_whitespace().then_some(' '),
            c => Some(c),
        })
        .collect();
    let cleaned = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if cleaned.is_empty() || cleaned.is_ascii() {
        cleaned
    } else {
        format!("{FSI}{cleaned}{PDI}")
    }
}

/// The explicit directional formatting characters (embeddings, overrides,
/// isolates and their pops). The implicit marks (LRM, RLM, ALM) open
/// nothing and stay.
fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_caption_is_the_pages_title_or_lmgw() {
        assert_eq!(
            caption("gemma4-12b \u{2014} Models \u{2014} lmgw"),
            "gemma4-12b \u{2014} Models \u{2014} lmgw"
        );
        assert_eq!(
            caption("Upstreams \u{2014} lmgw"),
            "Upstreams \u{2014} lmgw"
        );
        assert_eq!(caption(""), "lmgw");
        assert_eq!(caption("  "), "lmgw");
        assert_eq!(caption("\u{202E}\n\u{2069}"), "lmgw", "nothing left");
    }

    #[test]
    fn an_override_in_a_name_stays_in_its_part() {
        // An unclosed RIGHT-TO-LEFT OVERRIDE in an upstream's name.
        assert_eq!(
            caption("bidi\u{202E}test line2 \u{2014} Upstreams \u{2014} lmgw"),
            "biditest line2 \u{2014} Upstreams \u{2014} lmgw"
        );
        // Every embedding, override, isolate and pop.
        let all: String = ('\u{202A}'..='\u{202E}')
            .chain('\u{2066}'..='\u{2069}')
            .collect();
        assert_eq!(
            caption(&format!("a{all}b \u{2014} lmgw")),
            "ab \u{2014} lmgw"
        );
    }

    #[test]
    fn a_stray_pop_cannot_close_the_isolate_early() {
        // "\u{2069}" would close the part's isolate, and the override after
        // it would turn the rest of the caption around.
        let shown = caption("\u{05D0}\u{2069}\u{202E}x \u{2014} Models \u{2014} lmgw");
        assert_eq!(
            shown,
            "\u{2068}\u{05D0}x\u{2069} \u{2014} Models \u{2014} lmgw"
        );
        assert_eq!(shown.matches(PDI).count(), shown.matches(FSI).count());
    }

    #[test]
    fn a_right_to_left_name_is_isolated_and_ascii_is_not() {
        assert_eq!(
            caption("\u{0646}\u{0645}\u{0648}\u{0630}\u{062C} \u{2014} Models \u{2014} lmgw"),
            "\u{2068}\u{0646}\u{0645}\u{0648}\u{0630}\u{062C}\u{2069} \u{2014} Models \u{2014} lmgw"
        );
        // Not plain ASCII: isolated too, harmless for a left-to-right name.
        assert_eq!(
            caption("Gr\u{00FC}n \u{2014} lmgw"),
            "\u{2068}Gr\u{00FC}n\u{2069} \u{2014} lmgw"
        );
    }

    #[test]
    fn control_characters_and_line_breaks_are_no_part_of_a_caption() {
        assert_eq!(
            caption("two\nlines\tand\r\nmore \u{2014} lmgw"),
            "two lines and more \u{2014} lmgw"
        );
        // C0 that is no whitespace, DEL and C1 go; NEL (C1) is a break.
        assert_eq!(
            caption("a\u{0007}b\u{007F}c\u{0085}d\u{009B}e \u{2014} lmgw"),
            "abc de \u{2014} lmgw"
        );
        // A line and a paragraph separator are breaks too (what is left is
        // ASCII, so the part is not isolated).
        assert_eq!(
            caption("x\u{2028}y\u{2029}z \u{2014} lmgw"),
            "x y z \u{2014} lmgw"
        );
    }
}
