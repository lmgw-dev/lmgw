//! The `<dialog>` modal (UX plan §1.6, §2 #7): a head, one scrolling body and
//! a foot that is always on screen, in three sizes, optionally guarding its
//! unsaved input.
//!
//! A form rendered inside a modal owns its Save and its state, so it hands
//! its buttons up with [`ModalFooter`] rather than the modal owning them: the
//! buttons land in the pinned foot while staying the form's own closures.

use std::sync::atomic::{AtomicU64, Ordering};

use leptos::context::Provider;
use leptos::html;
use leptos::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::HtmlDialogElement;

use super::confirm::is_second_press;
use super::icon::{Ico, Icon};

/// The panel's size. `Auto` fits the content (420px to `min(820px, 94vw)`);
/// `Wide` is an editor's width and grows with its content up to the window
/// less 32px; `Full`, and any size with `fill`, is a frame that tall, for
/// browsers whose list should not make the frame jump as it loads.
#[allow(dead_code)] // `Wide` lands with the Phase 2 editors
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum ModalSize {
    #[default]
    Auto,
    /// `min(1280px, 94vw)` wide.
    Wide,
    /// `94vw` wide.
    Full,
}

impl ModalSize {
    fn class(self) -> &'static str {
        match self {
            Self::Auto => "modal-panel",
            Self::Wide => "modal-panel wide",
            Self::Full => "modal-panel full",
        }
    }
}

static NEXT_FOOT: AtomicU64 = AtomicU64::new(1);

/// The enclosing modal, for a form inside it ([`use_modal`]).
#[derive(Clone, Copy)]
pub struct ModalState {
    open: RwSignal<bool>,
    touched: RwSignal<bool>,
    asking: RwSignal<bool>,
    guard: bool,
    /// What a [`ModalFooter`] inside put in the foot. The id lets a footer
    /// that is going away clear only its own entry, not a newer one that a
    /// re-rendered form has already put there.
    foot: RwSignal<Option<(u64, ViewFn)>>,
}

impl ModalState {
    /// The input is saved but the modal stays open (it now shows a result):
    /// closing it must not ask about changes that are no longer unsaved.
    pub fn saved(&self) {
        self.touched.set(false);
        self.asking.set(false);
    }

    /// An edit that fired no `input`/`change` — a value a button wrote (a
    /// file picked in a nested browser, a row added or taken off): from now
    /// on closing asks, as it does after typing (review code:C7).
    pub fn touch(&self) {
        if self.guard && !self.touched.get_untracked() {
            self.touched.set(true);
        }
    }

    /// Close the way ✕ does: with unsaved input in a guarded modal, ask
    /// first. For a footer button that means "done here" rather than
    /// "discard" (an image editor's Close).
    pub fn request_close(&self) {
        if self.guard && self.touched.get_untracked() {
            self.asking.set(true);
        } else {
            self.open.set(false);
        }
    }
}

/// The modal this component renders inside, if any.
pub fn use_modal() -> Option<ModalState> {
    use_context::<ModalState>()
}

