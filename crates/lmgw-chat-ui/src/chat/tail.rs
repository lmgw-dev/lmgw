//! Keeping the tail of the conversation in view — the port of the old app's
//! `scrollDown` (chat-app.js:742-747), which the Leptos rewrite dropped along
//! with its `.messages` pane.
//!
//! The reader is **pinned** to the end while they stay at it: whatever makes
//! the transcript taller or its pane shorter re-pins them, through one
//! `ResizeObserver` on the pane and its column ([`install`]). That covers the
//! growth no stream event announces: a picture that lands as a card hundreds
//! of pixels tall, a re-roll's strip, a spoken result's player, an `<img>`
//! decoded after layout, a composer growing under the pane.
//!
//! Pinned is kept as state, not measured after the growth: measured
//! afterwards, a picture taller than [`AT_END_PX`] reads as the reader having
//! scrolled up and the tail stops following (the gap left under a generated
//! picture).
//!
//! **The reader's own scroll up releases the pin at once, however small**: the
//! wheel turned up over the pane, a touch drag down, a scrolling key pressed in
//! the pane let go of it as the input arrives, before the scroll it makes (a
//! smooth scroll moves the pane 15 to 30 px a frame, and a line landing in
//! between was pulling it back to the end: the wheel could not leave the end
//! of a streaming reply). A drag on the pane's scrollbar, or another key the
//! reader pressed since they were last at the very end (Tab to a control
//! above), lets go with the first scroll up it makes. Following starts again
//! when the reader is back at the end (at its very end, or a scroll down that
//! stops within [`AT_END_PX`] of it, as lines land meanwhile), or presses the
//! jump to the end.
//!
//! A scroll up the reader did not ask for is the page's: one with no change
//! of size beside it farther than [`AT_END_PX`] from the end unpins, and one
//! the page made while the transcript or its pane changed size goes back to
//! the end: WebKitGTK was seen to drop the pane to the top while a picture's
//! live pane mounted (`scrollTop` 211 → 0 as the transcript went 531 → 698
//! px), which read as the reader leaving the end.

use std::cell::Cell;

use leptos::prelude::*;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};

thread_local! {
    /// At most one queued frame: a local model lands dozens of tokens between
    /// repaints, and each would otherwise register its own callback for the
    /// same single scroll. `Some(true)` means a forced scroll won the frame.
    static SCROLL_PENDING: Cell<Option<bool>> = const { Cell::new(None) };
    /// Whether the reader is at the end of the transcript (see the module).
    static PINNED: Cell<bool> = const { Cell::new(true) };
    /// The reader asked for a scroll since they were last at the very end.
    static ASKED: Cell<bool> = const { Cell::new(false) };
    /// A press on the pane's own box (its scrollbar) is held down.
    static DRAGGING: Cell<bool> = const { Cell::new(false) };
    /// Where a touch on the pane was last: which way it drags.
    static TOUCH_Y: Cell<Option<i32>> = const { Cell::new(None) };
    /// The pane's `scrollTop` at its last scroll event: which way a scroll
    /// went.
    static LAST_TOP: Cell<i32> = const { Cell::new(0) };
    /// The pane's `scrollHeight` and `clientHeight` when last seen (a scroll
    /// event, a resize): whether a scroll came with a change of size.
    static LAST_SIZE: Cell<(i32, i32)> = const { Cell::new((0, 0)) };
}

/// How close to the bottom of the transcript a scroll the page made may
/// leave a pinned reader and still count as at its end, and a scroll down
/// may stop and follow again, in CSS pixels; also how far off the end the
/// jump to the end shows for a pinned reader. A reader's own scroll up is
/// not measured against it.
const AT_END_PX: i32 = 120;

/// At the very end: the pane's own rounding leaves up to a pixel.
const AT_VERY_END_PX: i32 = 1;

/// The keys that scroll a page up (and Shift+Space), or move the focus to
/// what may be above.
const UP_KEYS: [&str; 4] = ["PageUp", "ArrowUp", "Home", "Tab"];

/// A listener kept for the page's lifetime: removed again when it goes.
type Listener = (
    web_sys::EventTarget,
    &'static str,
    Closure<dyn FnMut(web_sys::Event)>,
);

fn pane() -> Option<web_sys::Element> {
    document().get_element_by_id("chat-scroll")
}

/// The pane's distance from its end, in CSS pixels.
fn gap(pane: &web_sys::Element) -> i32 {
    pane.scroll_height() - pane.scroll_top() - pane.client_height()
}

/// The transcript's height and the pane's.
fn size(pane: &web_sys::Element) -> (i32, i32) {
    (pane.scroll_height(), pane.client_height())
}

