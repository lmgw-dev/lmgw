//! A row whose container is down when it should not be: its last start
//! failed, or its container ended by itself (`/api/models/full`'s
//! `failed_starts` and `stopped_by_itself`). Under the hero, until the next
//! start: the gateway's line, when, and the way to the container's log.

use leptos::prelude::*;

use super::super::{Class, PageCtx, Row};

#[component]
pub(in crate::pages::models) fn FailureNote(
    page: PageCtx,
    class: Class,
    #[prop(into)] row: Signal<Option<Row>>,
) -> impl IntoView {
    let Some(rc) = class.runtime() else {
        return ().into_any();
    };
    let live = crate::live::use_live();
    let note = move || -> Option<AnyView> {
        let r = row.get()?;
        let f = r.failure.clone()?;
        // A start under way (pressed, or its container in the runtime
        // frame) is the next start: the last one's account is history.
        let key = crate::ops_state::model_key(rc, &r.model_id);
        let starting = page.ops.doing(&key).is_some_and(|d| d != "failed")
            || live.runtime.with(|rt| {
                rt.as_deref()
                    .is_some_and(|rt| super::super::runtime_of(rt, class, &r.model_id).is_some())
            });
        if starting {
            return None;
        }
        let when = crate::pages::backends::parse_ts(&f.at);
        let at = when.map(crate::fmt::local_clock_hm).unwrap_or_default();
        let tip = when.map(crate::fmt::iso_datetime).unwrap_or(f.at.clone());
        let text = if f.start {
            format!("Did not start at {at}: {}", f.line)
        } else {
            // "stopped by itself: the container was killed (exit code 137)"
            // → "Stopped by itself at 09:24: the container was killed (exit
            // code 137)".
            match f.line.split_once(": ") {
                Some((head, rest)) => format!("{} at {at}: {rest}", upper(head)),
                None => format!("{} at {at}", upper(&f.line)),
            }
        };
        let mid = StoredValue::new(r.model_id.clone());
        Some(view! {
            <div class=if f.start { "notice err row failure-note" } else { "notice warn row failure-note" } title=tip>
                <span class="failure-line">{text}</span>
                <button
                    type="button"
                    class="btn ghost sm"
                    title="podman logs for this model's container"
                    on:click=move |_| page.logs.set(Some((rc, mid.get_value())))
                >
                    "Logs"
                </button>
            </div>
        }
        .into_any())
    };
    view! { {note} }.into_any()
}

fn upper(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}
