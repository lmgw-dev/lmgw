//! Settings — the fields to fix: which setting a key to fix is, their page
//! order (the categories' order, then the table's), and going to one (its
//! category opened, its fold too, the field focused).

use wasm_bindgen::JsCast;

use super::*;

/// The setting a key to fix belongs to: its own row, a secret's clear tick
/// its secret's, and a card's GiB box (`vram.keep_free.<card id>`) the
/// cards' row.
pub(super) fn def_of_fix(k: &str) -> Option<&'static Def> {
    fields()
        .find(|d| d.key == k || matches!(d.ctl, Ctl::Secret(_, clear) if clear == k))
        .or_else(|| {
            k.strip_prefix(headroom::KEY)
                .filter(|rest| rest.starts_with('.'))
                .and_then(|_| fields().find(|d| d.key == headroom::KEY))
        })
}

/// `keys` without repeats, in the page's order: by category as the list
/// shows them, then as the table lists the settings. Keys of no setting go
/// last.
pub(super) fn fix_order(mut keys: Vec<String>) -> Vec<String> {
    keys.sort();
    keys.dedup();
    let rank = |k: &String| {
        def_of_fix(k).map_or((usize::MAX, usize::MAX), |d| {
            (
                CAT_SLUGS
                    .iter()
                    .position(|c| *c == d.cat)
                    .unwrap_or(usize::MAX),
                fields().position(|f| f.key == d.key).unwrap_or(usize::MAX),
            )
        })
    };
    keys.sort_by_key(rank);
    keys
}

/// Show setting `d` and focus its field: its category (a search ends), its
/// fold opened, the row scrolled to the middle; the focus on the control
/// marked invalid in it, else its first control. Two frames later, once the
/// category shows.
pub(super) fn go_to_field(page: Page, d: &'static Def) {
    if let Some(open) = page.fold(d.group) {
        open.set(true);
    }
    let to = format!("/settings/{}", d.cat);
    let here = window().location();
    let same = here.pathname().is_ok_and(|p| p == to) && here.search().is_ok_and(|q| q.is_empty());
    if !same {
        page.go.run((to, false));
    }
    let id = anchor(d.key);
    request_animation_frame(move || request_animation_frame(move || focus_row(&id)));
}

/// The setting the last refused save named, when it is one of the page's.
pub(super) fn refused_def(page: Page) -> Option<&'static Def> {
    page.refused
        .with_untracked(|f| f.as_deref().and_then(def_of_fix))
}

/// The refused setting while a search hides its row in a category the
/// search shows (a category it hides has its own opener).
pub(super) fn refused_hidden_by_search(page: Page) -> Option<&'static Def> {
    if !untrack(|| page.searching()) {
        return None;
    }
    let d = refused_def(page)?;
    untrack(|| !page.matches(d) && fields().any(|o| o.cat == d.cat && page.matches(o))).then_some(d)
}

/// Land on setting `d`, which a refused save named, from wherever the page
/// is: its category opened at the field's anchor (a search ends), whose
/// effect scrolls to the row and flashes it once the route has settled, its
/// fold opened, and then the focus on its control.
pub(super) fn go_to_refused(page: Page, d: &'static Def) {
    if let Some(open) = page.fold(d.group) {
        open.set(true);
    }
    let id = anchor(d.key);
    let to = format!("/settings/{}#{id}", d.cat);
    let here = window().location();
    let now = format!(
        "{}{}{}",
        here.pathname().unwrap_or_default(),
        here.search().unwrap_or_default(),
        here.hash().unwrap_or_default()
    );
    if now != to {
        page.go.run((to, false));
    }
    // After the anchor's own scroll (60 ms after the route moved).
    set_timeout(move || focus_row(&id), Duration::from_millis(90));
}

/// Scroll the row `id` to the middle of the pane and focus its control
/// marked invalid, else its first control.
fn focus_row(id: &str) {
    let Some(row) = document().get_element_by_id(id) else {
        return;
    };
    let control = ["[aria-invalid=\"true\"]", CONTROLS]
        .iter()
        .find_map(|sel| row.query_selector(sel).ok().flatten())
        .and_then(|c| c.dyn_into::<web_sys::HtmlElement>().ok());
    let opts = web_sys::ScrollIntoViewOptions::new();
    opts.set_block(web_sys::ScrollLogicalPosition::Center);
    row.scroll_into_view_with_scroll_into_view_options(&opts);
    if let Some(c) = control {
        crate::widgets::focus_el(&c);
    }
}

/// What a row's field is, for the focus.
const CONTROLS: &str = "input:not([type=hidden]):not([disabled]), textarea:not([disabled]), \
                        select:not([disabled]), [role=spinbutton], button:not([tabindex='-1'])";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_to_fix_go_in_the_page_order() {
        let keys = vec![
            "realtime.tts_alias".to_string(),
            "vram.keep_free.GPU-1".to_string(),
            "max_body_mb".to_string(),
            "max_body_mb".to_string(),
        ];
        assert_eq!(
            fix_order(keys),
            ["max_body_mb", "vram.keep_free.GPU-1", "realtime.tts_alias"]
        );
        assert_eq!(
            def_of_fix("vram.keep_free.GPU-1").map(|d| d.cat),
            Some("gpu")
        );
        assert!(def_of_fix("vram.keep_freeX").is_none());
    }
}
