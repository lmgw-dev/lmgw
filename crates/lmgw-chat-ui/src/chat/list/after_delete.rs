//! Which conversation takes a deleted one's place in the list: the one the
//! focus goes to, and the one that opens when the deleted conversation was
//! the open one.

use super::ListItem;

/// The conversation after `id` among the rows on screen, else the one before
/// it; `None` when it was the only one, or is not listed. A conversation in
/// a folder is followed by one in the same folder, one outside any folder by
/// another outside any; never a row the list does not show (a folded
/// folder's, one the filter hides).
pub(crate) fn after_delete(shown: &[ListItem], id: i64) -> Option<i64> {
    let rows: Vec<(i64, Option<i64>)> = shown
        .iter()
        .filter_map(|i| match i {
            ListItem::Row { thread, nested, .. } => {
                Some((thread.id, nested.then_some(thread.folder_id).flatten()))
            }
            _ => None,
        })
        .collect();
    let at = rows.iter().position(|(t, _)| *t == id)?;
    let folder = rows[at].1;
    let same = |r: &&(i64, Option<i64>)| r.1 == folder;
    rows[at + 1..]
        .iter()
        .find(same)
        .or_else(|| rows[..at].iter().rev().find(same))
        .map(|(t, _)| *t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::ChatThread;

    fn row(id: i64, folder: Option<i64>) -> ListItem {
        ListItem::Row {
            thread: ChatThread {
                id,
                folder_id: folder,
                ..Default::default()
            },
            nested: folder.is_some(),
            folder: None,
            when: String::new(),
            when_title: String::new(),
        }
    }

    fn head(label: &str) -> ListItem {
        ListItem::Head(label.to_string(), 0)
    }

    #[test]
    fn the_next_row_takes_over_else_the_one_before_else_none() {
        let list = [
            head("Today"),
            row(1, None),
            row(2, None),
            head("Yesterday"),
            row(3, None),
        ];
        assert_eq!(after_delete(&list, 1), Some(2), "first");
        assert_eq!(
            after_delete(&list, 2),
            Some(3),
            "middle, across a date heading"
        );
        assert_eq!(after_delete(&list, 3), Some(2), "last");
        assert_eq!(
            after_delete(&[head("Today"), row(1, None)], 1),
            None,
            "only row"
        );
        assert_eq!(after_delete(&list, 9), None, "not listed");
    }

    #[test]
    fn a_folder_keeps_to_its_own_rows() {
        let folder = |id| {
            ListItem::Folder(crate::chat_folders::FolderRow {
                info: crate::chat_folders::FolderInfo {
                    id,
                    ..Default::default()
                },
                shown: 0,
                collapsed: false,
            })
        };
        let list = [
            folder(7),
            row(1, Some(7)),
            row(2, Some(7)),
            folder(8),
            row(3, Some(8)),
            head("Today"),
            row(4, None),
        ];
        assert_eq!(after_delete(&list, 1), Some(2));
        assert_eq!(
            after_delete(&list, 2),
            Some(1),
            "last in its folder: the one before"
        );
        assert_eq!(after_delete(&list, 3), None, "alone in its folder");
        assert_eq!(
            after_delete(&list, 4),
            None,
            "the only one outside a folder"
        );
    }

    #[test]
    fn a_filtered_list_offers_only_what_it_shows() {
        // The filter shows 2 and 5 of 1..=5: 3 and 4 are not on screen.
        let list = [head("Today"), row(2, None), row(5, None)];
        assert_eq!(after_delete(&list, 2), Some(5));
        assert_eq!(after_delete(&list, 5), Some(2));
    }
}
