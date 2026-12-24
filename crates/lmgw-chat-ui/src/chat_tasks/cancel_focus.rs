//! Where the focus goes when a job's Cancel goes with the focus on it: the
//! job was cancelled (from the keyboard, or by a click) or ended by itself,
//! and its Cancel left the strip, or the strip went with its last job. It
//! goes to the next job's Cancel, else the previous one's (the job was the
//! last with one), else to the composer, where the conversation goes on;
//! never to `<body>`, where the next Tab would start at the top of the page.
//!
//! The strip remembers whose Cancel holds the focus (a focus that moved on
//! to anything else forgets it; one that went nowhere, as the button left
//! the document, does not), and one watch on the column the strip stands
//! in sees the Cancel go: the hand-off is made in the same task, before the
//! next frame, so nothing that runs a frame later finds the focus lost.
//! The watch looks at nothing while no Cancel has the focus, and stops once
//! its strip went with nothing left to hand on; the next strip starts one.

use leptos::prelude::*;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::JsCast;

/// The composer's text box: the focus where no Cancel is left.
const COMPOSER: &str = ".composer-input";

/// The strip's memory of the Cancel that has the focus, and its watch.
#[derive(Clone, Copy)]
pub(super) struct CancelFocus {
    /// The job whose Cancel has the focus, and the strip's job order then.
    on: StoredValue<Option<(i64, Vec<i64>)>>,
    watch: StoredValue<Option<Watch>, LocalStorage>,
}

/// The watch, its callback and the strip it was started for.
type Watch = (
    web_sys::MutationObserver,
    Closure<dyn FnMut(js_sys::Array)>,
    web_sys::Element,
);

impl CancelFocus {
    /// For a strip; it watches once [`Self::watch_from`] gets its element.
    pub(super) fn new() -> Self {
        let me = Self {
            on: StoredValue::new(None),
            watch: StoredValue::new_local(None),
        };
        on_cleanup(move || {
            if let Some((mo, _cb, _)) = me.watch.try_update_value(Option::take).flatten() {
                mo.disconnect();
            }
        });
        me
    }

    /// Job `id`'s Cancel took the focus; `order` is the strip's jobs now.
    pub(super) fn took(self, id: i64, order: Vec<i64>) {
        self.on.set_value(Some((id, order)));
    }

    /// The focus left job `id`'s Cancel (`from`) for `to`. A focus that
    /// went somewhere, or went nowhere with the button still there once the
    /// task that blurred it is done (a click on the page's background), is
    /// not the strip's to hand on; one that went as the button left the
    /// document is.
    pub(super) fn left(
        self,
        id: i64,
        from: Option<web_sys::EventTarget>,
        to: Option<web_sys::EventTarget>,
    ) {
        let forget = move || {
            if self
                .on
                .try_with_value(|o| o.as_ref().is_some_and(|(i, _)| *i == id))
                == Some(true)
            {
                self.on.try_set_value(None);
            }
        };
        if to.is_some() {
            forget();
            return;
        }
        let Some(from) = from.and_then(|f| f.dyn_into::<web_sys::Node>().ok()) else {
            return;
        };
        leptos::task::spawn_local(async move {
            if from.is_connected() {
                forget();
            }
        });
    }

    /// Watch the column the strip (`strip`) stands in, which stays when the
    /// strip goes; once per strip.
    pub(super) fn watch_from(self, strip: &web_sys::Element) {
        if self.watch.with_value(|w| {
            w.as_ref()
                .is_some_and(|(_, _, s)| s.is_same_node(Some(strip)))
        }) {
            return;
        }
        if let Some((mo, _cb, _)) = self.watch.try_update_value(Option::take).flatten() {
            mo.disconnect();
        }
        let Some(column) = strip.parent_element() else {
            return;
        };
        let on = self.on;
        let watch = self.watch;
        let mine = strip.clone();
        let cb = Closure::<dyn FnMut(js_sys::Array)>::new(move |_: js_sys::Array| {
            if on.try_with_value(Option::is_none).unwrap_or(true) {
                // Nothing to hand on: once the strip went, nothing will be.
                if !mine.is_connected() {
                    watch.try_with_value(|w| {
                        if let Some((mo, _, _)) = w {
                            mo.disconnect();
                        }
                    });
                }
                return;
            }
            if !lmgw_ui_kit::widgets::focus_lost() {
                return;
            }
            // Only once its Cancel is gone: a focus lost otherwise is not
            // this hand-off's.
            let Some((id, order)) = on
                .try_with_value(|o| o.clone())
                .flatten()
                .filter(|(id, _)| cancel_of(*id).is_none())
            else {
                return;
            };
            on.try_set_value(None);
            if let Some(t) = target(id, &order) {
                lmgw_ui_kit::widgets::focus_el(&t);
            }
        });
        let Ok(mo) = web_sys::MutationObserver::new(cb.as_ref().unchecked_ref()) else {
            return;
        };
        let opts = web_sys::MutationObserverInit::new();
        opts.set_child_list(true);
        opts.set_subtree(true);
        if mo.observe_with_options(&column, &opts).is_ok() {
            self.watch.set_value(Some((mo, cb, strip.clone())));
        }
    }
}

/// Job `job`'s Cancel, when it is on the page.
fn cancel_of(job: i64) -> Option<web_sys::HtmlElement> {
    document()
        .query_selector(&format!(
            ".job-row[data-task-id=\"{job}\"] .job-cancel button"
        ))
        .ok()
        .flatten()
        .and_then(|e| e.dyn_into().ok())
}

/// The jobs whose Cancel may take the focus after job `gone`'s went, in the
/// order they are tried: those after it in the strip, then those before it,
/// nearest first.
fn candidates(gone: i64, order: &[i64]) -> Vec<i64> {
    let at = order.iter().position(|j| *j == gone).unwrap_or(order.len());
    let (before, after) = order.split_at(at);
    after
        .iter()
        .chain(before.iter().rev())
        .copied()
        .filter(|j| *j != gone)
        .collect()
}

/// Where the focus goes after job `gone`'s Cancel went (module doc).
fn target(gone: i64, order: &[i64]) -> Option<web_sys::HtmlElement> {
    candidates(gone, order)
        .into_iter()
        .find_map(cancel_of)
        .or_else(|| {
            document()
                .query_selector(".job-strip .job-cancel button")
                .ok()
                .flatten()
                .and_then(|e| e.dyn_into().ok())
        })
        .or_else(|| {
            document()
                .query_selector(COMPOSER)
                .ok()
                .flatten()
                .and_then(|e| e.dyn_into().ok())
        })
}

#[cfg(test)]
mod tests {
    use super::candidates;

    #[test]
    fn the_next_job_comes_first_then_the_ones_before_nearest_first() {
        assert_eq!(candidates(2, &[1, 2, 3, 4]), [3, 4, 1]);
        // the last one: the one before it
        assert_eq!(candidates(4, &[1, 2, 3, 4]), [3, 2, 1]);
        assert_eq!(candidates(1, &[1]), Vec::<i64>::new());
        // gone from the order already: every job, from the end
        assert_eq!(candidates(9, &[1, 2]), [2, 1]);
    }
}
