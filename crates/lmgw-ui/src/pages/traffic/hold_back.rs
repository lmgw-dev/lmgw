//! The live tail holds still while it is being read: with the pointer
//! resting on the rows (a mouse, not a touch or a pen press) or the keyboard
//! in the list, and the list scrolled to its top, new rows wait behind a
//! "3 new" chip at the list's top edge instead of pushing the rows down. A
//! press on the chip, the pointer leaving or the focus leaving puts them in,
//! newest first, all of them: what waits is what arrived.

use leptos::prelude::*;
use leptos::wasm_bindgen::JsCast;
use lmgw_api_types::RequestRow;

use crate::fmt::grouped;

#[derive(Clone, Copy)]
pub(super) struct HoldBack {
    /// A mouse rests on the rows.
    over: RwSignal<bool>,
    /// The keyboard is in the list.
    focused: RwSignal<bool>,
    /// The list is scrolled down: it holds still on its own.
    scrolled: RwSignal<bool>,
    /// What arrived meanwhile, newest first.
    held: RwSignal<Vec<RequestRow>>,
    /// Where held rows go.
    release_to: Callback<Vec<RequestRow>>,
}

impl HoldBack {
    pub(super) fn new(scrolled: RwSignal<bool>, release_to: Callback<Vec<RequestRow>>) -> Self {
        let hb = Self {
            over: RwSignal::new(false),
            focused: RwSignal::new(false),
            scrolled,
            held: RwSignal::new(Vec::new()),
            release_to,
        };
        // The reader moved on: what waited goes in.
        Effect::new(move |_| {
            if !hb.reading() {
                hb.release();
            }
        });
        hb
    }

    /// Someone is reading the top of the list now.
    fn reading(self) -> bool {
        (self.over.get() || self.focused.get()) && !self.scrolled.get()
    }

    /// Whether a live row waits rather than going in now (untracked).
    pub(super) fn holding(self) -> bool {
        (self.over.get_untracked() || self.focused.get_untracked())
            && !self.scrolled.get_untracked()
    }

    /// A live row for later, newest first; a row already waiting is not
    /// held twice (a reconnect replays frames).
    pub(super) fn hold(self, row: RequestRow) {
        self.held.update(|h| hold_into(h, row, |r| r.log_id));
    }

    /// The list is read with other filters: what waited was picked by the
    /// old ones, so it goes.
    pub(super) fn clear(self) {
        self.held.try_update(Vec::clear);
    }

    /// That read's answer is the list now: a held row it covers (one at or
    /// below its top row) is in it or not wanted, and goes; only a row that
    /// arrived after it was answered still waits.
    pub(super) fn covered_by(self, fresh: &[RequestRow]) {
        let top = fresh.first().map(|r| r.log_id);
        self.held.try_update(|h| drop_covered(h, top, |r| r.log_id));
    }

    /// Everything that waited goes in.
    pub(super) fn release(self) {
        let rows = self.held.try_update(std::mem::take).unwrap_or_default();
        if !rows.is_empty() {
            self.release_to.run(rows);
        }
    }

    /// The rows the list read again (a reconnect, a Retry) while someone
    /// reads it: what they bring above its top row waits too, the rest is
    /// the list.
    pub(super) fn reread(self, now: &[RequestRow], fresh: Vec<RequestRow>) -> Vec<RequestRow> {
        let (newer, rest) = split_newer(now.first().map(|r| r.log_id), fresh, |r| r.log_id);
        for r in newer.into_iter().rev() {
            self.hold(r);
        }
        rest
    }

    pub(super) fn on_pointer(self, ev: &leptos::ev::PointerEvent, inside: bool) {
        if ev.pointer_type() == "mouse" {
            self.over.try_set(inside);
        }
    }

    pub(super) fn on_focus(self, inside: bool) {
        self.focused.try_set(inside);
    }

    pub(super) fn count(self) -> Signal<usize> {
        let held = self.held;
        Signal::derive(move || held.with(Vec::len))
    }
}

/// `row` waits, newest first, unless it waits already.
fn hold_into<T>(held: &mut Vec<T>, row: T, id: impl Fn(&T) -> i64) {
    if held.iter().all(|x| id(x) != id(&row)) {
        held.insert(0, row);
    }
}

/// Drops what a read whose top row is `top` covers: every row at or below
/// it. With no top (the read found nothing) nothing is covered.
fn drop_covered<T>(held: &mut Vec<T>, top: Option<i64>, id: impl Fn(&T) -> i64) {
    if let Some(top) = top {
        held.retain(|r| id(r) > top);
    }
}

/// A re-read's rows above the list's top row (`top`), and the rest.
fn split_newer<T>(top: Option<i64>, fresh: Vec<T>, id: impl Fn(&T) -> i64) -> (Vec<T>, Vec<T>) {
    match top {
        Some(top) => fresh.into_iter().partition(|r| id(r) > top),
        None => (Vec::new(), fresh),
    }
}

/// Puts `new` (newest first) at the top of `list`, skipping every row the
/// list shows already wherever it is, and keeps `keep` rows.
pub(super) fn put_on_top<T>(list: &mut Vec<T>, new: Vec<T>, keep: usize, id: impl Fn(&T) -> i64) {
    for row in new.into_iter().rev() {
        if list.iter().any(|x| id(x) == id(&row)) {
            continue;
        }
        list.insert(0, row);
    }
    list.truncate(keep);
}