/// `open` drives visibility both ways: Esc, ✕ and a backdrop click write it
/// back, and a caller closing it (a successful Save) is never asked about.
///
/// `guard`: once anything in the body has been typed into or changed, the
/// foot says "Unsaved changes" at its start (with the accent dot of a changed
/// row) until it is saved ([`ModalState::saved`]) or closed, a backdrop click
/// does nothing and Esc or ✕ ask first, in a strip under the title
/// ("Unsaved changes · Stay · Leave and discard · Save and leave"; "Save and
/// leave" presses the foot's suggested or primary button, is disabled with
/// its tooltip while that is, following it while the strip is up, and is not
/// there when the foot has none), and a
/// link out of the page or a reload asks through the page's dirty guard,
/// under the modal's title. Filter boxes inside a pop, and inputs marked
/// `data-untracked`, do not count as changes.
///
/// `dismissable` (default `true`): `false` makes a dialog only its own
/// buttons close (a sign-in the page waits for): no ✕ is drawn, and Esc and a
/// backdrop click do nothing. The focus stays inside, `default` and Enter
/// work as in any dialog.
///
/// ```ignore
/// <Modal open=locked title="Sign in again" dismissable=false default=Callback::new(move |()| sign_in())>
///     <LoginCard/>   // its Sign in button closes it
/// </Modal>
/// ```
///
/// `fill`: the body does not scroll; it holds one `.fill-pane` (or a flexing
/// frame, like the chat preview) that does.
///
/// The body is mounted on the first open and kept from then on: a closed
/// modal that never opened costs nothing (no nodes, no reads), and one that
/// was opened keeps what was typed into it across a close and a reopen.
/// Nothing outside may reach into the body before its first open.
///
/// Focus: the element that had it when the modal opened gets it back when
/// the modal closes, if it can still take it (in the document, rendered, not
/// in a closed dialog); else `restore` runs (focus what replaced it there),
/// also when the opener goes a moment after the close (its row re-rendered);
/// and when neither placed it, what took the opener's place (the first
/// control after where it stood: after a delete, the next row's), else the
/// pane's scroller takes it. It opens with
/// the focus on the control marked `autofocus`/`data-autofocus` (in the body
/// or the foot), else on the body's first control when that is a field to
/// type into (a dialog holding a form starts on its first field), else on the
/// dialog itself. While the modal is open and the control that had the focus
/// goes (a step of a multi-step dialog replaces it), the focus goes to the
/// control marked `autofocus`/`data-autofocus` (in the body or the foot),
/// else the body's first control, else the dialog, instead of falling to
/// `<body>`; a focus that moved somewhere on purpose (a pop, a list) is left
/// alone.
///
/// Enter in a one-line field (not a textarea, not in an open list or pop,
/// not while composing, no modifier) is the dialog's default action:
/// `default` when given, else a click on the foot's last enabled
/// `.btn.suggested` or `.btn.primary`. A destructive button (`.btn.danger`)
/// is never pressed that way.
///
/// ```ignore
/// <Modal open=open title="Duplicate this agent" restore=Callback::new(move |()| focus_later(more_btn))>
///     <EntryRow title="New id" value=id/>
///     <ModalFooter><button class="btn primary" on:click=dup>"Duplicate"</button></ModalFooter>
/// </Modal>   // Enter in "New id" presses Duplicate
/// ```
///
/// Errors: the dialog shows its own inside itself (the toast host is under
/// the backdrop), and only those:
///
/// - `error`: what the dialog's own action reports. The caller sets it from
///   the action's result (`Err(e) => err.set(Some(err_line("Renaming", e)))`);
///   the dialog clears it when it opens or closes, on the next edit in it and
///   on the next press of one of its controls. Set while the dialog is closed
///   (the answer came after a close), it goes to the toast stack instead.
/// - an error raised through a [`super::Toasts`] handle taken in its body (a
///   component rendered inside it), while it is open; it goes with the next
///   edit, the next success toast or the close.
///
/// `error_field`: the request field the refusal names (`e.field()`); the
/// dialog then points at the row that carries `field="<that key>"`: it opens
/// the folds around it, says the message in the row, scrolls to it and
/// focuses its control, at once.
///
/// With dialogs nested, each shows its own. Every other error (a page's poll
/// failing through the page's handle while the dialog is up) stays a toast
/// and outlives the dialog.
///
/// ```ignore
/// let err = RwSignal::new(None::<String>);
/// let rename = move |_| spawn_local(async move {
///     if let Err(e) = send().await { err.set(Some(err_line("Renaming", e))) }  // shows in the dialog
/// });
/// view! { <Modal open=open title="Rename" error=err>…<button on:click=rename>"Rename"</button>…</Modal> }
/// ```
#[component]
pub fn Modal(
    open: RwSignal<bool>,
    title: &'static str,
    #[prop(optional)] size: ModalSize,
    #[prop(optional)] guard: bool,
    #[prop(optional)] fill: bool,
    /// Whether ✕, Esc and the backdrop close it; `false`: only its buttons do.
    #[prop(default = true)]
    dismissable: bool,
    /// Buttons owned by the caller; a [`ModalFooter`] in the children adds
    /// its own after them.
    #[prop(optional, into)]
    footer: Option<ViewFn>,
    /// Enter's action in a one-line field, instead of the foot's primary.
    #[prop(optional, into)]
    default: Option<Callback<()>>,
    /// Where the focus goes on close when the element that had it at the
    /// open is no longer in the document.
    #[prop(optional, into)]
    restore: Option<Callback<()>>,
    /// The failure of the dialog's own action, shown in it; set by the
    /// caller, cleared by the dialog (see above).
    #[prop(optional)]
    error: Option<RwSignal<Option<String>>>,
    /// The request field `error` is about, when the refusal names one
    /// (`http::Error::field()`): the dialog points at that row.
    #[prop(optional, into)]
    error_field: Option<Signal<Option<String>>>,
    children: ChildrenFn,
) -> impl IntoView {
    let dialog: NodeRef<html::Dialog> = NodeRef::new();
    let keep_btn: NodeRef<html::Button> = NodeRef::new();
    let touched = RwSignal::new(false);
    let asking = RwSignal::new(false);
    // Where the press that ends in a click began: a text selection dragged
    // out of the panel ends on the backdrop, and is not a click on it.
    let down_on_backdrop = StoredValue::new(false);
    // When it opened: the second press of the double-click that opened it
    // (a "Delete…" menu item) lands on the backdrop, and is not a dismissal.
    let opened_at = StoredValue::new(0.0_f64);
    let foot = RwSignal::new(None::<(u64, ViewFn)>);
    let toasts = use_context::<super::Toasts>();
    // This dialog's errors raised through a toast handle taken in its body
    // (`dialog_errs`); its own action's are `error`.
    let errs = RwSignal::new(Vec::<(u64, String)>::new());
    let errs_key = NEXT_FOOT.fetch_add(1, Ordering::Relaxed);
    let routed = super::dialog_errs::Dialog {
        body: StoredValue::new_local(None),
        sink: errs,
    };
    let clear_error = move || {
        if let Some(e) = error {
            if e.try_with_untracked(Option::is_some).unwrap_or(false) {
                e.set(None);
            }
        }
    };
    on_cleanup(move || super::dialog_errs::closed(errs_key));
    // While open: a control removed with the focus on it hands the focus on.
    let watch = StoredValue::new_local(None::<Watch>);
    // The body exists from the first open on (and is kept after a close).
    let opened = Memo::new(move |was: Option<&bool>| was.copied().unwrap_or(false) || open.get());
    // Who had the focus when it opened, given it back on close.
    let opener = StoredValue::new_local(None::<web_sys::HtmlElement>);
    // And where it stood, for when it is gone by the close.
    let opener_spot = StoredValue::new_local(None::<super::focus::Spot>);
    // Handed to the children through a Provider, not `provide_context`: a
    // component has no owner of its own, so a context provided here would
    // also reach everything rendered after the modal in the caller — and a
    // nested modal (an editor's file browser) would capture the editor's
    // own footer.
    let state = ModalState {
        open,
        touched,
        asking,
        guard,
        foot,
    };

    // Whether the body was mounted at the last open: the first open mounts
    // it in this same tick, so its controls are there only a frame later.
    let mounted = StoredValue::new(false);
    Effect::new(move |_| {
        let Some(el) = dialog.get() else { return };
        let el: HtmlDialogElement = el;
        if open.get() {
            opened_at.set_value(js_sys::Date::now());
            touched.set(false);
            asking.set(false);
            errs.set(Vec::new());
            clear_error();
            super::dialog_errs::opened(errs_key, routed);
            if !el.open() {
                let a = document()
                    .active_element()
                    .and_then(|a| a.dyn_into::<web_sys::HtmlElement>().ok());
                opener_spot.set_value(a.as_ref().map(|a| super::focus::spot_of(a)));
                opener.set_value(a);
            }
            if !el.open() && el.show_modal().is_ok() {
                keep_focus_inside(&el, watch);
                // `showModal()` focuses the first control, the × of the head,
                // and a dialog opened with the mouse would show its ring. The
                // dialog takes the focus itself (Tab reaches the first control)
                // unless the caller marked a control to start on or the body
                // starts with a field (`settle_focus`).
                let _ = el.focus();
                if mounted.get_value() {
                    settle_focus(&el);
                } else {
                    mounted.set_value(true);
                    request_animation_frame(move || {
                        if let Some(el) = dialog.try_get_untracked().flatten() {
                            if el.open() {
                                settle_focus(&el);
                            }
                        }
                    });
                }
            }
        } else {
            super::dialog_errs::closed(errs_key);
            clear_error();
            stop_watching(watch);
            if el.open() {
                let had = focus_inside(&el);
                el.close();
                if had || super::focus::focus_lost() {
                    give_back(opener, opener_spot, restore, &el);
                }
            }
        }
    });
    on_cleanup(move || stop_watching(watch));
    // A press starts over: the action's last failure goes before the press's
    // own handler runs (which may say it again). On the click, in the capture
    // phase: cleared at the pointer's press, the dialog would shrink and move
    // the button out from under the pointer before it is released.
    if error.is_some() {
        let on_click = wasm_bindgen::closure::Closure::<dyn FnMut(web_sys::Event)>::new(
            move |ev: web_sys::Event| {
                if is_press(&ev, dialog) {
                    clear_error();
                }
            },
        );
        let held = StoredValue::new_local(Some(on_click));
        Effect::new(move |done: Option<bool>| {
            if done == Some(true) {
                return true;
            }
            let Some(el) = dialog.get() else { return false };
            held.with_value(|c| {
                if let Some(c) = c {
                    let _ = el.add_event_listener_with_callback_and_bool(
                        "click",
                        c.as_ref().unchecked_ref(),
                        true,
                    );
                }
            });
            true
        });
        on_cleanup(move || {
            if let (Some(el), Some(c)) = (
                dialog.try_get_untracked().flatten(),
                held.try_update_value(Option::take).flatten(),
            ) {
                let _ = el.remove_event_listener_with_callback_and_bool(
                    "click",
                    c.as_ref().unchecked_ref(),
                    true,
                );
            }
        });
    }
    if let Some(t) = toasts {
        // A success toast is the step that went through: what failed before
        // it is no longer the news.
        Effect::new(move |prev: Option<u64>| {
            let n = t.ok_count();
            if prev.is_some_and(|p| p != n) && open.get_untracked() {
                errs.set(Vec::new());
            }
            n
        });
    }
    // The action's answer came after the dialog closed: it is a toast then.
    if let (Some(e), Some(t)) = (error, toasts) {
        Effect::new(move |_| {
            if e.with(Option::is_some) && !open.get_untracked() {
                if let Some(msg) = e.get_untracked() {
                    e.set(None);
                    t.err(msg);
                }
            }
        });
    }
    // A refusal that names a field points at its row in the dialog, as a
    // save pill's message does when pressed: the folds open, the row says
    // the message and its control takes the focus. The mark goes with the
    // message.
    if let (Some(e), Some(f)) = (error, error_field) {
        let marked = StoredValue::new(None::<u64>);
        Effect::new(move |_| {
            let msg = e.get();
            if let Some(k) = marked.get_value() {
                marked.set_value(None);
                super::field_fix::clear(k);
            }
            let (Some(msg), true) = (msg, open.get_untracked()) else {
                return;
            };
            let (Some(name), Some(d)) = (f.get_untracked(), dialog.get_untracked()) else {
                return;
            };
            super::field_fix::point_in(&d, &name, &msg, move |k| {
                marked.try_set_value(k);
            });
        });
    }
    // The strip takes focus, so Enter keeps editing and Esc means the same.
    Effect::new(move |_| {
        if asking.get() {
            if let Some(b) = keep_btn.get() {
                let _ = b.focus();
            }
        }
    });

    // A guarded modal's unsaved input is a draft of the page it is on: a
    // link inside it (a notice's "Settings → Backends", a picker's empty
    // state) asks before it navigates away and discards it, as the sidebar
    // does for a page's own form — and so does a reload.
    if guard {
        if let Some(g) = super::dirty_guard::try_use_dirty_guard() {
            g.watch_page(title, Signal::derive(move || open.get() && touched.get()));
        }
    }

    let dirty = move || guard && touched.get_untracked();
    let request_close = move || state.request_close();
    let mark = move |ev: web_sys::Event| {
        if !counts_as_edit(&ev) {
            return;
        }
        // An edit answers what the errors said: they go.
        if errs.with_untracked(|e| !e.is_empty()) {
            errs.set(Vec::new());
        }
        clear_error();
        if guard && !touched.get_untracked() {
            touched.set(true);
        }
    };

    let has_foot = {
        let has_prop = footer.is_some();
        move || has_prop || foot.with(Option::is_some)
    };
    let footer = StoredValue::new(footer);

    view! {
        <dialog
            node_ref=dialog
            class="modal"
            tabindex="-1"
            aria-label=title
            // Esc: with unsaved input, ask instead. Handled on keydown too,
            // because Chrome lets a second Esc close a dialog whose `cancel`
            // was already refused. Only an Esc meant for this dialog: one
            // pressed in a modal nested inside it (an editor's file browser)
            // bubbles through here, and is that modal's to handle.
            on:keydown=move |ev| {
                // Not dismissable: Esc is nobody's (the browser's own close
                // included, which a second Esc would do).
                if !dismissable && ev.key() == "Escape" && is_innermost(&ev, dialog) {
                    ev.prevent_default();
                }
                if ev.key() == "Escape"
                    && !ev.default_prevented()
                    && dirty()
                    && is_innermost(&ev, dialog)
                {
                    ev.prevent_default();
                    asking.update(|a| *a = !*a);
                }
                // A press starts over: the action's last failure goes.
                if is_press_key(&ev) && is_innermost(&ev, dialog) {
                    clear_error();
                }
                if is_default_enter(&ev) && is_innermost(&ev, dialog) {
                    let done = match default {
                        Some(d) => {
                            d.run(());
                            true
                        }
                        None => dialog.get_untracked().is_some_and(|d| press_primary(&d)),
                    };
                    if done {
                        ev.prevent_default();
                    }
                }
            }
            on:cancel=move |ev: web_sys::Event| {
                ev.prevent_default();
                if dismissable {
                    request_close();
                }
            }
            // Closed by anything else (a form's method=dialog, the browser):
            // the signal follows, and the focus goes back as on any close.
            on:close=move |_| {
                if open.get_untracked() {
                    open.set(false);
                    if super::focus::focus_lost() {
                        if let Some(d) = dialog.get_untracked() {
                            give_back(opener, opener_spot, restore, &d);
                        }
                    }
                }
            }
            on:pointerdown=move |ev| down_on_backdrop.set_value(is_self(&ev, dialog))
            on:click=move |ev| {
                let backdrop = down_on_backdrop.get_value() && is_self(&ev, dialog);
                down_on_backdrop.set_value(false);
                let since = js_sys::Date::now() - opened_at.get_value();
                if dismissable && backdrop && !dirty() && !is_second_press(ev.detail(), since) {
                    open.set(false);
                }
            }
        >
            // Clicks inside stop here: a modal rendered inside a clickable
            // row must not also click the row.
            <div
                class=size.class()
                on:click=move |ev| ev.stop_propagation()
                on:input=mark
                on:change=mark
            >
                <div class="modal-head">
                    <h2>{title}</h2>
                    {dismissable
                        .then(|| {
                            view! {
                                <button
                                    type="button"
                                    class="icon-btn"
                                    title="Close"
                                    on:click=move |_| request_close()
                                >
                                    <Icon ico=Ico::Close/>
                                </button>
                            }
                        })}
                </div>
                <Show when=move || asking.get()>
                    <div class="modal-ask" role="alertdialog" aria-label="Unsaved changes">
                        <span>"Unsaved changes"</span>
                        <span class="spacer"></span>
                        <button
                            type="button"
                            class="btn sm"
                            node_ref=keep_btn
                            on:click=move |_| asking.set(false)
                        >
                            "Stay"
                        </button>
                        <button type="button" class="btn danger sm" on:click=move |_| open.set(false)>
                            "Leave and discard"
                        </button>
                        // The foot's own Save, followed while the strip is up.
                        {move || {
                            let d = dialog.get_untracked()?;
                            let primary = foot_primary(&d)?;
                            let off = RwSignal::new(is_off(&primary));
                            let tip = RwSignal::new(primary.get_attribute("title"));
                            follow_button(&primary, off, tip);
                            Some(view! {
                                <button
                                    type="button"
                                    class="btn suggested sm"
                                    disabled=move || off.get()
                                    title=move || tip.get()
                                    on:click=move |_| {
                                        // The foot as it is now: its Save may
                                        // have been drawn again meanwhile.
                                        let now = dialog.get_untracked().and_then(|d| foot_primary(&d));
                                        if let Some(p) = now.filter(|p| !is_off(p)) {
                                            asking.set(false);
                                            p.click();
                                        }
                                    }
                                >
                                    "Save and leave"
                                </button>
                            })
                        }}
                    </div>
                </Show>
                <div class="modal-body" class:fill=fill>
                    <Show when=move || opened.get()>
                        {
                            let children = children.clone();
                            routed.body.set_value(Owner::current().map(|o| o.downgrade()));
                            view! { <Provider value=state>{children()}</Provider> }
                        }
                    </Show>
                </div>
                <Show when=move || {
                    errs.with(|e| !e.is_empty()) || error.is_some_and(|e| e.with(Option::is_some))
                }>
                    <div class="modal-errs" role="alert">
                        {move || {
                            error
                                .and_then(|e| e.get())
                                .map(|m| {
                                    view! {
                                        <div class="modal-err">
                                            <span>{m}</span>
                                            <button
                                                type="button"
                                                class="toast-x"
                                                title="Dismiss"
                                                on:click=move |_| clear_error()
                                            >
                                                <Icon ico=Ico::Close/>
                                            </button>
                                        </div>
                                    }
                                })
                        }}
                        <For each=move || errs.get() key=|(id, _)| *id let:e>
                            <div class="modal-err">
                                <span>{e.1.clone()}</span>
                                <button
                                    type="button"
                                    class="toast-x"
                                    title="Dismiss"
                                    on:click=move |_| errs.update(|l| l.retain(|x| x.0 != e.0))
                                >
                                    <Icon ico=Ico::Close/>
                                </button>
                            </div>
                        </For>
                    </div>
                </Show>
                <Show when=has_foot>
                    <div class="modal-foot">
                        {move || {
                            (guard && touched.get())
                                .then(|| view! { <span class="foot-dirty" role="status">"Unsaved changes"</span> })
                        }}
                        {move || footer.get_value().map(|f| f.run())}
                        {move || foot.get().map(|(_, f)| f.run())}
                    </div>
                </Show>
            </div>
        </dialog>
    }
}

