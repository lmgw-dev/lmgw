//! Where the toast stack stands: over the detail pane a page registers, above
//! that pane's save pill, or, with no pane registered, at the bottom of the
//! window under the content.

use leptos::html;
use leptos::prelude::*;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::JsCast;

/// The toasts' distance from the pane's bottom edge with no pill shown.
const EDGE: f64 = 16.0;
/// The room between a shown pill and the toast above it.
const OVER_PILL: f64 = 8.0;
/// The widest the stack gets over a pane.
const MAX_W: f64 = 560.0;

/// What the toast stack is anchored to. [`super::ToastHost`] provides it.
///
/// - `pane`: the detail pane the toasts stand over; the last pane registered
///   ([`ToastAnchor::anchor`]) wins, and it is cleared when that pane goes.
/// - `pill`: how far the shown save pill of that pane reaches up from the
///   pane's bottom edge, in px (its height and its lift); 0 while none shows.
///   A [`super::SaveToast`] inside the pane keeps it.
///
/// ```ignore
/// let detail: NodeRef<html::Div> = NodeRef::new();
/// if let Some(a) = use_toast_anchor() { a.anchor(detail); }   // toasts centre over this pane
/// ```
#[derive(Clone, Copy)]
pub struct ToastAnchor {
    pub pane: RwSignal<Option<web_sys::HtmlElement>, LocalStorage>,
    pub pill: RwSignal<f64>,
}

impl ToastAnchor {
    pub(crate) fn new() -> Self {
        Self {
            pane: RwSignal::new_local(None),
            pill: RwSignal::new(0.0),
        }
    }

    /// Stand the toasts over `node`'s element while the calling component is
    /// mounted (and the element is there).
    pub fn anchor(&self, node: NodeRef<html::Div>) {
        let pane = self.pane;
        let pill = self.pill;
        Effect::new(move |_| {
            if let Some(el) = node.get() {
                let el: web_sys::HtmlElement = el.into();
                pane.set(Some(el));
            }
        });
        on_cleanup(move || {
            let mine = node
                .try_get_untracked()
                .flatten()
                .map(web_sys::HtmlElement::from);
            let gone = pane
                .try_with_untracked(|p| match (p, &mine) {
                    (Some(p), Some(m)) => p.is_same_node(Some(m)),
                    (Some(p), None) => !p.is_connected(),
                    (None, _) => false,
                })
                .unwrap_or(false);
            if gone {
                pane.try_set(None);
                pill.try_set(0.0);
            }
        });
    }
}

/// The toast stack's anchor, where a [`super::ToastHost`] is mounted.
pub fn use_toast_anchor() -> Option<ToastAnchor> {
    use_context::<ToastAnchor>()
}

/// A save pill's part in the anchor: while `shown`, and while it sits in the
/// registered pane, how far it reaches up from the pane's bottom edge is kept
/// in [`ToastAnchor::pill`] (read a frame after each change of `shown` or of
/// `measure`, once the pill has its new size); 0 when it hides or goes.
pub(crate) fn follow_pill(pill: NodeRef<html::Div>, shown: Signal<bool>, measure: Signal<u64>) {
    let Some(anchor) = use_toast_anchor() else {
        return;
    };
    let mine = move || {
        // Read a frame later: the pill may be gone by then.
        let p = pill.try_get_untracked().flatten()?;
        let pane = anchor.pane.try_get_untracked().flatten()?;
        pane.contains(Some(p.as_ref())).then_some((p, pane))
    };
    // Whether this pill wrote the anchor's figure last, so only it clears it.
    let wrote = StoredValue::new(false);
    Effect::new(move |_| {
        let on = shown.get();
        let _ = measure.get();
        let _ = anchor.pane.with(Option::is_some);
        request_animation_frame(move || {
            let Some((p, pane)) = mine() else {
                if wrote.try_get_value().unwrap_or(false) {
                    wrote.try_set_value(false);
                    anchor.pill.try_set(0.0);
                }
                return;
            };
            let reach = if on { reach_of(&p, &pane) } else { 0.0 };
            wrote.try_set_value(on);
            if anchor.pill.try_get_untracked() != Some(reach) {
                anchor.pill.try_set(reach);
            }
        });
    });
    on_cleanup(move || {
        if wrote.try_get_value().unwrap_or(false) {
            anchor.pill.try_set(0.0);
        }
    });
}

