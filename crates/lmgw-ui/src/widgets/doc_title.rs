//! The document's title, from what the page shows: "<record> — <page> —
//! lmgw" ("gemma4-12b — Models — lmgw"), "<page> — lmgw" without a record,
//! "lmgw" with neither. It is what a browser tab, its history and a screen
//! reader's page-change announcement say.
//!
//! The page's name comes from its header bar ([`super::PageFrame`],
//! [`super::HeadBar`], the list pane's `ListHead`), the record's from the
//! detail's header bar (`nav_split::DetailHead`). A route without either
//! names itself with [`use_doc_page`] (the Chat's route). Each claim holds
//! while its component is mounted; the newest claim of a slot wins, and a
//! component going away clears only its own.

use std::sync::atomic::{AtomicU64, Ordering};

use leptos::prelude::*;

/// One slot: the claim holding it and its text.
type Slot = RwSignal<Option<(u64, String)>>;

/// The two slots.
#[derive(Clone, Copy)]
struct DocTitle {
    page: Slot,
    record: Slot,
}

static NEXT_CLAIM: AtomicU64 = AtomicU64::new(1);

/// Install the title and keep `document.title` on it. Once, in `App`.
pub fn provide_doc_title() {
    let t = DocTitle {
        page: RwSignal::new(None),
        record: RwSignal::new(None),
    };
    provide_context(t);
    // Written once a frame, from what the slots hold then: on a route change
    // the new page claims its slots before the old one's head lets go of its
    // record, and a write per change would name the old record with the new
    // page for a moment ("Models — Upstreams — lmgw").
    let queued = StoredValue::new(false);
    Effect::new(move |_| {
        t.page.track();
        t.record.track();
        if queued.get_value() {
            return;
        }
        queued.set_value(true);
        request_animation_frame(move || {
            queued.set_value(false);
            let page = t
                .page
                .with_untracked(|p| p.as_ref().map(|(_, s)| s.clone()));
            let record = t
                .record
                .with_untracked(|r| r.as_ref().map(|(_, s)| s.clone()));
            let title = compose(record.as_deref(), page.as_deref());
            if document().title() != title {
                document().set_title(&title);
            }
        });
    });
}

/// "<record> — <page> — lmgw", leaving out what is unset or blank, and a
/// record named as its page (a list's status page, "Models").
fn compose(record: Option<&str>, page: Option<&str>) -> String {
    let record = record.filter(|r| page.is_none_or(|p| p.trim() != r.trim()));
    let parts: Vec<&str> = [record, page]
        .into_iter()
        .flatten()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .chain(["lmgw"])
        .collect();
    parts.join(" \u{2014} ")
}

fn claim(slot: fn(DocTitle) -> Slot, text: Signal<String>) {
    let Some(t) = use_context::<DocTitle>() else {
        return;
    };
    let slot = slot(t);
    let id = NEXT_CLAIM.fetch_add(1, Ordering::Relaxed);
    Effect::new(move |_| {
        let s = text.get();
        slot.set(Some((id, s)));
    });
    on_cleanup(move || {
        slot.try_update(|s| {
            if s.as_ref().is_some_and(|(i, _)| *i == id) {
                *s = None;
            }
        });
    });
}

/// The page's name in the document title while the calling component is
/// mounted. The header bars call it; a route without one calls it itself:
///
/// ```ignore
/// crate::widgets::use_doc_page(Signal::stored("Chat".to_string()));
/// ```
pub fn use_doc_page(title: Signal<String>) {
    claim(|t| t.page, title);
}

/// The shown record's name before the page's (a model, an upstream, a
/// thread) while the calling component is mounted; blank leaves it out:
///
/// ```ignore
/// crate::widgets::use_doc_record(Signal::derive(move || thread_title.get()));
/// ```
pub fn use_doc_record(title: Signal<String>) {
    claim(|t| t.record, title);
}

#[cfg(test)]
mod tests {
    use super::compose;

    #[test]
    fn the_title_names_the_record_then_the_page() {
        assert_eq!(
            compose(Some("gemma4-12b"), Some("Models")),
            "gemma4-12b \u{2014} Models \u{2014} lmgw"
        );
        assert_eq!(compose(None, Some("Overview")), "Overview \u{2014} lmgw");
        assert_eq!(compose(Some("  "), Some("Chat")), "Chat \u{2014} lmgw");
        assert_eq!(compose(None, None), "lmgw");
        assert_eq!(
            compose(Some("Models"), Some("Models")),
            "Models \u{2014} lmgw"
        );
    }
}