/// Buttons for the enclosing [`Modal`]'s pinned foot, from inside its body —
/// the usual shape of an editor whose form owns its Save:
///
/// ```ignore
/// <ModalFooter>
///     <button class="btn ghost" on:click=move |_| open.set(false)>"Cancel"</button>
///     <button class="btn primary" on:click=save>"Save"</button>
/// </ModalFooter>
/// ```
///
/// Right-aligned; wrap a destructive action in `<span class="foot-danger">`
/// to send it to the far left, away from Save. Outside a modal it renders in
/// place, as a right-aligned row.
#[component]
pub fn ModalFooter(children: ChildrenFn) -> impl IntoView {
    let Some(ModalState { foot: slot, .. }) = use_modal() else {
        return view! { <div class="modal-foot inline">{children()}</div> }.into_any();
    };
    let id = NEXT_FOOT.fetch_add(1, Ordering::Relaxed);
    slot.set(Some((id, ViewFn::from(move || children()))));
    on_cleanup(move || {
        slot.try_update(|s| {
            if s.as_ref().is_some_and(|(mine, _)| *mine == id) {
                *s = None;
            }
        });
    });
    ().into_any()
}

/// Where an opened dialog starts: the control marked to start on
/// (`autofocus`, `data-autofocus`, in the body or the foot), else the body's
/// first control when that is a field to type into (a dialog that holds a
/// form starts on its first field); else the dialog itself keeps the focus,
/// and Tab reaches its first control. A body built in the same tick as the
/// open (a form made anew on every open) is looked at again a frame later.
fn settle_focus(el: &HtmlDialogElement) {
    if !start_on(el) {
        let el = el.clone();
        request_animation_frame(move || {
            let on_dialog = document()
                .active_element()
                .is_some_and(|a| a.is_same_node(Some(el.as_ref())));
            if el.open() && on_dialog {
                start_on(&el);
            }
        });
    }
}

