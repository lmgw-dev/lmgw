//! The quiet line a read shows while it has not answered: [`Loading`].

use std::time::Duration;

use leptos::prelude::*;
use wasm_bindgen::JsCast;

/// How long the line waits before it says the read is stuck.
const STUCK_AFTER: Duration = Duration::from_secs(5);

/// The line a read shows until it answers: nothing for the first 200 ms (a
/// fast answer never shows it), then "Loading <what>…", and after 5 s on
/// screen "Still waiting for lmgw: <what> has not answered for 5 s", with
/// Retry when `retry` is given. Retry runs it and starts the 5 s over from
/// the first line. No spinner: the words alone.
///
/// `what` is one thing, named in the singular so the sentence agrees: "the
/// model list", "this conversation", "the settings page".
///
/// Retry leaves the focus on the line; when the answer then replaces the line
/// while it holds the focus, the focus goes on to what took its place (the
/// loaded content's first control, else what of it takes the focus, else the
/// pane), not to `<body>`.
///
/// ```ignore
/// None => view! { <Loading what="the model list" retry=Callback::new(move |()| list.refetch())/> }
/// // → "Loading the model list…", then "Still waiting for lmgw: the model list has not answered for 5 s [Retry]"
/// ```
///
/// `center`: the line is the pane's only content and sits in its middle.
#[component]
pub fn Loading(
    /// What is being read, in the singular ("the model list").
    #[prop(into)]
    what: TextProp,
    /// Reads again; offered once the read is stuck.
    #[prop(optional)]
    retry: Option<Callback<()>>,
    /// Centred in its pane, as the pane's only content.
    #[prop(optional)]
    center: bool,
) -> impl IntoView {
    let stuck = RwSignal::new(false);
    let line: NodeRef<leptos::html::Div> = NodeRef::new();
    let timer = StoredValue::new_local(None::<TimeoutHandle>);
    // Where the line stands while it holds the focus, for the hand-on when
    // it goes.
    let spot = StoredValue::new_local(None::<super::focus::Spot>);
    let start = move || {
        if let Some(h) = timer.try_update_value(Option::take).flatten() {
            h.clear();
        }
        stuck.set(false);
        let h = set_timeout_with_handle(
            move || {
                stuck.try_set(true);
            },
            STUCK_AFTER,
        );
        timer.set_value(h.ok());
    };
    start();
    on_cleanup(move || {
        if let Some(h) = timer.try_update_value(Option::take).flatten() {
            h.clear();
        }
        let Some(mut at) = spot.try_update_value(Option::take).flatten() else {
            return;
        };
        if let Some(el) = line.try_get_untracked().flatten() {
            let el: web_sys::Element = el.into();
            if el.is_connected() {
                at = super::focus::spot_of(&el);
            }
        }
        request_animation_frame(move || {
            if super::focus::focus_lost() {
                super::focus::hand_on(&at);
            }
        });
    });
    let text = move || {
        let what = what.get();
        if stuck.get() {
            format!(
                "Still waiting for lmgw: {what} has not answered for {} s",
                STUCK_AFTER.as_secs()
            )
        } else {
            format!("Loading {what}\u{2026}")
        }
    };
    view! {
        // Focusable from code only: a pressed Retry goes, and the line keeps
        // the focus rather than `<body>`.
        <div
            class="loading"
            class:center=center
            role="status"
            aria-live="polite"
            tabindex="-1"
            node_ref=line
            on:focusin=move |ev| {
                if let Some(el) = ev.current_target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()) {
                    spot.try_set_value(Some(super::focus::spot_of(&el)));
                }
            }
            on:focusout=move |ev| {
                // A focus that went to another control is placed. One that went
                // nowhere (the line taken out of the document, which may say
                // so) is still the line's to hand on.
                let elsewhere = ev
                    .related_target()
                    .and_then(|t| t.dyn_into::<web_sys::Node>().ok())
                    // Also fired as the line is taken away, after its owner went.
                    .zip(line.try_get_untracked().flatten())
                    .is_some_and(|(t, l)| !l.contains(Some(&t)));
                if elsewhere {
                    spot.try_set_value(None);
                }
            }
        >
            <span class="loading-text">{text}</span>
            {retry.map(|r| {
                view! {
                    <Show when=move || stuck.get()>
                        <button
                            type="button"
                            class="btn sm"
                            on:click=move |_| {
                                r.run(());
                                start();
                                super::focus::focus_later(line);
                            }
                        >
                            "Retry"
                        </button>
                    </Show>
                }
            })}
        </div>
    }
}
