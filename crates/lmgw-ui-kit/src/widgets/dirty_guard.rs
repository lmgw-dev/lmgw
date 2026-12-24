//! Leaving a page with unsaved edits asks first (UX plan §2 #14, CFG S3,
//! MOD P7): a draft that took ten minutes should not vanish because the
//! sidebar was one click away.
//!
//! A page registers what could be lost — `use_dirty_guard().watch("Settings",
//! form_dirty)`, or `watch_page` for a draft that lives on one page only —
//! for as long as it is mounted. A click on a link out of the draft's scope
//! (the sidebar included) is then held in the capture phase, before the
//! router sees it, and an App-level modal asks: leave and discard, or stay.
//! A reload or closing the tab gets the browser's own question.
//!
//! Back and Forward (and the mouse's back button) ask too: the history has
//! already moved when `popstate` arrives, so the guard takes the event before
//! the router's listener (it is added first), puts the page that was left
//! back on top of the history and asks; "Leave and discard" goes back again.
//! A Forward out of a draft is answered the same way, so its leave goes back
//! rather than forward (not yet told apart).
//!
//! Not guarded: navigations code makes itself, unless it asks first
//! ([`DirtyGuard::ask_before`], what the desktop shell's moves do).

use std::sync::atomic::{AtomicU64, Ordering};

use leptos::prelude::*;
use leptos::wasm_bindgen::closure::Closure;
use wasm_bindgen::JsCast;

use super::{Modal, ModalFooter};

/// A page's own Save, offered by the question as "Save and leave".
mod save_hook;
pub(crate) use save_hook::SaveHook;

static NEXT_WATCH: AtomicU64 = AtomicU64::new(1);

/// A leave that is waiting for the answer: where to, and what would be lost.
#[derive(Clone, PartialEq)]
struct Pending {
    to: String,
    labels: Vec<&'static str>,
    /// Asked about a history move: leaving goes back in the history.
    back: bool,
}

/// One guarded draft: what it is called, whether it has changes, and the
/// path it lives under — a link that stays within it keeps the draft.
#[derive(Clone)]
struct Watch {
    id: u64,
    label: &'static str,
    dirty: Signal<bool>,
    scope: Signal<String>,
}

#[derive(Clone, Copy)]
pub struct DirtyGuard {
    /// The host's router path, read when a page registers (see [`provide_dirty_guard`]).
    path: fn() -> String,
    watched: RwSignal<Vec<Watch>>,
    pending: RwSignal<Option<Pending>>,
    /// The page's address while a draft is dirty (path, query, hash), for the
    /// history move that leaves it.
    here: StoredValue<String>,
    /// Set while "Leave and discard" goes back: that popstate is the answer.
    leaving: StoredValue<bool>,
    /// The owner of [`DirtyGuardHost`], inside the router: where `path` can
    /// read the router's state from a listener.
    host: StoredValue<Option<Owner>>,
    /// The mounted save pills' saves ([`SaveHook`]).
    hooks: RwSignal<Vec<SaveHook>>,
}

impl DirtyGuard {
    /// Guard `dirty` under `label` (the page's name, as the question says it:
    /// "Unsaved changes on Settings") until the calling component unmounts.
    /// The draft belongs to the page's first path segment: its own tabs
    /// (`/settings/gpu` → `/settings/network`) keep it.
    pub fn watch(&self, label: &'static str, dirty: Signal<bool>) {
        let here = current_path(self);
        let first = here.trim_start_matches('/').split('/').next().unwrap_or("");
        self.watch_in(label, dirty, Signal::stored(format!("/{first}")));
    }

    /// Guard a draft that lives on this one page — an editor at
    /// `/models/local/7`, which a link to `/models` would unmount.
    pub fn watch_page(&self, label: &'static str, dirty: Signal<bool>) {
        self.watch_in(label, dirty, Signal::stored(current_path(self)));
    }