/// Focus what [`settle_focus`] starts on; `false` when there is nothing yet.
fn start_on(el: &HtmlDialogElement) -> bool {
    let target = pick(el, MARKED)
        .or_else(|| pick(el, BODY_CONTROLS).filter(|c| c.matches(TEXT_FIELD).unwrap_or(false)));
    match target {
        Some(t) => {
            super::focus::focus_el(&t);
            true
        }
        None => false,
    }
}

/// A control marked to start on, anywhere in the dialog.
const MARKED: &str = "[autofocus], [data-autofocus]";

/// The body's controls a Tab reaches.
const BODY_CONTROLS: &str = ".modal-body :is(input:not([type=hidden]), select, textarea, button, \
                             a[href], [tabindex]):not([disabled]):not([tabindex='-1'])";

/// A control to type into: a one-line field or a text area, not read-only.
const TEXT_FIELD: &str = ":is(input:not([type=checkbox]):not([type=radio]):not([type=range]):not([type=button]):not([type=submit]):not([type=reset]):not([type=file]):not([type=color]), textarea):not([readonly])";

/// The first rendered element of this dialog (not of one nested in it, not
/// in a closed pop) that `sel` matches.
fn pick(el: &HtmlDialogElement, sel: &str) -> Option<web_sys::HtmlElement> {
    let list = el.query_selector_all(sel).ok()?;
    (0..list.length())
        .filter_map(|i| list.get(i))
        .filter_map(|n| n.dyn_into::<web_sys::HtmlElement>().ok())
        .find(|e| {
            let r = e.get_bounding_client_rect();
            (r.width() > 0.0 || r.height() > 0.0)
                && e.closest("dialog")
                    .ok()
                    .flatten()
                    .is_some_and(|d| d.is_same_node(Some(el.as_ref())))
        })
}

