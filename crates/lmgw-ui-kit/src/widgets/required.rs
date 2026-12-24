//! Required fields, checked in the page before the server is asked: a row or
//! [`super::Field`] marked `required` that is empty says "Needed" in its error
//! slot once it was left (blur) or a Save was tried, and from then on counts
//! as a field to fix in the [`super::SaveToast`] or [`super::SaveBar`] of its
//! pane, which blocks Save the way text that is no number does.
//!
//! Every required field registers here for as long as it is mounted, with the
//! element that holds it (`data-req="<id>"`). Which ones a Save waits for:
//!
//! - the fields of the form being saved: inside the save pill's pane (its
//!   parent element), or, for [`reveal_required_all`], the open dialog that
//!   holds the focus, else the page;
//! - and of those, only the ones in the same dialog as the form (or in none,
//!   for the page): a dialog's field never blocks the page's Save, whether
//!   the dialog is open or closed (a closed dialog keeps its body mounted),
//!   or rendered inside the pane.
//!
//! A field the form holds but that is not on screen right now (a folded
//! section, a closed `<details>`, a body hidden by a toggle) still counts:
//! its value is saved with the form. A fold never hides something that
//! needs attention, so a refused Save unfolds every fold around a "Needed"
//! field (a `<details>`, a [`super::Section`], a hidden body whose
//! `aria-controls` button says `aria-expanded="false"`), scrolls the first
//! one on screen into view and moves the focus to it. A field hidden another
//! way (a search filter, a tab that is not shown) cannot be unfolded from
//! here; it still counts. The pill names every field it waits for ("1 field
//! to fix · Needed: Name"), so one that cannot be shown is still found.
//!
//! A page whose save also runs from a key (Ctrl+S) asks first:
//!
//! ```ignore
//! let save = move || {
//!     if reveal_required_all() > 0 { return; } // each empty one now says "Needed"
//!     /* … send … */
//! };
//! ```

use std::sync::atomic::{AtomicU64, Ordering};

use leptos::prelude::*;
use wasm_bindgen::JsCast;

static NEXT_KEY: AtomicU64 = AtomicU64::new(1);

/// The word a required, empty field shows.
pub const NEEDED: &str = "Needed";

#[derive(Clone, Copy)]
struct Req {
    /// `data-req` of the field's element.
    key: u64,
    empty: RwSignal<bool>,
    /// It was left, or a save was tried: the mark shows while it is empty.
    shown: RwSignal<bool>,
}

thread_local! {
    // Reference-counted, not owned by the component that happened to touch
    // it first: the list outlives every page.
    static REQS: ArcRwSignal<Vec<Req>> = ArcRwSignal::new(Vec::new());
}

fn reqs() -> ArcRwSignal<Vec<Req>> {
    REQS.with(ArcRwSignal::clone)
}

/// A required field's state, kept by the row that registered it.
#[derive(Clone, Copy)]
pub(crate) struct Required {
    pub key: u64,
    pub empty: RwSignal<bool>,
    pub shown: RwSignal<bool>,
}

impl Required {
    /// What the error slot says: "Needed" while it is empty and was left.
    pub fn message(self) -> Option<String> {
        (self.empty.get() && self.shown.get()).then(|| NEEDED.to_string())
    }

    /// The field was left: from now on its emptiness shows. Also called by
    /// the `blur` or `focusout` the browser fires as a focused field is
    /// taken out of the document, after its owner may have gone: then it
    /// does nothing.
    pub fn left(self) {
        if self.shown.try_get_untracked() == Some(false) {
            self.shown.try_set(true);
        }
    }
}

/// Register a required field until the calling component unmounts. Its
/// element gets `data-req=<key>`.
pub(crate) fn register(empty: bool) -> Required {
    let key = NEXT_KEY.fetch_add(1, Ordering::Relaxed);
    let r = Required {
        key,
        empty: RwSignal::new(empty),
        shown: RwSignal::new(false),
    };
    reqs().update(|l| {
        l.push(Req {
            key,
            empty: r.empty,
            shown: r.shown,
        })
    });
    on_cleanup(move || {
        reqs().try_update(|l| l.retain(|x| x.key != key));
    });
    r
}

fn element_of(key: u64) -> Option<web_sys::Element> {
    window()
        .document()?
        .query_selector(&format!("[data-req=\"{key}\"]"))
        .ok()
        .flatten()
}

