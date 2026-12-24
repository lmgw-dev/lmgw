//! Ctrl+S in the conversation's settings dock saves it, as Ctrl+S saves
//! every pane editor of the dashboard: while the focus is in the dock and the
//! dock can be saved, the key presses its Save (the field being typed in
//! commits first and keeps the focus). With nothing to save the key does
//! nothing (it is not the browser's "Save page" there either); anywhere else
//! it is left alone, and so is it in a folder's settings dialog, which has a
//! footer of its own.

use leptos::prelude::*;
use wasm_bindgen::JsCast;

/// Ctrl+S (⌘S) runs `save` while the focus is inside `dock` and `can` holds,
/// for as long as the calling component is mounted.
pub(crate) fn install(dock: NodeRef<leptos::html::Div>, can: Signal<bool>, save: Callback<()>) {
    let keys = window_event_listener(leptos::ev::keydown, move |ev| {
        if !(ev.ctrl_key() || ev.meta_key())
            || ev.alt_key()
            || ev.shift_key()
            || ev.default_prevented()
            || !matches!(ev.key().as_str(), "s" | "S")
        {
            return;
        }
        let (Some(active), Some(dock)) = (document().active_element(), dock.get_untracked()) else {
            return;
        };
        if !dock.contains(Some(&active)) {
            return;
        }
        // Not the browser's "Save page": the dock has the focus.
        ev.prevent_default();
        if !can.try_get_untracked().unwrap_or(false) {
            return;
        }
        // The field being typed in commits first (its `change`).
        let active = active.dyn_into::<web_sys::HtmlElement>().ok();
        if let Some(a) = &active {
            let _ = a.blur();
        }
        save.run(());
        if let Some(a) = active {
            let _ = a.focus();
        }
    });
    on_cleanup(move || keys.remove());
}
