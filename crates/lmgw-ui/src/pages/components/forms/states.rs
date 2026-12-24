//! The sampler's read states: the loading line and the status page.

use leptos::prelude::*;

use crate::widgets::{use_toasts, Ico, Loading, PrefGroup, StatusPage};

/// A pane of its own for a sample that centres in what it is given.
const PANE: &str =
    "display:flex;flex-direction:column;min-height:260px;break-inside:avoid;background:var(--bg1)";

/// The loading line (mounted again on demand, so its clock starts over) and
/// a status page in a pane of its own.
#[component]
pub(in crate::pages::components) fn StateSamples() -> impl IntoView {
    let toasts = use_toasts();
    // Bumped to mount the loading lines afresh.
    let round = RwSignal::new(0u32);
    // The first line's read answered: what it loaded takes its place.
    let answered = RwSignal::new(false);
    view! {
        <PrefGroup
            title="Loading line"
            desc="Nothing for 200 ms, then the words; after 5 s it says the read is stuck and offers Retry."
        >
            <div class="comp-controls">
                <div class="row">
                    // Mounted on demand: a page that says "Loading" keeps the
                    // screenshot tools waiting for it to go.
                    <button
                        class="btn"
                        id="cs-loading-again"
                        on:click=move |_| {
                            answered.set(false);
                            round.update(|r| *r += 1);
                        }
                    >
                        {move || if round.get() == 0 { "Show them" } else { "Start them again" }}
                    </button>
                    <button class="btn" id="cs-loading-answer" on:click=move |_| answered.set(true)>
                        "Answer the first"
                    </button>
                </div>
                {move || {
                    (round.get() > 0).then(|| view! {
                        <div id="cs-loading">
                            {move || {
                                if answered.get() {
                                    view! {
                                        <p class="row">
                                            "The model list: "
                                            <button class="btn sm" id="cs-loaded-first">"gemma4-12b"</button>
                                        </p>
                                    }
                                        .into_any()
                                } else {
                                    view! {
                                        <Loading
                                            what="the model list"
                                            retry=Callback::new(move |()| toasts.ok("Read again."))
                                        />
                                    }
                                        .into_any()
                                }
                            }}
                        </div>
                        <div id="cs-loading-plain">
                            <Loading what="this conversation"/>
                        </div>
                        <div class="cs-pane" id="cs-loading-center" style=PANE>
                            <Loading what="the settings page" center=true/>
                        </div>
                    })
                }}
            </div>
        </PrefGroup>
        <PrefGroup title="Status page" desc="A whole pane with nothing to show: the tile, a title, a sentence and the ways on, centred.">
            <div class="cs-pane" id="cs-status-page" style=PANE>
                <StatusPage
                    icon=Ico::Models
                    title="No models yet"
                    text="Add a local model from a file on this computer, or a cloud alias through one of your providers."
                >
                    <button class="btn suggested" on:click=move |_| toasts.ok("Add a model.")>
                        "Add a model"
                    </button>
                    <button class="btn">"Find a model"</button>
                </StatusPage>
            </div>
        </PrefGroup>
    }
}
