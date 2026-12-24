//! The browser's `MutationObserver`, declared here rather than through a
//! web-sys feature: the theme follows the marks the desktop shells put on
//! `<html>`, and the scroll keeper waits for a page's rows.

use wasm_bindgen::prelude::*;

#[wasm_bindgen]
extern "C" {
    type MutationObserver;

    #[wasm_bindgen(constructor)]
    fn new(callback: &js_sys::Function) -> MutationObserver;

    #[wasm_bindgen(method)]
    fn observe(this: &MutationObserver, target: &web_sys::Node, options: &js_sys::Object);

    #[wasm_bindgen(method)]
    fn disconnect(this: &MutationObserver);
}

/// What to watch on the target.
pub enum Watch<'a> {
    /// These attributes of the target itself.
    Attributes(&'a [&'a str]),
    /// Nodes added or removed, or text changed, anywhere under it.
    Subtree,
}

/// A running observer and its callback; dropping it disconnects it.
pub struct Observer {
    obs: MutationObserver,
    _cb: Closure<dyn FnMut()>,
}

impl Drop for Observer {
    fn drop(&mut self) {
        self.obs.disconnect();
    }
}

/// Run `on_change` after each batch of changes `what` names on `target`,
/// for as long as the returned [`Observer`] is kept.
pub fn observe(
    target: &web_sys::Node,
    what: Watch<'_>,
    on_change: impl FnMut() + 'static,
) -> Observer {
    let cb = Closure::<dyn FnMut()>::new(on_change);
    let obs = MutationObserver::new(cb.as_ref().unchecked_ref());
    let opts = js_sys::Object::new();
    let set = |k: &str, v: &JsValue| {
        let _ = js_sys::Reflect::set(&opts, &JsValue::from_str(k), v);
    };
    match what {
        Watch::Attributes(names) => {
            set("attributes", &JsValue::TRUE);
            let list: js_sys::Array = names.iter().map(|n| JsValue::from_str(n)).collect();
            set("attributeFilter", &list);
        }
        Watch::Subtree => {
            set("childList", &JsValue::TRUE);
            set("characterData", &JsValue::TRUE);
            set("subtree", &JsValue::TRUE);
        }
    }
    obs.observe(target, &opts);
    Observer { obs, _cb: cb }
}
