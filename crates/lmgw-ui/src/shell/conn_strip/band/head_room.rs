//! The strip's other place: inside a header bar, in the room its title and
//! buttons leave (beside the line under the title, or over it when only
//! that leaves the room), when the spot under the bars would cover a
//! control (a narrow pane's first list row or fold, a toolbar that wraps)
//! or a figure (a stat tile, the very figures it says are stale).
//! There it says the short sentence on one line (the whole one is its
//! tooltip) and covers nothing that takes a press.

use wasm_bindgen::JsCast;

use super::{Place, GAP_PX, SIDE_PX};

/// What takes a press or the focus: a control the strip must not lie over.
const CONTROLS: &str = "a[href], button, input, select, textarea, summary, [role=option], \
    [role=tab], [role=button], [role=switch], [role=menuitem], [tabindex]:not([tabindex='-1'])";

/// What shows figures the strip must not hide: stat tiles (their label
/// and figure), and whatever a page marks `data-strip-avoid`.
const FIGURES: &str = ".tile, [data-strip-avoid]";

/// What fills a header bar: its controls and its title.
const OCCUPIED: &str = "a[href], button, input, select, textarea, summary, [role=tab], \
    [role=button], [tabindex]:not([tabindex='-1']), h1, h2";

/// A rectangle in the viewport: left, top, right, bottom.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect(f64, f64, f64, f64);

impl Rect {
    fn of(r: &web_sys::DomRect) -> Self {
        Self(r.left(), r.top(), r.right(), r.bottom())
    }

    fn overlaps(self, o: Rect) -> bool {
        self.0 < o.2 - 0.5 && o.0 < self.2 - 0.5 && self.1 < o.3 - 0.5 && o.1 < self.3 - 0.5
    }
}

/// `under` (the spot under the bars), unless the strip would cover a
/// control or a figure there and a header bar over its part of the pane
/// has the room for the short sentence: then that room.
pub(super) fn choose(
    content: &web_sys::Element,
    pane: &web_sys::DomRect,
    under: Place,
    short: &str,
) -> Place {
    let Some(strip) = content
        .query_selector(".conn-live > .conn-strip")
        .ok()
        .flatten()
    else {
        return under;
    };
    let area_l = pane.left() + under.left.unwrap_or(SIDE_PX);
    let area_r = pane.right() - SIDE_PX;
    let long = strip
        .get_attribute("title")
        .unwrap_or_else(|| strip.text_content().unwrap_or_default());
    let Some((w, h)) = size_of(&strip, &long, Some(520f64.min(area_r - area_l))) else {
        return under;
    };
    let x = area_l + (area_r - area_l - w) / 2.0;
    let y = pane.top() + under.top;
    let at = Rect(x, y, x + w, y + h);
    if !covers_control(content, at) && !covers(content, FIGURES, at) {
        return under;
    }
    let Some((sw, sh)) = size_of(&strip, short, None) else {
        return under;
    };
    let Some(bar) = bar_over(content, pane, area_l) else {
        return under;
    };
    let b = Rect::of(&bar.get_bounding_client_rect());
    if sh > b.3 - b.1 {
        return under;
    }
    // Beside the line under the title if there is room, else over it (its
    // words are no control).
    let need = sw + 2.0 * GAP_PX;
    let Some((gl, gr)) = [true, false]
        .into_iter()
        .filter_map(|keep_sub| widest_gap(&bar, b, keep_sub))
        .find(|(l, r)| r - l >= need)
    else {
        return under;
    };
    Place {
        top: (b.1 - pane.top() + (b.3 - b.1 - sh) / 2.0).round(),
        left: Some((gl - pane.left() + GAP_PX).round()),
        right: Some((pane.right() - gr + GAP_PX).round()),
        in_head: true,
    }
}

/// The strip's size with `text` in it: on one line (`max_w` `None`), or
/// wrapped at `max_w`. Measured on a hidden copy beside it.
fn size_of(strip: &web_sys::Element, text: &str, max_w: Option<f64>) -> Option<(f64, f64)> {
    let parent = strip.parent_element()?;
    let copy = strip
        .clone_node()
        .ok()?
        .dyn_into::<web_sys::HtmlElement>()
        .ok()?;
    copy.set_text_content(Some(text));
    let _ = copy.remove_attribute("id");
    let style = copy.style();
    let _ = style.set_property("position", "absolute");
    let _ = style.set_property("visibility", "hidden");
    let _ = style.set_property("left", "0");
    let _ = style.set_property("top", "0");
    let _ = style.set_property("width", "max-content");
    match max_w {
        Some(m) => {
            let _ = style.set_property("max-width", &format!("{m}px"));
        }
        None => {
            let _ = style.set_property("white-space", "nowrap");
            let _ = style.set_property("max-width", "none");
        }
    }
    let _ = copy.set_attribute("aria-hidden", "true");
    parent.append_child(&copy).ok()?;
    let r = copy.get_bounding_client_rect();
    copy.remove();
    (r.width() > 0.0).then(|| (r.width(), r.height()))
}

