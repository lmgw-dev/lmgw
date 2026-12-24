//! The sampler's delete question: asked once, then really done; a refusal
//! stays in the question.

use leptos::prelude::*;

use crate::widgets::{err_line, use_toasts, ConfirmDelete, PrefGroup, Switch};

/// How long the sample's delete takes, so its busy state can be seen.
const TAKES_MS: u64 = 800;

/// A model's delete (which can be made to fail) and a key's revoke.
#[component]
pub(in crate::pages::components) fn DeleteSamples() -> impl IntoView {
    let toasts = use_toasts();
    let model_open = RwSignal::new(false);
    let key_open = RwSignal::new(false);
    let busy = RwSignal::new(false);
    // A refusal shows in the open question.
    let failed = RwSignal::new(None::<String>);
    let key_failed = RwSignal::new(None::<String>);
    let fail = RwSignal::new(false);
    let deletes = RwSignal::new(0u32);
    let bulk_open = RwSignal::new(false);
    let bulk_failed = RwSignal::new(None::<String>);
    let opt_open = RwSignal::new(false);
    let opt_failed = RwSignal::new(None::<String>);
    let with_files = RwSignal::new(false);
    // What the delete with an option did, shown in its dialog.
    let opt_done = RwSignal::new(None::<bool>);
    let delete = Callback::new(move |()| {
        busy.set(true);
        set_timeout(
            move || {
                busy.set(false);
                if fail.get_untracked() {
                    failed.set(Some(err_line(
                        "Deleting the model",
                        "It is answering a request",
                    )));
                } else {
                    deletes.update(|n| *n += 1);
                    model_open.set(false);
                    toasts.ok("Deleted gemma4-12b.");
                }
            },
            std::time::Duration::from_millis(TAKES_MS),
        );
    });
    view! {
        <PrefGroup
            title="Delete question"
            desc="Asks once and then really deletes. The focus starts on Keep it, so Enter keeps; Esc and the backdrop keep too."
        >
            <div class="comp-controls">
                <div class="row">
                    <button class="btn danger" id="cs-cd-open" on:click=move |_| model_open.set(true)>
                        "Delete model…"
                    </button>
                    <button class="btn" id="cs-cd-key" on:click=move |_| key_open.set(true)>
                        "Revoke key…"
                    </button>
                    <Switch value=fail label="Make the delete fail"/>
                    <button class="btn" id="cs-cd-bulk" on:click=move |_| bulk_open.set(true)>
                        "Clear all samples…"
                    </button>
                    <button
                        class="btn"
                        id="cs-cd-opt"
                        on:click=move |_| {
                            opt_done.set(None);
                            with_files.set(false);
                            opt_open.set(true);
                        }
                    >
                        "Delete with an option…"
                    </button>
                    <span id="cs-cd-count">{move || format!("Deleted {} times", deletes.get())}</span>
                </div>
            </div>
        </PrefGroup>
        <ConfirmDelete
            open=model_open
            kind="model"
            name=Signal::stored("gemma4-12b".to_string())
            consequence=Signal::stored("Its container is stopped; the files on disk stay.".to_string())
            busy=busy
            error=failed
            on_confirm=delete
        />
        <ConfirmDelete
            open=key_open
            kind="key"
            verb="Revoke"
            name=Signal::stored("kai-desktop".to_string())
            consequence=Signal::stored("Apps that use it are refused from now on.".to_string())
            error=key_failed
            on_confirm=Callback::new(move |()| {
                key_open.set(false);
                toasts.ok("Revoked kai-desktop.");
            })
        />
        <ConfirmDelete
            open=bulk_open
            kind="samples"
            verb="Clear"
            keep="Keep them"
            question=Signal::stored("Delete every sample (12 runs with 30 files)? None of them can be read again.".to_string())
            error=bulk_failed
            on_confirm=Callback::new(move |()| {
                bulk_open.set(false);
                toasts.ok("Cleared the samples.");
            })
        />
        <ConfirmDelete
            open=opt_open
            kind="build"
            name=Signal::stored("llama-cpp-cuda".to_string())
            consequence=Signal::stored("Its runs stay in the history.".to_string())
            error=opt_failed
            done=Signal::derive(move || opt_done.get().is_some())
            result=ViewFn::from(move || {
                view! {
                    <p class="cs-cd-result">
                        {move || match opt_done.get() {
                            Some(true) => "Deleted 'llama-cpp-cuda' and its 2 images.",
                            _ => "Deleted 'llama-cpp-cuda'; its images stay.",
                        }}
                    </p>
                }
            })
            on_confirm=Callback::new(move |()| opt_done.set(Some(with_files.get_untracked())))
        >
            <label class="check">
                <input
                    type="checkbox"
                    id="cs-cd-opt-files"
                    prop:checked=move || with_files.get()
                    on:change=move |ev| with_files.set(event_target_checked(&ev))
                />
                "Also delete its images"
            </label>
        </ConfirmDelete>
    }
}
