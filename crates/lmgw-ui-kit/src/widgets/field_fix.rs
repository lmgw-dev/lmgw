//! Pointing at the field a refused save was about.
//!
//! A row that names the request field it edits (`field="name"` on
//! [`super::EntryRow`] and the other rows, [`super::Field`]) carries it as
//! `data-field` and keeps a slot for the server's word on it. When a save is
//! refused about that field, the save pill's message is a button: a press
//! scrolls the row into view, says the message in the row's error slot (the
//! one "Needed" uses) with its control marked invalid until the control is
//! next typed into or changed, and moves the focus to the control. Whether the
//! message is a button follows the rows as they come and go; what the press
//! does is decided when it is pressed: a row in a closed fold has the fold
//! opened first, as "Needed" does, and a row that is still not shown (a
//! filter hides it) leaves the focus on the message.

use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};

use leptos::prelude::*;
use wasm_bindgen::JsCast;

static NEXT_KEY: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static SLOTS: RefCell<Vec<(u64, RwSignal<Option<String>>)>> = const { RefCell::new(Vec::new()) };
    // Bumped a frame after a named row mounts or goes: a message looks again
    // whether its row is there. Reference-counted, not owned by the first
    // row: it outlives every page.
    static ROWS: ArcRwSignal<u64> = ArcRwSignal::new(0);
}

fn rows_changed() {
    request_animation_frame(|| ROWS.with(|r| r.update(|n| *n = n.wrapping_add(1))));
}

/// A row's slot for the server's word on its field.
#[derive(Clone, Copy)]
pub(crate) struct Fix {
    /// `data-fix` of the row's element.
    pub key: u64,
    pub msg: RwSignal<Option<String>>,
}

impl Fix {
    /// The control was typed into or changed: the mark goes.
    pub fn clear(self) {
        if self.msg.with_untracked(Option::is_some) {
            self.msg.set(None);
        }
    }
}

/// The slot of a row that names its field, registered while it is mounted;
/// `None` for a row that names none.
pub(crate) fn register(field: Option<&'static str>) -> Option<Fix> {
    field?;
    let key = NEXT_KEY.fetch_add(1, Ordering::Relaxed);
    let msg = RwSignal::new(None);
    SLOTS.with(|s| s.borrow_mut().push((key, msg)));
    rows_changed();
    on_cleanup(move || {
        SLOTS.with(|s| s.borrow_mut().retain(|(k, _)| *k != key));
        rows_changed();
    });
    Some(Fix { key, msg })
}

/// The row's error with the server's word on it after the row's own.
pub(crate) fn with_fix(
    err: Option<Signal<Option<String>>>,
    fix: Option<Fix>,
) -> Option<Signal<Option<String>>> {
    match (err, fix) {
        (e, None) => e,
        (e, Some(f)) => Some(Signal::derive(move || {
            e.and_then(|e| e.get()).or_else(|| f.msg.get())
        })),
    }
}

fn slot(key: u64) -> Option<RwSignal<Option<String>>> {
    SLOTS.with(|s| s.borrow().iter().find(|(k, _)| *k == key).map(|(_, m)| *m))
}

/// The pane a save pill saves: the element it sits in (its parent), the
/// same pane its required fields are counted in.
pub(crate) fn pane_of(pill: &web_sys::Element) -> Option<web_sys::Element> {
    pill.parent_element()
}

/// The rows of `field` in `pane` (the document for `None`), shown or not.
fn rows_of(pane: Option<&web_sys::Element>, field: &str) -> Vec<web_sys::Element> {
    let sel = format!("[data-field=\"{}\"]", field.replace(['"', '\\'], ""));
    let list = match pane {
        Some(p) => p.query_selector_all(&sel).ok(),
        None => window()
            .document()
            .and_then(|d| d.query_selector_all(&sel).ok()),
    };
    let Some(list) = list else {
        return Vec::new();
    };
    (0..list.length())
        .filter_map(|i| list.get(i))
        .filter_map(|n| n.dyn_into::<web_sys::Element>().ok())
        .collect()
}

/// The row of `field` in `pane` to point at: the one on screen, else the
/// first (in a closed fold, behind a filter).
fn row_of(pane: Option<&web_sys::Element>, field: &str) -> Option<web_sys::Element> {
    let rows = rows_of(pane, field);
    rows.iter().find(|r| rendered(r)).or(rows.first()).cloned()
}

fn rendered(el: &web_sys::Element) -> bool {
    let r = el.get_bounding_client_rect();
    r.width() > 0.0 || r.height() > 0.0
}

/// Point at `row`: `msg` in its error slot, the row scrolled to the middle of
/// its pane and its control focused. The slot's key, for clearing it later.
pub(crate) fn point_at(row: &web_sys::Element, msg: &str) -> Option<u64> {
    let key = row
        .get_attribute("data-fix")
        .and_then(|k| k.parse::<u64>().ok());
    if let Some(m) = key.and_then(slot) {
        m.set(Some(msg.to_string()));
    }
    reveal(row);
    let control = row
        .query_selector(
            "input:not([type=hidden]), textarea, select, button:not([tabindex='-1']), [tabindex='0']",
        )
        .ok()
        .flatten()
        .and_then(|c| c.dyn_into::<web_sys::HtmlElement>().ok());
    match control {
        Some(c) => super::focus::focus_el(&c),
        None => {
            if let Some(h) = row.dyn_ref::<web_sys::HtmlElement>() {
                super::focus::focus_el(h);
            }
        }
    }
    key
}

