//! Where the strip stands: just under the content pane's header bars, and
//! under a page's own toolbar right below them (`data-strip-under`: the
//! filter row of a [`PageFrame`](crate::widgets::PageFrame), Usage's), whose
//! controls it would cover. A narrow pane wraps some pages' header bar to
//! two lines, so the strip follows the lowest bar that starts at the pane's
//! top rather than one bar's nominal height; the stylesheet's `top` (one bar
//! and the gap) holds until it is measured. A narrow pane showing a list
//! alone puts it under the list's search, at the rows' top; a list beside
//! its detail keeps the strip over the detail, so it lies over neither the
//! list's search nor its filter. Where that spot would cover a control (a
//! narrow pane's first row or fold) or a figure (a stat tile), the strip
//! stands in the header bar's free room instead with its short sentence
//! ([`head_room`]), when the room holds it.

mod head_room;

use leptos::prelude::*;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::JsCast;

/// The room between the header band and the strip.
const GAP_PX: f64 = 8.0;
/// The room between the part of the pane it centres in and the strip's
/// sides (the stylesheet's `left` and `right`).
const SIDE_PX: f64 = 12.0;

/// A `ResizeObserver` on the measured bars and its callback, held together.
type Watch = (web_sys::ResizeObserver, Closure<dyn FnMut(js_sys::Array)>);

/// Where the strip stands in the content pane, in px, while `on`: measured
/// when it turns on, on every route change, and whenever one of the bars it
/// measured changes size (a resize, the sidebar folding, a subtitle that
/// wraps). `None` when nothing was measured.
pub(super) fn follow(on: Signal<bool>) -> Signal<Option<Place>> {
    let top = RwSignal::new(None::<Place>);
    let watch = StoredValue::new_local(None::<Watch>);
    let location = leptos_router::hooks::use_location();
    Effect::new(move |_| {
        location.pathname.track();
        location.search.track();
        stop(watch);
        if !on.get() {
            return;
        }
        let bars = measure(top);
        let cb = Closure::<dyn FnMut(js_sys::Array)>::new(move |_: js_sys::Array| {
            measure(top);
        });
        let Ok(observer) = web_sys::ResizeObserver::new(cb.as_ref().unchecked_ref()) else {
            return;
        };
        for bar in &bars {
            observer.observe(bar);
        }
        watch.set_value(Some((observer, cb)));
    });
    on_cleanup(move || stop(watch));
    top.into()
}

/// The strip's `top`, the `left` and `right` of the part of the pane it
/// centres in (`None`: the stylesheet's), and whether that part is a header
/// bar's free room (one line, the short sentence).
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct Place {
    pub top: f64,
    pub left: Option<f64>,
    pub right: Option<f64>,
    pub in_head: bool,
}

fn stop(watch: StoredValue<Option<Watch>, LocalStorage>) {
    if let Some(Some((observer, _))) = watch.try_update_value(Option::take) {
        observer.disconnect();
    }
}

/// Put the strip under the lowest header bar at the content pane's top, and
/// answer those bars.
fn measure(top: RwSignal<Option<Place>>) -> Vec<web_sys::Element> {
    let Some(content) = document().query_selector("main.content").ok().flatten() else {
        return Vec::new();
    };
    let pane = content.get_bounding_client_rect();
    let mut bars = Vec::new();
    let mut lowest = None::<f64>;
    if let Ok(list) = content.query_selector_all("[data-window-header]") {
        for i in 0..list.length() {
            let Some(bar) = list
                .item(i)
                .and_then(|n| n.dyn_into::<web_sys::Element>().ok())
            else {
                continue;
            };
            let r = bar.get_bounding_client_rect();
            if r.width() > 0.0 && (r.top() - pane.top()).abs() < 1.0 {
                let bottom = r.bottom() - pane.top();
                lowest = Some(lowest.map_or(bottom, |l: f64| l.max(bottom)));
                bars.push(bar);
            }
        }
    }
    // A page's toolbar right under the header bars: its controls stay free.
    if let (Some(head), Ok(list)) = (lowest, content.query_selector_all("[data-strip-under]")) {
        let mut under = head;
        for i in 0..list.length() {
            let Some(bar) = list
                .item(i)
                .and_then(|n| n.dyn_into::<web_sys::Element>().ok())
            else {
                continue;
            };
            let r = bar.get_bounding_client_rect();
            if r.width() > 0.0 && r.top() - pane.top() <= under + 1.0 {
                under = under.max(r.bottom() - pane.top());
                bars.push(bar);
            }
        }
        lowest = Some(under);
    }
    // A narrow pane showing a list alone: the search and whatever else
    // stands between the header bar and the rows are controls the strip
    // would cover, so it stands at the rows' top instead.
    if let Some(list) = content
        .query_selector(".mlist-pane .mlist")
        .ok()
        .flatten()
        .filter(|list| {
            list.closest(".mlist-pane")
                .ok()
                .flatten()
                .is_some_and(|p| p.get_bounding_client_rect().width() >= pane.width() - 1.0)
        })
    {
        let r = list.get_bounding_client_rect();
        if r.width() > 0.0 {
            let top = r.top() - pane.top();
            lowest = Some(lowest.map_or(top, |l: f64| l.max(top)));
            bars.push(list);
        }
    }
    // A list beside its detail: the strip centres over the detail.
    let left = content
        .query_selector(".nav-split:not(.narrow) > .mdetail-pane")
        .ok()
        .flatten()
        .map(|d| d.get_bounding_client_rect())
        .filter(|r| r.width() > 0.0 && r.left() > pane.left() + 1.0)
        .map(|r| (r.left() - pane.left() + SIDE_PX).round());
    let next = lowest.map(|b| {
        let under = Place {
            top: (b + GAP_PX).round(),
            left,
            right: None,
            in_head: false,
        };
        head_room::choose(&content, &pane, under, super::SHORT)
    });
    // The strip itself: it shows (or changes its words) after the bars were
    // measured, and the place depends on its size.
    if let Some(live) = content.query_selector(".conn-live").ok().flatten() {
        bars.push(live);
    }
    if top.try_get_untracked().is_some_and(|t| t != next) {
        top.set(next);
    }
    bars
}
