//! Rows that hold typed text: [`EntryRow`] (one line, libadwaita's entry
//! row), [`TextRow`] (several lines under the title) and [`NumberRow`], a
//! number that may also be left blank — "unset, the program's own default",
//! which a [`super::SpinRow`] cannot say.
//!
//! All three keep their value as text, the form's own currency: what is
//! typed and not (yet) valid stays as typed, and the caller's `error` says
//! why under the title. Rules: kit.css, "preference rows".

use leptos::context::Provider;
use leptos::prelude::*;

use super::super::field_fix;
use super::super::required::{self, Required};
use super::spin_input::{number_field, NumberParts};
use super::{is_on, row_field, RowText, Spin};

/// A text row's `required` part: registered while `required`, with its
/// emptiness following `value`; `None` otherwise.
fn required_of(required: bool, value: RwSignal<String>) -> Option<Required> {
    if !required {
        return None;
    }
    let r = required::register(value.with_untracked(|v| v.trim().is_empty()));
    Effect::new(move |_| {
        let empty = value.with(|v| v.trim().is_empty());
        if r.empty.get_untracked() != empty {
            r.empty.set(empty);
        }
    });
    Some(r)
}

/// The caller's error, else "Needed" for a required row that is empty.
fn row_error(
    error: Option<Signal<Option<String>>>,
    req: Option<Required>,
) -> Signal<Option<String>> {
    Signal::derive(move || {
        error
            .and_then(|e| e.get())
            .or_else(|| req.and_then(Required::message))
    })
}

/// A title and a one-line text field at the row's end (or, `wide`, under
/// the title across the row: a path, a command). `children` sit after the
/// field (a Browse button).
#[component]
pub fn EntryRow(
    #[prop(into)] title: TextProp,
    #[prop(optional, into)] sub: Option<TextProp>,
    value: RwSignal<String>,
    #[prop(optional, into)] placeholder: Option<TextProp>,
    /// In the monospace face: an id, a path, a flag.
    #[prop(optional)]
    mono: bool,
    /// The field under the title, as wide as the row.
    #[prop(optional)]
    wide: bool,
    #[prop(optional, into)] dirty: Option<Signal<bool>>,
    #[prop(optional, into)] error: Option<Signal<Option<String>>>,
    /// Greyed out, and the field is out of the Tab order: a value nothing
    /// would read for this row.
    #[prop(into, default = Signal::derive(|| false))]
    disabled: Signal<bool>,
    /// The request field it sets, after the title.
    #[prop(optional)]
    wire: Option<&'static str>,
    /// The field's accessible name when the title alone is not specific
    /// enough ("Device name" under "Name").
    #[prop(optional, into)]
    aria_label: Option<TextProp>,
    /// Empty is not a value: once left (or when a Save is tried) the row
    /// says "Needed", and its pane's save pill counts it as a field to fix.
    #[prop(optional)]
    required: bool,
    /// The request field it edits, as `data-field`: a refused save about it
    /// points here ([`super::SaveToast`]'s `error_field`).
    #[prop(optional)]
    field: Option<&'static str>,
    #[prop(optional)] children: Option<Children>,
) -> impl IntoView {
    let req = required_of(required, value);
    let fix = field_fix::register(field);
    let error = row_error(field_fix::with_fix(error, fix), req);
    let bad = move || error.with(Option::is_some);
    let label = aria_label.unwrap_or_else(|| title.clone());
    let ctx = row_field(&title, Some(error));
    let (id, described) = (ctx.id.clone(), ctx.described_by());
    view! {
        <div
            class="prow entry"
            class:stack=wide
            class:dirty=move || is_on(dirty)
            class:invalid=bad
            class:off=move || disabled.get()
            data-req=req.map(|r| r.key.to_string())
            data-field=field
            data-fix=fix.map(|f| f.key.to_string())
            on:input=move |_| fix.map_or((), field_fix::Fix::clear)
        >
            <Provider value=ctx>
                <RowText title=title sub=sub err=error wire=wire/>
                <div class="prow-end">
                    <input
                        class="prow-entry"
                        class:mono=mono
                        id=id
                        spellcheck="false"
                        aria-label=move || label.get().to_string()
                        aria-describedby=described
                        aria-invalid=move || bad().then_some("true")
                        aria-required=required.then_some("true")
                        placeholder=move || placeholder.as_ref().map(|p| p.get().to_string())
                        disabled=move || disabled.get()
                        prop:value=move || value.get()
                        on:input=move |ev| value.set(event_target_value(&ev))
                        on:keydown=move |ev| {
                            // Enter saves the pane's form; the value is in already.
                            super::super::enter_saves::on_key(&ev, |_| {});
                        }
                        on:blur=move |_| {
                            if let Some(r) = req {
                                r.left();
                            }
                        }
                    />
                    {children.map(|c| c())}
                </div>
            </Provider>
        </div>
    }
}

