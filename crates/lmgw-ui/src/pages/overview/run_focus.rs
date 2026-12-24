//! Overview — a Start, Stop or Restart moves its row to the other table
//! (Running ↔ Stopped) once it answered: the focus its buttons held goes to
//! the same button of the model in the new place (Restart stays on
//! Restart), else the model's first button (Start → Stop, Stop → Start), or
//! to the heading of the folded section it went into, never to the page.
//! The reader moving on meanwhile counts: to another of the model's buttons,
//! that one is followed; elsewhere, nothing is.

use leptos::prelude::*;
use wasm_bindgen::JsCast;

/// What the rows' run buttons call when a press answered (their
/// `on_done`), with the model's `<class>/<id>`.
#[derive(Clone, Copy)]
pub(super) struct RunDone(Callback<String>);

impl RunDone {
    /// `ModelRunButtons(on_done=)` for the model `class`/`id`.
    pub fn for_model(self, class: &str, id: &str) -> Callback<()> {
        let key = format!("{class}/{id}");
        Callback::new(move |()| self.0.run(key.clone()))
    }
}

/// The rows' `on_done`, provided to them: it reads the models again (the
/// row moves when that read lands) and, when the focus was on the model's
/// buttons or was lost, follows the model to its new place. `rows` is what
/// the tables draw: each change looks again.
pub(super) fn provide(refetch: Callback<()>, rows: impl Fn() + Send + Sync + 'static) {
    let follow = StoredValue::new(None::<Follow>);
    provide_context(RunDone(Callback::new(move |key: String| {
        if on_buttons(&key) || crate::widgets::focus_lost() {
            let op = focused_op(&key);
            follow.set_value(Some(Follow { key, op }));
            hand_on(follow);
        }
        refetch.run(());
    })));
    Effect::new(move |_| {
        rows();
        if follow.with_value(Option::is_some) {
            hand_on(follow);
        }
    });
    // The reader moving the focus while the model is followed: to another
    // of its buttons, the follow lands there; anywhere else, it ends.
    let moved = window_event_listener(leptos::ev::focusin, move |ev| {
        let Some(Some(Follow { key, .. })) = follow.try_get_value() else {
            return;
        };
        let to = ev
            .target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok());
        let mine = to
            .as_ref()
            .is_some_and(|t| matches!(t.closest(&selector(&key)), Ok(Some(_))));
        let next = mine.then(|| Follow {
            op: to.and_then(|t| t.get_attribute("data-op")),
            key,
        });
        follow.set_value(next);
    });
    on_cleanup(move || moved.remove());
}

/// The model followed, and the button (`data-op`) that held the focus when
/// its press answered, or the one of its buttons the reader moved to since.
#[derive(Clone)]
struct Follow {
    key: String,
    op: Option<String>,
}

/// A frame after the tables are drawn: a lost focus goes to the followed
/// model's button it was on where the row still has it, else to the
/// model's first button, or, where its row is drawn nowhere (it went into a
/// folded section: Stopped is folded until opened), to the first folded
/// section's heading, the one between the reader and the row; a focus the
/// reader moved elsewhere ends the following, a focus still on its buttons
/// (the row not moved yet) keeps it.
fn hand_on(follow: StoredValue<Option<Follow>>) {
    request_animation_frame(move || {
        let Some(Follow { key, op }) = follow.try_get_value().flatten() else {
            return;
        };
        if crate::widgets::focus_lost() {
            let same = op.and_then(|op| {
                element(&format!(
                    "{} button[data-op=\"{}\"]",
                    selector(&key),
                    op.replace(['"', '\\'], "")
                ))
            });
            let to = same
                .or_else(|| element(&format!("{} button", selector(&key))))
                .or_else(|| element(".ov-state .sec.closed .sec-toggle"));
            if let Some(b) = to {
                crate::widgets::focus_el(&b);
                follow.set_value(None);
            }
        } else if !on_buttons(&key) {
            follow.set_value(None);
        }
    });
}

fn element(sel: &str) -> Option<web_sys::HtmlElement> {
    document()
        .query_selector(sel)
        .ok()
        .flatten()
        .and_then(|b| b.dyn_into::<web_sys::HtmlElement>().ok())
}

/// The `data-op` of the model's button that holds the focus.
fn focused_op(key: &str) -> Option<String> {
    document()
        .active_element()
        .filter(|a| matches!(a.closest(&selector(key)), Ok(Some(_))))
        .and_then(|a| a.get_attribute("data-op"))
}

/// The model's buttons (`ModelRunButtons` marks them `data-model`).
fn selector(key: &str) -> String {
    format!("[data-model=\"{}\"]", key.replace(['"', '\\'], ""))
}

fn on_buttons(key: &str) -> bool {
    document()
        .active_element()
        .is_some_and(|a| matches!(a.closest(&selector(key)), Ok(Some(_))))
}
