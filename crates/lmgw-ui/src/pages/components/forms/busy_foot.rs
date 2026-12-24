//! The sampler's dialog whose foot button is busy with a signal its body's
//! form owns: the form is built anew on every open, so on a close it goes
//! (its signals with it) while the foot's button is still drawn and read.

use leptos::prelude::*;

use crate::widgets::{use_toasts, Busy, EntryRow, Modal, ModalFooter, PrefGroup};

/// How long the sample's save takes, so its busy state can be seen.
const TAKES_MS: u64 = 600;

#[component]
pub(in crate::pages::components) fn BusyFootSample() -> impl IntoView {
    let open = RwSignal::new(false);
    view! {
        <PrefGroup
            title="Busy in a dialog's foot"
            desc="Save waits with the focus on it; the form it saves goes as the dialog closes."
        >
            <div class="comp-controls">
                <div class="row">
                    <button class="btn" id="cs-busy-open" on:click=move |_| open.set(true)>
                        "Open a busy dialog"
                    </button>
                </div>
            </div>
        </PrefGroup>
        <Modal open=open title="A busy foot">
            // Built anew on every open, as the forms that must not keep the
            // last open's typing are.
            {move || open.get().then(|| view! { <BusyForm open=open/> })}
        </Modal>
    }
}

#[component]
fn BusyForm(open: RwSignal<bool>) -> impl IntoView {
    let toasts = use_toasts();
    let name = RwSignal::new(String::new());
    // Owned by this form: it goes with it.
    let busy = RwSignal::new(false);
    let b = Busy::new(busy);
    let save = move |_| {
        busy.set(true);
        set_timeout(
            move || {
                // Closed first, then the wait ends: the button's state is
                // read again after the form went.
                open.set(false);
                busy.try_set(false);
                toasts.ok("The busy dialog saved.");
            },
            std::time::Duration::from_millis(TAKES_MS),
        );
    };
    view! {
        <PrefGroup>
            <EntryRow title="Busy name" value=name placeholder="A name"/>
        </PrefGroup>
        <ModalFooter>
            <button class="btn" on:click=move |_| open.set(false)>"Cancel"</button>
            <button
                class="btn suggested"
                id="cs-busy-save"
                aria-disabled=b.aria_disabled()
                aria-busy=b.aria_busy()
                on:click=b.press(save)
            >
                {move || if busy.try_get().unwrap_or(false) { "Saving…" } else { "Save" }}
            </button>
        </ModalFooter>
    }
}