/// Is the focus inside `el`?
fn focus_inside(el: &HtmlDialogElement) -> bool {
    document()
        .active_element()
        .is_some_and(|a| el.contains(Some(&a)))
}

/// The focus back to who had it at the open, when it can still take it (in
/// the document, rendered, not in a closed dialog: a kept dialog body is
/// always in the document), and the browser's own dialog does not always do
/// it; else the caller's `restore`. The work that closed the dialog may take
/// the opener away later (its row drawn anew once a delete's read answered):
/// while the focus stays on it, its going hands the focus to what took its
/// place ([`super::focus::follow`]). A moment later already: the next frame, a focus that was lost after all gets `restore` then, and a
/// frame after that (a `restore` may focus a frame later) what took the
/// opener's place (the first control after where it stood: the next row's
/// after a delete), else the scroller of the pane it stood in, else that of
/// the pane the dialog `from` is in.
fn give_back(
    opener: StoredValue<Option<web_sys::HtmlElement>, LocalStorage>,
    spot: StoredValue<Option<super::focus::Spot>, LocalStorage>,
    restore: Option<Callback<()>>,
    from: &HtmlDialogElement,
) {
    let o = opener.get_value();
    opener.set_value(None);
    let spot = spot.try_update_value(Option::take).flatten();
    let took = o.filter(can_take_focus).is_some_and(|o| {
        super::focus::focus_el(&o);
        let took = !super::focus::focus_lost();
        // The work that closed the dialog may take the opener away once its
        // read answers, later than the frames below look.
        if took {
            super::focus::follow(&o);
        }
        took
    });
    if !took {
        if let Some(r) = restore {
            r.run(());
        }
    }
    let from: web_sys::Element = from.clone().into();
    request_animation_frame(move || {
        if !super::focus::focus_lost() {
            return;
        }
        if took {
            if let Some(r) = restore {
                r.try_run(());
            }
        }
        request_animation_frame(move || {
            if !super::focus::focus_lost() {
                return;
            }
            if let Some(s) = spot.as_ref() {
                super::focus::hand_on_followed(s);
            }
            if super::focus::focus_lost() {
                if let Some(p) = super::focus::pane_scroller(&from) {
                    super::focus::focus_el(&p);
                }
            }
        });
    });
}