/// Whether a control lies under `at`. A list box or a scroller that takes
/// the focus (a list, a detail pane) is where controls are, no control
/// itself.
fn covers_control(content: &web_sys::Element, at: Rect) -> bool {
    let Ok(list) = content.query_selector_all(CONTROLS) else {
        return false;
    };
    (0..list.length())
        .filter_map(|i| list.item(i))
        .filter_map(|n| n.dyn_into::<web_sys::Element>().ok())
        .filter(|el| el.closest(".conn-live").ok().flatten().is_none())
        .filter(|el| {
            !el.matches("[role=listbox], [role=grid], [role=tree]")
                .unwrap_or(false)
                && el.scroll_height() <= el.client_height() + 1
        })
        .map(|el| Rect::of(&el.get_bounding_client_rect()))
        .any(|r| r.2 > r.0 && r.3 > r.1 && r.overlaps(at))
}

/// Whether an element `sel` matches lies under `at`.
fn covers(content: &web_sys::Element, sel: &str, at: Rect) -> bool {
    let Ok(list) = content.query_selector_all(sel) else {
        return false;
    };
    (0..list.length())
        .filter_map(|i| list.item(i))
        .filter_map(|n| n.dyn_into::<web_sys::Element>().ok())
        .map(|el| Rect::of(&el.get_bounding_client_rect()))
        .any(|r| r.2 > r.0 && r.3 > r.1 && r.overlaps(at))
}

/// The header bar at the pane's top over the part of the pane the strip
/// centres in (the detail's, beside a list).
fn bar_over(
    content: &web_sys::Element,
    pane: &web_sys::DomRect,
    area_l: f64,
) -> Option<web_sys::Element> {
    let list = content.query_selector_all("[data-window-header]").ok()?;
    (0..list.length())
        .filter_map(|i| list.item(i))
        .filter_map(|n| n.dyn_into::<web_sys::Element>().ok())
        .find(|bar| {
            let r = bar.get_bounding_client_rect();
            r.width() > 0.0
                && (r.top() - pane.top()).abs() < 1.0
                && r.left() <= area_l
                && r.right() > area_l + 1.0
        })
}

/// The widest stretch of `bar` (at `b`) that none of its controls and
/// title take (nor the line under the title, `keep_sub`), as viewport x
/// from and to.
fn widest_gap(bar: &web_sys::Element, b: Rect, keep_sub: bool) -> Option<(f64, f64)> {
    let what = if keep_sub {
        format!("{OCCUPIED}, .sub")
    } else {
        OCCUPIED.to_string()
    };
    let list = bar.query_selector_all(&what).ok()?;
    let taken: Vec<(f64, f64)> = (0..list.length())
        .filter_map(|i| list.item(i))
        .filter_map(|n| n.dyn_into::<web_sys::Element>().ok())
        .filter_map(|el| {
            if el.matches("h1, h2, .sub").unwrap_or(false) {
                text_extent(&el)
            } else {
                let r = el.get_bounding_client_rect();
                (r.width() > 0.0 && r.height() > 0.0).then(|| (r.left(), r.right()))
            }
        })
        .collect();
    gap_in(b.0 + SIDE_PX, b.2 - SIDE_PX, taken)
}

/// The widest free stretch of `from..to` beside the `taken` spans.
fn gap_in(from: f64, to: f64, mut taken: Vec<(f64, f64)>) -> Option<(f64, f64)> {
    taken.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut best = None::<(f64, f64)>;
    let mut at = from;
    let mut look = |l: f64, r: f64| {
        if r - l > best.map_or(0.0, |(bl, br)| br - bl) {
            best = Some((l, r));
        }
    };
    for (l, r) in taken {
        if l > at {
            look(at, l.min(to));
        }
        at = at.max(r);
        if at >= to {
            break;
        }
    }
    if at < to {
        look(at, to);
    }
    best
}

/// Where an element's text runs, x from and to: a heading fills its row,
/// its words do not.
fn text_extent(el: &web_sys::Element) -> Option<(f64, f64)> {
    let call = |on: &wasm_bindgen::JsValue, name: &str, arg: Option<&wasm_bindgen::JsValue>| {
        let f = js_sys::Reflect::get(on, &name.into())
            .ok()?
            .dyn_into::<js_sys::Function>()
            .ok()?;
        match arg {
            Some(a) => f.call1(on, a).ok(),
            None => f.call0(on).ok(),
        }
    };
    let doc: wasm_bindgen::JsValue = leptos::prelude::document().into();
    let range = call(&doc, "createRange", None)?;
    call(&range, "selectNodeContents", Some(el.as_ref()))?;
    let r = call(&range, "getBoundingClientRect", None)?
        .dyn_into::<web_sys::DomRect>()
        .ok()?;
    (r.width() > 0.0).then(|| (r.left(), r.right()))
}

#[cfg(test)]
mod tests {
    use super::gap_in;

    #[test]
    fn the_widest_free_stretch_between_a_bars_words_and_buttons() {
        // Title 20..140, its filter 20..210, buttons 700..740 and 744..784.
        let taken = vec![(700.0, 740.0), (20.0, 140.0), (20.0, 210.0), (744.0, 784.0)];
        assert_eq!(gap_in(12.0, 788.0, taken), Some((210.0, 700.0)));
        // Nothing in the bar: all of it.
        assert_eq!(gap_in(0.0, 100.0, vec![]), Some((0.0, 100.0)));
        // Filled: none.
        assert_eq!(gap_in(0.0, 100.0, vec![(0.0, 100.0)]), None);
    }
}