/// "3 new" at the list's top edge while rows wait; a press puts them in.
#[component]
pub(super) fn HeldChip(hb: HoldBack) -> impl IntoView {
    let n = hb.count();
    view! {
        <div class="tr-held" class:on=move || { n.get() > 0 }>
            <Show when=move || { n.get() > 0 }>
                <button
                    type="button"
                    class="btn sm suggested tr-held-btn"
                    title="Put the requests that came in meanwhile at the top"
                    on:click=move |ev| {
                        // The chip goes with what it held: a focus on it goes
                        // on to the list around it, not to the page.
                        let list = ev
                            .target()
                            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
                            .and_then(|el| el.closest(".tr-held-btn").ok().flatten())
                            .filter(|el| {
                                document().active_element().as_ref() == Some(el)
                            })
                            .and_then(|el| el.closest("[role=listbox]").ok().flatten())
                            .and_then(|el| el.dyn_into::<web_sys::HtmlElement>().ok());
                        hb.release();
                        if let Some(list) = list {
                            request_animation_frame(move || {
                                lmgw_ui_kit::widgets::focus_el(&list)
                            });
                        }
                    }
                    // Enter and Space press the chip, not the list's row.
                    on:keydown=move |ev| {
                        if matches!(ev.key().as_str(), "Enter" | " ") {
                            ev.stop_propagation();
                        }
                    }
                >
                    {move || format!("{} new", grouped(n.get() as u64))}
                </button>
            </Show>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(v: &[i64]) -> Vec<i64> {
        v.to_vec()
    }

    /// The page's steps for a head read, on plain ids: `again` is a read with
    /// the filters on screen, `holding` whether someone reads the list.
    fn head_read(
        list: &mut Vec<i64>,
        held: &mut Vec<i64>,
        fresh: Vec<i64>,
        again: bool,
        holding: bool,
    ) {
        if !again {
            held.clear();
            drop_covered(held, fresh.first().copied(), |x| *x);
            *list = fresh;
        } else if holding {
            let (newer, rest) = split_newer(list.first().copied(), fresh, |x| *x);
            for r in newer.into_iter().rev() {
                hold_into(held, r, |x| *x);
            }
            *list = rest;
        } else {
            *list = fresh;
        }
    }

    fn release(list: &mut Vec<i64>, held: &mut Vec<i64>, keep: usize) -> usize {
        let before = list.len();
        put_on_top(list, std::mem::take(held), keep, |x| *x);
        list.len() - before
    }

    fn no_duplicates(list: &[i64]) -> bool {
        let mut s = list.to_vec();
        s.sort_unstable();
        s.dedup();
        s.len() == list.len()
    }

    #[test]
    fn a_read_with_other_filters_drops_what_waited() {
        let mut list = ids(&[10, 9, 8, 7]);
        let mut held = ids(&[13, 12, 11]);
        // A search typed under a hold: the read already brings 13..11.
        head_read(&mut list, &mut held, ids(&[13, 12, 11, 9]), false, true);
        assert!(held.is_empty(), "{held:?}");
        assert_eq!(release(&mut list, &mut held, 50), 0);
        assert_eq!(list, ids(&[13, 12, 11, 9]));
    }

    #[test]
    fn a_row_that_came_after_the_new_read_still_waits() {
        // Cleared when the read went out; 15 arrived and was held after the
        // server answered with 13 on top, 12 while the read was out.
        let mut held = ids(&[15, 12]);
        drop_covered(&mut held, Some(13), |x| *x);
        assert_eq!(held, ids(&[15]));
        // A read that found nothing covers nothing.
        let mut held = ids(&[15]);
        drop_covered(&mut held, None, |x| *x);
        assert_eq!(held, ids(&[15]));
    }

    #[test]
    fn a_reread_under_a_hold_holds_only_what_is_newer_and_never_twice() {
        let mut list = ids(&[10, 9, 8]);
        // 12 and 11 arrived live and wait; the re-read brings them again.
        let mut held = ids(&[12, 11]);
        head_read(
            &mut list,
            &mut held,
            ids(&[13, 12, 11, 10, 9, 8]),
            true,
            true,
        );
        assert_eq!(held, ids(&[13, 12, 11]));
        assert_eq!(list, ids(&[10, 9, 8]));
        let shown = held.len();
        assert_eq!(release(&mut list, &mut held, 50), shown);
        assert_eq!(list, ids(&[13, 12, 11, 10, 9, 8]));
        assert!(no_duplicates(&list));
    }

    #[test]
    fn a_row_deep_in_the_list_is_not_put_in_again() {
        let mut list: Vec<i64> = (1..=40).rev().collect();
        // 30 is far below the top eight rows; 41 is new.
        put_on_top(&mut list, ids(&[41, 30]), 50, |x| *x);
        assert_eq!(list.len(), 41);
        assert_eq!(list[0], 41);
        assert!(no_duplicates(&list));
        // The list keeps its length.
        put_on_top(&mut list, ids(&[43, 42]), 41, |x| *x);
        assert_eq!(list.len(), 41);
        assert_eq!(&list[..3], &[43, 42, 41]);
    }

    #[test]
    fn a_row_is_held_once() {
        let mut held = Vec::new();
        hold_into(&mut held, 5, |x| *x);
        hold_into(&mut held, 6, |x| *x);
        hold_into(&mut held, 5, |x| *x);
        assert_eq!(held, ids(&[6, 5]));
    }
}