/// Can `el` take the focus: in the document, rendered (a box), and not
/// inside a closed dialog or an inert subtree.
fn can_take_focus(el: &web_sys::HtmlElement) -> bool {
    if !el.is_connected() {
        return false;
    }
    if super::focus::in_closed_dialog(el) || matches!(el.closest("[inert]"), Ok(Some(_))) {
        return false;
    }
    let r = el.get_bounding_client_rect();
    r.width() > 0.0 || r.height() > 0.0
}

/// A `MutationObserver` on an open dialog and its callback.
type Watch = (
    web_sys::MutationObserver,
    wasm_bindgen::closure::Closure<dyn FnMut(js_sys::Array)>,
);

/// While `el` is open, watch it: when a change inside takes away the control
/// that had the focus (it falls to `<body>`), hand it on ([`refocus`]). A focus that is somewhere else (a pop, a list in the top
/// layer, another window) is not lost and is left alone.
fn keep_focus_inside(el: &HtmlDialogElement, watch: StoredValue<Option<Watch>, LocalStorage>) {
    stop_watching(watch);
    let target = el.clone();
    let cb =
        wasm_bindgen::closure::Closure::<dyn FnMut(js_sys::Array)>::new(move |_: js_sys::Array| {
            if target.open() && super::focus::focus_lost() {
                refocus(&target);
            }
        });
    let Ok(mo) = web_sys::MutationObserver::new(cb.as_ref().unchecked_ref()) else {
        return;
    };
    let opts = web_sys::MutationObserverInit::new();
    opts.set_child_list(true);
    opts.set_subtree(true);
    if mo.observe_with_options(el, &opts).is_ok() {
        watch.set_value(Some((mo, cb)));
    }
}

