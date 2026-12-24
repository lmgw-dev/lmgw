//! What a delete does to a list's selection, as Dolphin and libadwaita's
//! lists do: the open record deleted, the next row in the order the list
//! shows takes the selection, else the previous one; another row deleted,
//! the selection stays where it is.

/// The row after `gone` in `order`, else the one before it; `None` when
/// `gone` was the only row or is not in `order`.
pub fn neighbour_after_delete<K: PartialEq + Clone>(order: &[K], gone: &K) -> Option<K> {
    let at = order.iter().position(|k| k == gone)?;
    order
        .get(at + 1)
        .or_else(|| at.checked_sub(1).and_then(|i| order.get(i)))
        .cloned()
}

/// What the list does once a delete went through.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AfterDelete<K> {
    /// Nothing moves: another row than the open record went (the selection,
    /// the address and the open record's unsaved edits stay), or the delete
    /// did not go through.
    Stay,
    /// The open record went: this row takes the selection (`None`: the
    /// list's root), without the unsaved-edits question, since the edits
    /// were the deleted record's.
    Select(Option<K>),
}

/// The plan for deleting `gone`, made before the delete request from the
/// rows as the list shows them (`shown`: its groups, search and folds) and
/// the record the address has open.
pub fn after_delete<K: PartialEq + Clone>(
    shown: &[K],
    gone: &K,
    open: Option<&K>,
) -> AfterDelete<K> {
    if open == Some(gone) {
        AfterDelete::Select(neighbour_after_delete(shown, gone))
    } else {
        AfterDelete::Stay
    }
}

impl<K> AfterDelete<K> {
    /// The plan once the delete answered: one that did not go through
    /// (refused, failed) moves nothing.
    pub fn answered(self, deleted: bool) -> Self {
        if deleted {
            self
        } else {
            AfterDelete::Stay
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{after_delete, neighbour_after_delete, AfterDelete};

    #[test]
    fn the_next_row_takes_it() {
        assert_eq!(neighbour_after_delete(&["a", "b", "c"], &"b"), Some("c"));
        assert_eq!(neighbour_after_delete(&["a", "b", "c"], &"a"), Some("b"));
    }

    #[test]
    fn the_last_row_hands_it_back() {
        assert_eq!(neighbour_after_delete(&["a", "b", "c"], &"c"), Some("b"));
    }

    #[test]
    fn the_only_row_leaves_none() {
        assert_eq!(neighbour_after_delete(&["a"], &"a"), None);
    }

    #[test]
    fn a_row_not_shown_leaves_none() {
        assert_eq!(neighbour_after_delete(&["a", "b"], &"x"), None);
        assert_eq!(neighbour_after_delete::<&str>(&[], &"x"), None);
    }

    /// What the user sees after the delete of `gone` with `open` open and
    /// its editor `dirty`: the record open afterwards, whether a question
    /// was asked, and whether the open record's edits are still there. The
    /// guard is asked only by a move the plan does not make (`Select` goes
    /// without the question; `Stay` makes no move at all).
    fn seen(
        shown: &[&'static str],
        gone: &'static str,
        open: Option<&'static str>,
        dirty: bool,
        deleted: bool,
    ) -> (Option<&'static str>, bool, bool) {
        match after_delete(shown, &gone, open.as_ref()).answered(deleted) {
            AfterDelete::Stay => (open, false, dirty),
            AfterDelete::Select(next) => (next, false, false),
        }
    }

    const ROWS: [&str; 4] = ["a", "b", "c", "d"];

    #[test]
    fn the_open_record_deleted_with_unsaved_edits_moves_on_without_asking() {
        assert_eq!(
            seen(&ROWS, "b", Some("b"), true, true),
            (Some("c"), false, false)
        );
    }

    #[test]
    fn the_open_record_deleted_clean_moves_on() {
        assert_eq!(
            seen(&ROWS, "b", Some("b"), false, true),
            (Some("c"), false, false)
        );
    }

    #[test]
    fn another_row_deleted_keeps_the_open_records_unsaved_edits() {
        assert_eq!(
            seen(&ROWS, "c", Some("a"), true, true),
            (Some("a"), false, true)
        );
    }

    #[test]
    fn another_row_deleted_keeps_the_clean_open_record() {
        assert_eq!(
            seen(&ROWS, "c", Some("a"), false, true),
            (Some("a"), false, false)
        );
    }

    #[test]
    fn a_row_deleted_while_none_is_open_selects_none() {
        assert_eq!(seen(&ROWS, "c", None, false, true), (None, false, false));
    }

    #[test]
    fn the_open_last_row_deleted_hands_the_selection_back() {
        assert_eq!(
            seen(&ROWS, "d", Some("d"), true, true),
            (Some("c"), false, false)
        );
        assert_eq!(
            seen(&["d"], "d", Some("d"), false, true),
            (None, false, false)
        );
    }

    #[test]
    fn a_folded_groups_rows_are_passed_over() {
        // "c" sits in a folded group: the list shows a, b, d.
        assert_eq!(
            seen(&["a", "b", "d"], "b", Some("b"), false, true).0,
            Some("d")
        );
    }

    #[test]
    fn a_filtered_list_takes_the_next_hit() {
        // A search shows a and d only.
        assert_eq!(seen(&["a", "d"], "a", Some("a"), false, true).0, Some("d"));
    }

    #[test]
    fn a_delete_that_did_not_go_through_moves_nothing() {
        assert_eq!(
            seen(&ROWS, "b", Some("b"), true, false),
            (Some("b"), false, true)
        );
        assert_eq!(
            seen(&ROWS, "c", Some("a"), true, false),
            (Some("a"), false, true)
        );
        assert_eq!(
            after_delete(&ROWS, &"b", Some(&"b")).answered(false),
            AfterDelete::Stay
        );
    }
}