/// The text the field's control holds now (its first `input` or `textarea`),
/// for a [`super::Field`] whose control is the page's own markup.
pub(crate) fn control_value(field: &web_sys::Element) -> Option<String> {
    let c = field.query_selector("input, textarea").ok().flatten()?;
    if let Some(i) = c.dyn_ref::<web_sys::HtmlInputElement>() {
        return Some(i.value());
    }
    js_sys::Reflect::get(&c, &"value".into())
        .ok()
        .and_then(|v| v.as_string())
}

/// The dialog `el` is in (`None`: the page).
fn dialog_of(el: &web_sys::Element) -> Option<web_sys::Element> {
    el.closest("dialog").ok().flatten()
}

/// Is the required field `key` one the form in `scope` waits for: inside
/// `scope` (anywhere, for `None`) and in the same dialog as the form, where
/// `home` is the form's dialog (`None`: the page)?
fn belongs(scope: Option<&web_sys::Element>, home: Option<&web_sys::Element>, key: u64) -> bool {
    let Some(el) = element_of(key) else {
        return false;
    };
    let within = scope.is_none_or(|s| s.contains(Some(el.unchecked_ref())));
    let same_dialog = match (dialog_of(&el), home) {
        (None, None) => true,
        (Some(d), Some(h)) => d.is_same_node(Some(h.unchecked_ref())),
        _ => false,
    };
    within && same_dialog
}

/// How many required fields of the form in `scope` are empty and were left
/// or saved past (tracked).
pub(crate) fn missing(scope: Option<&web_sys::Element>) -> usize {
    let home = scope.and_then(dialog_of);
    reqs().with(|l| {
        l.iter()
            .filter(|r| r.empty.try_get().unwrap_or(false) && r.shown.try_get().unwrap_or(false))
            .filter(|r| belongs(scope, home.as_ref(), r.key))
            .count()
    })
}

/// The names of the required fields [`missing`] counts, in document order
/// (tracked): the pill says which, also for one that cannot be shown.
pub(crate) fn missing_names(scope: Option<&web_sys::Element>) -> Vec<String> {
    let home = scope.and_then(dialog_of);
    let keys: Vec<u64> = reqs().with(|l| {
        l.iter()
            .filter(|r| r.empty.try_get().unwrap_or(false) && r.shown.try_get().unwrap_or(false))
            .filter(|r| belongs(scope, home.as_ref(), r.key))
            .map(|r| r.key)
            .collect()
    });
    keys_in_order(&keys)
        .into_iter()
        .filter_map(element_of)
        .map(|el| name_of(&el))
        .collect()
}

/// A save was tried: every required field of the form in `scope` (the page's
/// or the focused dialog's, for `None`) shows its mark from now on, its
/// emptiness read again from its control. The answer is how many are empty;
/// a save goes ahead only at 0. When some are, their folds open and the
/// first one (in document order) is scrolled into view and focused.
pub(crate) fn reveal(scope: Option<&web_sys::Element>) -> usize {
    let home = match scope {
        Some(s) => dialog_of(s),
        None => focused_dialog(),
    };
    let list = reqs().get_untracked();
    let mut empty = Vec::new();
    for r in list
        .into_iter()
        .filter(|r| belongs(scope, home.as_ref(), r.key))
    {
        if let Some(v) = element_of(r.key).as_ref().and_then(control_value) {
            r.empty.try_set(v.trim().is_empty());
        }
        r.shown.try_set(true);
        if r.empty.try_get_untracked().unwrap_or(false) {
            empty.push(r.key);
        }
    }
    if !empty.is_empty() {
        bring_to_first(&empty);
    }
    empty.len()
}

/// The open dialog that holds the focus, if any: the form a key's save is
/// for. Without one it is the page's.
fn focused_dialog() -> Option<web_sys::Element> {
    let active = window().document()?.active_element()?;
    dialog_of(&active).filter(|d| d.has_attribute("open"))
}