fn stop_watching(watch: StoredValue<Option<Watch>, LocalStorage>) {
    if let Some((mo, _cb)) = watch.try_update_value(Option::take).flatten() {
        mo.disconnect();
    }
}

/// The open dialog's focus, after the control that had it went: the
/// control marked to start on (`autofocus`, `data-autofocus`, in the body or
/// the foot: a step's chosen button), else the body's first control, else
/// the dialog.
fn refocus(el: &HtmlDialogElement) {
    match pick(el, MARKED).or_else(|| pick(el, BODY_CONTROLS)) {
        Some(t) => super::focus::focus_el(&t),
        None => {
            let _ = el.focus();
        }
    }
}

/// Enter that is the dialog's default action: from a one-line field, not in
/// a textarea, a pop or a list, not inside a `<form>` (that submits itself),
/// not while an input method composes, with no modifier, and not taken by a
/// control already.
fn is_default_enter(ev: &web_sys::KeyboardEvent) -> bool {
    if ev.key() != "Enter"
        || ev.default_prevented()
        || ev.is_composing()
        || ev.key_code() == 229
        || ev.repeat()
        || ev.shift_key()
        || ev.ctrl_key()
        || ev.alt_key()
        || ev.meta_key()
    {
        return false;
    }
    let Some(input) = ev
        .target()
        .and_then(|t| t.dyn_into::<web_sys::HtmlInputElement>().ok())
    else {
        return false;
    };
    let one_line = matches!(
        input.type_().as_str(),
        "text" | "search" | "number" | "email" | "url" | "password" | "tel" | ""
    );
    one_line
        && !matches!(
            input.closest("[popover], [role=listbox], [role=menu], form"),
            Ok(Some(_))
        )
}

/// The foot's last `.btn.suggested` or `.btn.primary` of this dialog (not of
/// a dialog nested in it, not a destructive one), enabled or not.
fn foot_primary(dialog: &HtmlDialogElement) -> Option<web_sys::HtmlElement> {
    let list = dialog
        .query_selector_all(
            ".modal-foot .btn.suggested:not(.danger), .modal-foot .btn.primary:not(.danger)",
        )
        .ok()?;
    (0..list.length())
        .rev()
        .filter_map(|i| list.get(i))
        .find_map(|n| {
            let el = n.dyn_into::<web_sys::HtmlElement>().ok()?;
            let near = el.closest("dialog").ok()??;
            near.is_same_node(Some(dialog.as_ref())).then_some(el)
        })
}

/// Is `b` disabled, or waiting (`aria-disabled`)?
fn is_off(b: &web_sys::HtmlElement) -> bool {
    b.has_attribute("disabled") || b.get_attribute("aria-disabled").as_deref() == Some("true")
}

