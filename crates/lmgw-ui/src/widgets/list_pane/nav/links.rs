//! A list whose rows are links ([`super::super::ListBox`]'s `links`): the
//! highlighted row's link is the one Tab stop and takes the focus as the
//! keys move, the shown page's link says `aria-current="page"`.

use leptos::prelude::*;
use wasm_bindgen::JsCast;

use super::{ListNav, RowId};

impl<K: RowId> ListNav<K> {
    /// Keep the links' Tab stop on the highlighted row and `aria-current`
    /// on the shown page's; a focus inside the list follows the highlight.
    pub(in crate::widgets::list_pane) fn track_links(self) {
        Effect::new(move |_| {
            let lit = self.active();
            // The page shown: the address's in a narrow window, else what a
            // wide one shows as selected.
            let shown = if self.narrow.get() {
                self.sel.get()
            } else {
                self.wide.get()
            };
            // The rows are drawn after the order changes: look again then.
            self.order.track();
            let Some(list) = self.list.get() else {
                return;
            };
            let (lit, shown) = (
                lit.map(|k| (self.key_of)(&k)),
                shown.map(|k| (self.key_of)(&k)),
            );
            request_animation_frame(move || mark(&list, lit.as_deref(), shown.as_deref()));
        });
    }

    /// The focus to the highlighted row's link (the first link without one).
    pub(in crate::widgets::list_pane) fn focus_lit_link(self) {
        let Some(list) = self.list.try_get_untracked().flatten() else {
            return;
        };
        if let Some(a) = tab_stop(&list) {
            lmgw_ui_kit::widgets::focus_el(&a);
        }
    }
}

/// The link a row (`[data-key]`) of `list` sits in.
fn link_of(list: &web_sys::Element, row: &web_sys::Element) -> Option<web_sys::HtmlElement> {
    row.closest("a[href]")
        .ok()
        .flatten()
        .filter(|a| list.contains(Some(a)))
        .and_then(|a| a.dyn_into::<web_sys::HtmlElement>().ok())
}

/// The list's links in order, each with its row's key.
fn links(list: &web_sys::Element) -> Vec<(String, web_sys::HtmlElement)> {
    let Ok(rows) = list.query_selector_all("[data-key]") else {
        return Vec::new();
    };
    (0..rows.length())
        .filter_map(|i| rows.get(i))
        .filter_map(|n| n.dyn_into::<web_sys::Element>().ok())
        .filter_map(|row| Some((row.get_attribute("data-key")?, link_of(list, &row)?)))
        .collect()
}

/// The link that holds the list's Tab stop.
fn tab_stop(list: &web_sys::Element) -> Option<web_sys::HtmlElement> {
    let all = links(list);
    all.iter()
        .find(|(_, a)| a.get_attribute("tabindex").as_deref() == Some("0"))
        .or(all.first())
        .map(|(_, a)| a.clone())
}

/// Put the Tab stop on `lit`'s link (the first link while no row is lit) and
/// `aria-current` on `shown`'s; when the focus is inside the list, it moves
/// to the lit link.
fn mark(list: &web_sys::Element, lit: Option<&str>, shown: Option<&str>) {
    let all = links(list);
    let stop = all
        .iter()
        .position(|(k, _)| Some(k.as_str()) == lit)
        .or((!all.is_empty()).then_some(0));
    for (i, (k, a)) in all.iter().enumerate() {
        let _ = a.set_attribute("tabindex", if Some(i) == stop { "0" } else { "-1" });
        if Some(k.as_str()) == shown {
            let _ = a.set_attribute("aria-current", "page");
        } else {
            let _ = a.remove_attribute("aria-current");
        }
    }
    let Some((_, target)) = stop.and_then(|i| all.get(i)).filter(|_| lit.is_some()) else {
        return;
    };
    let focused = document().active_element();
    let inside = focused.as_ref().is_some_and(|f| list.contains(Some(f)));
    let on_it = focused.is_some_and(|f| f.is_same_node(Some(target)));
    if inside && !on_it {
        lmgw_ui_kit::widgets::focus_el(target);
    }
}
