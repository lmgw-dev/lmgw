//! The stream loop's wait between reopens, cut short when the reader comes
//! back: the page shown again, the window focused, or the browser online
//! again. A gateway restarted while nobody looked is then found at once, not
//! at the next step of the schedule.

use std::cell::{Cell, RefCell};

use futures::channel::oneshot;
use leptos::prelude::*;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::JsCast;

/// The window events that mean the reader may be back.
const WINDOW_EVENTS: [&str; 2] = ["online", "focus"];

thread_local! {
    /// The wait in progress, if any: its number and its wake end.
    static WAITING: RefCell<Option<(u64, oneshot::Sender<()>)>> = const { RefCell::new(None) };
    static NEXT: Cell<u64> = const { Cell::new(0) };
    /// The listener [`install`] added, until the app goes.
    static LISTENER: RefCell<Option<Closure<dyn FnMut()>>> = const { RefCell::new(None) };
}

/// Listen for the reader coming back, for the app's life: once, with the
/// bus; the listeners go when its owner is disposed.
pub(super) fn install() {
    let wake = Closure::<dyn FnMut()>::new(|| {
        if !document().hidden() {
            now();
        }
    });
    {
        let f = wake.as_ref().unchecked_ref();
        for kind in WINDOW_EVENTS {
            let _ = window().add_event_listener_with_callback(kind, f);
        }
        let _ = document().add_event_listener_with_callback("visibilitychange", f);
    }
    LISTENER.with(|l| *l.borrow_mut() = Some(wake));
    on_cleanup(|| {
        let Some(wake) = LISTENER.with(|l| l.borrow_mut().take()) else {
            return;
        };
        let f = wake.as_ref().unchecked_ref();
        for kind in WINDOW_EVENTS {
            let _ = window().remove_event_listener_with_callback(kind, f);
        }
        let _ = document().remove_event_listener_with_callback("visibilitychange", f);
    });
}

/// End the wait in progress now, if there is one: the loop reopens at once.
pub(super) fn now() {
    if let Some((_, tx)) = WAITING.with(|w| w.borrow_mut().take()) {
        let _ = tx.send(());
    }
}

/// Wait `ms` milliseconds, or less if the reader comes back meanwhile:
/// `true` when cut short.
pub(super) async fn nap(ms: u64) -> bool {
    let (tx, rx) = oneshot::channel::<()>();
    let (done, timer) = oneshot::channel::<()>();
    let mine = NEXT.with(|n| {
        n.set(n.get() + 1);
        n.get()
    });
    WAITING.with(|w| *w.borrow_mut() = Some((mine, tx)));
    let handle = set_timeout_with_handle(
        move || {
            let _ = done.send(());
        },
        std::time::Duration::from_millis(ms),
    )
    .ok();
    let woken = matches!(
        futures::future::select(rx, timer).await,
        futures::future::Either::Left((Ok(()), _))
    );
    if let Some(handle) = handle {
        handle.clear();
    }
    WAITING.with(|w| {
        let mut w = w.borrow_mut();
        if w.as_ref().is_some_and(|(n, _)| *n == mine) {
            *w = None;
        }
    });
    woken
}
