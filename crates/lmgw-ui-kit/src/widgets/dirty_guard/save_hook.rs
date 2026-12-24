//! The leave question's "Save and leave": a mounted [`super::super::SaveToast`]
//! hands the guard its Save, and with exactly one draft holding changes the
//! question offers it. A draft is what one Save saves: two pills that show
//! the same draft (a narrow window that keeps the hidden detail's pill
//! mounted beside the list's) are one. Saved, the leave goes on; refused, the
//! question closes and the page stays with the pill saying why.

use std::sync::atomic::{AtomicU64, Ordering};

use leptos::html;
use leptos::prelude::*;

use super::DirtyGuard;

static NEXT_HOOK: AtomicU64 = AtomicU64::new(1);

/// One save pill's Save, as the leave question offers it.
#[derive(Clone, Copy)]
pub(crate) struct SaveHook {
    id: u64,
    /// The page's own save the pill runs: pills that run the same one show
    /// the same draft.
    draft: Callback<()>,
    /// What the pill's Save does (required fields checked first).
    pub save: Callback<()>,
    /// It holds changes.
    pub dirty: Signal<bool>,
    pub saving: Signal<bool>,
    /// Why it cannot save now ("1 field to fix", "Saving…"); `None`: it can.
    pub blocked: Signal<Option<String>>,
    /// The pill, where the focus goes after a refusal.
    pub pill: NodeRef<html::Div>,
}

impl PartialEq for SaveHook {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl DirtyGuard {
    /// Offer a pill's Save in the leave question while the calling component
    /// is mounted.
    pub(crate) fn save_hook(
        &self,
        draft: Callback<()>,
        save: Callback<()>,
        dirty: Signal<bool>,
        saving: Signal<bool>,
        blocked: Signal<Option<String>>,
        pill: NodeRef<html::Div>,
    ) {
        let id = NEXT_HOOK.fetch_add(1, Ordering::Relaxed);
        self.hooks.update(|h| {
            h.push(SaveHook {
                id,
                draft,
                save,
                dirty,
                saving,
                blocked,
                pill,
            })
        });
        let hooks = self.hooks;
        on_cleanup(move || {
            hooks.try_update(|h| h.retain(|x| x.id != id));
        });
    }
}

/// The one draft with changes, when exactly one has them (tracked), as the
/// pill of it that is on screen (else its first pill).
pub(crate) fn the_one_dirty(hooks: RwSignal<Vec<SaveHook>>) -> Option<SaveHook> {
    hooks.with(|h| {
        let dirty: Vec<SaveHook> = h
            .iter()
            .filter(|x| x.dirty.try_get().unwrap_or(false))
            .copied()
            .collect();
        let first = *dirty.first()?;
        if dirty.iter().any(|x| !x.draft.matches(&first.draft)) {
            return None;
        }
        Some(dirty.into_iter().find(on_screen).unwrap_or(first))
    })
}

/// Is the hook's pill drawn (not in a hidden pane)?
fn on_screen(hook: &SaveHook) -> bool {
    hook.pill.try_get_untracked().flatten().is_some_and(|p| {
        let r = p.get_bounding_client_rect();
        r.width() > 0.0 || r.height() > 0.0
    })
}

/// "Save and leave" was pressed with `hook`: follow its save. Once its
/// changes are saved (`dirty` false) the leave goes on (`go_on`); when the
/// save ends, or never starts (a required field is empty), with the changes
/// still unsaved, the question closes, the page stays and the focus goes to
/// the pill's message. Closing the question meanwhile (Esc) stays too: the
/// save finishes, and nothing moves.
pub(crate) fn press(
    hook: SaveHook,
    busy: RwSignal<bool>,
    open: RwSignal<bool>,
    go_on: Callback<()>,
) {
    // A pill that went meanwhile (its page unmounted) has nothing to save.
    if busy.get_untracked()
        || hook.dirty.try_get_untracked().is_none()
        || hook.blocked.try_get_untracked().flatten().is_some()
    {
        return;
    }
    busy.set(true);
    let started = StoredValue::new(false);
    let done = StoredValue::new(false);
    let refused = move || {
        done.set_value(true);
        busy.set(false);
        open.set(false);
        // After the question's own hand-back of the focus.
        request_animation_frame(move || {
            request_animation_frame(move || focus_pill_message(hook.pill));
        });
    };
    Effect::new(move |_| {
        if done.get_value() {
            return;
        }
        // The pill's signals go with its page: a page gone meanwhile ends
        // the press as a refused save would, without moving.
        let (Some(dirty), Some(saving)) = (hook.dirty.try_get(), hook.saving.try_get()) else {
            done.set_value(true);
            busy.set(false);
            return;
        };
        if !open.get() {
            done.set_value(true);
            busy.set(false);
            return;
        }
        if !dirty {
            done.set_value(true);
            busy.set(false);
            go_on.run(());
        } else if saving {
            started.set_value(true);
        } else if started.get_value() {
            refused();
        }
    });
    hook.save.run(());
    // A save that did not start at all (its pill refused it before asking).
    request_animation_frame(move || {
        if !done.try_get_value().unwrap_or(true)
            && !started.try_get_value().unwrap_or(true)
            && !hook.saving.try_get_untracked().unwrap_or(true)
            && hook.dirty.try_get_untracked().unwrap_or(false)
        {
            refused();
        }
    });
}

/// The focus on the pill's message after a refused save: the refusal (a
/// button when it leads to its field), else the first field marked invalid
/// in its pane, else the pill's Save.
fn focus_pill_message(pill: NodeRef<html::Div>) {
    use wasm_bindgen::JsCast;
    let Some(p) = pill.try_get_untracked().flatten() else {
        return;
    };
    let target = p
        .query_selector(".save-toast-err, .save-link")
        .ok()
        .flatten()
        .and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok());
    if let Some(t) = target {
        if !t.has_attribute("tabindex") && t.tag_name() != "BUTTON" {
            let _ = t.set_attribute("tabindex", "-1");
        }
        super::super::focus::focus_el(&t);
        return;
    }
    if super::super::field_fix::focus_first_invalid(p.parent_element().as_ref()) {
        return;
    }
    if let Ok(Some(b)) = p.query_selector(".btn.suggested") {
        if let Ok(b) = b.dyn_into::<web_sys::HtmlElement>() {
            super::super::focus::focus_el(&b);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hook(id: u64, draft: Callback<()>, dirty: bool) -> SaveHook {
        SaveHook {
            id,
            draft,
            save: draft,
            dirty: Signal::stored(dirty),
            saving: Signal::stored(false),
            blocked: Signal::stored(None),
            pill: NodeRef::new(),
        }
    }

    #[test]
    fn one_draft_shown_twice_is_one_thing_to_save() {
        let owner = Owner::new();
        owner.with(|| {
            let page = Callback::new(|()| {});
            let other = Callback::new(|()| {});
            let hooks = RwSignal::new(vec![hook(1, page, true), hook(2, page, true)]);
            // The list's pill and the hidden detail's: one draft.
            assert_eq!(the_one_dirty(hooks).map(|h| h.id), Some(1));
            // Another draft with changes too: nothing to offer.
            hooks.update(|h| h.push(hook(3, other, true)));
            assert!(the_one_dirty(hooks).is_none());
            // That one clean again: the page's draft once more.
            hooks.update(|h| h[2] = hook(3, other, false));
            assert_eq!(the_one_dirty(hooks).map(|h| h.id), Some(1));
            // Nothing with changes.
            hooks.set(vec![hook(1, page, false)]);
            assert!(the_one_dirty(hooks).is_none());
        });
    }
}
