//! The thread list is one Tab stop, as a KDE or GTK list is: exactly one
//! row has `tabindex="0"`, the row focused last, else the open
//! conversation's, else the first; every other row and every row's menu
//! button is out of the Tab order (still clickable). The arrow keys move the
//! focus from row to row (`list_keys`), and so the stop with it. On a row,
//! Shift+F10 or the Menu key opens that row's menu on its first item; when
//! the menu closes with the focus on its button, the focus goes back to the
//! row. Folder heads are rows too.

use leptos::prelude::*;
use wasm_bindgen::JsCast;

/// A row of the list: a conversation or a folder's head.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RowKey {
    Thread(i64),
    Folder(i64),
}

impl RowKey {
    /// The selector of its focusable row.
    fn selector(self) -> String {
        match self {
            RowKey::Thread(id) => format!(".thread-row[data-thread=\"{id}\"]"),
            RowKey::Folder(id) => format!(".thread-folder[data-folder-id=\"{id}\"]"),
        }
    }
}

/// Which row holds the stop: `last` while it is listed, else the open
/// conversation's row, else the first.
pub(crate) fn pick_stop(
    order: &[RowKey],
    last: Option<RowKey>,
    open: Option<i64>,
) -> Option<RowKey> {
    last.filter(|k| order.contains(k))
        .or_else(|| open.map(RowKey::Thread).filter(|k| order.contains(k)))
        .or_else(|| order.first().copied())
}

/// The row after `gone` in `order`, else the one before it; `None` when it
/// was the only one or is not listed.
pub(crate) fn neighbour(order: &[RowKey], gone: RowKey) -> Option<RowKey> {
    let at = order.iter().position(|k| *k == gone)?;
    order
        .get(at + 1)
        .or_else(|| at.checked_sub(1).and_then(|i| order.get(i)))
        .copied()
}

/// The list's Tab stop. `Copy`; provided by the list for the folder heads.
#[derive(Clone, Copy)]
pub(crate) struct Roving {
    last: RwSignal<Option<RowKey>>,
    stop: Memo<Option<RowKey>>,
    /// The row the focus is in (the row, its rename box or its menu), until
    /// it leaves the list for something else ([`keep_focus`]).
    had: StoredValue<Option<RowKey>>,
}

impl Roving {
    pub(crate) fn new(order: Memo<Vec<RowKey>>, open: Memo<Option<i64>>) -> Self {
        let last = RwSignal::new(None);
        let stop = Memo::new(move |_| order.with(|o| pick_stop(o, last.get(), open.get())));
        Self {
            last,
            stop,
            had: StoredValue::new(None),
        }
    }

    /// The row's `tabindex` (tracked).
    pub(crate) fn tabindex(self, key: RowKey) -> &'static str {
        if self.stop.get() == Some(key) {
            "0"
        } else {
            "-1"
        }
    }

    /// The row took the focus: it is the stop now.
    pub(crate) fn focused(self, key: RowKey) {
        self.last.set(Some(key));
    }

    /// Focus row `key` once the frames after a dialog's close have passed
    /// (the dialog hands the focus back to its opener first). Where the list
    /// is folded away, the composer takes it.
    pub(crate) fn focus_later(self, key: RowKey) {
        let last = self.last;
        request_animation_frame(move || {
            request_animation_frame(move || {
                let Some(el) = document()
                    .query_selector(&format!(".thread-list {}", key.selector()))
                    .ok()
                    .flatten()
                    .and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok())
                    .filter(|e| e.get_bounding_client_rect().width() > 0.0)
                else {
                    super::super::focus_composer();
                    return;
                };
                last.try_set(Some(key));
                lmgw_ui_kit::widgets::focus_el(&el);
            });
        });
    }
}

/// The rows the list's keys act on (`list_keys`' too).
const ROWS: &str = ".thread-row, .thread-folder";

