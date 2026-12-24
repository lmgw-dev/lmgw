//! Enter in a one-line field of a pane's form presses its Save, as a dialog's
//! Enter presses its default button.

use wasm_bindgen::JsCast;

/// Is this Enter one that saves: from a one-line text field (not a text
/// area, a select or a switch), with no modifier, not while an input method
/// composes, not inside an open pop or list, not inside a dialog (the dialog
/// has its own default), and not in a search box?
fn saves(ev: &web_sys::KeyboardEvent) -> Option<web_sys::HtmlInputElement> {
    if ev.key() != "Enter"
        || ev.default_prevented()
        || ev.is_composing()
        || ev.key_code() == 229
        || ev.repeat()
        || ev.shift_key()
        || ev.ctrl_key()
        || ev.alt_key()
        || ev.meta_key()
    {
        return None;
    }
    let input = ev
        .target()
        .and_then(|t| t.dyn_into::<web_sys::HtmlInputElement>().ok())?;
    let one_line = matches!(
        input.type_().as_str(),
        "text" | "number" | "email" | "url" | "password" | "tel" | ""
    );
    let elsewhere = matches!(
        input.closest(
            "[popover], [role=listbox], [role=menu], dialog, form, .msearch, [data-untracked]"
        ),
        Ok(Some(_))
    );
    (one_line && !elsewhere).then_some(input)
}

/// The enabled Save of the shown save pill nearest to `from`: the pill of the
/// closest ancestor that holds one (a pill stands beside its pane's
/// scroller, not inside it).
fn nearest_save(from: &web_sys::Element) -> Option<web_sys::HtmlElement> {
    let mut at = from.parent_element();
    while let Some(a) = at {
        if let Ok(Some(pill)) = a.query_selector(":scope > .save-toast") {
            return pill
                .matches(".show")
                .unwrap_or(false)
                .then(|| {
                    pill.query_selector(".btn.suggested:not([disabled]):not([aria-disabled=true])")
                        .ok()
                        .flatten()
                })
                .flatten()
                .and_then(|b| b.dyn_into::<web_sys::HtmlElement>().ok());
        }
        at = a.parent_element();
    }
    None
}

/// A keydown in a pane editor's field: on an Enter that saves, `commit` the
/// field's draft first (a spin field shows its value its own way), then
/// press the pill's Save if it can be pressed. With Save disabled nothing
/// more happens: the pill already says why. `true` when it was such an Enter.
pub(crate) fn on_key(
    ev: &web_sys::KeyboardEvent,
    commit: impl FnOnce(&web_sys::HtmlInputElement),
) -> bool {
    let Some(input) = saves(ev) else {
        return false;
    };
    if !has_pill_above(&input) {
        // No save pill around (a form with its own buttons): Enter is the
        // field's own.
        return false;
    }
    ev.prevent_default();
    commit(&input);
    // Looked up a frame later: the commit may change what Save can do (a
    // refused number disables it), and the pill draws that by then.
    leptos::prelude::request_animation_frame(move || {
        if let Some(b) = nearest_save(&input) {
            b.click();
        }
    });
    true
}

/// A field's keydown, for a field of the page's own markup in a pane with a
/// save pill: an Enter that saves (a one-line text field, no modifier, not
/// in a dialog, a pop, a list or a search box) presses the pill's Save a
/// frame later, while Save is enabled; `true` when it was such an Enter. The
/// kit's rows already do this; a field whose value is in the draft as typed
/// calls it as it is:
///
/// ```ignore
/// <input class="prow-entry" on:keydown=move |ev| { enter_saves(&ev); } …/>
/// ```
///
/// Without a save pill around Enter stays the field's own.
pub fn enter_saves(ev: &web_sys::KeyboardEvent) -> bool {
    on_key(ev, |_| {})
}

/// Is there a save pill (shown or not) for `from`'s pane?
fn has_pill_above(from: &web_sys::Element) -> bool {
    let mut at = from.parent_element();
    while let Some(a) = at {
        if matches!(a.query_selector(":scope > .save-toast"), Ok(Some(_))) {
            return true;
        }
        at = a.parent_element();
    }
    false
}
