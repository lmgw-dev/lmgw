//! Settings — the row every setting is drawn in: a preference row
//! (kit.css, "preference rows") with its title, a tag after it (a unit that
//! is no number's, "restart to apply", "stored"), the hint as its subtitle,
//! why the value is refused and what is off about it, and the control at
//! the row's end, or, `stack`, under the title across the row.
//!
//! [`SetField`] takes what the kit's `Field` takes, so the settings' own
//! field components (the voice, the speech style, the forge tokens, …) draw
//! as rows by naming it in `Field`'s place. The kit's rows hold no anchor,
//! search visibility or pinned lock, which every setting row has; these do.
//!
//! Like the kit's rows, a row puts its [`FieldCtx`] in context: the kit's
//! controls inside (a `Select`, a `ModelPicker`, a `NumberField`) are named
//! by the title and described by the hint and the error, and a field drawn
//! here takes the same through [`Named`].

use leptos::context::Provider;
use leptos::prelude::*;

use super::{bridge, Ctl, Def};
use crate::widgets::{use_field, FieldCtx, FormState, NumberField, Spin, Switch};

/// `hint` as a subtitle: its first letter upper case (the table writes
/// hints as fragments: "0 = unlimited", "per-model overrides win").
pub(super) fn sentence(hint: &str) -> String {
    let mut c = hint.chars();
    match c.next() {
        Some(f) if f.is_lowercase() => f.to_uppercase().chain(c).collect(),
        _ => hint.to_string(),
    }
}

/// A setting's row. `stack` puts the control under the title, across the
/// row; otherwise it sits at the row's end. `class` adds to the row's
/// (`combo`, `entry`); `on_click` makes the whole row act (a switch's).
#[component]
pub(super) fn SetField(
    #[prop(into)] label: TextProp,
    #[prop(optional, into)] hint: Option<TextProp>,
    /// After the title, dimmed: what the value is in, when no number's
    /// field says it, or that it applies at a restart.
    #[prop(optional, into)]
    unit: Option<TextProp>,
    /// The kit's `Field` spans its grid with it; a row is always the box's
    /// width, so it only stacks the control.
    #[prop(optional)]
    wide: bool,
    /// The control at the row's end rather than under the title.
    #[prop(optional)]
    inline: bool,
    #[prop(optional, into)] dirty: Option<Signal<bool>>,
    #[prop(optional, into)] error: Option<Signal<Option<String>>>,
    #[prop(optional, into)] warn: Option<Signal<Option<String>>>,
    #[prop(optional, into)] id: Option<String>,
    #[prop(optional, into)] hidden: Option<Signal<bool>>,
    /// After the subtitle's text, inside it (a link to where a value is set).
    #[prop(optional, into)]
    hint_extra: Option<ViewFn>,
    #[prop(optional)] class: &'static str,
    #[prop(optional)] on_click: Option<Callback<()>>,
    /// The setting's request key, as `data-field`: a refused save that names
    /// it points here (the save pill's message leads to the row).
    #[prop(optional)]
    field: Option<&'static str>,
    children: Children,
) -> impl IntoView {
    let stack = wide || !inline;
    let is_dirty = move || dirty.is_some_and(|d| d.get());
    let msg = move || error.and_then(|e| e.get());
    let ctx = FieldCtx::new(
        label.clone(),
        Signal::derive(move || error.is_some_and(|e| e.with(Option::is_some))),
    );
    let (title_id, hint_id, err_id) = (
        ctx.title_id.clone(),
        ctx.hint_id.clone(),
        ctx.err_id.clone(),
    );
    let note = move || warn.and_then(|w| w.get());
    let gone = move || hidden.is_some_and(|h| h.get());
    let row_class = if class.is_empty() {
        "prow set-row".to_string()
    } else {
        format!("prow set-row {class}")
    };
    let sub = move || {
        let t = hint
            .as_ref()
            .map(|h| sentence(&h.get()))
            .unwrap_or_default();
        (!t.is_empty() || hint_extra.is_some()).then(|| {
            view! {
                <span class="prow-sub" id=hint_id.clone()>
                    {t} {hint_extra.as_ref().map(|x| view! { " " {x.run()} })}
                </span>
            }
        })
    };
    view! {
        <div
            class=row_class
            class:stack=stack
            class:action=on_click.is_some()
            class:dirty=is_dirty
            class:invalid=move || msg().is_some()
            class:warned=move || msg().is_none() && note().is_some()
            id=id
            data-field=field
            hidden=gone
            on:click=move |_| {
                if let Some(c) = on_click {
                    c.run(());
                }
            }
        >
            <Provider value=ctx>
            <div class="prow-text">
                <span class="prow-line">
                    <span class="prow-title" id=title_id>{move || label.get()}</span>
                    {unit
                        .map(|u| {
                            move || {
                                let t = u.get();
                                (!t.is_empty())
                                    .then(|| view! { <span class="prow-tag">{t.to_string()}</span> })
                            }
                        })}
                </span>
                {sub}
                {move || {
                    msg().map(|m| view! { <span class="prow-err" id=err_id.clone() role="alert">{m}</span> })
                }}
                {move || note().map(|m| view! { <span class="prow-warn" role="note">{m}</span> })}
            </div>
            <div class="prow-end">{children()}</div>
            </Provider>
        </div>
    }
}