/// The row `el` is, by its data attributes.
fn key_of(el: &web_sys::Element) -> Option<RowKey> {
    if let Some(id) = el.get_attribute("data-thread").and_then(|v| v.parse().ok()) {
        return Some(RowKey::Thread(id));
    }
    el.get_attribute("data-folder-id")
        .and_then(|v| v.parse().ok())
        .map(RowKey::Folder)
}

fn target_el(ev: &web_sys::Event) -> Option<web_sys::Element> {
    ev.target()
        .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
}

/// A key inside the list: Shift+F10 or the Menu key on a row opens the menu
/// beside it (the row's next sibling) on its first item. Whether it did.
pub(crate) fn on_list_key(ev: &web_sys::KeyboardEvent) -> bool {
    let wants = (ev.key() == "F10" && ev.shift_key()) || ev.key() == "ContextMenu";
    if !wants || ev.ctrl_key() || ev.alt_key() || ev.meta_key() {
        return false;
    }
    let Some(row) = target_el(ev).filter(|t| t.matches(ROWS).unwrap_or(false)) else {
        return false;
    };
    let Some(btn) = row
        .next_element_sibling()
        .and_then(|m| m.query_selector(".row-menu-btn").ok().flatten())
        .and_then(|b| b.dyn_into::<web_sys::HtmlElement>().ok())
    else {
        return false;
    };
    ev.prevent_default();
    // A click with no pointer press: the kit's menu opens on its first item.
    btn.click();
    true
}

/// A focus inside the list: a row that takes it is the stop from then on;
/// a focus on a closed menu's button (Esc, Tab, a pick that moved it nowhere
/// else) goes on to the row beside it, the next frame.
pub(crate) fn on_list_focusin(ev: &web_sys::FocusEvent, roving: Roving) {
    let Some(el) = target_el(ev) else {
        return;
    };
    let row = el
        .closest(".thread-item")
        .ok()
        .flatten()
        .and_then(|i| i.first_element_child())
        .and_then(|r| key_of(&r));
    roving.had.set_value(row);
    if el.matches(ROWS).unwrap_or(false) {
        if let Some(k) = key_of(&el) {
            roving.focused(k);
        }
        return;
    }
    let Some(btn) = el
        .dyn_into::<web_sys::HtmlElement>()
        .ok()
        .filter(|b| b.matches(".thread-row-menu .row-menu-btn").unwrap_or(false))
    else {
        return;
    };
    to_row_once_closed(btn, 3);
}

/// The focus is on a row's menu button: once its menu is closed, it goes on
/// to the row. The button may still say "expanded" in the frame after the
/// focus came back to it (WebKitGTK hands the focus back before the menu's
/// state follows), so an open state is looked at again for a few frames.
fn to_row_once_closed(btn: web_sys::HtmlElement, frames: u8) {
    request_animation_frame(move || {
        let on_it = document()
            .active_element()
            .is_some_and(|a| AsRef::<web_sys::Element>::as_ref(&btn) == &a);
        if !on_it {
            return;
        }
        if btn.get_attribute("aria-expanded").as_deref() == Some("true") {
            if frames > 0 {
                to_row_once_closed(btn, frames - 1);
            }
            return;
        }
        let row = btn
            .closest(".thread-item")
            .ok()
            .flatten()
            .and_then(|i| i.first_element_child())
            .and_then(|r| r.dyn_into::<web_sys::HtmlElement>().ok());
        if let Some(r) = row {
            lmgw_ui_kit::widgets::focus_el(&r);
        }
    });
}

/// The focus left an element of the list: for something outside it, the
/// list no longer has it. A focus that went nowhere (a row taken out and put
/// back by a reorder, the window left) is kept for [`keep_focus`].
pub(crate) fn on_list_focusout(
    ev: &web_sys::FocusEvent,
    list: NodeRef<leptos::html::Div>,
    roving: Roving,
) {
    let Some(to) = ev
        .related_target()
        .and_then(|t| t.dyn_into::<web_sys::Node>().ok())
    else {
        return;
    };
    let inside = list
        .get_untracked()
        .is_some_and(|l| AsRef::<web_sys::Node>::as_ref(&l).contains(Some(&to)));
    if !inside {
        roving.had.set_value(None);
    }
}

