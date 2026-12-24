//! The split's detail pane is where the toasts stand while it shows: the
//! kit's toast anchor is given the pane, and taken back when the pane goes
//! or a narrow window shows the list in its place.

use leptos::html;
use leptos::prelude::*;
use lmgw_ui_kit::widgets::use_toast_anchor;

/// Anchor the toasts to `detail` while `shown`. A pane another component
/// registered after it (a page's own) is left alone.
pub(super) fn anchor_detail(detail: NodeRef<html::Section>, shown: Signal<bool>) {
    let Some(anchor) = use_toast_anchor() else {
        return;
    };
    let mine = move |pane: &Option<web_sys::HtmlElement>| {
        let el = detail.try_get_untracked().flatten();
        match (pane, el) {
            (Some(p), Some(el)) => p.is_same_node(Some(&el)),
            _ => false,
        }
    };
    let release = move || {
        if anchor.pane.try_with_untracked(mine).unwrap_or(false) {
            anchor.pane.try_set(None);
            anchor.pill.try_set(0.0);
        }
    };
    Effect::new(move |_| {
        let el = detail.get();
        if !shown.get() {
            release();
            return;
        }
        if let Some(el) = el {
            if !anchor
                .pane
                .with_untracked(|p| p.as_ref().is_some_and(|p| p.is_same_node(Some(&el))))
            {
                anchor.pane.set(Some(el));
            }
        }
    });
    on_cleanup(release);
}
