//! Handing the focus on when an action takes away the control that held it:
//! a Save that hides its pill, a delete that removes its row, Stop turning
//! into Send. Without a hand-off the focus falls to `<body>` and the next Tab
//! starts at the top of the document.
//!
//! ```ignore
//! // After a delete: the list takes the focus once the row is gone.
//! focus_later(list_ref);
//! // Or by selector, for a target the caller holds no ref to:
//! focus_selector_later(".chat-composer textarea");
//! ```

use leptos::html::ElementType;
use leptos::prelude::*;
use wasm_bindgen::JsCast;

/// Focus `el` without scrolling it into view: the hand-off must not move the
/// page under the reader.
pub fn focus_el(el: &web_sys::HtmlElement) {
    let opts = web_sys::FocusOptions::new();
    opts.set_prevent_scroll(true);
    let _ = el.focus_with_options(&opts);
}

/// The focus is nowhere: on `<body>`, or on no element at all — what is left
/// when the focused control was taken out of the document — or still on a
/// control that is no longer shown (in a dialog that just closed, hidden):
/// the browser moves such a focus to `<body>` only at its next rendering,
/// after this frame's callbacks.
pub fn focus_lost() -> bool {
    let Some(doc) = window().document() else {
        return false;
    };
    match doc.active_element() {
        None => true,
        Some(a) => {
            let on_body = doc
                .body()
                .is_some_and(|b| a.is_same_node(Some(b.unchecked_ref::<web_sys::Node>())));
            on_body || !shown(&a)
        }
    }
}

/// Is the focused `el` still where it can be seen: in the document, not in a
/// closed dialog, with a box.
fn shown(el: &web_sys::Element) -> bool {
    if !el.is_connected() || in_closed_dialog(el) {
        return false;
    }
    let r = el.get_bounding_client_rect();
    r.width() > 0.0 || r.height() > 0.0
}

/// Is `el` in a dialog that is closed? Only its nearest dialog counts: an
/// open one is drawn on top whatever holds it.
pub(crate) fn in_closed_dialog(el: &web_sys::Element) -> bool {
    matches!(el.closest("dialog"), Ok(Some(d)) if !d.has_attribute("open"))
}

/// Focus `node`'s element on the next animation frame (without scrolling),
/// once the re-render that removed or replaced the pressed control has
/// landed. Nothing happens when the element is not mounted by then.
///
/// ```ignore
/// let composer: NodeRef<html::Textarea> = NodeRef::new();
/// on_stop.run(()); focus_later(composer);
/// ```
pub fn focus_later<E>(node: NodeRef<E>)
where
    E: ElementType + 'static,
    E::Output: JsCast + Clone + 'static,
{
    request_animation_frame(move || {
        if let Some(el) = node.try_get_untracked().flatten() {
            if let Some(h) = el.dyn_ref::<web_sys::HtmlElement>() {
                focus_el(h);
            }
        }
    });
}

/// [`focus_later`] for the first element in the document that `selector`
/// matches, for a target the caller holds no ref to.
///
/// ```ignore
/// delete_row(id); focus_selector_later(".mlist [role=listbox]");
/// ```
pub fn focus_selector_later(selector: impl Into<String>) {
    let selector = selector.into();
    request_animation_frame(move || {
        if let Some(h) = window()
            .document()
            .and_then(|d| d.query_selector(&selector).ok().flatten())
            .and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok())
        {
            focus_el(&h);
        }
    });
}

/// The scroller of the pane `from` sits in (`.mdetail-scroll`, else
/// `.detail-scroll`), else the body of the page frame it sits in
/// (`.page-body`): the nearest ancestor of `from` that holds one or is one,
/// searched outwards. A detail pane's scroller is `tabindex=-1`, so it takes
/// the focus without becoming a Tab stop; a page body without a tabindex is
/// given that one, as F6 gives it.
pub(crate) fn pane_scroller(from: &web_sys::Element) -> Option<web_sys::HtmlElement> {
    let mut at = from.parent_element();
    while let Some(el) = at {
        for sel in [".mdetail-scroll", ".detail-scroll"] {
            if let Some(found) = el.query_selector(sel).ok().flatten() {
                return found.dyn_into::<web_sys::HtmlElement>().ok();
            }
        }
        if el.matches(".page-body").unwrap_or(false) {
            if !el.has_attribute("tabindex") {
                let _ = el.set_attribute("tabindex", "-1");
            }
            return el.dyn_into::<web_sys::HtmlElement>().ok();
        }
        at = el.parent_element();
    }
    None
}