/// Bring the end of the transcript into view.
fn to_end(pane: &web_sys::Element) {
    pane.set_scroll_top(pane.scroll_height());
}

/// Follow the tail after a change: `force` (opening a thread, sending) always
/// lands at the bottom and pins the reader; otherwise only a pinned reader
/// follows — one who scrolled up to read something is not yanked back down
/// every token.
///
/// Done inside a `requestAnimationFrame`, not at the call site: Leptos flushes
/// the DOM on the microtask queue, so the element a token produced does not
/// exist yet when the event handler returns, and `scrollHeight` read there is
/// the previous frame's.
pub(crate) fn scroll_down(force: bool) {
    let already_queued = SCROLL_PENDING.with(|p| {
        let prev = p.get();
        p.set(Some(prev.unwrap_or(false) || force));
        prev.is_some()
    });
    if already_queued {
        return;
    }
    request_animation_frame(move || {
        let force = SCROLL_PENDING.with(|p| p.take()).unwrap_or(false);
        let Some(pane) = pane() else { return };
        if force {
            ASKED.set(false);
        }
        if force || PINNED.get() {
            to_end(&pane);
            PINNED.set(true);
        }
    });
}

/// Whether the reader is at the end of the transcript now, read before a
/// change lands: what another writer appends follows such a reader with
/// `scroll_down(true)`. One who let go of the end is not followed.
pub(crate) fn at_end() -> bool {
    PINNED.get()
}

/// Whether the jump to the end shows, `gap` from the end: farther than
/// [`AT_END_PX`], or anywhere off the very end once the reader let go of it
/// (nothing follows them until they are back).
fn is_away(gap: i32) -> bool {
    gap > AT_END_PX || (!PINNED.get() && gap > AT_VERY_END_PX)
}

/// The reader's own scroll up, as its input arrives: they let go of the end
/// (when the pane has room above to go to).
fn reader_goes_up(pane: &web_sys::Element) {
    ASKED.set(true);
    if pane.scroll_top() > 0 {
        PINNED.set(false);
    }
}

/// The reader was taken somewhere in the transcript (a search hit): growth
/// must not pull them back to its end.
pub(crate) fn unpin() {
    PINNED.set(false);
}