    /// Guard a draft whose page is a path prefix the caller names — an
    /// agent's tabs (`/agents/<id>`, `/agents/<id>/definition`) share one
    /// draft. A signal, because the router reuses the page for the next
    /// agent: the scope follows the id.
    pub fn watch_in(&self, label: &'static str, dirty: Signal<bool>, scope: Signal<String>) {
        let id = NEXT_WATCH.fetch_add(1, Ordering::Relaxed);
        self.watched.update(|w| {
            w.push(Watch {
                id,
                label,
                dirty,
                scope,
            })
        });
        let watched = self.watched;
        on_cleanup(move || {
            watched.try_update(|w| w.retain(|x| x.id != id));
        });
    }

    /// A move the host's code makes for someone else (the desktop shell's
    /// tray sending the window to a page): asked about like a link when a
    /// draft would be lost. `true` when the question is up and the caller
    /// must not move; the guard's "Leave and discard" moves to `to` then.
    pub fn ask_before(&self, to: &str) -> bool {
        let path = to.split(['?', '#']).next().unwrap_or(to);
        let labels = self.dirty_labels(Some(path));
        if labels.is_empty() {
            return false;
        }
        self.pending.set(Some(Pending {
            to: to.to_string(),
            labels,
            back: false,
        }));
        true
    }

    /// Whether any mounted draft has changes (untracked).
    pub fn has_changes(&self) -> bool {
        !self.dirty_labels(None).is_empty()
    }

    /// The drafts with changes that going to `to` (a path; `None` = leaving
    /// the app) would lose.
    fn dirty_labels(&self, to: Option<&str>) -> Vec<&'static str> {
        self.watched.with_untracked(|w| {
            let mut out: Vec<&'static str> = w
                .iter()
                .filter(|x| x.dirty.try_get_untracked().unwrap_or(false))
                .filter(|x| {
                    to.is_none_or(|p| !x.scope.try_with_untracked(|s| within(s, p)).unwrap_or(true))
                })
                .map(|x| x.label)
                .collect();
            out.dedup();
            out
        })
    }
}

/// The path of the page being built. The host router's, not the address bar's: on
/// an in-app move the router renders the new page first and only then
/// pushes its URL, so while a page registers its watch the address bar still
/// shows the page the user came from — a draft scoped to "/" would never be
/// asked about, and one scoped to /models would ask on its own tabs.
fn current_path(guard: &DirtyGuard) -> String {
    (guard.path)()
}

/// The address bar's path, query and hash.
fn current_href() -> String {
    let loc = window().location();
    format!(
        "{}{}{}",
        loc.pathname().unwrap_or_default(),
        loc.search().unwrap_or_default(),
        loc.hash().unwrap_or_default()
    )
}

/// The address of the page a history move left: the router's path (it has
/// not moved yet), with the query and hash it had while its draft was dirty
/// when that was this same path.
fn left_url(router_path: &str, dirty_at: &str) -> String {
    let path_of = |u: &str| u.split(['?', '#']).next().unwrap_or("").to_string();
    if !dirty_at.is_empty() && path_of(dirty_at) == router_path {
        dirty_at.to_string()
    } else {
        router_path.to_string()
    }
}

/// Is `path` the scope itself or somewhere under it?
fn within(scope: &str, path: &str) -> bool {
    let scope = scope.trim_end_matches('/');
    path == scope || path.starts_with(&format!("{scope}/"))
}

