//! Run something once an element is first on screen, followed by an
//! `IntersectionObserver`.

use std::cell::Cell;
use std::rc::Rc;

use leptos::prelude::*;
use leptos::wasm_bindgen::closure::Closure;
use wasm_bindgen::JsCast;

/// The callback, until it ran.
type Once = Rc<Cell<Option<Box<dyn FnOnce()>>>>;

/// Run `run` the first time `el` intersects the viewport, however it gets
/// there: it mounts in view, a fold or tab that hid it opens, a dialog with
/// it opens, its pane scrolls it into view, the window grows. The observer
/// stops at that first time, and is disconnected with the calling owner (an
/// element that never showed leaves nothing behind).
///
/// ```ignore
/// Effect::new(move |_| {
///     if let Some(b) = btn.get() { once_on_screen(&b, move || catalog.refresh_if_older(60.0)); }
/// });
/// ```
pub fn once_on_screen(el: &web_sys::Element, run: impl FnOnce() + 'static) {
    let run: Once = Rc::new(Cell::new(Some(Box::new(run))));
    let cb = Closure::<dyn FnMut(js_sys::Array, web_sys::IntersectionObserver)>::new(
        move |entries: js_sys::Array, io: web_sys::IntersectionObserver| {
            let seen = entries
                .iter()
                .filter_map(|e| e.dyn_into::<web_sys::IntersectionObserverEntry>().ok())
                .any(|e| e.is_intersecting());
            if seen {
                io.disconnect();
                if let Some(f) = run.take() {
                    f();
                }
            }
        },
    );
    let Ok(io) = web_sys::IntersectionObserver::new(cb.as_ref().unchecked_ref()) else {
        return;
    };
    io.observe(el);
    // A local arena slot: the cleanup must be `Send`, the JS handles are not.
    let held = StoredValue::new_local((io, cb));
    on_cleanup(move || {
        held.try_with_value(|(io, _)| io.disconnect());
    });
}