/// Where an element stood, read while it is still in the document: its
/// ancestors, nearest first, each with the node before the branch the
/// element was in, that branch's place among the ancestor's elements and its
/// tag. [`hand_on`] finds what took its place from it.
#[derive(Clone)]
pub(crate) struct Spot(Vec<Level>);

#[derive(Clone)]
struct Level {
    at: web_sys::Element,
    before: Option<web_sys::Node>,
    index: u32,
    tag: String,
    /// The element before the branch was of the same kind: the branch was
    /// one of a list's rows, not the first.
    in_list: bool,
}

pub(crate) fn spot_of(el: &web_sys::Element) -> Spot {
    let mut out = Vec::new();
    let mut branch: web_sys::Element = el.clone();
    let mut at = el.parent_element();
    while let Some(a) = at {
        let mut index = 0;
        let mut prev = branch.previous_element_sibling();
        while let Some(p) = prev {
            index += 1;
            prev = p.previous_element_sibling();
        }
        let tag = branch.tag_name();
        out.push(Level {
            at: a.clone(),
            before: branch.previous_sibling(),
            index,
            in_list: branch
                .previous_element_sibling()
                .is_some_and(|p| p.tag_name() == tag),
            tag,
        });
        branch = a.clone();
        at = a.parent_element();
    }
    Spot(out)
}

/// Controls a Tab reaches.
const TABBABLE: &str =
    "a[href], button:not([disabled]), input:not([disabled]):not([type=hidden]), \
                        select:not([disabled]), textarea:not([disabled]), summary, \
                        [tabindex]:not([tabindex='-1'])";

/// The focus to what took the place of the element `spot` was read from,
/// once it went with the focus on it. From its nearest ancestor still in the
/// document, down the path it stood on, at each step the element in the same
/// place when it is of the same kind: what took a deleted row's place is the
/// next row, a table drawn anew over its read is the same table, so the
/// focus of a deleted row's menu goes to the next row's menu, and where the
/// last of a list's rows went, the one now last takes its place (the row
/// before's menu). Where the path ends (the only row went, the place holds
/// something else), in the deepest element reached, the first control after
/// where it stood, else the first element there after it that takes the
/// focus from code (a loaded pane's scroller, a line), else that element
/// when it takes the focus, else the pane's scroller.
pub(crate) fn hand_on(spot: &Spot) {
    let Some(k) = spot.0.iter().position(|l| l.at.is_connected()) else {
        return;
    };
    let mut home = spot.0[k].at.clone();
    // The node before the place in `home`: the one read with the spot while
    // `home` is the ancestor it was read in, else the element now before it.
    let mut before: Option<web_sys::Node> = spot.0[k].before.clone().filter(|b| {
        b.is_connected() && b.parent_node().is_some_and(|p| p.is_same_node(Some(&home)))
    });
    let mut level = k;
    loop {
        let l = &spot.0[level];
        let kids = home.children();
        let c = match kids.item(l.index) {
            Some(c) => Some(c).filter(|c| c.tag_name() == l.tag),
            // The list ends before the place: its last row went, and the
            // row now last (the one before it) takes its place.
            None if l.in_list && kids.length() > 0 => kids
                .item(kids.length() - 1)
                .filter(|c| c.tag_name() == l.tag),
            None => None,
        };
        let Some(c) = c else {
            if before.is_none() && l.index > 0 {
                before = home.children().item(l.index - 1).map(Into::into);
            }
            break;
        };
        if level == 0 {
            if takes_focus(&c) {
                if let Ok(c) = c.dyn_into::<web_sys::HtmlElement>() {
                    focus_el(&c);
                }
                return;
            }
            before = c.previous_sibling();
            break;
        }
        before = None;
        home = c;
        level -= 1;
    }
    let before = before.as_ref();
    let after = |c: &web_sys::Element| {
        before.is_none_or(|b| {
            !b.contains(Some(c))
                && b.compare_document_position(c) & web_sys::Node::DOCUMENT_POSITION_FOLLOWING != 0
        })
    };
    let first = |sel: &str| -> Option<web_sys::HtmlElement> {
        let list = home.query_selector_all(sel).ok()?;
        (0..list.length())
            .filter_map(|i| list.get(i))
            .filter_map(|n| n.dyn_into::<web_sys::Element>().ok())
            .find(|c| after(c) && shown(c))
            .and_then(|c| c.dyn_into::<web_sys::HtmlElement>().ok())
    };
    let target = first(TABBABLE)
        .or_else(|| first("[tabindex='-1']"))
        .or_else(|| {
            (home.has_attribute("tabindex") && shown(&home))
                .then(|| home.clone().dyn_into::<web_sys::HtmlElement>().ok())
                .flatten()
        })
        .or_else(|| pane_scroller(&home));
    if let Some(t) = target {
        focus_el(&t);
    }
}