/// Keep `off` and `tip` as `b`'s disabled state and tooltip while the calling
/// view is mounted.
fn follow_button(b: &web_sys::HtmlElement, off: RwSignal<bool>, tip: RwSignal<Option<String>>) {
    let seen = b.clone();
    let cb =
        wasm_bindgen::closure::Closure::<dyn FnMut(js_sys::Array)>::new(move |_: js_sys::Array| {
            off.try_set(is_off(&seen));
            tip.try_set(seen.get_attribute("title"));
        });
    let Ok(mo) = web_sys::MutationObserver::new(cb.as_ref().unchecked_ref()) else {
        return;
    };
    let opts = web_sys::MutationObserverInit::new();
    opts.set_attributes(true);
    opts.set_attribute_filter(&js_sys::Array::of3(
        &"disabled".into(),
        &"aria-disabled".into(),
        &"title".into(),
    ));
    if mo.observe_with_options(b, &opts).is_err() {
        return;
    }
    let held = StoredValue::new_local(Some((mo, cb)));
    on_cleanup(move || {
        if let Some((mo, _cb)) = held.try_update_value(Option::take).flatten() {
            mo.disconnect();
        }
    });
}

/// Click the foot's last enabled `.btn.suggested` or `.btn.primary` of this
/// dialog (not of a dialog nested in it); `false` when there is none.
fn press_primary(dialog: &HtmlDialogElement) -> bool {
    let Ok(list) = dialog.query_selector_all(
        ".modal-foot .btn.suggested:not(:disabled):not([aria-disabled=true]):not(.danger), \
         .modal-foot .btn.primary:not(:disabled):not([aria-disabled=true]):not(.danger)",
    ) else {
        return false;
    };
    let mine = (0..list.length())
        .rev()
        .filter_map(|i| list.get(i))
        .find_map(|n| {
            let el = n.dyn_into::<web_sys::HtmlElement>().ok()?;
            let near = el.closest("dialog").ok()??;
            near.is_same_node(Some(dialog.as_ref())).then_some(el)
        });
    match mine {
        Some(b) => {
            b.click();
            true
        }
        None => false,
    }
}

/// A press on a control of this dialog (not of one nested in it): a
/// button, a link, a menu item or option; its answer is the dialog's.
fn is_press(ev: &web_sys::Event, dialog: NodeRef<html::Dialog>) -> bool {
    let (Some(t), Some(d)) = (ev.target(), dialog.get_untracked()) else {
        return false;
    };
    let Some(el) = t.dyn_ref::<web_sys::Element>() else {
        return false;
    };
    let control = el
        .closest(
            "button, a[href], [role=button], [role=menuitem], [role=option], input[type=submit]",
        )
        .ok()
        .flatten();
    control.is_some_and(
        |c| matches!(c.closest("dialog"), Ok(Some(near)) if near.is_same_node(Some(d.as_ref()))),
    )
}

/// A key that presses: Enter (a button, a link, or a field's submit) or
/// Space on a button.
fn is_press_key(ev: &web_sys::KeyboardEvent) -> bool {
    if ev.is_composing() || ev.repeat() {
        return false;
    }
    let on_button = ev
        .target()
        .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
        .is_some_and(|el| matches!(el.closest("button, [role=button]"), Ok(Some(_))));
    match ev.key().as_str() {
        "Enter" => true,
        " " => on_button,
        _ => false,
    }
}

/// Did this event land on the dialog element itself — its backdrop — rather
/// than on anything inside the panel?
fn is_self(ev: &web_sys::MouseEvent, dialog: NodeRef<html::Dialog>) -> bool {
    let (Some(t), Some(d)) = (ev.target(), dialog.get_untracked()) else {
        return false;
    };
    t.dyn_ref::<web_sys::Node>()
        .is_some_and(|n| n.is_same_node(Some(d.as_ref())))
}

/// Is this dialog the nearest one around the event's target — not an outer
/// dialog the event is bubbling through?
fn is_innermost(ev: &web_sys::KeyboardEvent, dialog: NodeRef<html::Dialog>) -> bool {
    let (Some(t), Some(d)) = (ev.target(), dialog.get_untracked()) else {
        return false;
    };
    let Some(el) = t.dyn_ref::<web_sys::Element>() else {
        return false;
    };
    matches!(el.closest("dialog"), Ok(Some(near)) if near.is_same_node(Some(d.as_ref())))
}

/// An `input`/`change` that edits the form: not one from a pop's filter box
/// (a Select being searched is not a change until something is picked), and
/// not from a control marked `data-untracked` (a search field, a view toggle).
pub fn counts_as_edit(ev: &web_sys::Event) -> bool {
    let Some(el) = ev
        .target()
        .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
    else {
        return false;
    };
    !matches!(el.closest("[popover], [data-untracked]"), Ok(Some(_)))
}