/// A title and a text box of several lines under it ("one argument per
/// line", a JSON object).
#[component]
pub fn TextRow(
    #[prop(into)] title: TextProp,
    #[prop(optional, into)] sub: Option<TextProp>,
    value: RwSignal<String>,
    #[prop(optional, into)] placeholder: Option<TextProp>,
    #[prop(optional, into)] dirty: Option<Signal<bool>>,
    #[prop(optional, into)] error: Option<Signal<Option<String>>>,
    /// Rendered after the subtitle (a link to where an inherited value is set).
    #[prop(optional, into)]
    extra: Option<ViewFn>,
    /// The request field it sets, after the title.
    #[prop(optional)]
    wire: Option<&'static str>,
    /// In the monospace face: code, JSON, a template, arguments one per line.
    /// Prose (a prompt, a sentence) is in the text face.
    #[prop(optional)]
    mono: bool,
    /// Rendered under the text box (notes about what is in it).
    #[prop(optional, into)]
    after: Option<ViewFn>,
    /// The box's height in lines; unset, the box has its stylesheet's height.
    #[prop(optional, into)]
    rows: Option<Signal<u32>>,
    /// Empty is not a value: "Needed" once left, as [`EntryRow`]'s.
    #[prop(optional)]
    required: bool,
    /// The request field it edits, as `data-field` ([`EntryRow`]'s).
    #[prop(optional)]
    field: Option<&'static str>,
) -> impl IntoView {
    let req = required_of(required, value);
    let fix = field_fix::register(field);
    let error = row_error(field_fix::with_fix(error, fix), req);
    let bad = move || error.with(Option::is_some);
    let label = title.clone();
    let ctx = row_field(&title, Some(error));
    let (id, described) = (ctx.id.clone(), ctx.described_by());
    view! {
        <div
            class="prow entry stack"
            class:dirty=move || is_on(dirty)
            class:invalid=bad
            data-req=req.map(|r| r.key.to_string())
            data-field=field
            data-fix=fix.map(|f| f.key.to_string())
            on:input=move |_| fix.map_or((), field_fix::Fix::clear)
        >
            <Provider value=ctx>
                <RowText title=title sub=sub err=error wire=wire/>
                {extra.map(|x| view! { <div class="prow-extra">{x.run()}</div> })}
                <textarea
                    class="prow-area"
                    class:mono=mono
                    id=id
                    spellcheck="false"
                    rows=move || rows.map(|r| r.get().to_string())
                    aria-label=move || label.get().to_string()
                    aria-describedby=described
                    aria-invalid=move || bad().then_some("true")
                    aria-required=required.then_some("true")
                    placeholder=move || placeholder.as_ref().map(|p| p.get().to_string())
                    prop:value=move || value.get()
                    on:input=move |ev| value.set(event_target_value(&ev))
                    on:blur=move |_| {
                        if let Some(r) = req {
                            r.left();
                        }
                    }
                ></textarea>
                {after.map(|x| view! { <div class="prow-extra prow-after">{x.run()}</div> })}
            </Provider>
        </div>
    }
}

