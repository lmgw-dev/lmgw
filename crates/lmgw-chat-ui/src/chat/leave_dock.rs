//! Opening another conversation while the settings dock holds unsaved
//! changes asks first, as leaving the page does (the kit's unsaved-changes
//! question): Stay, Leave and discard, or Save and leave. A row, a search
//! hit, New conversation (its button, Ctrl+N, a failed turn's block) and the
//! way back to an ongoing folder's conversation all ask; the page's own
//! moves (the fall-through after a delete, a conversation deleted
//! elsewhere) do not.
//!
//! "Save and leave" saves the dock as its Save does; a refusal is said in
//! the question and nothing opens. "Leave and discard" puts the dock back
//! to the conversation's own settings, then opens.

use leptos::prelude::*;
use lmgw_ui_kit::widgets::{Modal, ModalFooter};

/// Saves the dock's patch; the answer comes back through its callback.
type SavePatch = Callback<(
    serde_json::Value,
    Callback<Result<(), lmgw_ui_kit::http::Error>>,
)>;

/// The question, once for the page. `Copy`.
#[derive(Clone, Copy)]
pub(super) struct LeaveDock {
    /// The dock holds changes (tracked).
    dirty: Signal<bool>,
    /// The open that waits for the answer.
    go: StoredValue<Option<Callback<()>>>,
    open: RwSignal<bool>,
    saving: RwSignal<bool>,
    /// Why the dock cannot be saved as it is (a field that does not
    /// parse): "Save and leave" is held.
    blocked: RwSignal<Option<String>>,
    error: RwSignal<Option<String>>,
    /// The dock's save: its patch, or why there is none
    /// (`chat_settings::draft_patch`).
    patch: StoredValue<Option<Callback<(), Result<serde_json::Value, String>>>>,
    /// Saves a patch; the answer comes back through its callback.
    save: StoredValue<Option<SavePatch>>,
    /// The dock back to the conversation's own settings.
    discard: StoredValue<Option<Callback<()>>>,
}

impl LeaveDock {
    pub(super) fn new(dirty: Signal<bool>) -> Self {
        Self {
            dirty,
            go: StoredValue::new(None),
            open: RwSignal::new(false),
            saving: RwSignal::new(false),
            blocked: RwSignal::new(None),
            error: RwSignal::new(None),
            patch: StoredValue::new(None),
            save: StoredValue::new(None),
            discard: StoredValue::new(None),
        }
    }

    /// What the answers run: the dock's patch, its save, and its discard.
    pub(super) fn wire(
        self,
        patch: Callback<(), Result<serde_json::Value, String>>,
        save: SavePatch,
        discard: Callback<()>,
    ) {
        self.patch.set_value(Some(patch));
        self.save.set_value(Some(save));
        self.discard.set_value(Some(discard));
    }

    /// Run `go` (an open of another conversation) now, or, while the dock
    /// holds changes, once the question is answered.
    pub(super) fn ask(self, go: impl Fn() + Send + Sync + 'static) {
        if !self.dirty.get_untracked() {
            go();
            return;
        }
        let blocked = self.patch.get_value().and_then(|p| p.run(()).err());
        self.blocked.set(blocked);
        self.error.set(None);
        self.saving.set(false);
        self.go.set_value(Some(Callback::new(move |()| go())));
        self.open.set(true);
    }

    fn leave(self) {
        self.open.set(false);
        if let Some(d) = self.discard.get_value() {
            d.run(());
        }
        if let Some(go) = self.go.get_value() {
            self.go.set_value(None);
            go.run(());
        }
    }

    fn save_and_leave(self) {
        if self.saving.get_untracked() || self.blocked.with_untracked(Option::is_some) {
            return;
        }
        let (Some(patch), Some(save)) = (self.patch.get_value(), self.save.get_value()) else {
            return;
        };
        let body = match patch.run(()) {
            Ok(b) => b,
            Err(e) => {
                self.blocked.set(Some(e));
                return;
            }
        };
        self.error.set(None);
        self.saving.set(true);
        save.run((
            body,
            Callback::new(move |r: Result<(), lmgw_ui_kit::http::Error>| {
                self.saving.try_set(false);
                match r {
                    // Saved: nothing to discard any more.
                    Ok(()) => {
                        self.open.try_set(false);
                        if let Some(go) = self.go.try_get_value().flatten() {
                            self.go.try_set_value(None);
                            go.run(());
                        }
                    }
                    Err(e) => {
                        self.error.try_set(Some(lmgw_ui_kit::widgets::err_line(
                            "Saving the conversation settings",
                            e,
                        )));
                    }
                }
            }),
        ));
    }
}

/// The question (module doc).
#[component]
pub(super) fn LeaveDockDialog(ask: LeaveDock) -> impl IntoView {
    // Closed any way but its two leaves: the page stays.
    Effect::new(move |_| {
        if !ask.open.get() && !ask.saving.get_untracked() {
            ask.go.set_value(None);
        }
    });
    let busy = move || ask.saving.get();
    let waits = move || busy().then_some("true");
    let blocked = move || ask.blocked.get();
    // One question per page.
    let why_id = StoredValue::new("chat-leave-dock-why".to_string());
    view! {
        <div class="density-dense">
            <Modal open=ask.open title="Unsaved changes" error=ask.error>
                <p class="dirty-q">
                    "Unsaved changes on " <b>"the conversation settings"</b>
                    ". Opening another conversation discards them."
                </p>
                {move || {
                    blocked()
                        .filter(|_| !busy())
                        .map(|w| view! { <p class="dirty-why dim" id=why_id.get_value()>{w}</p> })
                }}
                <ModalFooter>
                    <button
                        type="button"
                        class="btn"
                        data-autofocus
                        aria-disabled=waits
                        on:click=move |_| {
                            if !busy() {
                                ask.open.set(false);
                            }
                        }
                    >
                        "Stay"
                    </button>
                    <button
                        type="button"
                        class="btn danger"
                        aria-disabled=waits
                        on:click=move |_| {
                            if !busy() {
                                ask.leave();
                            }
                        }
                    >
                        "Leave and discard"
                    </button>
                    <button
                        type="button"
                        class="btn suggested"
                        disabled=move || !busy() && blocked().is_some()
                        aria-disabled=waits
                        aria-busy=waits
                        title=move || blocked().filter(|_| !busy())
                        aria-describedby=move || {
                            blocked().filter(|_| !busy()).map(|_| why_id.get_value())
                        }
                        on:click=move |_| ask.save_and_leave()
                    >
                        {move || if busy() { "Saving…" } else { "Save and leave" }}
                    </button>
                </ModalFooter>
            </Modal>
        </div>
    }
}