/// Point at the row of `field` in `pane` at once (a dialog's refusal): the
/// folds around it opened, then a frame later, once it shows, the message
/// in its slot, the row scrolled to and its control focused, and `marked`
/// given the slot's key. A row that is not in the pane, or still not shown
/// (a filter hides it), moves nothing.
pub(crate) fn point_in(
    pane: &web_sys::Element,
    field: &str,
    msg: &str,
    marked: impl FnOnce(Option<u64>) + 'static,
) {
    let Some(row) = row_of(Some(pane), field) else {
        return;
    };
    super::required::unfold(&row);
    let (pane, field, msg) = (pane.clone(), field.to_string(), msg.to_string());
    request_animation_frame(move || {
        if let Some(row) = row_of(Some(&pane), &field).filter(rendered) {
            marked(point_at(&row, &msg));
        }
    });
}

/// Take the mark of slot `key` away (the save it answered went through).
pub(crate) fn clear(key: u64) {
    if let Some(m) = slot(key) {
        if m.with_untracked(Option::is_some) {
            m.set(None);
        }
    }
}

/// Focus the first control marked invalid in `pane` (the document for
/// `None`) that is on screen, scrolled into view; `false` when there is none.
pub(crate) fn focus_first_invalid(pane: Option<&web_sys::Element>) -> bool {
    let sel = "[aria-invalid=\"true\"]";
    let list = match pane {
        Some(p) => p.query_selector_all(sel).ok(),
        None => window()
            .document()
            .and_then(|d| d.query_selector_all(sel).ok()),
    };
    let Some(list) = list else { return false };
    let first = (0..list.length())
        .filter_map(|i| list.get(i))
        .filter_map(|n| n.dyn_into::<web_sys::HtmlElement>().ok())
        .find(|e| rendered(e) && !super::focus::in_closed_dialog(e));
    match first {
        Some(c) => {
            reveal(&c);
            super::focus::focus_el(&c);
            true
        }
        None => false,
    }
}

/// Scroll `el` to the middle of what scrolls it.
fn reveal(el: &web_sys::Element) {
    let opts = web_sys::ScrollIntoViewOptions::new();
    opts.set_block(web_sys::ScrollLogicalPosition::Center);
    el.scroll_into_view_with_scroll_into_view_options(&opts);
}

/// A save pill's or bar's "Not saved: <why>": a button that points at the row
/// while `field` names one in the pill's pane (the element `root` sits in),
/// shown or folded away, else the words alone, as `class`. A press opens the
/// folds around the row and points at it once it shows; a row that still does
/// not show keeps the focus on the message. The row's mark goes again once
/// the error does (a later save went through).
#[component]
pub(crate) fn SaveErr(
    root: NodeRef<leptos::html::Div>,
    #[prop(into)] error: Signal<Option<String>>,
    field: Option<Signal<Option<String>>>,
    class: &'static str,
) -> impl IntoView {
    let marked = StoredValue::new(None::<u64>);
    Effect::new(move |_| {
        if error.with(Option::is_none) {
            if let Some(k) = marked.get_value() {
                marked.set_value(None);
                clear(k);
            }
        }
    });
    let pane = move || root.get().and_then(|r| pane_of(&r));
    // The field the message leads to while its row is in the pane; looked at
    // again whenever a named row mounts or goes.
    let target = Memo::new(move |_| {
        ROWS.with(|r| r.track());
        let f = field.and_then(|f| f.get())?;
        error.with(Option::is_some).then_some(())?;
        (!rows_of(pane().as_ref(), &f).is_empty()).then_some(f)
    });
    move || {
        let e = error.get()?;
        let text = format!("Not saved: {e}");
        let tip = text.clone();
        Some(match target.get() {
            Some(f) => view! {
                <button
                    type="button"
                    class=format!("{class} save-link")
                    title=tip
                    on:click=move |ev| {
                        let me = ev
                            .current_target()
                            .and_then(|t| t.dyn_into::<web_sys::HtmlElement>().ok());
                        let p = root.get_untracked().and_then(|r| pane_of(&r));
                        if let Some(row) = row_of(p.as_ref(), &f) {
                            super::required::unfold(&row);
                        }
                        let (f, e) = (f.clone(), e.clone());
                        // A frame later, once an opened fold shows its rows.
                        request_animation_frame(move || {
                            // The pill may have gone within the frame.
                            let Some(root) = root.try_get_untracked() else {
                                return;
                            };
                            let p = root.and_then(|r| pane_of(&r));
                            match row_of(p.as_ref(), &f).filter(rendered) {
                                Some(row) => {
                                    if let Some(k) = marked.try_get_value().flatten() {
                                        clear(k);
                                    }
                                    marked.set_value(point_at(&row, &e));
                                }
                                None => {
                                    if let Some(me) = me.filter(|m| m.is_connected()) {
                                        super::focus::focus_el(&me);
                                    }
                                }
                            }
                        });
                    }
                >
                    {text}
                </button>
            }
            .into_any(),
            None => view! { <span class=class title=e.clone()>{text}</span> }.into_any(),
        })
    }
}

/// A press on "N fields to fix": `on_fix` when the page gives one (it knows
/// where its fields are), else the first control marked invalid in the
/// pill's pane, scrolled into view and focused.
pub(crate) fn fix_press(root: NodeRef<leptos::html::Div>, on_fix: Option<Callback<()>>) {
    match on_fix {
        Some(f) => f.run(()),
        None => {
            let p = root.get_untracked().and_then(|r| pane_of(&r));
            focus_first_invalid(p.as_ref());
        }
    }
}
