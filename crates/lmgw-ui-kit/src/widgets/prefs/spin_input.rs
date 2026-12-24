//! The one spin field both number controls are drawn with: [`super::SpinButton`]
//! (a number that always has a value) and [`NumberField`] (a number that may
//! be blank, as text, inside [`super::NumberRow`] or on its own).
//!
//! It is a `spinbutton`: `aria-valuenow` while the text reads as a number,
//! `aria-valuemin`/`-valuemax` from the spin's bounds and `aria-valuetext`
//! with the unit; ↑/↓ step once, PgUp/PgDn ten times, both stopping at the
//! bounds; − and + (when shown) are no Tab stops of their own and are named
//! "Decrease <title>" and "Increase <title>". The field is a text input, so
//! the mouse wheel never changes it. Inside a row or a [`super::super::Field`]
//! it is named by the title and described by the hint and the error;
//! elsewhere by its `label`.

use leptos::html;
use leptos::prelude::*;

use super::super::field_ctx::use_field;
use super::super::icon::{Ico, Icon};
use super::{number_shown, number_stepped_by, number_typed, Spin};

/// What a spin field is made of; the control that draws it owns the value.
pub(crate) struct SpinParts {
    pub spin: Spin,
    pub field_el: NodeRef<html::Input>,
    /// The text the field starts with.
    pub start: String,
    /// The value as a number, while the text reads as one.
    pub now: Signal<Option<f64>>,
    /// The value as a screen reader says it (with the unit).
    pub value_text: Signal<String>,
    pub invalid: Signal<bool>,
    /// The field's tooltip (why the text is not a value).
    pub tip: Signal<Option<String>>,
    pub disabled: Signal<bool>,
    pub placeholder: Option<TextProp>,
    pub unit: Option<TextProp>,
    /// − and + beside the field.
    pub buttons: bool,
    pub at_min: Signal<bool>,
    pub at_max: Signal<bool>,
    /// Step by this many steps (±1 for the arrows and the buttons, ±10 for
    /// the page keys); the control stops at the bounds.
    pub step: Callback<i64>,
    pub on_input: Callback<String>,
    pub on_change: Callback<String>,
    /// The field's name where no row or Field is around it.
    pub label: Option<TextProp>,
}

/// The steps a key asks for: ↑/↓ one, PgUp/PgDn ten; `None` for any other
/// key or a key with a modifier.
fn key_steps(ev: &web_sys::KeyboardEvent) -> Option<i64> {
    if ev.alt_key() || ev.ctrl_key() || ev.meta_key() {
        return None;
    }
    match ev.key().as_str() {
        "ArrowUp" => Some(1),
        "ArrowDown" => Some(-1),
        "PageUp" => Some(10),
        "PageDown" => Some(-10),
        _ => None,
    }
}

