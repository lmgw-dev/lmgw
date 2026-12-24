//! F6 and Shift+F6 move the focus from pane to pane, as KDE and GTK apps
//! do: the sidebar, the list, the detail (on the Chat, its composer), and
//! round again. A pane that is not on screen (the list or the detail of a
//! narrow window) is passed over. The pane the focus is in now decides the
//! next one, so F6 from inside a list goes to the detail; the focus ring
//! shows where it landed. Tab's order is unchanged.
//!
//! Not while a dialog is open or the focus is in an open popover, and not
//! with Ctrl, Alt, AltGr or Meta held; an open popover the focus is not in
//! is closed first. A text field with the focus does not stop it: F6 types
//! nothing.

use leptos::prelude::*;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

/// One pane: what holds it (where the focus is found to be in it) and what
/// takes the focus when F6 lands on it.
struct Pane {
    within: web_sys::Element,
    target: web_sys::HtmlElement,
}

/// Install the keys. Once, in the shell.
pub fn install() {
    let on_key = Closure::<dyn FnMut(web_sys::KeyboardEvent)>::new(on_key);
    let _ = window().add_event_listener_with_callback_and_bool(
        "keydown",
        on_key.as_ref().unchecked_ref(),
        true,
    );
    // The shell lives as long as the page.
    on_key.forget();
}

fn on_key(ev: web_sys::KeyboardEvent) {
    if ev.key() != "F6"
        || ev.ctrl_key()
        || ev.alt_key()
        || ev.meta_key()
        || ev.get_modifier_state("AltGraph")
    {
        return;
    }
    let doc = document();
    if matches!(doc.query_selector("dialog[open]"), Ok(Some(_))) {
        return;
    }
    let active = doc.active_element();
    if active
        .as_ref()
        .and_then(|a| a.closest(":popover-open").ok().flatten())
        .is_some()
    {
        return;
    }
    // An open popover the focus is not in (a menu opened by a click, whose
    // button kept the focus) closes first, as Esc would close it, so it is
    // not left over the page with the focus elsewhere.
    close_popovers();
    let panes = panes();
    if panes.is_empty() {
        return;
    }
    let at = active
        .as_ref()
        .and_then(|a| panes.iter().position(|p| p.within.contains(Some(a))));
    let n = panes.len();
    let to = match (at, ev.shift_key()) {
        (Some(i), false) => (i + 1) % n,
        (Some(i), true) => (i + n - 1) % n,
        (None, false) => 0,
        (None, true) => n - 1,
    };
    ev.prevent_default();
    let target = &panes[to].target;
    // A scroller or a list without a Tab stop takes the focus from code.
    if !target.has_attribute("tabindex") && target.tab_index() < 0 {
        let _ = target.set_attribute("tabindex", "-1");
    }
    let opts = web_sys::FocusOptions::new();
    opts.set_focus_visible(true);
    let _ = target.focus_with_options(&opts);
}

/// The panes on screen now, in F6's order.
fn panes() -> Vec<Pane> {
    let doc = document();
    let one = |sel: &str| -> Option<web_sys::Element> {
        let list = doc.query_selector_all(sel).ok()?;
        (0..list.length())
            .filter_map(|i| list.item(i))
            .filter_map(|n| n.dyn_into::<web_sys::Element>().ok())
            .find(shown)
    };
    let html = |el: web_sys::Element| el.dyn_into::<web_sys::HtmlElement>().ok();
    let mut out = Vec::new();

    // The sidebar: its current page (on the rail, the entry whose flyout
    // holds it), else its first entry. Not while signed out: its pages are
    // inert then.
    if let Some(side) = one("nav.sidebar").filter(|s| !signed_out(s)) {
        let item = one("nav.sidebar .nav-scroll [aria-current=\"page\"]")
            .or_else(|| one("nav.sidebar .nav-scroll .holds-current"))
            .or_else(|| one("nav.sidebar .nav-scroll .nav-item"));
        if let Some(target) = item.and_then(html) {
            out.push(Pane {
                within: side,
                target,
            });
        }
    }
    let Some(content) = one("main.content") else {
        return out;
    };
    // The Chat is known by its route, not by its thread list, which a
    // narrow window folds away.
    let chat = one("main.content .chat-route").is_some();
    // The list: its selected row when the row takes the focus, else the
    // list; on the Chat, the thread list's Tab stop, else the list, when
    // the thread list is shown.
    let list = if chat {
        one("main.content .thread-list").map(|tl| {
            let within = tl
                .closest(".thread-pane")
                .ok()
                .flatten()
                .unwrap_or_else(|| tl.clone());
            let target = one("main.content .thread-list [tabindex=\"0\"]").unwrap_or(tl);
            (within, target)
        })
    } else {
        one("main.content .mlist-pane").and_then(|pane| {
            one("main.content .mlist .lrow.sel")
                .filter(|r| {
                    r.dyn_ref::<web_sys::HtmlElement>()
                        .is_some_and(|r| r.tab_index() >= 0)
                })
                .or_else(|| one("main.content .mlist"))
                .map(|t| (pane, t))
        })
    };
    // A page with a list has its detail beside it, or (a narrow window
    // showing the list) none on screen.
    let split = chat || one("main.content .mlist-pane").is_some();
    if let Some((within, t)) = list {
        if let Some(target) = html(t) {
            out.push(Pane { within, target });
        }
    }
    // The detail: its scroller, else the page's; on the Chat, the composer.
    let detail = if chat {
        one("main.content .composer-input")
    } else {
        one("main.content .mdetail-scroll")
            .or_else(|| one("main.content .detail-scroll"))
            .or_else(|| one("main.content .page-body"))
    }
    .or_else(|| (!split).then(|| content.clone()));
    if let Some(target) = detail.and_then(html) {
        // Everything of the content but the list belongs to it (the list
        // comes first in the order, so it is found first).
        out.push(Pane {
            within: content,
            target,
        });
    }
    out
}

/// Close every open popover, the last opened first.
fn close_popovers() {
    let Ok(open) = document().query_selector_all("[popover]:popover-open") else {
        return;
    };
    for i in (0..open.length()).rev() {
        if let Some(p) = open
            .item(i)
            .and_then(|n| n.dyn_into::<web_sys::HtmlElement>().ok())
        {
            // One already closed with the one it was opened from.
            if p.matches(":popover-open").unwrap_or(false) {
                let _ = p.hide_popover();
            }
        }
    }
}

/// Drawn with a box (not inside a hidden pane or a closed fold).
fn shown(el: &web_sys::Element) -> bool {
    let r = el.get_bounding_client_rect();
    r.width() > 0.0 && r.height() > 0.0
}

fn signed_out(side: &web_sys::Element) -> bool {
    matches!(side.query_selector(".nav-scroll[inert]"), Ok(Some(_)))
}