/// Install the guard. Call once, in `App`, before the router; render
/// [`DirtyGuardHost`] inside the router. `path` returns the router's current
/// path (untracked); the kit knows no router, so the host passes it.
///
/// The history listener is registered here, before the router's: a window
/// listener runs in the order it was added, and the guard must hear a Back
/// first to keep the router from moving.
pub fn provide_dirty_guard(path: fn() -> String) {
    let guard = DirtyGuard {
        path,
        watched: RwSignal::new(Vec::new()),
        pending: RwSignal::new(None),
        here: StoredValue::new(String::new()),
        leaving: StoredValue::new(false),
        host: StoredValue::new(None),
        hooks: RwSignal::new(Vec::new()),
    };
    provide_context(guard);
    let on_pop = Closure::<dyn FnMut(web_sys::Event)>::new(move |ev: web_sys::Event| {
        on_history_move(guard, &ev);
    });
    let _ = window().add_event_listener_with_callback("popstate", on_pop.as_ref().unchecked_ref());
    let held = StoredValue::new_local(on_pop);
    on_cleanup(move || {
        held.with_value(|p| {
            let _ = window()
                .remove_event_listener_with_callback("popstate", p.as_ref().unchecked_ref());
        });
    });
}

/// A Back or Forward (`popstate`): the address bar has moved already. With a
/// draft that the move would lose, the router is kept from hearing of it, the
/// page that was left goes back on top of the history, and the guard asks.
fn on_history_move(guard: DirtyGuard, ev: &web_sys::Event) {
    if guard.leaving.get_value() {
        guard.leaving.set_value(false);
        return;
    }
    let loc = window().location();
    let to_path = loc.pathname().unwrap_or_default();
    let asking = guard.pending.with_untracked(Option::is_some);
    let labels = guard.dirty_labels(Some(&to_path));
    if labels.is_empty() && !asking {
        // A move the draft survives (its own tabs): its address follows.
        if !guard.dirty_labels(None).is_empty() {
            request_animation_frame(move || guard.here.set_value(current_href()));
        }
        return;
    }
    // The router has not moved yet: its path is the page that was left.
    let Some(router_path) = guard.host.get_value().map(|o| o.with(|| (guard.path)())) else {
        return;
    };
    ev.stop_immediate_propagation();
    let left = left_url(&router_path, &guard.here.get_value());
    let _ = window()
        .history()
        .and_then(|h| h.push_state_with_url(&wasm_bindgen::JsValue::NULL, "", Some(&left)));
    if asking {
        // A second Back while the question is up: it stays the question.
        return;
    }
    let to = format!(
        "{to_path}{}{}",
        loc.search().unwrap_or_default(),
        loc.hash().unwrap_or_default()
    );
    guard.pending.set(Some(Pending {
        to,
        labels,
        back: true,
    }));
}

pub fn use_dirty_guard() -> DirtyGuard {
    expect_context::<DirtyGuard>()
}

/// The guard, where one is installed — for a widget that also renders
/// outside the app (a test).
pub fn try_use_dirty_guard() -> Option<DirtyGuard> {
    use_context::<DirtyGuard>()
}