/// Draw the spin field.
pub(crate) fn spin_input(p: SpinParts) -> impl IntoView {
    let field = use_field();
    let SpinParts {
        spin,
        field_el,
        start,
        now,
        value_text,
        invalid,
        tip,
        disabled,
        placeholder,
        unit,
        buttons,
        at_min,
        at_max,
        step,
        on_input,
        on_change,
        label,
    } = p;
    let name = |verb: &'static str| {
        let named = field
            .as_ref()
            .map(|f| f.label.clone())
            .or_else(|| label.clone());
        move || match &named {
            Some(l) => format!("{verb} {}", l.get()),
            None => verb.to_string(),
        }
    };
    let (less_name, more_name) = (name("Decrease"), name("Increase"));
    let (id, labelled_by, described) = match &field {
        Some(f) => (
            Some(f.id.clone()),
            Some(f.title_id.clone()),
            Some(f.described_by()),
        ),
        None => (None, None, None),
    };
    let own_label = if field.is_none() { label } else { None };
    let field_invalid = field.as_ref().map(|f| f.invalid);
    view! {
        <div class="spin" on:click=|ev| ev.stop_propagation()>
            <input
                class="spin-field"
                class:invalid=move || invalid.get()
                node_ref=field_el
                id=id
                role="spinbutton"
                inputmode="decimal"
                spellcheck="false"
                aria-labelledby=labelled_by
                aria-label=move || own_label.as_ref().map(|l| l.get().to_string())
                aria-describedby=described
                aria-valuenow=move || now.get().map(|v| v.to_string())
                aria-valuemin=spin.min.map(|m| m.to_string())
                aria-valuemax=spin.max.map(|m| m.to_string())
                aria-valuetext=move || value_text.get()
                // Its own refusal, or its row's (a refused save about it).
                aria-invalid=move || {
                    (invalid.get() || field_invalid.is_some_and(|i| i.get())).then_some("true")
                }
                title=move || tip.get()
                placeholder=move || placeholder.as_ref().map(|p| p.get().to_string())
                disabled=move || disabled.get()
                prop:value=start
                on:keydown=move |ev| {
                    // Enter: the typed text is judged as a blur would, then
                    // the pane's form is saved.
                    if super::super::enter_saves::on_key(&ev, |f| on_change.run(f.value())) {
                        return;
                    }
                    let Some(n) = key_steps(&ev) else { return };
                    if disabled.get_untracked() {
                        return;
                    }
                    ev.prevent_default();
                    step.run(n);
                }
                on:input=move |ev| on_input.run(event_target_value(&ev))
                on:change=move |ev| on_change.run(event_target_value(&ev))
            />
            {unit.map(|u| view! { <span class="spin-unit">{move || u.get()}</span> })}
            {buttons
                .then(|| {
                    view! {
                        <button
                            type="button"
                            class="spin-btn"
                            title="Less"
                            tabindex="-1"
                            aria-label=less_name
                            disabled=move || disabled.get() || at_min.get()
                            on:click=move |_| step.run(-1)
                        >
                            <Icon ico=Ico::Minus/>
                        </button>
                        <button
                            type="button"
                            class="spin-btn"
                            title="More"
                            tabindex="-1"
                            aria-label=more_name
                            disabled=move || disabled.get() || at_max.get()
                            on:click=move |_| step.run(1)
                        >
                            <Icon ico=Ico::Plus/>
                        </button>
                    }
                })}
        </div>
    }
}

/// A number field that may be left blank, its value the text: blank (unset;
/// the placeholder says what that means, "default"), a number, or what was
/// typed and does not read as one, which stays for the caller's `error`.
///
/// What is typed lands in `value` as it is typed (blank, a number, or text
/// that is no number, for the caller's `error`), so a page's unsaved count
/// and its errors follow the typing; nothing typed is clamped, saved or
/// reformatted while the field has it (the caret stays where it is), and it
/// shows a number grouped ("16 384") once it is left. The spin's bounds stop ↑/↓,
/// PgUp/PgDn and − / +, and are said to assistive technology; whether typed
/// text is in them is the caller's check ([`number_error`] words it the
/// field's way). A value set from elsewhere (Discard, a reload) replaces the
/// text.
///
/// [`super::NumberRow`] is this in a row. On its own it needs a `label`:
///
/// ```ignore
/// <NumberField value=text spin=spin unit="MiB" label="Max request body" error=err/>
/// ```
#[component]
pub fn NumberField(
    value: RwSignal<String>,
    /// How it reads, steps and is bounded; `digits > 0` is a decimal field.
    #[prop(optional)]
    spin: Spin,
    #[prop(optional, into)] placeholder: Option<TextProp>,
    /// After the field, dimmed ("tokens", "s").
    #[prop(optional, into)]
    unit: Option<TextProp>,
    /// − and + beside the field.
    #[prop(optional)]
    buttons: bool,
    /// Why the text is not a value; the field is marked invalid while set,
    /// and on its own (no row or Field around it) says it as its tooltip.
    #[prop(optional, into)]
    error: Option<Signal<Option<String>>>,
    #[prop(into, default = Signal::derive(|| false))] disabled: Signal<bool>,
    /// The field's accessible name where no row or Field is around it.
    #[prop(optional, into)]
    label: Option<TextProp>,
) -> impl IntoView {
    number_field(NumberParts {
        value,
        spin,
        placeholder,
        unit,
        buttons,
        error,
        disabled,
        label,
    })
}