/// How far `pill` reaches up from `pane`'s bottom edge where it rests (its
/// height, its `bottom` and where its containing block ends), not where a
/// slide in leaves it this frame.
fn reach_of(pill: &web_sys::HtmlElement, pane: &web_sys::HtmlElement) -> f64 {
    let lift = window()
        .get_computed_style(pill)
        .ok()
        .flatten()
        .and_then(|cs| cs.get_property_value("bottom").ok())
        .and_then(|b| b.trim_end_matches("px").parse::<f64>().ok())
        .unwrap_or(0.0);
    let block_gap = pill
        .offset_parent()
        .map(|b| pane.get_bounding_client_rect().bottom() - b.get_bounding_client_rect().bottom())
        .unwrap_or(0.0);
    f64::from(pill.offset_height()) + lift + block_gap.max(0.0)
}

/// The pane's rectangle in px of the window.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Rect {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
}

/// Where the anchored stack stands: `(centre x, bottom, max width)` in px of
/// the window, over the part of `pane` that is in a window `win_w` by `win_h`,
/// with a pill reaching `pill` px up from the pane's bottom (counted only
/// while that bottom is in the window). `None` when that part cannot hold the
/// stack, `stack` px tall (the pane scrolled away, or all but a sliver of
/// it): the stack's own place then.
pub(crate) fn placement(
    pane: Rect,
    win_w: f64,
    win_h: f64,
    pill: f64,
    stack: f64,
) -> Option<(f64, f64, f64)> {
    let left = pane.left.max(0.0);
    let right = pane.right.min(win_w);
    let top = pane.top.max(0.0);
    let bottom = pane.bottom.min(win_h);
    if right <= left || bottom <= top {
        return None;
    }
    let x = (left + right) / 2.0;
    let pill_shown = pill > 0.0 && pane.bottom <= win_h;
    let lift = if pill_shown { pill + OVER_PILL } else { EDGE };
    if bottom - top < lift + stack {
        return None;
    }
    let b = (win_h - bottom).max(0.0) + lift;
    let w = MAX_W.min((right - left - 2.0 * EDGE).max(0.0));
    Some((x, b, w))
}

