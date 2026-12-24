//! Overview — a press that takes its own button away (Release hold, Hide
//! this list) hands the focus to the toggle of the section the button stood
//! in, so it never falls to the page.

use wasm_bindgen::JsCast;

/// The toggle of the section the press's button stands in (from the
/// event's target: a delegated handler's `currentTarget` is the window).
pub(super) fn section_toggle(ev: &web_sys::MouseEvent) -> Option<web_sys::HtmlElement> {
    ev.target()?
        .dyn_into::<web_sys::Element>()
        .ok()?
        .closest(".sec")
        .ok()
        .flatten()?
        .query_selector(":scope > .sec-head .sec-toggle")
        .ok()
        .flatten()?
        .dyn_into()
        .ok()
}

/// A frame after the change is drawn: the focus on `to` when it fell to the
/// page (the focused button went), else where it is.
pub(super) fn catch(to: web_sys::HtmlElement) {
    leptos::prelude::request_animation_frame(move || {
        if to.is_connected() && crate::widgets::focus_lost() {
            crate::widgets::focus_el(&to);
        }
    });
}
