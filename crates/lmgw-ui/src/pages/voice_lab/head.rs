//! The header bar: the text-to-speech model as the title's subtitle, then
//! what it is — its family, the licence its package states (information
//! only), whether the GPU hold hands it to a fallback now — and Reload.

use leptos::prelude::*;

use super::super::lab_frame::FactsMenu;
use super::page::{Facts, Lab};
use crate::widgets::{Ico, Icon, ModelPicker};

/// The header bar's subtitle: the model picker.
#[component]
pub(super) fn ModelSub(lab: Lab) -> impl IntoView {
    view! {
        <ModelPicker
            value=lab.alias
            tasks=lmgw_api_types::realtime::SPEECH_TASKS
            recent_key="voicelab"
        />
    }
}

/// The header bar's facts about the picked model; in a narrow pane they
/// fold into the Facts button among the actions.
#[component]
pub(super) fn Head(lab: Lab) -> impl IntoView {
    view! {
        <span class="lab-fold">
            <Pills lab=lab/>
        </span>
    }
}

/// How many pills [`Pills`] shows, and whether one of them is an error.
fn pills_of(lab: Lab) -> (usize, &'static str) {
    match lab.facts.get() {
        Facts::Loaded(f) => {
            let licence = f.licence.as_ref().is_some_and(|l| l.label().is_some());
            let held = f.fallback.is_some() || f.held;
            let tone = if f.fallback.is_none() && f.held {
                "err"
            } else {
                ""
            };
            (1 + usize::from(licence) + usize::from(held), tone)
        }
        _ => (0, ""),
    }
}

/// The picked model's facts as pills.
#[component]
fn Pills(lab: Lab) -> impl IntoView {
    let families = super::super::lab_frame::audio_family_names();
    view! {
        {move || match lab.facts.get() {
            Facts::Loaded(f) => {
                let kind = match &f.row {
                    // A local row's family by the name the catalog gives
                    // it; one the catalog does not name is "local".
                    Some(r) => {
                        let name = families.with(|n| n.get(&r.family).cloned());
                        let title = if name.is_some() {
                            "The model's family: a local audio.cpp model"
                        } else {
                            "A local audio.cpp model"
                        };
                        view! {
                            <span class="type-badge" title=title>
                                {name.unwrap_or_else(|| "local".into())}
                            </span>
                        }
                        .into_any()
                    }
                    None => view! {
                        <span class="type-badge" title="A cloud model: lmgw sends it no seed and no language">
                            "cloud"
                        </span>
                    }
                    .into_any(),
                };
                let licence = f.licence.as_ref().and_then(|l| {
                    let label = l.label()?.to_string();
                    let title = format!(
                        "The licence the model's package states{} — shown for information, never \
                         used to filter",
                        l.link.as_deref().map(|u| format!(": {u}")).unwrap_or_default()
                    );
                    Some(view! { <span class="chip off" title=title>{format!("licence: {label}")}</span> })
                });
                let held = match (&f.fallback, f.held) {
                    (Some(fb), held) => Some(view! {
                        <span
                            class="chip info"
                            title=if held {
                                "The GPU hold pauses this model now: its configured fallback answers"
                            } else {
                                "This model cannot take the card now: its configured fallback answers"
                            }
                        >
                            <i class="dot"></i>
                            {format!("answers through {fb}")}
                        </span>
                    }
                    .into_any()),
                    (None, true) => Some(view! {
                        <span class="chip err" title="The GPU hold pauses this model and it has no fallback">
                            <i class="dot"></i>
                            "held — no fallback"
                        </span>
                    }
                    .into_any()),
                    (None, false) => None,
                };
                view! { {kind} {licence} {held} }.into_any()
            }
            Facts::Loading => view! { <span class="dim mini-note">"reading…"</span> }.into_any(),
            Facts::Failed(_) | Facts::None => ().into_any(),
        }}
    }
}

/// The header bar's action: Reload.
#[component]
pub(super) fn Actions(lab: Lab) -> impl IntoView {
    view! {
        <FactsMenu
            n=Signal::derive(move || pills_of(lab).0)
            tone=Signal::derive(move || pills_of(lab).1)
            btn_class="lab-facts-btn"
            title="What the picked model is and who answers for it"
            pills=move || view! { <Pills lab=lab/> }
        />
        <button
            class="icon-btn lab-reload"
            title="Read the model's facts, the rounds and the voice library again"
            aria-label="Reload"
            on:click=move |_| {
                lab.load_facts();
                lab.load_rounds();
                lab.load_samples();
                lab.load_sentences();
            }
        >
            <Icon ico=Ico::Refresh/>
        </button>
    }
}