/// The capture-phase link and unload listeners, and the question.
#[component]
pub fn DirtyGuardHost(
    /// Moves the app to a path, the way the host's router does.
    navigate: Callback<String>,
) -> impl IntoView {
    let guard = expect_context::<DirtyGuard>();
    let open = RwSignal::new(false);
    let go = RwSignal::new(None::<String>);

    let on_click =
        Closure::<dyn FnMut(web_sys::MouseEvent)>::new(move |ev: web_sys::MouseEvent| {
            if ev.default_prevented()
                || ev.button() != 0
                || ev.meta_key()
                || ev.ctrl_key()
                || ev.shift_key()
                || ev.alt_key()
            {
                return;
            }
            let Some((path, to)) = link_target(&ev) else {
                return;
            };
            let labels = guard.dirty_labels(Some(&path));
            if labels.is_empty() {
                return;
            }
            // Held before the router's own listener (window, bubbling) or the
            // link itself sees it.
            ev.prevent_default();
            ev.stop_propagation();
            guard.pending.set(Some(Pending {
                to,
                labels,
                back: false,
            }));
        });
    // Inside the router: where the history listener reads its path.
    guard.host.set_value(Owner::current());
    // The page's address while a draft is dirty, for the history move that
    // leaves it: the router has not heard of the move yet, but the address
    // bar already shows the next page.
    Effect::new(move |_| {
        let dirty = guard
            .watched
            .with(|w| w.iter().any(|x| x.dirty.try_get().unwrap_or(false)));
        if dirty {
            guard.here.set_value(current_href());
        }
    });
    let on_unload = Closure::<dyn FnMut(web_sys::Event)>::new(move |ev: web_sys::Event| {
        if !guard.dirty_labels(None).is_empty() {
            ev.prevent_default();
            let _ = js_sys::Reflect::set(&ev, &"returnValue".into(), &"".into());
        }
    });
    let w = window();
    let _ = w.add_event_listener_with_callback_and_bool(
        "click",
        on_click.as_ref().unchecked_ref(),
        true,
    );
    let _ = w.add_event_listener_with_callback("beforeunload", on_unload.as_ref().unchecked_ref());
    let held = StoredValue::new_local((on_click, on_unload));
    on_cleanup(move || {
        guard.host.set_value(None);
        held.with_value(|(c, u)| {
            let w = window();
            let _ = w.remove_event_listener_with_callback_and_bool(
                "click",
                c.as_ref().unchecked_ref(),
                true,
            );
            let _ =
                w.remove_event_listener_with_callback("beforeunload", u.as_ref().unchecked_ref());
        });
    });

    // The modal follows the question; closing it any way but "Leave" stays.
    Effect::new(move |_| {
        let want = guard.pending.with(Option::is_some);
        if open.get_untracked() != want {
            open.set(want);
        }
    });
    Effect::new(move |_| {
        if !open.get() && guard.pending.with_untracked(Option::is_some) {
            guard.pending.set(None);
        }
    });
    Effect::new(move |_| {
        if let Some(to) = go.get() {
            go.set(None);
            navigate.run(to);
        }
    });

    // Moves on to where the pending leave was going.
    let go_on = move || {
        let p = guard.pending.get_untracked();
        guard.pending.set(None);
        match p {
            Some(p) if p.back => {
                // Back again, past the page put back on top; the router
                // hears this one.
                guard.leaving.set_value(true);
                if let Ok(h) = window().history() {
                    let _ = h.back();
                }
            }
            p => go.set(p.map(|p| p.to)),
        }
    };
    let leave = move |_| go_on();
    // The one save pill with changes, when there is exactly one: the
    // question offers its Save.
    let hook = Memo::new(move |_| save_hook::the_one_dirty(guard.hooks));
    let saving_to_leave = RwSignal::new(false);
    let go_on = Callback::new(move |()| go_on());
    // The press follows its save from here, under the host.
    let host_owner = StoredValue::new_local(Owner::current());
    let why_id = StoredValue::new(super::field_ctx::unique_id("dirty-why"));
    let what = move || {
        guard.pending.with(|p| {
            p.as_ref()
                .map(|p| p.labels.join(" and "))
                .unwrap_or_default()
        })
    };

    view! {
        // App-level: no page density around it.
        <div class="density-dense">
            <Modal open=open title="Unsaved changes">
                <p class="dirty-q">
                    "Unsaved changes on " <b>{what}</b> ". Leaving this page discards them."
                </p>
                {move || {
                    // `try_`: the pill may have gone with its page while
                    // the question still holds it (after a Stay).
                    hook.get()
                        .and_then(|h| h.blocked.try_get().flatten())
                        .filter(|_| !saving_to_leave.get())
                        .map(|w| view! { <p class="dirty-why dim" id=why_id.get_value()>{w}</p> })
                }}
                {move || match hook.get() {
                        // No page save to offer: leave or stay.
                        None => {
                            view! {
                                <ModalFooter>
                                    <span class="foot-danger">
                                        <button type="button" class="btn danger" on:click=leave>
                                            "Leave and discard"
                                        </button>
                                    </span>
                                    <button type="button" class="btn primary" on:click=move |_| open.set(false)>
                                        "Stay"
                                    </button>
                                </ModalFooter>
                            }
                                .into_any()
                        }
                        Some(h) => {
                            // While its save runs the three wait, `aria-disabled`
                            // rather than `disabled` (which drops the focus):
                            // "Saving…" keeps it, and presses do nothing.
                            let busy = move || saving_to_leave.get();
                            let waits = move || busy().then_some("true");
                            let blocked = move || h.blocked.try_get().flatten();
                            view! {
                                <ModalFooter>
                                    <button
                                        type="button"
                                        class="btn"
                                        data-autofocus
                                        aria-disabled=waits
                                        on:click=move |_| {
                                            if !busy() {
                                                open.set(false);
                                            }
                                        }
                                    >
                                        "Stay"
                                    </button>
                                    <button
                                        type="button"
                                        class="btn danger"
                                        aria-disabled=waits
                                        on:click=move |ev| {
                                            if !busy() {
                                                leave(ev);
                                            }
                                        }
                                    >
                                        "Leave and discard"
                                    </button>
                                    <button
                                        type="button"
                                        class="btn suggested"
                                        disabled=move || !busy() && blocked().is_some()
                                        aria-disabled=waits
                                        aria-busy=waits
                                        title=move || blocked().filter(|_| !busy())
                                        aria-describedby=move || {
                                            blocked().filter(|_| !busy()).map(|_| why_id.get_value())
                                        }
                                        on:click=move |_| {
                                            if busy() {
                                                return;
                                            }
                                            let run = || save_hook::press(h, saving_to_leave, open, go_on);
                                            match host_owner.get_value() {
                                                Some(o) => o.with(run),
                                                None => run(),
                                            }
                                        }
                                    >
                                        {move || if busy() { "Saving…" } else { "Save and leave" }}
                                    </button>
                                </ModalFooter>
                            }
                                .into_any()
                        }
                    }
                }
            </Modal>
        </div>
    }
}

