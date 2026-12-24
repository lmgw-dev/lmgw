//! While a rename box or a row's menu is open in the list, its rows stay where
//! they stand. A change from another client (a reply in another
//! conversation, a pin, an archive, a settings change) reorders the list, and
//! a reorder moves rows in the document: a moved element loses the focus,
//! and a moved menu closes. So while such an edit is open, rows that came
//! are added and rows that went are taken out, and the order catches up when
//! the box or the menu closes.

use std::collections::HashSet;

/// `now`'s items in `before`'s order: every key of `before` that `now` still
/// has, where it stood; a key new in `now` right after the key that comes
/// before it in `now`, or first when none does.
pub(super) fn held<T: Clone>(before: &[String], now: &[(String, T)]) -> Vec<T> {
    let listed: HashSet<&str> = now.iter().map(|(k, _)| k.as_str()).collect();
    let mut order: Vec<&str> = before
        .iter()
        .map(String::as_str)
        .filter(|k| listed.contains(k))
        .collect();
    let was: HashSet<&str> = order.iter().copied().collect();
    for (i, (k, _)) in now.iter().enumerate() {
        if was.contains(k.as_str()) {
            continue;
        }
        let after = now[..i]
            .iter()
            .rev()
            .find_map(|(p, _)| order.iter().position(|o| *o == p.as_str()));
        order.insert(after.map_or(0, |a| a + 1), k.as_str());
    }
    let by_key: std::collections::HashMap<&str, &T> =
        now.iter().map(|(k, t)| (k.as_str(), t)).collect();
    order
        .into_iter()
        .filter_map(|k| by_key.get(k).map(|t| (*t).clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keyed(keys: &[&str]) -> Vec<(String, String)> {
        keys.iter()
            .map(|k| (k.to_string(), k.to_string()))
            .collect()
    }

    fn keys(v: &[&str]) -> Vec<String> {
        v.iter().map(|k| k.to_string()).collect()
    }

    #[test]
    fn a_reorder_waits_while_rows_that_went_go_and_new_ones_come() {
        // A reply in "c" moved it to the top: nothing moves.
        assert_eq!(
            held(&keys(&["h", "a", "b", "c"]), &keyed(&["h", "c", "a", "b"])),
            keys(&["h", "a", "b", "c"])
        );
        // "b" went, "n" is new after "a".
        assert_eq!(
            held(&keys(&["h", "a", "b", "c"]), &keyed(&["h", "a", "n", "c"])),
            keys(&["h", "a", "n", "c"])
        );
        // A new first row goes first.
        assert_eq!(
            held(&keys(&["a", "b"]), &keyed(&["n", "b", "a"])),
            keys(&["n", "a", "b"])
        );
        assert_eq!(held(&[], &keyed(&["a", "b"])), keys(&["a", "b"]));
        assert!(held(&keys(&["a"]), &keyed(&[])).is_empty());
    }
}
