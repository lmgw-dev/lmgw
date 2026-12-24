//! The rest of the click series a confirming press belongs to.
//!
//! A delete can answer, close its dialog and put the page that follows on
//! screen within a double-click's gap: the second press then lands on
//! whatever stands under the pointer now (the status page's "New agent"). A
//! press's `detail` is its count in a quick series (0 from the keyboard), so
//! no timing of our own decides what belongs to the press that confirmed.

use std::cell::RefCell;
use std::rc::Rc;

use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

/// The mouse events a later press of the series fires.
const EVENTS: [&str; 4] = ["mousedown", "mouseup", "click", "dblclick"];

type Listener = Closure<dyn FnMut(web_sys::MouseEvent)>;

/// Called from the press that confirms: the presses that continue its series
/// (a double-click's second, `detail` above 1) reach nothing, until a press
/// starts a series of its own, which goes through as usual.
pub(crate) fn drop_rest_of_series() {
    let Some(win) = web_sys::window() else {
        return;
    };
    let slot: Rc<RefCell<Option<Listener>>> = Rc::new(RefCell::new(None));
    let held = slot.clone();
    let w = win.clone();
    let listener = Listener::new(move |ev: web_sys::MouseEvent| {
        if ev.detail() > 1 {
            ev.prevent_default();
            ev.stop_immediate_propagation();
            return;
        }
        if ev.type_() != "mousedown" {
            return;
        }
        // A series of its own: done. The listener is dropped after it has
        // returned, never while it runs.
        if let Some(f) = held.borrow_mut().take() {
            for e in EVENTS {
                let _ = w.remove_event_listener_with_callback_and_bool(
                    e,
                    f.as_ref().unchecked_ref(),
                    true,
                );
            }
            leptos::prelude::request_animation_frame(move || drop(f));
        }
    });
    for e in EVENTS {
        let _ = win.add_event_listener_with_callback_and_bool(
            e,
            listener.as_ref().unchecked_ref(),
            true,
        );
    }
    *slot.borrow_mut() = Some(listener);
}
