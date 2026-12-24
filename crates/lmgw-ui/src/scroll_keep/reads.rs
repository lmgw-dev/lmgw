//! Which of the page's requests are still out, as boot.js counts them
//! (`window.lmgwReads`): every `fetch` the page makes is numbered in the
//! order it is sent and is out until what it answered can be drawn (a JSON
//! or text body read whole, anything else at its headers) or it failed. The
//! scroll keeper waits for the requests sent since the move before it puts
//! a position back, since a page draws what its reads answer; a slow read
//! of the page left behind does not hold it. Without the count (boot.js did
//! not run) no request is ever out or answered.

use leptos::prelude::window;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

fn reads() -> Option<JsValue> {
    js_sys::Reflect::get(&window(), &"lmgwReads".into())
        .ok()
        .filter(|r| r.is_object())
}

fn number(of: &JsValue, key: &str) -> Option<f64> {
    js_sys::Reflect::get(of, &key.into()).ok()?.as_f64()
}

/// The number the next request gets: what was sent before has a lower one.
pub fn next() -> u64 {
    reads()
        .and_then(|r| number(&r, "next"))
        .map_or(0, |n| n as u64)
}

/// Whether a request numbered `from` or later is out.
pub fn in_flight_from(from: u64) -> bool {
    let Some(r) = reads() else {
        return false;
    };
    js_sys::Reflect::get(&r, &"outFrom".into())
        .ok()
        .and_then(|f| f.dyn_into::<js_sys::Function>().ok())
        .and_then(|f| f.call1(&r, &JsValue::from_f64(from as f64)).ok())
        .is_some_and(|v| v.is_truthy())
}

/// Whether a request numbered `from` or later was answered (or failed).
pub fn answered_from(from: u64) -> bool {
    reads()
        .and_then(|r| number(&r, "top"))
        .is_some_and(|top| top >= from as f64)
}
