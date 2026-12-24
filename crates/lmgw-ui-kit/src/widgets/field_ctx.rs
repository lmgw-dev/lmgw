//! What ties a field's label, hint and error to its control: [`FieldCtx`],
//! provided by [`super::Field`] and by every preference row with a control
//! ([`super::EntryRow`], [`super::TextRow`], [`super::NumberRow`],
//! [`super::SpinRow`], [`super::ComboRow`]), read by the kit's controls
//! inside ([`super::Select`], [`super::ModelPicker`], [`super::SpinButton`]).
//!
//! A text control takes `id` (so the Field's `<label for>` names it and a
//! click on the label focuses it) and `aria-describedby="<err> <hint>"`; a
//! dropdown is named "<label>: <value>" through `aria-labelledby`; every
//! control carries `aria-invalid` while the field shows an error. Page markup
//! that builds its own `<input>` inside a `Field` wires it the same way:
//!
//! ```ignore
//! <Field label="GGUF path" error=err>
//!     {move || {
//!         let f = use_field().expect("inside a Field");
//!         view! { <input class="input" id=f.id.clone() aria-describedby=f.described_by() /> }
//!     }}
//! </Field>
//! ```

use std::sync::atomic::{AtomicU64, Ordering};

use leptos::prelude::*;

static NEXT: AtomicU64 = AtomicU64::new(1);

/// A fresh id with `prefix`, unique for this page's life: ids are counted,
/// never made from a label (two fields may share one).
pub fn unique_id(prefix: &str) -> String {
    format!("{prefix}-{}", NEXT.fetch_add(1, Ordering::Relaxed))
}

/// One field's ids and state, in context for the controls inside it.
#[derive(Clone)]
pub struct FieldCtx {
    /// The control's own `id`: what `<label for>` points at.
    pub id: String,
    /// The title's (or label's) element: what names the control.
    pub title_id: String,
    /// The hint's (a row's subtitle) element.
    pub hint_id: String,
    /// The error line's element (there while an error shows).
    pub err_id: String,
    /// The field's label, for names that add to it ("Increase Context size").
    pub label: TextProp,
    /// An error shows: the control is `aria-invalid`.
    pub invalid: Signal<bool>,
}

impl FieldCtx {
    /// Fresh ids for a field called `label`; `invalid` is whether it shows an
    /// error now.
    pub fn new(label: TextProp, invalid: Signal<bool>) -> Self {
        let id = unique_id("fld");
        Self {
            title_id: format!("{id}-t"),
            hint_id: format!("{id}-h"),
            err_id: format!("{id}-e"),
            id,
            label,
            invalid,
        }
    }

    /// `aria-describedby` for the control: the error, then the hint. An id
    /// whose element is not there (no hint, no error now) is skipped by
    /// assistive technology.
    pub fn described_by(&self) -> String {
        format!("{} {}", self.err_id, self.hint_id)
    }

    /// `aria-invalid` for the control: `Some("true")` while an error shows.
    pub fn aria_invalid(&self) -> impl Fn() -> Option<&'static str> + Send + Sync + 'static {
        let invalid = self.invalid;
        move || invalid.get().then_some("true")
    }
}

/// The field this control renders in, if any.
///
/// ```ignore
/// let field = use_field();
/// let labelled = field.as_ref().map(|f| f.title_id.clone());
/// ```
pub fn use_field() -> Option<FieldCtx> {
    use_context::<FieldCtx>()
}
