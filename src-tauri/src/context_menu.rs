//! The window's right-click menu: WebKit's own, less what makes it a
//! browser's.
//!
//! On a button or an empty pane WebKit offers Back, Forward and Reload: a web
//! page's menu, where a desktop app has none. Those go, and with nothing left
//! no menu opens at all. What does a desktop job stays: cut, copy, paste and
//! spelling in a text field, Copy on selected text, copy and save on an
//! image, Copy Link on a link that leaves the app, a media element's
//! controls. An address on the app's own origin is the gateway's internal
//! one, worth nothing outside the app: a link to one of its pages (a sidebar
//! item) loses Copy Link, one of its images Copy Image Address, and selected
//! text Copy Link with Highlight. A debug build keeps Inspect Element beside
//! those, its way into the web inspector, but not as a menu of its own: a
//! pane gets none there either. A release build has no inspector.

use webkit2gtk::{
    glib, ContextMenuAction, ContextMenuExt, ContextMenuItemExt, HitTestResultExt, WebViewExt,
};

/// Installs the trim on the window's webview, right after it is built.
pub(crate) fn install(window: &tauri::WebviewWindow) {
    let result = window.with_webview(|platform| {
        platform
            .inner()
            .connect_context_menu(|view, menu, _event, hit| {
                let page = view.uri();
                let own = |uri: Option<glib::GString>| match (uri, &page) {
                    (Some(uri), Some(page)) => same_origin(&uri, page),
                    _ => false,
                };
                let own = Own {
                    link: own(hit.link_uri()),
                    image: own(hit.image_uri()),
                };
                let items = menu.items();
                let entries: Vec<Entry> = items
                    .iter()
                    .map(|item| {
                        if item.is_separator() {
                            Entry::Separator
                        } else {
                            Entry::Action(item.stock_action())
                        }
                    })
                    .collect();
                for (item, keep) in items.iter().zip(kept(&entries, own)) {
                    if !keep {
                        menu.remove(item);
                    }
                }
                // true: handled, so an emptied menu does not open.
                menu.n_items() == 0
            });
    });
    if let Err(e) = result {
        tracing::warn!("right-click menu left as WebKit's: {e}");
    }
}

/// What under the pointer is on the page's own origin: its address is the
/// gateway's internal one, worth nothing outside the app.
#[derive(Clone, Copy, Debug, Default)]
struct Own {
    link: bool,
    image: bool,
}

#[derive(Clone, Copy, Debug)]
enum Entry {
    Separator,
    Action(ContextMenuAction),
}

/// A browser's navigation and window actions. The new-window ones would open
/// the system browser on the gateway's own pages (main.rs, on_new_window).
fn browser_only(action: ContextMenuAction) -> bool {
    use ContextMenuAction as A;
    match action {
        A::GoBack
        | A::GoForward
        | A::Stop
        | A::Reload
        | A::OpenLink
        | A::OpenLinkInNewWindow
        | A::DownloadLinkToDisk
        | A::OpenImageInNewWindow
        | A::OpenFrameInNewWindow
        | A::OpenVideoInNewWindow
        | A::OpenAudioInNewWindow => true,
        A::InspectElement => !cfg!(debug_assertions),
        _ => false,
    }
}

/// Whether `link` is on the page's own origin (scheme, host and port): one
/// of the app's own pages.
fn same_origin(link: &str, page: &str) -> bool {
    match (link.parse::<tauri::Url>(), page.parse::<tauri::Url>()) {
        (Ok(link), Ok(page)) => link.origin() == page.origin() && link.origin().is_tuple(),
        _ => false,
    }
}

/// Which entries stay: no browser action, no copy of an address on the
/// app's own origin (Copy Link on a link to one of its pages, Copy Image
/// Address on one of its images: `own`; Copy Link with Highlight), and a
/// separator only between two items that stay. Inspect Element alone is no
/// menu.
fn kept(entries: &[Entry], own: Own) -> Vec<bool> {
    let mut keep: Vec<bool> = entries
        .iter()
        .map(|e| match e {
            Entry::Separator => true,
            Entry::Action(ContextMenuAction::CopyLinkToClipboard) if own.link => false,
            Entry::Action(ContextMenuAction::CopyImageUrlToClipboard) if own.image => false,
            // WebKit's items without a stock action of their own: on
            // selected text Copy Link with Highlight (WebKitGTK 2.54), a
            // link to the page itself, which is always the gateway's. The
            // shell adds no items of its own. Every item WebKitGTK 2.54
            // showed in this window has a stock action but that one, so this
            // drops any such item a later WebKitGTK adds as well: read its
            // menus again after a WebKitGTK update.
            Entry::Action(ContextMenuAction::Custom) => false,
            Entry::Action(a) => !browser_only(*a),
        })
        .collect();
    // An item that stays, seen since the last separator kept.
    let mut item_before = false;
    for (i, e) in entries.iter().enumerate() {
        match e {
            Entry::Separator => {
                keep[i] = keep[i] && item_before;
                if keep[i] {
                    item_before = false;
                }
            }
            Entry::Action(_) => item_before |= keep[i],
        }
    }
    // A separator kept with no item after it.
    for i in (0..entries.len()).rev() {
        match entries[i] {
            Entry::Separator => keep[i] = false,
            Entry::Action(_) if keep[i] => break,
            Entry::Action(_) => {}
        }
    }
    let only_inspect = entries.iter().zip(&keep).all(|(e, k)| match e {
        Entry::Action(a) => !k || *a == ContextMenuAction::InspectElement,
        Entry::Separator => !k,
    });
    if only_inspect {
        keep.iter_mut().for_each(|k| *k = false);
    }
    keep
}

