//! The header bar's Facts button: in a pane too narrow for the model's
//! facts beside the title (`.dl-facts-inline` hides there, app.css), the
//! same pills in a popover, so the header keeps one line.

use leptos::prelude::*;

use super::head::{facts, FactPills};
use super::page::Lab;
use crate::pages::lab_frame::FactsMenu as LabFacts;

#[component]
pub(super) fn FactsMenu(lab: Lab) -> impl IntoView {
    let n = move || lab.model().map_or(0, |m| facts(&m).len());
    // A warning or an error among them shows on the button too.
    let tone = move || {
        lab.model().map_or("", |m| {
            let all = facts(&m);
            if all.iter().any(|f| f.tone == super::head::Tone::Err) {
                "err"
            } else if all.iter().any(|f| f.tone == super::head::Tone::Warn) {
                "warn"
            } else {
                ""
            }
        })
    };
    view! {
        <LabFacts
            n=Signal::derive(n)
            tone=Signal::derive(tone)
            btn_class="dl-facts-btn"
            title="What the picked model is: its header's facts"
            pills=move || view! { <FactPills lab=lab/> }
        />
    }
}