/// Unfold what hides each of `keys`' fields, then (a frame later, once the
/// folds have opened) scroll the first of them in document order that is on
/// screen into view and focus its control.
fn bring_to_first(keys: &[u64]) {
    let Some(doc) = window().document() else {
        return;
    };
    let Ok(all) = doc.query_selector_all("[data-req]") else {
        return;
    };
    let mut first = None;
    for i in 0..all.length() {
        let Some(el) = all
            .get(i)
            .and_then(|n| n.dyn_into::<web_sys::Element>().ok())
        else {
            continue;
        };
        let mine = el
            .get_attribute("data-req")
            .and_then(|k| k.parse::<u64>().ok())
            .is_some_and(|k| keys.contains(&k));
        if mine {
            unfold(&el);
            first.get_or_insert(el);
        }
    }
    if first.is_none() {
        return;
    }
    let keys = keys.to_vec();
    request_animation_frame(move || {
        // In document order, the first one on screen (one a search hides
        // is only named, by the pill).
        let first = keys_in_order(&keys)
            .into_iter()
            .filter_map(element_of)
            .find(|el| {
                let r = el.get_bounding_client_rect();
                r.width() > 0.0 || r.height() > 0.0
            });
        let Some(first) = first else { return };
        let target = first
            .query_selector("input, textarea, select, button, [tabindex]")
            .ok()
            .flatten()
            .unwrap_or(first);
        let opts = web_sys::ScrollIntoViewOptions::new();
        opts.set_block(web_sys::ScrollLogicalPosition::Nearest);
        target.scroll_into_view_with_scroll_into_view_options(&opts);
        if let Some(h) = target.dyn_ref::<web_sys::HtmlElement>() {
            super::focus::focus_el(h);
        }
    });
}

/// `keys` in the document order of their fields.
fn keys_in_order(keys: &[u64]) -> Vec<u64> {
    let Some(all) = window()
        .document()
        .and_then(|d| d.query_selector_all("[data-req]").ok())
    else {
        return Vec::new();
    };
    (0..all.length())
        .filter_map(|i| all.get(i))
        .filter_map(|n| n.dyn_into::<web_sys::Element>().ok())
        .filter_map(|el| el.get_attribute("data-req")?.parse::<u64>().ok())
        .filter(|k| keys.contains(k))
        .collect()
}

/// What a required field is called: its control's label (the ids its
/// `aria-labelledby` names, else its `aria-label`), else the row's title.
fn name_of(field: &web_sys::Element) -> String {
    let doc = window().document();
    let control = field
        .query_selector("input, textarea, select, [role=combobox], [role=spinbutton]")
        .ok()
        .flatten();
    let text_of = |id: &str| {
        doc.as_ref()
            .and_then(|d| d.get_element_by_id(id))
            .and_then(|e| e.text_content())
            .unwrap_or_default()
    };
    let label = control.as_ref().and_then(|c| {
        let by = c.get_attribute("aria-labelledby").map(|ids| {
            ids.split_whitespace()
                .map(text_of)
                .collect::<Vec<_>>()
                .join(" ")
        });
        by.filter(|t| !t.trim().is_empty())
            .or_else(|| c.get_attribute("aria-label"))
    });
    let label = label.filter(|t| !t.trim().is_empty()).or_else(|| {
        field
            .query_selector(".prow-title, label, .field-label")
            .ok()
            .flatten()
            .and_then(|t| t.text_content())
    });
    let t = label.unwrap_or_default();
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.is_empty() {
        "a field".to_string()
    } else {
        t
    }
}

/// Open every fold around `el`: a closed `<details>`, a folded
/// [`super::Section`], and a hidden body whose toggle (`aria-controls` naming
/// it) says `aria-expanded="false"`.
pub(crate) fn unfold(el: &web_sys::Element) {
    let doc = window().document();
    let mut at = el.parent_element();
    while let Some(a) = at {
        let tag = a.tag_name();
        if tag.eq_ignore_ascii_case("details") && !a.has_attribute("open") {
            let _ = a.set_attribute("open", "");
        } else if a.matches(".sec.closed").unwrap_or(false) {
            click(
                a.query_selector(":scope > .sec-head .sec-toggle")
                    .ok()
                    .flatten(),
            );
        } else if a.has_attribute("hidden") && !a.id().is_empty() {
            let toggle = doc.as_ref().and_then(|d| {
                d.query_selector(&format!(
                    "[aria-controls=\"{}\"][aria-expanded=\"false\"]",
                    a.id()
                ))
                .ok()
                .flatten()
            });
            click(toggle);
        }
        at = a.parent_element();
    }
}

fn click(el: Option<web_sys::Element>) {
    if let Some(h) = el.and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok()) {
        h.click();
    }
}

/// [`reveal`] for a save that runs from a key (Ctrl+S) rather than the
/// pill's button: the form is the open dialog that holds the focus, else the
/// page (a dialog's fields never count for the page). Every required field of
/// it that is empty says "Needed", their folds open, the first is focused,
/// and the answer is how many there are (save only at 0).
///
/// ```ignore
/// if reveal_required_all() > 0 { return; }
/// ```
pub fn reveal_required_all() -> usize {
    reveal(None)
}
