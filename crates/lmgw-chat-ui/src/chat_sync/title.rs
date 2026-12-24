//! The open conversation's title follows its row in the list: one title for
//! the list and the head. A conversation's title is written after its first
//! reply (by its own model, or a rename on another client), and the list
//! learns it from its row as soon as the row is read, while a read of the
//! open thread waits until the page's own reply has streamed (`chat_sync`'s
//! module doc). Without this the head kept the old title until then.
//!
//! Only the title is taken from the row: the rest of the open thread (its
//! settings, its model) is the open thread's own read's to take
//! ([`super::rules::row_take`]), and a row that names the same title changes
//! nothing.

use leptos::prelude::*;

use super::Follow;

/// The title the head should take from `listed`, the open thread's row as
/// listed, where the page holds `held`: `None` when it holds that one
/// already, or the row is not listed (yet).
pub(super) fn taken(held: &str, listed: Option<&str>) -> Option<String> {
    listed.filter(|t| *t != held).map(str::to_string)
}

/// Follow the open thread's row title for the page's lifetime.
pub(super) fn follow(f: Follow) {
    let listed = Memo::new(move |_| {
        let id = f.current_id.get()?;
        let find =
            |v: &Vec<super::ChatThread>| v.iter().find(|t| t.id == id).map(|t| t.title.clone());
        f.list
            .threads
            .with(find)
            .or_else(|| f.list.temporary.with(find))
    });
    Effect::new(move |_| {
        let listed = listed.get();
        let Some(id) = f.current_id.get_untracked() else {
            return;
        };
        let title = f.current.with_untracked(|c| {
            c.as_ref()
                .filter(|t| t.id == id)
                .and_then(|t| taken(&t.title, listed.as_deref()))
        });
        if let Some(title) = title {
            f.current.update(|c| {
                if let Some(t) = c.as_mut().filter(|t| t.id == id) {
                    t.title = title;
                }
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_head_takes_a_title_the_list_has_and_it_lacks() {
        assert_eq!(
            taken("New conversation", Some("Explain the tides")).as_deref(),
            Some("Explain the tides")
        );
        assert_eq!(taken("Explain the tides", Some("Explain the tides")), None);
        assert_eq!(taken("Explain the tides", None), None, "not listed: kept");
    }
}
