//! The sampler's guarded dialog: its foot says "Unsaved changes" once it is
//! typed into, and Esc asks Stay, Leave and discard or Save and leave. And a
//! dialog only its own buttons close. And a guarded pane the page takes away,
//! and typed input kept over "Sign in again".

use leptos::prelude::*;

use crate::widgets::{
    use_dirty_guard, use_toasts, EntryRow, Modal, ModalFooter, PrefGroup, SaveToast, Switch,
};

/// A pane the page can take away: a required field and its own save pill,
/// guarded like an editor. Typed into, a link out of the page asks, and the
/// pane can then go while the question's foot still knows its pill (Stay,
/// then "Take the pane away", or Leave and discard).
#[component]
pub(in crate::pages::components) fn GuardedPaneSample() -> impl IntoView {
    let shown = RwSignal::new(false);
    view! {
        <PrefGroup
            title="Guarded pane"
            desc="Typed into, a link out of the page asks first; its name is required. Taken away after Stay, or left, it goes cleanly."
        >
            <div class="comp-controls">
                <div class="row">
                    <button class="btn" id="cs-gpane-toggle" on:click=move |_| shown.update(|s| *s = !*s)>
                        {move || if shown.get() { "Take the pane away" } else { "Show the pane" }}
                    </button>
                </div>
            </div>
            <Show when=move || shown.get()>
                <GuardedPane/>
            </Show>
        </PrefGroup>
    }
}

/// Typed input no guard counts, kept over "Sign in again": the box says it
/// holds input (`use_unsaved_input`), so a sign-in keeps the page.
#[component]
pub(in crate::pages::components) fn HeldInputSample() -> impl IntoView {
    let toasts = use_toasts();
    let note = RwSignal::new(String::new());
    crate::session::use_unsaved_input(Signal::derive(move || !note.with(|n| n.trim().is_empty())));
    // A read through the app's client: with the session gone, it asks for
    // the sign-in over this page.
    let read = move |_| {
        leptos::task::spawn_local(async move {
            if let Err(e) = crate::api::get::<serde_json::Value>("/api/status").await {
                toasts.err_for("Reading the status", e);
            }
        });
    };
    view! {
        <PrefGroup
            title="Input kept over Sign in again"
            desc="Typed into, this box holds input no unsaved-changes guard counts; signing in again over the page keeps it."
        >
            <div class="comp-controls">
                <div class="row">
                    <input
                        class="input"
                        id="cs-held-input"
                        aria-label="A note"
                        placeholder="A note"
                        prop:value=move || note.get()
                        on:input=move |ev| note.set(event_target_value(&ev))
                    />
                    <button class="btn" id="cs-held-read" on:click=read>
                        "Read the status"
                    </button>
                </div>
            </div>
        </PrefGroup>
    }
}

#[component]
fn GuardedPane() -> impl IntoView {
    let toasts = use_toasts();
    let name = RwSignal::new(String::new());
    let saved = RwSignal::new(String::new());
    let dirty = Signal::derive(move || name.with(|n| saved.with(|s| n != s)));
    use_dirty_guard().watch_page("the guarded pane", dirty);
    let on_save = Callback::new(move |()| {
        saved.set(name.get_untracked());
        toasts.ok("The guarded pane saved.");
    });
    let on_discard = Callback::new(move |()| name.set(saved.get_untracked()));
    view! {
        <div class="cs-gpane">
            <PrefGroup>
                <EntryRow title="Pane name" value=name required=true placeholder="A name"/>
            </PrefGroup>
            <SaveToast
                dirty_count=Signal::derive(move || usize::from(dirty.get()))
                saving=Signal::stored(false)
                error=Signal::stored(None::<String>)
                on_save=on_save
                on_discard=on_discard
            />
        </div>
    }
}

/// A guarded dialog with a destructive action set apart and a Save that can
/// be switched off.
#[component]
pub(in crate::pages::components) fn GuardedSamples() -> impl IntoView {
    let toasts = use_toasts();
    let open = RwSignal::new(false);
    let name = RwSignal::new(String::new());
    let note = RwSignal::new(String::new());
    let save_off = RwSignal::new(false);
    let fixed_open = RwSignal::new(false);
    let token = RwSignal::new(String::new());
    let sign_in = Callback::new(move |()| {
        toasts.ok("Signed in (sample).");
        fixed_open.set(false);
    });
    view! {
        <PrefGroup
            title="Guarded dialog"
            desc="Typed into, its foot says so at once; Esc asks Stay, Leave and discard or Save and leave."
        >
            <div class="comp-controls">
                <div class="row">
                    <button class="btn" id="cs-guard-open" on:click=move |_| open.set(true)>
                        "Open a guarded dialog"
                    </button>
                    <Switch value=save_off label="Its Save is switched off"/>
                </div>
            </div>
        </PrefGroup>
        <PrefGroup
            title="A dialog only its buttons close"
            desc="No ✕; Esc and the backdrop do nothing. Enter in its field signs in, as its button does."
        >
            <div class="comp-controls">
                <div class="row">
                    <button class="btn" id="cs-fixed-open" on:click=move |_| fixed_open.set(true)>
                        "Open it"
                    </button>
                </div>
            </div>
        </PrefGroup>
        <Modal open=fixed_open title="Sign in again" dismissable=false default=sign_in>
            <PrefGroup>
                <EntryRow title="Token" value=token placeholder="The owner token"/>
            </PrefGroup>
            <ModalFooter>
                <button class="btn suggested" id="cs-fixed-sign-in" on:click=move |_| sign_in.run(())>
                    "Sign in"
                </button>
            </ModalFooter>
        </Modal>
        <Modal open=open title="A guarded dialog" guard=true>
            <PrefGroup>
                <EntryRow title="Name" value=name placeholder="A name"/>
                <EntryRow title="Note" value=note placeholder="Anything"/>
            </PrefGroup>
            <ModalFooter>
                <span class="foot-danger">
                    <button class="btn danger" on:click=move |_| open.set(false)>"Delete…"</button>
                </span>
                <button class="btn" on:click=move |_| open.set(false)>"Cancel"</button>
                <button
                    class="btn suggested"
                    id="cs-guard-save"
                    disabled=move || save_off.get()
                    title=move || save_off.get().then_some("Saving is switched off in this sample")
                    on:click=move |_| {
                        toasts.ok("The guarded dialog saved.");
                        open.set(false);
                    }
                >
                    "Save"
                </button>
            </ModalFooter>
        </Modal>
    }
}
