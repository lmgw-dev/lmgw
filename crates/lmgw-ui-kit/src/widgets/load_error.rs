//! "The main read failed", in one look everywhere: [`LoadError`], the neutral
//! notice box with a red icon leading it, "Could not load <what>: <reason>",
//! a Retry button, and under a list that is still shown from an earlier read,
//! when that was. And [`fig_or_dash`], the rule for figures before their read.

use leptos::prelude::*;
use wasm_bindgen::JsCast;

/// Why `what` could not be read, with Retry. Renders nothing while `error`
/// is `None`, so it sits where the read's content goes:
///
/// ```ignore
/// <LoadError what="the price sheet" error=load_err retry=Callback::new(move |()| load())/>
/// // → "Could not load the price sheet: database is locked  [Retry]"
/// ```
///
/// `stale_since`: the content under it is from an earlier read at that time
/// (unix seconds): "Showing what was read at 14:03." Without it, or while it
/// is `None`, nothing is said about the content.
///
/// After a press on Retry the notice goes with its answer (or is drawn again
/// with the next failure); a focus it held then goes on to what took its
/// place, as [`super::Loading`]'s does: the loaded content's first control
/// (else what of it takes the focus, else the pane), or the new Retry.
#[component]
pub fn LoadError(
    /// What the read was for, as the sentence names it ("the price sheet").
    #[prop(into)]
    what: TextProp,
    #[prop(into)] error: Signal<Option<String>>,
    /// Reads again. Without it there is no Retry button.
    #[prop(optional, into)]
    retry: Option<Callback<()>>,
    #[prop(optional, into)] stale_since: Option<Signal<Option<f64>>>,
    /// Extra classes on the box (a page's placement).
    #[prop(optional)]
    class: &'static str,
) -> impl IntoView {
    // Where the notice stood when its Retry was pressed, for the hand-on of
    // the focus once the answer replaces it.
    let spot = StoredValue::new_local(None::<super::focus::Spot>);
    let hand_on_later = move || {
        let Some(at) = spot.try_update_value(Option::take).flatten() else {
            return;
        };
        request_animation_frame(move || {
            if super::focus::focus_lost() {
                super::focus::hand_on(&at);
            }
        });
    };
    // The notice goes, or is drawn again, while this stays.
    Effect::new(move |prev: Option<()>| {
        error.track();
        if prev.is_some() {
            hand_on_later();
        }
    });
    // This goes with it (its page swaps it for the content).
    on_cleanup(hand_on_later);
    move || {
        let what = what.clone();
        error.get().map(|e| {
            let stale = stale_since.and_then(|s| s.get());
            view! {
                <div class=format!("notice err load-error {class}") role="alert">
                    <span class="load-error-text">
                        {format!("Could not load {}: {e}", what.get())}
                        {stale.map(|t| {
                            view! {
                                <span class="load-error-stale">
                                    {format!("Showing what was read at {}.", clock(t))}
                                </span>
                            }
                        })}
                    </span>
                    {retry.map(|r| {
                        view! {
                            <button
                                type="button"
                                class="btn sm"
                                on:click=move |ev| {
                                    let notice = ev
                                        .current_target()
                                        .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
                                        .and_then(|b| b.closest(".load-error").ok().flatten());
                                    spot.set_value(notice.as_ref().map(super::focus::spot_of));
                                    r.run(());
                                }
                            >
                                "Retry"
                            </button>
                        }
                    })}
                </div>
            }
        })
    }
}

/// `unix_s` as the reader's clock time, "14:03".
fn clock(unix_s: f64) -> String {
    let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(unix_s * 1000.0));
    format!("{:02}:{:02}", d.get_hours(), d.get_minutes())
}

/// The dash an unread figure shows.
pub const DASH: &str = "\u{2014}";

/// A figure as it shows before and after its read: `None` (not read yet, or
/// the read failed) is "—", a read value is itself. The rule it carries: an
/// unread figure is never 0, and a sentence about nothing ("No models yet")
/// is said only after a read that succeeded.
///
/// ```ignore
/// view! { <span class="tile-n">{move || fig_or_dash(count.get())}</span> }  // "—", then "12"
/// ```
pub fn fig_or_dash<T: std::fmt::Display>(v: Option<T>) -> String {
    v.map_or_else(|| DASH.to_string(), |v| v.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unread_figure_is_a_dash() {
        assert_eq!(fig_or_dash(None::<u32>), "\u{2014}");
        assert_eq!(fig_or_dash(Some(0)), "0");
        assert_eq!(fig_or_dash(Some("12 GiB")), "12 GiB");
    }
}