/// Watch the pane (`scroller`) and its column (`content`) while the page is
/// mounted: the reader's scrolls set pinned, and any change of either's size
/// re-pins a pinned reader in the same frame, before it is painted. What
/// it gives back says whether the reader is away from the end ([`is_away`]:
/// `jump`'s button shows then).
pub(super) fn install(
    scroller: NodeRef<leptos::html::Div>,
    content: NodeRef<leptos::html::Div>,
) -> Signal<bool> {
    let away = RwSignal::new(false);
    Effect::new(move |_| {
        let (Some(pane), Some(col)) = (scroller.get(), content.get()) else {
            return;
        };
        PINNED.set(true);
        ASKED.set(false);
        DRAGGING.set(false);
        TOUCH_Y.set(None);
        LAST_TOP.set(pane.scroll_top());
        LAST_SIZE.set(size(&pane));
        let pane: web_sys::Element = pane.into();
        let mut held: Vec<Listener> = Vec::new();
        let mut listen = |target: web_sys::EventTarget,
                          name: &'static str,
                          f: Box<dyn FnMut(web_sys::Event)>| {
            let f = Closure::wrap(f);
            let opts = web_sys::AddEventListenerOptions::new();
            opts.set_passive(true);
            let _ = target.add_event_listener_with_callback_and_add_event_listener_options(
                name,
                f.as_ref().unchecked_ref(),
                &opts,
            );
            held.push((target, name, f));
        };

        // What the reader asks for: the wheel turned up or a touch dragged
        // down over the pane, a press on the pane's own box (its scrollbar,
        // not a button in a card), a key that scrolls up outside a text field.
        {
            let p = pane.clone();
            listen(
                pane.clone().into(),
                "wheel",
                Box::new(move |ev| {
                    // Ctrl+wheel zooms; it does not scroll.
                    if ev
                        .dyn_ref::<web_sys::WheelEvent>()
                        .is_some_and(|w| w.delta_y() < 0.0 && !w.ctrl_key())
                    {
                        reader_goes_up(&p);
                    }
                }),
            );
        }
        // The first touch's `clientY`, read as a plain object's (the crate
        // binds no Touch types).
        let touch_y = |ev: &web_sys::Event| {
            let get = |o: &JsValue, k: &str| js_sys::Reflect::get(o, &JsValue::from_str(k)).ok();
            get(ev.as_ref(), "touches")
                .and_then(|t| js_sys::Reflect::get_u32(&t, 0).ok())
                .filter(|t| t.is_object())
                .and_then(|t| get(&t, "clientY"))
                .and_then(|y| y.as_f64())
                .map(|y| y as i32)
        };
        listen(
            pane.clone().into(),
            "touchstart",
            Box::new(move |ev| TOUCH_Y.set(touch_y(&ev))),
        );
        {
            let p = pane.clone();
            listen(
                pane.clone().into(),
                "touchmove",
                Box::new(move |ev| {
                    let y = touch_y(&ev);
                    match (TOUCH_Y.replace(y), y) {
                        // The finger moves down: the transcript goes up.
                        (Some(was), Some(now)) if now > was => reader_goes_up(&p),
                        _ => ASKED.set(true),
                    }
                }),
            );
        }
        listen(
            pane.clone().into(),
            "mousedown",
            Box::new(|ev| {
                if ev.target().map(JsValue::from) == ev.current_target().map(JsValue::from) {
                    ASKED.set(true);
                    DRAGGING.set(true);
                }
            }),
        );
        listen(
            window().into(),
            "mouseup",
            Box::new(|_| DRAGGING.set(false)),
        );
        {
            let p = pane.clone();
            listen(
                window().into(),
                "keydown",
                Box::new(move |ev| {
                    let Some(k) = ev.dyn_ref::<web_sys::KeyboardEvent>() else {
                        return;
                    };
                    // A key a widget in the transcript took (a menu's or a
                    // list's ArrowUp) scrolls nothing.
                    if k.default_prevented() {
                        return;
                    }
                    let target = ev
                        .target()
                        .and_then(|t| t.dyn_into::<web_sys::HtmlElement>().ok());
                    let editing = target.as_ref().is_some_and(|el| {
                        el.is_content_editable()
                            || matches!(el.tag_name().as_str(), "INPUT" | "TEXTAREA" | "SELECT")
                    });
                    let key = k.key();
                    if editing || !(UP_KEYS.contains(&key.as_str()) || key == " " && k.shift_key())
                    {
                        return;
                    }
                    // Pressed in the pane, a key that scrolls it; anywhere
                    // else (Tab to a control above), whatever scroll follows.
                    let in_pane = target.is_some_and(|el| p.contains(Some(&el))) && key != "Tab";
                    if in_pane {
                        reader_goes_up(&p);
                    } else {
                        ASKED.set(true);
                    }
                }),
            );
        }

        {
            let p = pane.clone();
            listen(
                pane.clone().into(),
                "scroll",
                Box::new(move |_| {
                    let top = p.scroll_top();
                    let was = LAST_TOP.replace(top);
                    let (up, down) = (top < was, top > was);
                    let now = size(&p);
                    let resized = LAST_SIZE.replace(now) != now;
                    let gap = gap(&p);
                    if up && (ASKED.get() || DRAGGING.get()) {
                        // The reader went up to read something.
                        PINNED.set(false);
                    } else if gap <= AT_VERY_END_PX || down && gap < AT_END_PX {
                        // Back at the end: followed again. A scroll down that
                        // stops near it counts, as lines land meanwhile (the
                        // end has moved on by the time the scroll is seen).
                        PINNED.set(true);
                        if gap <= AT_VERY_END_PX {
                            ASKED.set(false);
                        }
                    } else if up && PINNED.get() && gap >= AT_END_PX {
                        if resized {
                            // The page moved it while resizing.
                            to_end(&p);
                        } else {
                            PINNED.set(false);
                        }
                    }
                    away.try_set(is_away(gap));
                }),
            );
        }

        let resized = {
            let pane = pane.clone();
            Closure::<dyn FnMut()>::new(move || {
                if PINNED.get() && gap(&pane) > 0 {
                    to_end(&pane);
                }
                away.try_set(is_away(gap(&pane)));
                LAST_SIZE.set(size(&pane));
            })
        };
        let Ok(ro) = web_sys::ResizeObserver::new(resized.as_ref().unchecked_ref()) else {
            return;
        };
        ro.observe(&pane);
        ro.observe(&col);

        let held = StoredValue::new_local(Some((held, ro, resized)));
        on_cleanup(move || {
            if let Some((held, ro, _resized)) = held.try_update_value(Option::take).flatten() {
                ro.disconnect();
                for (target, name, f) in held {
                    let _ = target
                        .remove_event_listener_with_callback(name, f.as_ref().unchecked_ref());
                }
            }
        });
    });
    away.into()
}
