//! A user message's text in its bubble: a long one folds to about twelve
//! lines with "Show all (N lines)" under it, and "Show less" once open. The
//! fold applies only when the text is taller than that, measured after it
//! is drawn and whenever the bubble's width changes; open or folded is kept
//! per message while the page shows it (a reload folds it again). Copy
//! copies the whole text either way.

use super::*;

/// How many lines a folded message shows (chat.css draws the same).
const FOLDED_LINES: usize = 12;

/// The button's words: the text's line count when it has more lines than a
/// folded message shows, else plain "Show all".
pub(super) fn show_all(text: &str) -> String {
    let n = text.lines().count();
    if n > FOLDED_LINES {
        format!("Show all ({} lines)", lmgw_ui_kit::fmt::grouped(n as u64))
    } else {
        "Show all".to_string()
    }
}

#[component]
pub(super) fn UserText(content: RwSignal<String>) -> impl IntoView {
    let el: NodeRef<leptos::html::Div> = NodeRef::new();
    let size = lmgw_ui_kit::element_size::use_element_size(el);
    let open = RwSignal::new(false);
    // Taller than the fold: measured while folded (open, it was).
    let long = RwSignal::new(false);
    Effect::new(move |_| {
        content.track();
        size.track();
        if open.get() {
            return;
        }
        let Some(el) = el.get() else { return };
        long.set(el.scroll_height() > el.client_height() + 1);
    });
    view! {
        <div class="msg-user-text" class:folded=move || !open.get() node_ref=el>
            {move || content.get()}
        </div>
        <Show when=move || long.get()>
            <button
                type="button"
                class="msg-fold"
                aria-expanded=move || open.get().to_string()
                on:click=move |_| open.update(|o| *o = !*o)
            >
                {move || if open.get() { "Show less".to_string() } else { content.with(|c| show_all(c)) }}
            </button>
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn show_all_counts_the_lines_of_a_long_text() {
        let long = vec!["line"; 5000].join("\n");
        assert_eq!(show_all(&long), "Show all (5\u{202F}000 lines)");
        assert_eq!(show_all("one long paragraph that wraps"), "Show all");
        assert_eq!(show_all(&["x"; 12].join("\n")), "Show all");
    }
}