/// How a number setting reads, steps and shows: whole, or with the decimals
/// of a ratio or an amount of money; its bounds stop the arrow and page
/// keys (whether typed text is in them is the form's check, which the row
/// says).
pub(super) fn spin_of(ctl: Ctl) -> Spin {
    let digits = match ctl {
        Ctl::Float(..) | Ctl::Money => 2,
        _ => 0,
    };
    let (min, max) = match ctl {
        Ctl::Int(min) if min > i64::MIN => (Some(min as f64), None),
        Ctl::Float(lo, hi) => (Some(lo), Some(hi)),
        Ctl::IntRange(lo, hi) | Ctl::OptIntRange(lo, hi) => (Some(lo as f64), Some(hi as f64)),
        _ => (None, None),
    };
    Spin {
        digits,
        min,
        max,
        money: matches!(ctl, Ctl::Money),
        ..Spin::default()
    }
}

/// A form key's text as a signal of its own, kept in step both ways
/// (Discard or a rebase moves the field, typing moves the draft). The text
/// is the draft's as typed: a number that does not parse stays for the
/// form's checks.
fn bridge_text(form: FormState, key: &'static str) -> RwSignal<String> {
    let sig = RwSignal::new(untrack(|| form.text(key)));
    Effect::new(move |_| {
        let t = form.text(key);
        if sig.get_untracked() != t {
            sig.set(t);
        }
    });
    Effect::new(move |_| {
        let v = sig.get();
        if untrack(|| form.text(key)) != v {
            form.set_text(key, v);
        }
    });
    sig
}

/// A number setting's field: the kit's spin field without − and +, its
/// value the form's text. Typed text that is no number stays as typed, for
/// the form's checks to refuse (the row says why, Save waits).
pub(super) fn number_field(
    form: FormState,
    d: &'static Def,
    unit: impl Fn() -> String + Send + Sync + 'static,
    locked: Signal<bool>,
) -> impl IntoView {
    let k = d.key;
    view! {
        <NumberField
            value=bridge_text(form, k)
            spin=spin_of(d.ctl)
            placeholder=d.ph
            unit=unit
            error=Signal::derive(move || form.error(k))
            disabled=locked
            label=d.label
        />
    }
}

/// The ids that tie a field drawn here to its row (the kit's controls read
/// them themselves): its `id`, the title that names it and the hint and
/// error that describe it. Empty outside a row.
#[derive(Clone, Default)]
pub(in crate::pages::settings) struct Named {
    pub id: Option<String>,
    pub by: Option<String>,
    pub desc: Option<String>,
}

/// [`Named`] for the row this is drawn in. A row with two fields gives its
/// `id` to the first only (`id: None` on the other's copy).
pub(in crate::pages::settings) fn named() -> Named {
    use_field().map_or_else(Named::default, |f| Named {
        desc: Some(f.described_by()),
        by: Some(f.title_id.clone()),
        id: Some(f.id),
    })
}

/// A one-line text setting's field.
pub(super) fn entry_field(
    form: FormState,
    d: &'static Def,
    mono: bool,
    locked: Signal<bool>,
) -> impl IntoView {
    let k = d.key;
    let n = named();
    view! {
        <input
            class="prow-entry"
            class:mono=mono
            id=n.id
            spellcheck="false"
            aria-labelledby=n.by
            aria-describedby=n.desc
            placeholder=d.ph
            disabled=move || locked.get()
            prop:value=move || form.text(k)
            on:click=|ev| ev.stop_propagation()
            on:input=move |ev| form.set_text(k, event_target_value(&ev))
            on:keydown=move |ev| {
                crate::widgets::enter_saves(&ev);
            }
        />
    }
}

/// A box of several lines (one per line, `name = value` lines).
pub(super) fn lines_field(
    form: FormState,
    d: &'static Def,
    mono: bool,
    locked: Signal<bool>,
) -> impl IntoView {
    let k = d.key;
    // As many rows as there are lines, and one to type into.
    let rows = move || (form.text(k).lines().count() + 1).max(2).to_string();
    let n = named();
    view! {
        <textarea
            class="prow-area set-area"
            class:mono=mono
            rows=rows
            id=n.id
            spellcheck="false"
            aria-labelledby=n.by
            aria-describedby=n.desc
            placeholder=d.ph
            disabled=move || locked.get()
            prop:value=move || form.text(k)
            on:input=move |ev| form.set_text(k, event_target_value(&ev))
        ></textarea>
    }
}

/// A form flag as the kit switch's signal, kept in step both ways (Discard
/// or a rebase moves the switch, a flip moves the draft).
pub(in crate::pages::settings) fn bridge_flag(
    form: FormState,
    key: &'static str,
) -> RwSignal<bool> {
    let sig = RwSignal::new(form.flag(key));
    // The draft's flag as it is now, without tracking it: the effect that
    // writes a flip to the draft must run on the switch alone, or a Discard
    // re-runs it with the switch's old value and writes the flip back.
    let now = move || {
        form.draft.with_untracked(|d| {
            d.get(key)
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false)
        })
    };
    Effect::new(move |_| {
        let f = form.flag(key);
        if sig.get_untracked() != f {
            sig.set(f);
        }
    });
    Effect::new(move |_| {
        let v = sig.get();
        if now() != v {
            form.set_flag(key, v);
        }
    });
    sig
}

/// A switch setting's switch.
pub(super) fn switch_field(form: FormState, d: &'static Def, locked: Signal<bool>) -> AnyView {
    let value = bridge_flag(form, d.key);
    view! { <Switch value=value label=d.label disabled=locked/> }.into_any()
}

/// A choice's dropdown, flat until hovered (the row is a `combo`).
pub(super) fn choice_field(
    form: FormState,
    d: &'static Def,
    options: Signal<Vec<(String, String)>>,
    placeholder: Option<&'static str>,
    locked: Signal<bool>,
) -> AnyView {
    let value = bridge(form, d.key);
    match placeholder {
        Some(p) => view! { <crate::widgets::Select value=value options=options placeholder=p disabled=locked/> }
            .into_any(),
        None => {
            view! { <crate::widgets::Select value=value options=options disabled=locked/> }.into_any()
        }
    }
}