#[cfg(test)]
mod tests {
    use super::*;
    use ContextMenuAction as A;
    use Entry::{Action, Separator};

    const OWN_LINK: Own = Own {
        link: true,
        image: false,
    };

    #[test]
    fn a_pane_gets_no_menu() {
        let page = [Action(A::GoBack), Action(A::GoForward), Action(A::Reload)];
        assert_eq!(kept(&page, Own::default()), [false, false, false]);
        // A debug build's pane: Inspect Element would be all that is left.
        let debug = [
            Action(A::GoBack),
            Action(A::Reload),
            Separator,
            Action(A::InspectElement),
        ];
        assert_eq!(kept(&debug, Own::default()), [false, false, false, false]);
    }

    #[test]
    fn inspect_element_stays_beside_a_real_action_in_debug_builds() {
        let text = [Action(A::Copy), Separator, Action(A::InspectElement)];
        let want = cfg!(debug_assertions);
        assert_eq!(kept(&text, Own::default()), [true, want, want]);
    }

    #[test]
    fn a_text_field_keeps_its_editing_actions() {
        let field = [
            Action(A::Cut),
            Action(A::Copy),
            Action(A::Paste),
            Action(A::Delete),
            Separator,
            Action(A::SelectAll),
        ];
        assert!(kept(&field, Own::default()).iter().all(|k| *k));
    }

    #[test]
    fn a_link_keeps_copy_link_and_no_dangling_separator() {
        let link = [
            Action(A::OpenLink),
            Action(A::OpenLinkInNewWindow),
            Action(A::DownloadLinkToDisk),
            Action(A::CopyLinkToClipboard),
            Separator,
            Action(A::GoBack),
            Action(A::Reload),
        ];
        assert_eq!(
            kept(&link, Own::default()),
            [false, false, false, true, false, false, false]
        );
    }

    #[test]
    fn a_link_to_the_apps_own_page_gets_no_menu() {
        let link = [
            Action(A::OpenLink),
            Action(A::CopyLinkToClipboard),
            Separator,
            Action(A::GoBack),
        ];
        assert_eq!(kept(&link, OWN_LINK), [false, false, false, false]);
        // A debug build's Inspect Element alone is no menu either.
        let debug = [
            Action(A::CopyLinkToClipboard),
            Separator,
            Action(A::InspectElement),
        ];
        assert_eq!(kept(&debug, OWN_LINK), [false, false, false]);
    }

    #[test]
    fn an_image_of_the_apps_own_keeps_copy_and_save_but_not_its_address() {
        let image = [
            Action(A::OpenImageInNewWindow),
            Action(A::DownloadImageToDisk),
            Action(A::CopyImageToClipboard),
            Action(A::CopyImageUrlToClipboard),
        ];
        let own = Own {
            link: false,
            image: true,
        };
        assert_eq!(kept(&image, own), [false, true, true, false]);
        // An image from elsewhere keeps its address.
        assert_eq!(kept(&image, Own::default()), [false, true, true, true]);
    }

    #[test]
    fn selected_text_keeps_copy_but_not_a_link_to_the_page() {
        let text = [
            Action(A::Copy),
            Action(A::Custom),
            Separator,
            Action(A::Reload),
        ];
        assert_eq!(kept(&text, Own::default()), [true, false, false, false]);
    }

    #[test]
    fn own_links_are_the_pages_origin() {
        let page = "http://127.0.0.1:8001/chat";
        assert!(same_origin("http://127.0.0.1:8001/settings", page));
        assert!(same_origin("http://127.0.0.1:8001/", page));
        assert!(!same_origin("http://127.0.0.1:9000/", page), "another port");
        assert!(
            !same_origin("https://127.0.0.1:8001/", page),
            "another scheme"
        );
        assert!(!same_origin("https://example.org/", page));
        assert!(!same_origin("mailto:a@b.c", page));
        assert!(!same_origin("not a url", page));
        assert!(
            !same_origin("data:text/html,x", "data:text/html,x"),
            "opaque origins"
        );
    }

    #[test]
    fn separators_stay_only_between_kept_items() {
        let menu = [
            Separator,
            Action(A::Reload),
            Separator,
            Action(A::Copy),
            Separator,
            Separator,
            Action(A::CopyImageToClipboard),
            Separator,
        ];
        assert_eq!(
            kept(&menu, Own::default()),
            [false, false, false, true, true, false, true, false]
        );
    }

    #[test]
    fn inspect_element_stays_in_debug_builds_only() {
        assert_eq!(browser_only(A::InspectElement), !cfg!(debug_assertions));
    }
}