/// Can `el` take the focus where it is: a control a Tab reaches or one that
/// takes it from code, shown.
fn takes_focus(el: &web_sys::Element) -> bool {
    shown(el)
        && (el.matches(TABBABLE).unwrap_or(false) || el.matches("[tabindex='-1']").unwrap_or(false))
}

/// The control [`follow`] watches, its place, and what watches it.
struct Followed {
    el: web_sys::HtmlElement,
    observer: web_sys::MutationObserver,
    _changed: wasm_bindgen::closure::Closure<dyn FnMut(js_sys::Array)>,
    left: wasm_bindgen::closure::Closure<dyn FnMut(web_sys::Event)>,
}

thread_local! {
    static FOLLOWED: std::cell::RefCell<Option<Followed>> = const { std::cell::RefCell::new(None) };
}

/// After a hand-off to `el` (a dialog gave the focus back to its opener):
/// when `el` goes later with the focus on it (its row drawn anew once a
/// delete's read answered, whenever that is), the focus goes to what took its
/// place ([`hand_on`], from where `el` stood now), and that one is followed in
/// turn (a list drawn anew twice, its row first and its table once its read
/// answered). It ends when the focus leaves `el` while `el` is still there
/// (the reader moved on), when `el` goes, or when another control is
/// followed. A focus `el` loses as it is taken out of the document (Chrome
/// sends that blur while `el` is still in it) is no move of the reader's.
pub(crate) fn follow(el: &web_sys::HtmlElement) {
    unfollow();
    let spot = spot_of(el);
    let target = el.clone();
    let changed =
        wasm_bindgen::closure::Closure::<dyn FnMut(js_sys::Array)>::new(move |_: js_sys::Array| {
            if target.is_connected() {
                let here = window()
                    .document()
                    .and_then(|d| d.active_element())
                    .is_some_and(|a| a.is_same_node(Some(target.as_ref())));
                if !here {
                    unfollow();
                }
                return;
            }
            unfollow();
            let spot = spot.clone();
            request_animation_frame(move || {
                if focus_lost() {
                    hand_on_followed(&spot);
                }
            });
        });
    let watched = el.clone();
    let left = wasm_bindgen::closure::Closure::<dyn FnMut(web_sys::Event)>::new(
        move |_: web_sys::Event| {
            // Moved on by the reader, when `el` is still there once the
            // task that blurred it is done; a removal is the observer's to
            // see.
            let watched = watched.clone();
            leptos::task::spawn_local(async move {
                let current = FOLLOWED.with(|f| {
                    f.borrow()
                        .as_ref()
                        .is_some_and(|f| f.el.is_same_node(Some(watched.as_ref())))
                });
                if current && watched.is_connected() {
                    unfollow();
                }
            });
        },
    );
    let Some(body) = window().document().and_then(|d| d.body()) else {
        return;
    };
    let Ok(observer) = web_sys::MutationObserver::new(changed.as_ref().unchecked_ref()) else {
        return;
    };
    let opts = web_sys::MutationObserverInit::new();
    opts.set_child_list(true);
    opts.set_subtree(true);
    if observer.observe_with_options(&body, &opts).is_err() {
        return;
    }
    let _ = el.add_event_listener_with_callback("focusout", left.as_ref().unchecked_ref());
    FOLLOWED.with(|f| {
        *f.borrow_mut() = Some(Followed {
            el: el.clone(),
            observer,
            _changed: changed,
            left,
        });
    });
}

/// [`hand_on`], then [`follow`] what took the focus: it may go the same way.
pub(crate) fn hand_on_followed(spot: &Spot) {
    hand_on(spot);
    if focus_lost() {
        return;
    }
    if let Some(a) = window()
        .document()
        .and_then(|d| d.active_element())
        .and_then(|a| a.dyn_into::<web_sys::HtmlElement>().ok())
    {
        follow(&a);
    }
}

/// Stop [`follow`]ing. The watcher's closures are dropped a frame later: this
/// may run inside one of them.
fn unfollow() {
    let Some(f) = FOLLOWED.with(|f| f.borrow_mut().take()) else {
        return;
    };
    f.observer.disconnect();
    let _ =
        f.el.remove_event_listener_with_callback("focusout", f.left.as_ref().unchecked_ref());
    request_animation_frame(move || drop(f));
}
