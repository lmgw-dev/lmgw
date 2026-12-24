//! Whose Esc is it: the look's (the panel laid over the main pane folds) or
//! that of something inside the panel that Esc closes first.
//!
//! A pop, a list or an inline confirm that takes an Esc says so by
//! preventing its default (or by stopping it before it gets here); a dialog
//! or a popover rendered inside the panel closes on the browser's own default
//! action for the key (a `<dialog>`'s `cancel`, a popover's light dismiss),
//! which runs after the event has passed the panel. Either way the Esc was
//! that one's to close, and the look stays: one Esc, one thing closed, and the
//! focus goes back to the dialog's opener, which is still in the panel.

use wasm_bindgen::JsCast;

/// Something inside the panel that Esc closes: an open dialog or popover
/// the panel holds, around the element the key was pressed in.
const CLOSES_ON_ESC: &str = "dialog[open], [popover]";

/// Does this Escape keydown, seen on `panel`, fold the look? Not when
/// something before it took it, or when it was pressed inside a dialog or a
/// popover that `panel` holds.
pub(super) fn folds_look(ev: &web_sys::KeyboardEvent, panel: &web_sys::Element) -> bool {
    if ev.key() != "Escape" || ev.default_prevented() {
        return false;
    }
    let layer = ev
        .target()
        .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
        .and_then(|el| el.closest(CLOSES_ON_ESC).ok().flatten());
    !layer.is_some_and(|l| !l.is_same_node(Some(panel)) && panel.contains(Some(&l)))
}
