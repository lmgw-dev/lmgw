//! New knowledge base: the dialog, the base's fields as preference groups.
//! Create waits for a name and an embedding model (its title says which is
//! missing; a press shows each at its row). The API validates before the row
//! exists — the model must resolve and answer a probe (that is how its
//! identity is pinned), and a chunk size above what it takes per input is
//! refused — so a refusal is the server's own sentence, in the dialog's
//! error line above its buttons.

use leptos::prelude::*;

use crate::widgets::{
    err_line, focus_selector_later, reveal_required_all, use_modal, use_toasts, Modal, ModalFooter,
};

use super::knowledge::Kb;
use super::knowledge_form::{KbFields, KbForm};

#[component]
pub fn NewKbModal(open: RwSignal<bool>, on_created: Callback<()>) -> impl IntoView {
    let error = RwSignal::new(None::<String>);
    view! {
        <Modal open=open title="New knowledge base" guard=true error=error>
            // Rebuilt on every open, so a second base does not start from the
            // first one's typing.
            {move || open.get().then(|| view! { <NewForm open=open on_created=on_created error=error/> })}
        </Modal>
    }
}

#[component]
fn NewForm(
    open: RwSignal<bool>,
    on_created: Callback<()>,
    error: RwSignal<Option<String>>,
) -> impl IntoView {
    let toasts = use_toasts();
    let page = super::knowledge::use_kb_page();
    let scope = crate::scope::Scope::new();
    let form = KbForm::blank();
    let busy = RwSignal::new(false);
    let tried = RwSignal::new(false);
    let modal = use_modal();
    // Why Create waits, as the save pills say it.
    let reason = Memo::new(move |_| {
        let missing = form.missing();
        (!missing.is_empty()).then(|| format!("Needed: {}", missing.join(", ")))
    });

    let create = Callback::new(move |()| {
        if busy.get_untracked() {
            return;
        }
        if form.invalid() > 0 || form.name_missing() {
            // Pressed while something is missing: each row says what, and
            // the first of them takes the focus (the kit's for the name).
            tried.set(true);
            if reveal_required_all() == 0 && form.embed_error().is_some() {
                focus_selector_later("dialog[open] .kb-picker .mp-btn");
            }
            return;
        }
        let body = match form.body() {
            Ok(b) => b,
            Err(e) => {
                error.set(Some(e));
                return;
            }
        };
        busy.set(true);
        error.set(None);
        leptos::task::spawn_local(async move {
            let res = crate::api::post::<Kb, _>("/api/knowledge/bases", &body).await;
            match res {
                Ok(kb) => {
                    toasts.ok_for(
                        "Creating the knowledge base",
                        format!("Knowledge base '{}' created", kb.name),
                    );
                    if scope.alive() {
                        busy.set(false);
                        if let Some(m) = modal {
                            m.saved();
                        }
                        open.set(false);
                        on_created.run(());
                        // Through the page's guard: another base's unsaved
                        // Settings ask before the move leaves them.
                        page.go(&format!("/knowledge/{}", kb.id), false);
                    }
                }
                Err(e) => {
                    if scope.alive() {
                        busy.set(false);
                        error.set(Some(err_line("Creating the knowledge base", e)));
                    }
                }
            }
        });
    });

    let blocked = move || busy.get() || form.invalid() != 0 || form.name_missing();
    view! {
        <div class="kb-new">
            <KbFields form=form tried=tried/>
        </div>
        <ModalFooter>
            <button class="btn" on:click=move |_| open.set(false)>
                "Cancel"
            </button>
            <button
                class="btn suggested pill"
                aria-disabled=move || blocked().then_some("true")
                aria-busy=move || busy.get().then_some("true")
                title=move || reason.get()
                on:click=move |_| create.run(())
            >
                {move || if busy.get() { "Creating…" } else { "Create knowledge base" }}
            </button>
        </ModalFooter>
    }
}
