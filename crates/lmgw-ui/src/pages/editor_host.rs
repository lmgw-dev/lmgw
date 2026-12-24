//! Where an editor form sits: in its modal, or in the Models detail pane
//! (`models/detail/embedded.rs`), which has no modal around it. A form tells
//! its host when its input was saved, when a button changed it (no `input`
//! event), and when it is done, the same way in both: [`use_editor_host`].

use leptos::prelude::*;

use lmgw_ui_kit::widgets::modal::ModalState;

use crate::widgets::{use_modal, use_toasts, Toasts};

/// The pane's side of an embedded form: whether it has unsaved input (the
/// pane's dirty guard reads it, and an untouched form is mounted again when
/// the list reloads), whether it is still open, and how its save goes (the
/// pane's save pill says it: "Saving…", or why the save did not go through
/// and the request field that names).
#[derive(Clone, Copy)]
pub(crate) struct PaneEditor {
    pub(crate) touched: RwSignal<bool>,
    pub(crate) open: RwSignal<bool>,
    pub(crate) saving: RwSignal<bool>,
    pub(crate) error: RwSignal<Option<String>>,
    pub(crate) error_field: RwSignal<Option<String>>,
}

impl PaneEditor {
    pub(crate) fn new(touched: RwSignal<bool>, open: RwSignal<bool>) -> Self {
        Self {
            touched,
            open,
            saving: RwSignal::new(false),
            error: RwSignal::new(None),
            error_field: RwSignal::new(None),
        }
    }

    /// Hand the pane's state to the forms rendered under the caller.
    pub(crate) fn provide(self) {
        provide_context(self);
    }
}

/// The host of the calling form.
#[derive(Clone, Copy)]
pub(crate) enum EditorHost {
    Modal(ModalState),
    Pane(PaneEditor),
}

impl EditorHost {
    /// The input is saved and the form stays open: leaving or closing it
    /// must not ask about changes that are no longer unsaved.
    pub(crate) fn saved(self) {
        match self {
            Self::Modal(m) => m.saved(),
            Self::Pane(p) => p.touched.set(false),
        }
    }

    /// An edit that fired no `input`/`change` (a row added or taken off, a
    /// file picked in a browser): it counts as unsaved input from now on.
    pub(crate) fn touch(self) {
        match self {
            Self::Modal(m) => m.touch(),
            Self::Pane(p) => {
                if !p.touched.get_untracked() {
                    p.touched.set(true);
                }
            }
        }
    }

    /// Done here. A modal asks about unsaved input first, as its ✕ does; the
    /// pane puts the form back to the row as saved, which is what its Cancel
    /// says.
    pub(crate) fn request_close(self) {
        match self {
            Self::Modal(m) => m.request_close(),
            Self::Pane(p) => p.open.set(false),
        }
    }
}

/// The modal the caller renders inside, else the pane it is embedded in.
pub(crate) fn use_editor_host() -> Option<EditorHost> {
    use_modal()
        .map(EditorHost::Modal)
        .or_else(|| use_context::<PaneEditor>().map(EditorHost::Pane))
}

/// A form's save as its host shows it. In a modal: the form's own "Saving…"
/// and a toast for a refusal, as before. In the pane: the same "Saving…" is
/// the save pill's, and a refusal is said once, in the pill (pointing at the
/// field the refusal names), so "Save and leave" waits for the save and
/// stays when it is refused.
#[derive(Clone, Copy)]
pub(crate) struct FormSave {
    pub(crate) saving: RwSignal<bool>,
    pane: Option<PaneEditor>,
    toasts: Toasts,
}

impl FormSave {
    pub(crate) fn new() -> Self {
        let pane = match use_editor_host() {
            Some(EditorHost::Pane(p)) => Some(p),
            _ => None,
        };
        Self {
            saving: pane.map_or_else(|| RwSignal::new(false), |p| p.saving),
            pane,
            toasts: use_toasts(),
        }
    }

    /// The form is in the pane, where the save pill says how its save went.
    pub(crate) fn in_pane(self) -> bool {
        self.pane.is_some()
    }

    /// A save is on its way: the last refusal is no longer the news.
    pub(crate) fn begin(self) {
        self.saving.set(true);
        self.clear();
    }

    /// Its answer came.
    pub(crate) fn end(self) {
        self.saving.try_set(false);
    }

    /// A save that goes no further: the form's own check refused it
    /// (`field`: the request field it is about, if one).
    pub(crate) fn refused(self, msg: impl Into<String>, field: Option<&str>) {
        let msg = msg.into();
        match self.pane {
            Some(p) => {
                p.error.try_set(Some(msg));
                p.error_field.try_set(field.map(str::to_string));
            }
            None => self.toasts.err(msg),
        }
    }

    /// The gateway refused the save.
    pub(crate) fn failed(self, e: &crate::api::Error) {
        self.refused(e.to_string(), e.field());
    }

    /// Nothing to say any more.
    pub(crate) fn clear(self) {
        if let Some(p) = self.pane {
            p.error.try_set(None);
            p.error_field.try_set(None);
        }
    }
}
