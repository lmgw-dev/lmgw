//! Whether anyone is looking at the Chat: the window has the focus and the
//! page is shown. The composer's cycling hint is one infinite animation
//! (`composer.rs`), which keeps the window drawing every frame; while the
//! window is in the background or the page hidden, the Chat's root carries
//! `window-inactive` / `hidden` and the hint stands still, fully shown
//! (chat.css). The listeners go with the page.

use leptos::prelude::*;

/// The window's focus and the page's visibility, as two signals: `(away,
/// hidden)`, `away` while another window has the focus.
pub(super) fn watch() -> (ReadSignal<bool>, ReadSignal<bool>) {
    let doc = web_sys::window().and_then(|w| w.document());
    let (away, set_away) = signal(doc.as_ref().is_some_and(|d| !d.has_focus().unwrap_or(true)));
    let (hidden, set_hidden) = signal(doc.as_ref().is_some_and(web_sys::Document::hidden));
    let blur = window_event_listener_untyped("blur", move |_| set_away.set(true));
    let focus = window_event_listener_untyped("focus", move |_| set_away.set(false));
    // Fired at the document, and bubbles to the window.
    let shown = window_event_listener_untyped("visibilitychange", move |_| {
        if let Some(d) = web_sys::window().and_then(|w| w.document()) {
            set_hidden.set(d.hidden());
        }
    });
    on_cleanup(move || {
        blur.remove();
        focus.remove();
        shown.remove();
    });
    (away, hidden)
}
