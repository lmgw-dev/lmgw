//! A reply's reasoning, inside its card: rendered as markdown in the quiet
//! style, in a box at most half the window high that scrolls inside. While
//! the reply streams, the box keeps to its end unless the reader scrolled
//! up in it (within 24 px of the end counts as at the end). It is drawn only
//! while the card is open: a closed card holds no rendered trace.

use super::*;

/// How close to its end the box still counts as at its end.
const AT_END_PX: i32 = 24;

/// The card's body: mounted while the card is open.
#[component]
pub(super) fn ReasoningBody(
    text: RwSignal<String>,
    streaming: RwSignal<bool>,
    open: RwSignal<bool>,
) -> impl IntoView {
    view! {
        <Show when=move || open.get()>
            <Rendered text=text streaming=streaming/>
        </Show>
    }
}

#[component]
fn Rendered(text: RwSignal<String>, streaming: RwSignal<bool>) -> impl IntoView {
    let el: NodeRef<leptos::html::Div> = NodeRef::new();
    let made = StoredValue::new_local(morph::Made::default());
    // Opened while it streams: the box follows the newest words; opened
    // later, it starts at the top.
    let follow = StoredValue::new(streaming.get_untracked());
    Effect::new(move |_| {
        let Some(el) = el.get() else { return };
        let html = md_to_html(&text.get());
        let live = streaming.get();
        made.update_value(|m| morph::write(&el, &html, m));
        decorate_code(&el, !live);
        if live && follow.get_value() {
            el.set_scroll_top(el.scroll_height());
        }
    });
    view! {
        <div
            class="reasoning-body md md-quiet"
            node_ref=el
            on:scroll=move |_| {
                if let Some(el) = el.get_untracked() {
                    let gap = el.scroll_height() - el.scroll_top() - el.client_height();
                    follow.set_value(gap <= AT_END_PX);
                }
            }
        ></div>
    }
}