/// The host's inline placement: `Some(style)` while a pane is registered and
/// some of it is on screen (the stack stands over that part), `None` for the
/// stack's own place. Follows the pane's size
/// (a `ResizeObserver`), the window's size, a scroll that moves it and the
/// pill.
pub(crate) fn host_style(
    anchor: ToastAnchor,
    host: NodeRef<html::Div>,
    toasts: Signal<usize>,
) -> Signal<Option<String>> {
    // Bumped by the observers: the pane's rect is read again.
    let tick = RwSignal::new(0u32);
    let observer = StoredValue::new_local(None::<(web_sys::ResizeObserver, Closure<dyn FnMut()>)>);
    let stop = move || {
        if let Some((o, _)) = observer.try_update_value(Option::take).flatten() {
            o.disconnect();
        }
    };
    Effect::new(move |_| {
        stop();
        let Some(el) = anchor.pane.get() else { return };
        let cb = Closure::<dyn FnMut()>::new(move || {
            tick.try_update(|t| *t = t.wrapping_add(1));
        });
        if let Ok(o) = web_sys::ResizeObserver::new(cb.as_ref().unchecked_ref()) {
            o.observe(&el);
            observer.set_value(Some((o, cb)));
        }
    });
    // A toast more or less: the stack's height is read again once it is
    // drawn. Not on the stack's every resize: placed elsewhere it wraps
    // otherwise, and would move back and forth.
    Effect::new(move |_| {
        let _ = toasts.get();
        request_animation_frame(move || {
            tick.try_update(|t| *t = t.wrapping_add(1));
        });
    });
    let resize = window_event_listener(leptos::ev::resize, move |_| {
        tick.try_update(|t| *t = t.wrapping_add(1));
    });
    // A pane inside something that scrolls moves with it: read again once
    // per frame while anything scrolls (capture: scroll does not bubble).
    let queued = StoredValue::new(false);
    let on_scroll = Closure::<dyn FnMut()>::new(move || {
        if anchor.pane.with_untracked(Option::is_none) || queued.get_value() {
            return;
        }
        queued.set_value(true);
        request_animation_frame(move || {
            queued.try_set_value(false);
            tick.try_update(|t| *t = t.wrapping_add(1));
        });
    });
    let _ = window().add_event_listener_with_callback_and_bool(
        "scroll",
        on_scroll.as_ref().unchecked_ref(),
        true,
    );
    let held = StoredValue::new_local(on_scroll);
    on_cleanup(move || {
        resize.remove();
        stop();
        held.with_value(|c| {
            let _ = window().remove_event_listener_with_callback_and_bool(
                "scroll",
                c.as_ref().unchecked_ref(),
                true,
            );
        });
    });
    Signal::derive(move || {
        let _ = tick.get();
        let pill = anchor.pill.get();
        anchor.pane.with(|p| {
            let el = p.as_ref()?;
            if !el.is_connected() {
                return None;
            }
            let r = el.get_bounding_client_rect();
            if r.width() <= 0.0 || r.height() <= 0.0 {
                return None;
            }
            let size = |v: Result<wasm_bindgen::JsValue, _>| v.ok().and_then(|v| v.as_f64());
            let win_h = size(window().inner_height()).unwrap_or(r.bottom());
            let win_w = size(window().inner_width()).unwrap_or(r.right());
            let pane = Rect {
                left: r.left(),
                top: r.top(),
                right: r.right(),
                bottom: r.bottom(),
            };
            let stack = host
                .try_get_untracked()
                .flatten()
                .map_or(0.0, |h| f64::from(h.offset_height()));
            let (x, b, w) = placement(pane, win_w, win_h, pill, stack)?;
            Some(format!(
                "--ta-x: {x:.0}px; --ta-b: {b:.0}px; --ta-w: {w:.0}px"
            ))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::{placement, Rect};

    fn pane(left: f64, top: f64, right: f64, bottom: f64) -> Rect {
        Rect {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn the_stack_stands_over_the_pane_and_clears_its_pill() {
        // A pane from 400 to 1152 that ends 20 px above the window's bottom.
        let p = pane(400.0, 48.0, 1152.0, 748.0);
        assert_eq!(
            placement(p, 1152.0, 768.0, 0.0, 40.0),
            Some((776.0, 36.0, 560.0))
        );
        // A pill reaching 64 px up: 8 px above it.
        assert_eq!(
            placement(p, 1152.0, 768.0, 64.0, 40.0).map(|t| t.1),
            Some(92.0)
        );
        // A narrow pane: 16 px clear on each side.
        let narrow = pane(0.0, 0.0, 400.0, 600.0);
        assert_eq!(
            placement(narrow, 800.0, 600.0, 0.0, 40.0).map(|t| t.2),
            Some(368.0)
        );
    }

    #[test]
    fn the_stack_stays_in_the_part_of_the_pane_on_screen() {
        // A pane that runs 400 px past the window's bottom: over its part on
        // screen, at the window's bottom, its pill (off screen) not counted.
        let tall = pane(400.0, 100.0, 1152.0, 1168.0);
        assert_eq!(
            placement(tall, 1152.0, 768.0, 64.0, 40.0),
            Some((776.0, 16.0, 560.0))
        );
        // Scrolled up so that only its last 200 px show.
        let up = pane(400.0, -900.0, 1152.0, 200.0);
        assert_eq!(
            placement(up, 1152.0, 768.0, 0.0, 40.0).map(|t| t.1),
            Some(584.0)
        );
        // Past the right edge: centred on what is in the window.
        let wide = pane(400.0, 0.0, 1600.0, 768.0);
        assert_eq!(
            placement(wide, 1152.0, 768.0, 0.0, 40.0).map(|t| t.0),
            Some(776.0)
        );
        // Scrolled out of the window, above or below: the stack's own place.
        let gone = pane(400.0, -1400.0, 1152.0, -316.0);
        assert_eq!(placement(gone, 1152.0, 768.0, 0.0, 40.0), None);
        let below = pane(400.0, 800.0, 1152.0, 1500.0);
        assert_eq!(placement(below, 1152.0, 768.0, 0.0, 40.0), None);
        // A sliver that cannot hold the stack (50 px for 40 px and the edge):
        // its own place too; with no toast up it stays anchored.
        let sliver = pane(400.0, -900.0, 1152.0, 50.0);
        assert_eq!(placement(sliver, 1152.0, 768.0, 0.0, 40.0), None);
        assert!(placement(sliver, 1152.0, 768.0, 0.0, 0.0).is_some());
    }
}