/// Where a click is taking the app, when it is a link within it (same
/// origin, no new tab or download): the path, which decides whether a draft
/// is left behind, and the whole target to navigate to.
fn link_target(ev: &web_sys::MouseEvent) -> Option<(String, String)> {
    let el = ev.target()?.dyn_into::<web_sys::Element>().ok()?;
    let a = el.closest("a[href]").ok()??;
    if a.has_attribute("download") || a.get_attribute("target").is_some_and(|t| t != "_self") {
        return None;
    }
    let href = a.get_attribute("href")?;
    let loc = window().location();
    let base = loc.href().ok()?;
    let url = web_sys::Url::new_with_base(&href, &base).ok()?;
    if url.origin() != loc.origin().ok()? {
        return None;
    }
    let path = url.pathname();
    let to = format!("{path}{}{}", url.search(), url.hash());
    Some((path, to))
}

#[cfg(test)]
mod tests {
    use super::{left_url, within};

    #[test]
    fn a_history_move_puts_back_the_address_the_draft_was_typed_at() {
        assert_eq!(
            left_url("/upstreams/new", "/upstreams/new?x=1#f"),
            "/upstreams/new?x=1#f"
        );
        // Typed at another page of the same scope: the router's path alone.
        assert_eq!(
            left_url("/settings/gpu", "/settings/network"),
            "/settings/gpu"
        );
        assert_eq!(left_url("/settings/gpu", ""), "/settings/gpu");
    }

    #[test]
    fn a_draft_stays_within_its_scope() {
        assert!(within("/settings", "/settings"));
        assert!(within("/settings", "/settings/gpu"));
        assert!(!within("/settings", "/settings-old"));
        assert!(!within("/settings", "/models"));
        // an editor's own page: its list is a leave
        assert!(within("/models/local/7", "/models/local/7"));
        assert!(!within("/models/local/7", "/models"));
        assert!(!within("/models/local/7", "/models/local/8"));
    }
}
