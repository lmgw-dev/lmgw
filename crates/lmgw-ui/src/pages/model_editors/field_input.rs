//! The editors' own text controls inside the kit's [`Field`]: the field's
//! `<label for>` names them (and a click on it focuses them), and its error
//! and hint describe them ([`use_field`]).
//!
//! ```ignore
//! <Field label="Model id"><FieldInput value=model_id/></Field>
//! ```

use leptos::prelude::*;

use crate::widgets::use_field;

/// A one-line text input bound to `value`, in the mono face unless `plain`.
#[component]
pub(crate) fn FieldInput(
    value: RwSignal<String>,
    #[prop(optional, into)] placeholder: Option<Signal<String>>,
    /// The text face, for words rather than ids and paths.
    #[prop(optional)]
    plain: bool,
) -> impl IntoView {
    let f = use_field();
    let id = f.as_ref().map(|f| f.id.clone());
    let described = f.as_ref().map(|f| f.described_by());
    let invalid = f.as_ref().map(|f| f.aria_invalid());
    view! {
        <input
            class=if plain { "input" } else { "input mono" }
            id=id
            aria-describedby=described
            aria-invalid=move || invalid.as_ref().and_then(|i| i())
            placeholder=move || placeholder.map(|p| p.get()).unwrap_or_default()
            prop:value=move || value.get()
            on:input=move |ev| value.set(event_target_value(&ev))
        />
    }
}

/// A text area bound to `value`, in the mono face unless `plain`.
#[component]
pub(crate) fn FieldArea(
    value: RwSignal<String>,
    #[prop(optional, into)] placeholder: Option<Signal<String>>,
    #[prop(optional)] plain: bool,
) -> impl IntoView {
    let f = use_field();
    let id = f.as_ref().map(|f| f.id.clone());
    let described = f.as_ref().map(|f| f.described_by());
    let invalid = f.as_ref().map(|f| f.aria_invalid());
    view! {
        <textarea
            class=if plain { "input ta" } else { "input mono ta" }
            id=id
            aria-describedby=described
            aria-invalid=move || invalid.as_ref().and_then(|i| i())
            placeholder=move || placeholder.map(|p| p.get()).unwrap_or_default()
            prop:value=move || value.get()
            on:input=move |ev| value.set(event_target_value(&ev))
        ></textarea>
    }
}
