//! A delete from the list's page: which row has the selection afterwards
//! and where the focus goes (`nav_split::after_delete` is the rule).
//!
//! The plan is made BEFORE the delete request, since the list read after it
//! no longer holds the row, and carried out with the request's answer:
//!
//! ```ignore
//! let deleting = list.nav.before_delete(&id);
//! // … the delete request; with its answer:
//! deleting.finish(page.nav, res.is_ok(), |next| match next {
//!     Some(n) => format!("/agents/{n}{q}"),
//!     None => format!("/agents{q}"),
//! });
//! ```
//!
//! The open record deleted: its neighbour as the list shows it is selected
//! in place of the deleted record's history entry, without the
//! unsaved-edits question, and on the next frame the list takes the focus
//! with that row highlighted and scrolled into view, or (a narrow window,
//! which shows the neighbour's detail and no list) the detail's scroller;
//! until the neighbour's reads have answered and its detail is drawn, a
//! focus the rebuilt detail took with it goes to the new one.
//! Another row deleted, or a delete that did not go through: the
//! selection, the address and the open record's edits stay; a focus the
//! deleted row's menu took with it goes to the list.

use leptos::prelude::*;
use wasm_bindgen::JsCast;

use super::{ListNav, Nav, RowId};
use crate::widgets::nav_split::{after_delete, AfterDelete};

/// A delete under way: what the list does once it answered.
#[must_use = "finish it with the delete's answer"]
pub struct Deleting<K: RowId> {
    nav: ListNav<K>,
    then: AfterDelete<K>,
}

impl<K: RowId> ListNav<K> {
    /// Before the delete request of `gone`: the plan from the rows as the
    /// list shows them now and the record the address has open.
    pub fn before_delete(self, gone: &K) -> Deleting<K> {
        let order = self.order.get_untracked();
        let drawn = self
            .list
            .try_get_untracked()
            .flatten()
            .map(|l| drawn_order(&l, &order, self.key_of))
            .unwrap_or_default();
        // A list that is not drawn (a narrow window showing the detail)
        // still has its order.
        let shown = if drawn.contains(gone) { drawn } else { order };
        let open = self.sel.get_untracked();
        Deleting {
            nav: self,
            then: after_delete(&shown, gone, open.as_ref()),
        }
    }
}

impl<K: RowId> Deleting<K> {
    /// The delete answered: `deleted` when it went through. `to` is the
    /// selection path of a row, or of the list's root for `None`.
    pub fn finish(self, page: Nav, deleted: bool, to: impl FnOnce(Option<&K>) -> String) {
        let nav = self.nav;
        match self.then.answered(deleted) {
            AfterDelete::Select(next) => {
                let since = crate::scroll_keep::reads::next();
                page.go_unasked(&to(next.as_ref()), true);
                let key = next.as_ref().map(|k| (nav.key_of)(k));
                nav.cursor.set(next);
                request_animation_frame(move || {
                    focus_after(nav, key.clone());
                    hold_focus(nav, key, since, 0);
                });
            }
            AfterDelete::Stay => request_animation_frame(move || {
                let doc = document();
                let lost = match doc.active_element() {
                    None => true,
                    Some(a) => {
                        !a.is_connected()
                            || doc
                                .body()
                                .is_some_and(|b| b.unchecked_ref::<web_sys::Element>() == &a)
                    }
                };
                if lost {
                    focus_after(nav, None);
                }
            }),
        }
    }
}

/// The list with `key`'s row highlighted and scrolled into view, where the
/// list is on screen; else the shown detail's scroller.
fn focus_after<K: RowId>(nav: ListNav<K>, key: Option<String>) {
    let opts = web_sys::FocusOptions::new();
    opts.set_prevent_scroll(true);
    let list = nav.list.try_get_untracked().flatten();
    if let Some(l) = list.filter(shown) {
        let _ = l.focus_with_options(&opts);
        let row = key.and_then(|key| {
            let sel = format!(".lrow[data-key=\"{}\"]", key.replace('"', "\\\""));
            l.query_selector(&sel).ok().flatten()
        });
        if let Some(row) = row {
            let opts = web_sys::ScrollIntoViewOptions::new();
            opts.set_block(web_sys::ScrollLogicalPosition::Nearest);
            row.scroll_into_view_with_scroll_into_view_options(&opts);
        }
        return;
    }
    let detail = document()
        .query_selector("main.content :is(.mdetail-scroll, .detail-scroll)")
        .ok()
        .flatten()
        .filter(shown)
        .and_then(|d| d.dyn_into::<web_sys::HtmlElement>().ok());
    if let Some(d) = detail {
        if d.tab_index() < 0 && !d.has_attribute("tabindex") {
            let _ = d.set_attribute("tabindex", "-1");
        }
        let _ = d.focus_with_options(&opts);
    }
}

/// After the move: while the reads sent since `since` are out, and a frame
/// after they answered (the detail drawn from them), a focus lost to a
/// detail built anew over its read goes again where [`focus_after`] puts
/// it. It ends at the first frame after that, or when the list's page is
/// gone.
fn hold_focus<K: RowId>(nav: ListNav<K>, key: Option<String>, since: u64, quiet: u8) {
    request_animation_frame(move || {
        if nav.list.try_get_untracked().is_none() {
            return;
        }
        if crate::widgets::focus_lost() {
            focus_after(nav, key.clone());
        }
        let quiet = if crate::scroll_keep::reads::in_flight_from(since) {
            0
        } else {
            quiet + 1
        };
        if quiet < 2 {
            hold_focus(nav, key, since, quiet);
        }
    });
}

/// Drawn with a box (a narrow window's hidden pane has none).
fn shown(el: &impl AsRef<web_sys::Element>) -> bool {
    let r = el.as_ref().get_bounding_client_rect();
    r.width() > 0.0 && r.height() > 0.0
}

/// The rows of `order` in the order the list draws them, leaving out a
/// folded group's (inside a closed `<details>` or a `[hidden]` box).
fn drawn_order<K: RowId>(
    list: &web_sys::HtmlDivElement,
    order: &[K],
    key_of: fn(&K) -> String,
) -> Vec<K> {
    let Ok(rows) = list.query_selector_all(".lrow[data-key]") else {
        return Vec::new();
    };
    let by_key: std::collections::HashMap<String, &K> =
        order.iter().map(|k| (key_of(k), k)).collect();
    (0..rows.length())
        .filter_map(|i| rows.item(i))
        .filter_map(|n| n.dyn_into::<web_sys::Element>().ok())
        .filter(|el| {
            el.closest("[hidden], details:not([open])")
                .ok()
                .flatten()
                .is_none()
        })
        .filter_map(|el| {
            by_key
                .get(&el.get_attribute("data-key")?)
                .map(|k| (*k).clone())
        })
        .collect()
}