/// [`NumberField`]'s props, for a row that hands its own optional ones on.
pub(crate) struct NumberParts {
    pub value: RwSignal<String>,
    pub spin: Spin,
    pub placeholder: Option<TextProp>,
    pub unit: Option<TextProp>,
    pub buttons: bool,
    pub error: Option<Signal<Option<String>>>,
    pub disabled: Signal<bool>,
    pub label: Option<TextProp>,
}

/// [`NumberField`] drawn from its parts.
pub(crate) fn number_field(p: NumberParts) -> impl IntoView {
    let NumberParts {
        value,
        spin,
        placeholder,
        unit,
        buttons,
        error,
        disabled,
        label,
    } = p;
    let bad = Signal::derive(move || error.is_some_and(|e| e.with(Option::is_some)));
    // What the typing put in `value`: the field keeps the typed text for it
    // rather than showing it regrouped under the caret.
    let typed = StoredValue::new(None::<String>);
    let field_el: NodeRef<html::Input> = NodeRef::new();
    Effect::new(move |_| {
        let v = value.get();
        if typed.with_value(|t| t.as_deref() == Some(v.as_str())) {
            return;
        }
        typed.set_value(None);
        if let Some(f) = field_el.get_untracked() {
            f.set_value(&number_shown(&spin, &v));
        }
    });
    let number = move |t: &str| -> Option<f64> {
        let t = t.trim();
        if t.is_empty() {
            return None;
        }
        if spin.digits == 0 {
            spin.read_whole(t).ok().map(|n| n as f64)
        } else {
            spin.read(t).ok()
        }
    };
    let now = Signal::derive(move || value.with(|v| number(v)));
    let ph = placeholder.clone();
    let unit_text = unit.clone();
    let value_text = Signal::derive(move || {
        let v = value.get();
        if v.trim().is_empty() {
            return ph.as_ref().map(|p| p.get().to_string()).unwrap_or_default();
        }
        let shown = number_shown(&spin, &v);
        match unit_text.as_ref().map(|u| u.get().to_string()) {
            Some(u) if !u.is_empty() => format!("{shown} {u}"),
            _ => shown,
        }
    });
    let at_min =
        Signal::derive(move || spin.min.is_some_and(|m| now.get().is_some_and(|v| v <= m)));
    let at_max =
        Signal::derive(move || spin.max.is_some_and(|m| now.get().is_some_and(|v| v >= m)));
    let step = Callback::new(move |n: i64| {
        if let Some(v) = value.with_untracked(|t| number_stepped_by(&spin, t, n)) {
            typed.set_value(None);
            value.set(v);
        }
    });
    let on_input = Callback::new(move |text: String| {
        // What is typed counts at once, also text that is no number: the
        // value is never older than the field (a key's save while the caret
        // is still in it sends what it shows, or waits for the error).
        let t = number_typed(&spin, &text);
        if t != value.get_untracked() {
            typed.set_value(Some(t.clone()));
            value.set(t);
        }
    });
    let on_change = Callback::new(move |text: String| {
        let t = number_typed(&spin, &text);
        typed.set_value(None);
        if t == value.get_untracked() {
            // The same value typed another way: shown again.
            value.update(|_| {});
        } else {
            value.set(t);
        }
    });
    let start = number_shown(&spin, &value.get_untracked());
    // A row or a Field says the error in its slot; on its own the field
    // says it as its tooltip.
    let alone = use_field().is_none();
    let tip = Signal::derive(move || error.filter(|_| alone).and_then(|e| e.get()));
    spin_input(SpinParts {
        spin,
        field_el,
        start,
        now,
        value_text,
        invalid: bad,
        tip,
        disabled,
        placeholder,
        unit,
        buttons,
        at_min,
        at_max,
        step,
        on_input,
        on_change,
        label,
    })
}

/// Why a [`NumberField`]'s text is not a value of `spin`, in the field's
/// words ("at most 1 024", "“1e4” is not a number"); `None` for a blank or a
/// number within the bounds. A caller's `error` for a bounded field.
pub fn number_error(spin: &Spin, text: &str) -> Option<String> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    let checked = if spin.digits == 0 {
        spin.read_whole(t)
            .map(|n| n as f64)
            .and_then(|v| spin.bounded(v))
    } else {
        spin.check(t)
    };
    checked.err().map(|e| spin.describe(t, e))
}