/// What a [`NumberRow`] shows for `text`: a whole number grouped the
/// spin's way, an amount of money with its decimals ("7.00", as the app
/// writes money), anything else as it is (a decimal as stored, typed text
/// that is not a number yet).
pub fn number_shown(spin: &Spin, text: &str) -> String {
    let t = text.trim();
    if spin.money && !t.is_empty() {
        if let Ok(v) = spin.read(t) {
            return spin.show(v);
        }
    }
    match t.parse::<i64>() {
        Ok(n) if spin.digits == 0 => spin.show_whole(n),
        _ => t.to_string(),
    }
}

/// `v` as a [`NumberRow`] stores it: a whole number without marks, a
/// decimal to the spin's digits at most, without trailing zeros.
pub fn number_text(spin: &Spin, v: f64) -> String {
    if spin.digits == 0 {
        return format!("{}", v.round() as i64);
    }
    let s = format!("{v:.*}", spin.digits);
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" {
        "0".to_string()
    } else {
        s.to_string()
    }
}

/// What a [`NumberRow`] stores for typed `text`: blank stays blank (unset),
/// a number the spin reads is stored plainly ("131,072" → "131072"), and
/// anything else is kept as typed for the caller's error to name.
pub fn number_typed(spin: &Spin, text: &str) -> String {
    let t = text.trim();
    if t.is_empty() {
        return String::new();
    }
    if spin.digits == 0 {
        // Read as an i64, not an f64: every digit stays, past 2^53 too.
        return spin
            .read_whole(t)
            .map_or_else(|_| t.to_string(), |n| n.to_string());
    }
    match spin.read(t) {
        // A decimal keeps every digit that was typed: the spin's digits
        // only round what − and + make.
        Ok(v) => {
            let s = v.to_string();
            if s == "-0" {
                "0".to_string()
            } else {
                s
            }
        }
        Err(_) => t.to_string(),
    }
}

/// What a [`NumberRow`]'s − (`up` false) or + makes of `text`: one step
/// of [`number_stepped_by`].
pub fn number_stepped(spin: &Spin, text: &str, up: bool) -> Option<String> {
    number_stepped_by(spin, text, if up { 1 } else { -1 })
}

/// What `steps` steps (negative is down) make of a [`NumberRow`]'s `text`:
/// blank counts as 0, a whole number steps exactly (an `i64`, never through
/// an `f64`), the result stops at the spin's bounds, and text that is not a
/// number, or a step past the `i64` range, does nothing (`None`).
pub fn number_stepped_by(spin: &Spin, text: &str, steps: i64) -> Option<String> {
    let t = text.trim();
    if spin.digits == 0 {
        let base = if t.is_empty() {
            0
        } else {
            spin.read_whole(t).ok()?
        };
        let step = (spin.step.round() as i64).max(1);
        let mut n = base.checked_add(step.checked_mul(steps)?)?;
        if let Some(m) = spin.min.map(|m| m.ceil() as i64) {
            n = n.max(m);
        }
        if let Some(m) = spin.max.map(|m| m.floor() as i64) {
            n = n.min(m);
        }
        return Some(n.to_string());
    }
    let base = if t.is_empty() {
        0.0
    } else {
        spin.read(t).ok()?
    };
    Some(number_text(
        spin,
        spin.clamp(base + steps as f64 * spin.step),
    ))
}