/// A row the list moves (a reorder from another client while nothing holds
/// the rows, `hold`) loses the focus to the document: when the rows change
/// and the focus is lost while a row had it, that row takes it back, without
/// a scroll. A press outside the list lets it go; a rename box takes its
/// focus back itself (`chat_rename`).
pub(crate) fn keep_focus(
    list: NodeRef<leptos::html::Div>,
    rows: Memo<Vec<RowKey>>,
    roving: Roving,
) {
    let had = roving.had;
    let press = window_event_listener(leptos::ev::pointerdown, move |ev| {
        let Some(to) = ev.target().and_then(|t| t.dyn_into::<web_sys::Node>().ok()) else {
            return;
        };
        let inside = list
            .try_get_untracked()
            .flatten()
            .is_some_and(|l| AsRef::<web_sys::Node>::as_ref(&l).contains(Some(&to)));
        if !inside {
            had.try_set_value(None);
        }
    });
    on_cleanup(move || press.remove());
    Effect::new(move |_| {
        rows.track();
        request_animation_frame(move || {
            let Some(Some(key)) = had.try_get_value() else {
                return;
            };
            let listed = rows
                .try_with_untracked(|r| r.contains(&key))
                .unwrap_or(false);
            let away = !document().has_focus().unwrap_or(true);
            if !listed || away || !lmgw_ui_kit::widgets::focus_lost() {
                return;
            }
            let Some(l) = list.try_get_untracked().flatten() else {
                return;
            };
            if matches!(
                l.query_selector(".thread-rename, .folder-rename"),
                Ok(Some(_))
            ) {
                return;
            }
            if let Some(el) = l
                .query_selector(&key.selector())
                .ok()
                .flatten()
                .and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok())
            {
                roving.last.try_set(Some(key));
                lmgw_ui_kit::widgets::focus_el(&el);
            }
        });
    });
}

/// The rows' menu buttons out of the Tab order, each time the rows change
/// (a frame after, once they are drawn).
pub(crate) fn menus_out_of_tab(list: NodeRef<leptos::html::Div>, rows: Memo<Vec<RowKey>>) {
    Effect::new(move |_| {
        rows.track();
        request_animation_frame(move || {
            let Some(el) = list.try_get_untracked().flatten() else {
                return;
            };
            if let Ok(found) = el.query_selector_all(".thread-row-menu button") {
                for i in 0..found.length() {
                    if let Some(b) = found
                        .item(i)
                        .and_then(|n| n.dyn_into::<web_sys::Element>().ok())
                    {
                        let _ = b.set_attribute("tabindex", "-1");
                    }
                }
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use RowKey::{Folder, Thread};

    #[test]
    fn the_stop_is_the_last_focused_row_else_the_open_one_else_the_first() {
        let order = [Folder(1), Thread(5), Thread(7)];
        assert_eq!(pick_stop(&order, Some(Thread(7)), Some(5)), Some(Thread(7)));
        assert_eq!(pick_stop(&order, Some(Thread(9)), Some(5)), Some(Thread(5)));
        assert_eq!(pick_stop(&order, None, Some(9)), Some(Folder(1)));
        assert_eq!(pick_stop(&[], None, Some(5)), None);
    }

    #[test]
    fn after_a_delete_the_next_row_takes_over_else_the_previous() {
        let order = [Thread(1), Folder(2), Thread(3)];
        assert_eq!(neighbour(&order, Thread(1)), Some(Folder(2)));
        assert_eq!(neighbour(&order, Thread(3)), Some(Folder(2)));
        assert_eq!(neighbour(&[Thread(1)], Thread(1)), None);
        assert_eq!(neighbour(&order, Thread(9)), None);
    }
}