/// A row with a [`super::NumberField`]: a number that may be left blank (the
/// placeholder says what blank means: "llama.cpp default"), with − and +
/// when `buttons`. The value is text: blank, a number, or what was typed and
/// does not read as one, which stays for the caller's `error`. The spin's
/// bounds stop the keys and the buttons; the caller checks typed text
/// against them ([`super::number_error`]). It is a `spinbutton` named by the
/// title: ↑/↓, PgUp/PgDn, − and + out of the Tab order, what is typed
/// counted as it is typed and a number shown grouped once left
/// ([`super::NumberField`]).
#[component]
pub fn NumberRow(
    #[prop(into)] title: TextProp,
    #[prop(optional, into)] sub: Option<TextProp>,
    value: RwSignal<String>,
    /// How it reads, steps and is bounded; `digits > 0` is a decimal field.
    #[prop(optional)]
    spin: Spin,
    #[prop(optional, into)] placeholder: Option<TextProp>,
    #[prop(optional, into)] unit: Option<TextProp>,
    /// − and + beside the field.
    #[prop(optional)]
    buttons: bool,
    #[prop(optional, into)] dirty: Option<Signal<bool>>,
    #[prop(optional, into)] error: Option<Signal<Option<String>>>,
    /// The request field it sets, after the title.
    #[prop(optional)]
    wire: Option<&'static str>,
    /// The request field it edits, as `data-field` ([`EntryRow`]'s).
    #[prop(optional)]
    field: Option<&'static str>,
) -> impl IntoView {
    let fix = field_fix::register(field);
    let error = field_fix::with_fix(error, fix);
    let bad = move || error.is_some_and(|e| e.with(Option::is_some));
    let ctx = row_field(&title, error);
    let err = error.unwrap_or_else(|| Signal::stored(None));
    view! {
        <div
            class="prow"
            class:dirty=move || is_on(dirty)
            class:invalid=bad
            data-field=field
            data-fix=fix.map(|f| f.key.to_string())
            on:input=move |_| fix.map_or((), field_fix::Fix::clear)
        >
            <Provider value=ctx>
                <RowText title=title sub=sub err=err wire=wire/>
                {number_field(NumberParts {
                    value,
                    spin,
                    placeholder,
                    unit,
                    buttons,
                    error: Some(err),
                    disabled: Signal::derive(|| false),
                    label: None,
                })}
            </Provider>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::super::number_error;
    use super::*;

    const WHOLE: Spin = Spin {
        step: 1.0,
        min: None,
        max: None,
        digits: 0,
        money: false,
    };
    const DEC: Spin = Spin {
        step: 0.05,
        min: None,
        max: None,
        digits: 2,
        money: false,
    };

    #[test]
    fn a_number_row_stores_what_was_typed_plainly() {
        assert_eq!(number_typed(&WHOLE, "131,072"), "131072");
        assert_eq!(number_typed(&WHOLE, "131\u{2009}072"), "131072");
        assert_eq!(number_typed(&WHOLE, "  "), "");
        assert_eq!(number_typed(&WHOLE, "-1"), "-1");
        // Not a number, or not whole: kept for the caller's error.
        assert_eq!(number_typed(&WHOLE, "auto"), "auto");
        assert_eq!(number_typed(&WHOLE, "0.5"), "0.5");
        assert_eq!(number_typed(&DEC, "0,15"), "0.15");
        assert_eq!(number_typed(&DEC, "0.125"), "0.125");
        assert_eq!(number_typed(&DEC, "1"), "1");
    }

    #[test]
    fn a_number_row_shows_whole_numbers_grouped() {
        assert_eq!(number_shown(&WHOLE, "131072"), "131\u{2009}072");
        assert_eq!(number_shown(&WHOLE, ""), "");
        assert_eq!(number_shown(&WHOLE, "abc"), "abc");
        assert_eq!(number_shown(&DEC, "0.15"), "0.15");
        let money = Spin { money: true, ..DEC };
        assert_eq!(number_shown(&money, "7.0"), "7.00");
        assert_eq!(number_shown(&money, "7"), "7.00");
        assert_eq!(number_shown(&money, "1234.5"), "1\u{2009}234.50");
        assert_eq!(number_shown(&money, ""), "");
        assert_eq!(number_shown(&money, "abc"), "abc");
    }

    #[test]
    fn a_whole_number_row_keeps_every_digit_past_two_to_the_53() {
        // 2^53 + 1: through an f64 it would come back as ...992.
        let big = "9007199254740993";
        assert_eq!(number_typed(&WHOLE, "9,007,199,254,740,993"), big);
        assert_eq!(number_typed(&WHOLE, big), big);
        assert_eq!(
            number_shown(&WHOLE, big),
            "9\u{2009}007\u{2009}199\u{2009}254\u{2009}740\u{2009}993"
        );
        assert_eq!(
            number_stepped(&WHOLE, big, true).as_deref(),
            Some("9007199254740994")
        );
        assert_eq!(
            number_stepped(&WHOLE, big, false).as_deref(),
            Some("9007199254740992")
        );
        assert_eq!(
            number_typed(&WHOLE, "9223372036854775807"),
            "9223372036854775807"
        );
        // Past the range: nothing moves, and typed text stays for the error.
        assert_eq!(number_stepped(&WHOLE, "9223372036854775807", true), None);
        assert_eq!(
            number_typed(&WHOLE, "9223372036854775808"),
            "9223372036854775808"
        );
    }

    #[test]
    fn a_number_row_steps_from_blank_and_not_from_text() {
        assert_eq!(number_stepped(&WHOLE, "", true).as_deref(), Some("1"));
        assert_eq!(number_stepped(&WHOLE, " ", false).as_deref(), Some("-1"));
        assert_eq!(number_stepped(&WHOLE, "auto", true), None);
        assert_eq!(number_stepped(&DEC, "0.15", true).as_deref(), Some("0.2"));
        assert_eq!(number_stepped(&DEC, "", false).as_deref(), Some("-0.05"));
    }

    #[test]
    fn a_bounded_number_row_steps_to_its_bounds_and_words_typed_text() {
        let ctx = Spin {
            step: 512.0,
            min: Some(512.0),
            max: Some(131_072.0),
            digits: 0,
            money: false,
        };
        let ratio = Spin {
            step: 0.05,
            min: Some(0.0),
            max: Some(1.0),
            digits: 2,
            money: false,
        };
        // Page keys go ten steps and stop at the bound, from blank as well.
        assert_eq!(
            number_stepped_by(&ctx, "16384", 10).as_deref(),
            Some("21504")
        );
        assert_eq!(
            number_stepped_by(&ctx, "130000", 10).as_deref(),
            Some("131072")
        );
        assert_eq!(number_stepped_by(&ctx, "1024", -10).as_deref(), Some("512"));
        assert_eq!(number_stepped_by(&ctx, "", 1).as_deref(), Some("512"));
        assert_eq!(number_stepped_by(&ratio, "0.98", 1).as_deref(), Some("1"));
        assert_eq!(number_stepped_by(&ratio, "", -10).as_deref(), Some("0"));
        // A value typed past a bound steps back inside it.
        assert_eq!(
            number_stepped_by(&ctx, "999999", 1).as_deref(),
            Some("131072")
        );
        // Typed text is worded, never moved: blank and in range say nothing.
        assert_eq!(number_error(&ctx, ""), None);
        assert_eq!(number_error(&ctx, "16384"), None);
        assert_eq!(number_error(&ctx, "1").as_deref(), Some("at least 512"));
        assert_eq!(
            number_error(&ctx, "200000").as_deref(),
            Some("at most 131\u{2009}072")
        );
        assert_eq!(
            number_error(&ctx, "1e4").as_deref(),
            Some("\u{201c}1e4\u{201d} is not a number")
        );
        assert_eq!(number_error(&ctx, "16 384"), None);
        assert_eq!(number_error(&ratio, "1.5").as_deref(), Some("at most 1.00"));
        assert_eq!(number_error(&ratio, "0.25"), None);
    }

    #[test]
    fn a_number_rows_steps_round_to_its_digits() {
        assert_eq!(number_text(&DEC, 0.15 + 0.05), "0.2");
        assert_eq!(number_text(&DEC, 0.1 + 0.2), "0.3");
        assert_eq!(number_text(&DEC, -0.001), "0");
        assert_eq!(number_text(&WHOLE, 4096.0), "4096");
    }
}
