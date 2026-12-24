//! Shared widget base: toasts, the custom select, and the widget modules.
//!
//! The select is custom-rendered on purpose: WebKitGTK ignores CSS on native
//! `<select>` popups (the reason the old UI shipped select.js), so a native
//! control would flash a mis-styled GTK popup inside the desktop shell.

use leptos::html;
use leptos::prelude::*;
use leptos::reactive::owner::WeakOwner;

/// A tool source's `require_approval` as the tool picker edits it.
pub mod approval_rule;
/// The audio player row: Play/Pause, a scrubber and the time.
pub mod audio_player;
/// A pressed button that keeps the focus while its action runs.
pub mod busy;
/// Running text folded to its first lines, with "more".
pub mod clamp;
/// A destructive action that takes two clicks.
pub mod confirm;
/// The one dialog that asks before something is deleted.
pub mod confirm_delete;
/// Which open dialog an error toast belongs to.
mod dialog_errs;
/// Leaving a page with unsaved edits asks first.
pub mod dirty_guard;
/// Enter in a one-line field of a pane's form presses its Save.
mod enter_saves;
/// What ties a field's label, hint and error to its control.
pub mod field_ctx;
/// Pointing at the field a refused save was about.
mod field_fix;
/// Handing the focus on when an action removes the control that held it.
pub mod focus;
/// Forms that know what changed: FormState, Field, SaveBar, Explain.
pub mod form;
/// Monochrome symbolic icons.
pub mod icon;
/// "The main read failed", with Retry; the dash of an unread figure.
pub mod load_error;
/// The quiet line a read shows until it answers, and says when it is stuck.
pub mod loading;
/// The `<dialog>` modal: sizes, a pinned foot, a guard on unsaved input.
pub mod modal;
/// The model picker over the shared catalog.
pub mod model_picker;
/// A panel in the top layer, anchored to a button: never clipped.
pub mod popover;
/// Boxed preference groups and their rows, the two-line list row, the save
/// toast.
pub mod prefs;
/// Required fields: "Needed" at the field, counted by the save pill.
pub mod required;
/// The "⋯" row menu: a row's secondary actions in a popover.
pub mod row_menu;
/// A collapsible page section with its count and folded summary.
pub mod section;
/// `/` focuses the page's first visible search box.
pub mod slash;
/// A side panel beside a main pane, folding to a labelled rail.
pub mod split;
/// A whole pane with nothing to show yet: tile, title, sentence, buttons.
pub mod status_page;
/// Where the toast stack stands: over the registered detail pane.
pub mod toast_anchor;
/// The tool picker shared by the Chat's thread settings and the key editor.
pub mod tool_picker;
/// A voice of a text-to-speech model, offered the model's voice list.
pub mod voice_picker;

pub use audio_player::AudioPlayer;
pub use busy::Busy;
pub use clamp::ClampText;
pub use confirm::ConfirmButton;
pub use confirm_delete::ConfirmDelete;
pub use dirty_guard::DirtyGuardHost;
pub use dirty_guard::{use_dirty_guard, DirtyGuard};
pub use enter_saves::enter_saves;
pub use field_ctx::{use_field, FieldCtx};
pub use focus::{focus_el, focus_later, focus_lost, focus_selector_later};
pub use form::{flatten, use_touched, Explain, Field, FormState, Kind, SaveBar};
pub use icon::{Ico, Icon};
pub use load_error::{fig_or_dash, LoadError};
pub use loading::Loading;
pub use modal::{use_modal, Modal, ModalFooter, ModalSize};
pub use model_picker::ModelPicker;
pub use popover::Popover;
pub use prefs::{
    number_error, ActionRow, ComboRow, Dot, EntryRow, InfoRow, ListRow, NumberField, NumberRow,
    PrefGroup, SaveToast, Spin, SpinButton, SpinError, SpinRow, StackRow, StateChip, StateDot,
    Switch, SwitchRow, TextRow, WireName,
};
pub use required::reveal_required_all;
pub use row_menu::{MenuItem, RowMenu};
pub use section::Section;
pub use slash::use_slash_focus;
pub use split::{Drawer, Side, SplitPane};
pub use status_page::StatusPage;
pub use toast_anchor::{use_toast_anchor, ToastAnchor};

// ---------------------------------------------------------------------------
// Toasts
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
pub enum ToastKind {
    Ok,
    /// Amber: the thing happened, with something the owner has to know — a
    /// thread that opened while its MCP server is still missing. Not an error;
    /// red would say the action failed when it did not.
    Warn,
    Err,
}

impl ToastKind {
    fn class(self) -> &'static str {
        match self {
            Self::Ok => "toast ok",
            Self::Warn => "toast warn",
            Self::Err => "toast err",
        }
    }
}

#[derive(Clone)]
struct Toast {
    id: u64,
    kind: ToastKind,
    msg: String,
    /// What it is the word on: a newer toast with the same key takes its
    /// place ([`Toasts::ok_for`]).
    key: String,
}

/// The key of a toast raised for `action` ([`Toasts::ok_for`] and the like).
fn action_key(action: &str) -> String {
    format!("a:{}", action.trim())
}

/// The key of a plain toast: its words, so the same message twice shows once.
fn text_key(msg: &str) -> String {
    format!("t:{msg}")
}

/// The toast stack, as a handle. While a [`Modal`] is open, an error raised
/// through a handle taken in its body (a component rendered inside it) shows
/// in the dialog, not on the stack under its backdrop. Every other error is a
/// toast, also while a dialog is open (a page's poll failing through the
/// page's handle), and stays after it closes. An action the dialog's own
/// buttons run from the component that renders it reports its failure
/// through the dialog's `error` signal instead ([`Modal`], [`ConfirmDelete`]).
///
/// One toast per action: [`Toasts::ok_for`], [`Toasts::warn_for`] and
/// [`Toasts::err_for`] key a toast by its action ("Saving the upstream"), and
/// a newer one of the same action, of any kind, takes the older one's place
/// (on the stack and in a dialog). A plain [`Toasts::ok`], `warn` or `err` is
/// keyed by its words: the same message twice shows once.
///
/// ```ignore
/// Ok(_) => toasts.ok_for("Saving the upstream", "Saved openai."),   // replaces the error below
/// Err(e) => toasts.err_for("Saving the upstream", e),
/// ```
///
/// ```ignore
/// #[component]
/// fn RenameForm() -> impl IntoView {   // rendered inside a Modal's body
///     let toasts = use_toasts();
///     let rename = move |_| spawn_local(async move {
///         if let Err(e) = send().await { toasts.err_for("Renaming", e) } // shows in the dialog
///     });
///     view! { …<button on:click=rename>"Rename"</button>… }
/// }
/// ```
#[derive(Clone, Copy)]
pub struct Toasts {
    list: RwSignal<Vec<Toast>>,
    next_id: RwSignal<u64>,
    /// How many success toasts were raised: a modal that shows an error
    /// takes the next one as the step that went through.
    oks: RwSignal<u64>,
    /// The reactive owner the handle was taken under ([`use_toasts`]): the
    /// dialog an error belongs to is found from it (`dialog_errs`).
    origin: Option<StoredValue<Option<WeakOwner>, LocalStorage>>,
    /// Errors shown in a dialog rather than on the stack, by id, with their
    /// keys: a newer toast of the same key takes them out there too.
    sunk: RwSignal<Vec<(u64, String)>>,
}

impl Default for Toasts {
    fn default() -> Self {
        Self::new()
    }
}

impl Toasts {
    /// An empty stack. [`ToastHost`] makes the one the app shows and
    /// provides it; a test of a form that holds one makes its own.
    pub fn new() -> Self {
        Self {
            list: RwSignal::new(Vec::new()),
            next_id: RwSignal::new(0),
            oks: RwSignal::new(0),
            origin: None,
            sunk: RwSignal::new(Vec::new()),
        }
    }

    pub fn ok(&self, msg: impl Into<String>) {
        let msg = msg.into();
        self.push(ToastKind::Ok, text_key(&msg), msg);
    }

    pub fn warn(&self, msg: impl Into<String>) {
        let msg = msg.into();
        self.push(ToastKind::Warn, text_key(&msg), msg);
    }

    pub fn err(&self, msg: impl Into<String>) {
        let msg = msg.into();
        self.push(ToastKind::Err, text_key(&msg), msg);
    }

    /// The success of `action`, in place of any earlier toast of it.
    ///
    /// ```ignore
    /// Ok(_) => toasts.ok_for("Saving the upstream", "Saved openai."),
    /// ```
    pub fn ok_for(&self, action: &str, msg: impl Into<String>) {
        self.push(ToastKind::Ok, action_key(action), msg.into());
    }

    /// A word of warning about `action`, in place of any earlier toast of it.
    ///
    /// ```ignore
    /// toasts.warn_for("Opening the conversation", "Its MCP server 'files' is missing.");
    /// ```
    pub fn warn_for(&self, action: &str, msg: impl Into<String>) {
        self.push(ToastKind::Warn, action_key(action), msg.into());
    }

    /// A failed action's error toast, worded by [`err_line`]: "<Action>
    /// failed: <message>".
    ///
    /// ```ignore
    /// Err(e) => toasts.err_for("Test", e),                // "Test failed: Count must be 1 or more"
    /// Err(e) => toasts.err_for("Saving the upstream", e), // "Saving the upstream failed: …"
    /// ```
    pub fn err_for(&self, action: &str, e: impl std::fmt::Display) {
        self.push(ToastKind::Err, action_key(action), err_line(action, e));
    }

    /// How many success toasts were raised so far (tracked).
    pub fn ok_count(&self) -> u64 {
        self.oks.get()
    }

    /// A success toast the page shows after the reload it is about to do
    /// (a switch that changed this browser's cookie): kept in the tab's
    /// `sessionStorage` until [`ToastHost`] mounts again and shows it.
    pub fn ok_after_reload(&self, msg: impl Into<String>) {
        let msg = msg.into();
        match window().session_storage() {
            Ok(Some(store)) if store.set_item(AFTER_RELOAD_KEY, &msg).is_ok() => {}
            // No storage (a private window that refuses it): shown now,
            // for the moment before the reload.
            _ => self.ok(msg),
        }
    }

    /// Take every toast keyed `key` away, on the stack and in the dialogs.
    fn replace(&self, key: &str) {
        if self.list.with_untracked(|l| l.iter().any(|t| t.key == key)) {
            self.list.update(|l| l.retain(|t| t.key != key));
        }
        let (gone, kept): (Vec<_>, Vec<_>) = self
            .sunk
            .get_untracked()
            .into_iter()
            // An error of a dialog that closed is gone already.
            .filter(|(id, _)| dialog_errs::holds(*id))
            .partition(|(_, k)| k == key);
        if !gone.is_empty() {
            let ids: Vec<u64> = gone.iter().map(|(id, _)| *id).collect();
            dialog_errs::forget(&ids);
        }
        if self.sunk.with_untracked(Vec::len) != kept.len() {
            self.sunk.set(kept);
        }
    }

    pub fn dismiss(&self, id: u64) {
        self.list.update(|l| l.retain(|t| t.id != id));
    }

    fn push(&self, kind: ToastKind, key: String, msg: String) {
        let id = self.next_id.get_untracked();
        self.next_id.set(id + 1);
        self.replace(&key);
        if kind == ToastKind::Ok {
            self.oks.update(|n| *n += 1);
        }
        if kind == ToastKind::Err {
            // A dialog's own error shows in that dialog while it is open.
            let sink = self
                .origin
                .and_then(|o| o.try_with_value(|w| w.as_ref().and_then(WeakOwner::upgrade)))
                .flatten()
                .and_then(|owner| dialog_errs::sink_for(&owner));
            if let Some(sink) = sink {
                sink.try_update(|e| e.push((id, msg)));
                self.sunk.update(|s| s.push((id, key)));
                return;
            }
        }
        self.list.update(|l| l.push(Toast { id, kind, msg, key }));
        // An error stays until it is dismissed: it is the one toast that has
        // to be read, and six seconds is not always when the owner looks.
        if kind == ToastKind::Err {
            return;
        }
        let list = self.list;
        set_timeout(
            move || {
                list.try_update(|l| l.retain(|t| t.id != id));
            },
            std::time::Duration::from_secs(6),
        );
    }
}

/// A failed action's line: "<Action> failed: <message>", the server's
/// message as written. A message that already starts with the action's own
/// words (a full sentence about it) is shown as it is.
///
/// ```ignore
/// err_line("Test", e)                       // "Test failed: Count must be 1 or more"
/// err_line("Saving the upstream", e)        // "Saving the upstream failed: Name is taken"
/// err_line("Deleting the file", "Deleting the file failed: it is in use") // as it is
/// ```
pub fn err_line(action: &str, e: impl std::fmt::Display) -> String {
    let msg = e.to_string();
    let msg = msg.trim();
    let action = action.trim();
    let theirs = msg
        .get(..action.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(action));
    if theirs || action.is_empty() {
        msg.to_string()
    } else {
        format!("{action} failed: {msg}")
    }
}

/// The `sessionStorage` key of [`Toasts::ok_after_reload`]'s message.
const AFTER_RELOAD_KEY: &str = "lmgw-toast-after-reload";

/// From this many toasts on, the stack offers to clear itself in one click.
const DISMISS_ALL_FROM: usize = 3;

/// Install the toast context and render the overlay. Mounted once in `App`.
#[component]
pub fn ToastHost() -> impl IntoView {
    let toasts = Toasts::new();
    provide_context(toasts);
    let anchor = ToastAnchor::new();
    provide_context(anchor);
    let host: NodeRef<html::Div> = NodeRef::new();
    let placed = toast_anchor::host_style(
        anchor,
        host,
        Signal::derive(move || toasts.list.with(Vec::len)),
    );
    listen_downloads(toasts);
    // A refusal for the missing session goes once signed in again.
    Effect::new(move |_| {
        let stale =
            |t: &Toast| t.kind == ToastKind::Err && crate::http::stale_session_error(&t.msg);
        if toasts.list.with(|l| l.iter().any(stale)) {
            toasts.list.update(|l| l.retain(|t| !stale(t)));
        }
    });
    if let Ok(Some(store)) = window().session_storage() {
        if let Ok(Some(msg)) = store.get_item(AFTER_RELOAD_KEY) {
            let _ = store.remove_item(AFTER_RELOAD_KEY);
            toasts.ok(msg);
        }
    }
    let many = move || toasts.list.with(Vec::len) >= DISMISS_ALL_FROM;
    view! {
        // A live region that is there before its toasts: one created
        // together with its content is announced unreliably.
        // Over the registered detail pane (`ToastAnchor`), else at the
        // bottom of the window.
        <div
            class="toast-host"
            node_ref=host
            class:anchored=move || placed.with(Option::is_some)
            style=move || placed.get()
            aria-live="polite"
            aria-relevant="additions"
        >
            <Show when=many>
                <button
                    type="button"
                    class="toast-clear"
                    on:click=move |_| toasts.list.set(Vec::new())
                >
                    {move || format!("Dismiss all {}", toasts.list.with(Vec::len))}
                </button>
            </Show>
            <For each=move || toasts.list.get() key=|t| t.id let:t>
                <div class=t.kind.class() role=(t.kind == ToastKind::Err).then_some("alert")>
                    {t.msg.clone()}
                    <button
                        class="toast-x"
                        title="Dismiss"
                        on:click=move |_| toasts.list.update(|l| l.retain(|x| x.id != t.id))
                    >
                        <Icon ico=Ico::Close/>
                    </button>
                </div>
            </For>
        </div>
    }
}

/// The desktop app saves a download itself (where its Save As dialog was
/// pointed) and tells the page with `lmgw-downloaded` `{path}` or
/// `lmgw-download-failed` `{error}` window events; a Cancel in the dialog
/// fires neither, and a plain browser never fires them.
fn listen_downloads(toasts: Toasts) {
    use wasm_bindgen::JsCast;
    let field = |ev: &web_sys::Event, key: &str| -> String {
        ev.dyn_ref::<web_sys::CustomEvent>()
            .and_then(|c| js_sys::Reflect::get(&c.detail(), &key.into()).ok())
            .and_then(|v| v.as_string())
            .unwrap_or_default()
    };
    let saved = window_event_listener_untyped("lmgw-downloaded", move |ev| {
        toasts.ok(format!("Saved to {}", field(&ev, "path")));
    });
    let failed = window_event_listener_untyped("lmgw-download-failed", move |ev| {
        toasts.err(format!("Download failed: {}", field(&ev, "error")));
    });
    on_cleanup(move || {
        saved.remove();
        failed.remove();
    });
}

/// The toast stack, as a handle that belongs to where it is taken: in a
/// [`Modal`]'s body, its errors are that dialog's while it is open
/// ([`Toasts`] says which).
pub fn use_toasts() -> Toasts {
    Toasts {
        origin: Some(StoredValue::new_local(
            Owner::current().map(|o| o.downgrade()),
        )),
        ..expect_context::<Toasts>()
    }
}

/// [`use_toasts`] where a toast host may not be installed (a kit widget a
/// host can mount without one): `None` there.
pub fn try_use_toasts() -> Option<Toasts> {
    use_context::<Toasts>().map(|t| Toasts {
        origin: Some(StoredValue::new_local(
            Owner::current().map(|o| o.downgrade()),
        )),
        ..t
    })
}

// ---------------------------------------------------------------------------
// Copy button
// ---------------------------------------------------------------------------

/// Put a secret the owner is about to paste on the clipboard, and say so only
/// once the clipboard took it: the write is a promise that can be refused (no
/// focus, no permission), and "key copied" over an empty clipboard sends the
/// owner off to paste nothing. A page without a clipboard (not a secure
/// context) says so too, rather than failing on a missing object.
pub fn copy_secret(text: &str, toasts: Toasts, ok: String) {
    let text = text.to_string();
    leptos::task::spawn_local(async move {
        match crate::clipboard::write_text(&text).await {
            Ok(()) => toasts.ok(ok),
            Err(why) => toasts.err(format!("Not copied: {why}.")),
        }
    });
}

/// Clipboard button that flips to a checkmark for two seconds. Shared by
/// every "here is a name/URL/snippet you'll paste elsewhere" surface.
#[component]
pub fn CopyBtn(
    text: String,
    /// Tooltip; defaults to a plain "Copy".
    #[prop(default = "Copy")]
    title: &'static str,
) -> impl IntoView {
    let copied = RwSignal::new(false);
    view! {
        <button
            class="icon-btn sm copy-btn"
            title=title
            aria-label=title
            on:click=move |_| {
                let _ = window().navigator().clipboard().write_text(&text);
                copied.set(true);
                set_timeout(move || copied.set(false), std::time::Duration::from_secs(2));
            }
        >
            {move || {
                if copied.get() {
                    view! { <Icon ico=Ico::Check/> }
                } else {
                    view! { <Icon ico=Ico::Copy/> }
                }
            }}
        </button>
    }
}

// ---------------------------------------------------------------------------
// Select
// ---------------------------------------------------------------------------

/// How long typed letters keep adding to one type-ahead search.
const TYPEAHEAD_MS: f64 = 700.0;

/// Custom dropdown: `options` is (value, label) pairs; `value` holds the
/// selected value and is written on pick.
///
/// The list is a [`Popover`], so it is never clipped by the card, table or
/// modal it sits in. Keyboard: ↓/↑/Enter on the closed button open it; in the
/// list ↑↓ PgUp PgDn Home End move, Enter picks, Esc and Tab close, and typed
/// letters jump to the next label starting with them. Past 12 options a
/// filter box leads the list (all words must match), with the count it leaves
/// ("12 of 57"). A current value that is not among the options is shown as
/// "value (not in list)", never as the placeholder, which would hide it.
///
/// A pick fires a bubbling `change` from the button, so `use_touched` and a
/// guarded modal notice it like any native control.
///
/// Its accessible name is "<field>: <value>": the field is `label` when given,
/// else the title of the [`FieldCtx`] it renders in ([`ComboRow`], [`Field`]).
/// A Select with neither is named by its value alone, so a bare one passes
/// `label`:
///
/// ```ignore
/// <Select value=kind options=kinds label="Kind"/>   // "Kind: Client key, button"
/// ```
#[component]
pub fn Select(
    value: RwSignal<String>,
    #[prop(into)] options: Signal<Vec<(String, String)>>,
    #[prop(default = "—")] placeholder: &'static str,
    /// Greyed out and unopenable — for a value this row does not own, which
    /// still has to *show* what it is.
    #[prop(into, default = Signal::derive(|| false))]
    disabled: Signal<bool>,
    /// Force the filter box on or off; by default it is on past 12 options.
    #[prop(optional)]
    filter: Option<bool>,
    /// What the choice is ("Theme"), for its accessible name; inside a row or
    /// a Field the title says it.
    #[prop(optional, into)]
    label: Option<TextProp>,
) -> impl IntoView {
    let field = use_field();
    let value_id = StoredValue::new(field_ctx::unique_id("sel-v"));
    let list_id = StoredValue::new(field_ctx::unique_id("sel-l"));
    let opt_id = move |i: usize| format!("{}-{i}", list_id.get_value());
    let open = RwSignal::new(false);
    let btn: NodeRef<html::Button> = NodeRef::new();
    let list: NodeRef<html::Div> = NodeRef::new();
    let query = RwSignal::new(String::new());
    // The keyboard's row, as an index into `shown`.
    let active = RwSignal::new(0usize);
    // A press on the button while the list is open: the list closes itself on
    // that press (light dismiss), and the click must not open it again.
    let was_open = StoredValue::new(false);
    let typed = StoredValue::new((String::new(), 0.0_f64));

    let with_filter = move || filter.unwrap_or_else(|| options.with(|o| o.len() > 12));
    let shown = Memo::new(move |_| {
        let q = query.get();
        let words = filter_words(&q);
        options.with(|opts| {
            opts.iter()
                .filter(|(v, l)| {
                    words
                        .iter()
                        .all(|w| matches_word(l, w) || matches_word(v, w))
                })
                .cloned()
                .collect::<Vec<_>>()
        })
    });

    let label_text = move || {
        let v = value.get();
        options.with(|opts| match opts.iter().find(|(val, _)| *val == v) {
            Some((_, l)) => (l.clone(), false),
            None if v.is_empty() => (placeholder.to_string(), true),
            // Options still loading: the value is the best there is.
            None if opts.is_empty() => (v, false),
            None => (format!("{v} (not in list)"), false),
        })
    };

    // Opening starts from the current value, with the filter empty.
    Effect::new(move |_| {
        if open.get() {
            query.set(String::new());
            let v = value.get_untracked();
            let i = shown.with_untracked(|s| s.iter().position(|(x, _)| *x == v));
            active.set(i.unwrap_or(0));
        }
    });

    let pick = move |v: String| {
        value.set(v);
        open.set(false);
        if let Some(b) = btn.get_untracked() {
            let _ = b.focus();
            popover::fire_change(&b);
        }
    };
    let move_to = move |i: usize| {
        let n = shown.with_untracked(Vec::len);
        if n == 0 {
            return;
        }
        let i = i.min(n - 1);
        active.set(i);
        if let Some(l) = list.get_untracked() {
            popover::reveal_child(&l, i);
        }
    };
    let close_to_button = move || {
        open.set(false);
        if let Some(b) = btn.get_untracked() {
            let _ = b.focus();
        }
    };

    let on_key = move |ev: web_sys::KeyboardEvent| {
        let cur = active.get_untracked();
        let n = shown.with_untracked(Vec::len);
        let page = list
            .get_untracked()
            .map(|l| popover::page_rows(&l))
            .unwrap_or(8);
        let in_filter = with_filter() && !query.with_untracked(String::is_empty);
        match ev.key().as_str() {
            "ArrowDown" => move_to(if n == 0 { 0 } else { (cur + 1).min(n - 1) }),
            "ArrowUp" => move_to(cur.saturating_sub(1)),
            "PageDown" => move_to(cur + page),
            "PageUp" => move_to(cur.saturating_sub(page)),
            // With text in the filter box, Home/End move its caret.
            "Home" if !in_filter => move_to(0),
            "End" if !in_filter => move_to(n.saturating_sub(1)),
            "Enter" => {
                if let Some((v, _)) = shown.with_untracked(|s| s.get(cur).cloned()) {
                    pick(v);
                }
            }
            "Escape" => {
                // Ours alone: inside a modal, Esc must not close the modal too.
                ev.stop_propagation();
                close_to_button();
            }
            // Leave the list the way a native one does: closed, with focus
            // back on the control, so Tab carries on from there.
            "Tab" => {
                close_to_button();
                return;
            }
            k if !with_filter() && is_typeahead(&ev, k) => {
                let now = js_sys::Date::now();
                let (mut buf, at) = typed.get_value();
                if now - at > TYPEAHEAD_MS {
                    buf.clear();
                }
                buf.push_str(&k.to_lowercase());
                typed.set_value((buf.clone(), now));
                let hit = shown.with_untracked(|s| typeahead(s, cur, &buf));
                if let Some(i) = hit {
                    move_to(i);
                }
            }
            _ => return,
        }
        ev.prevent_default();
    };

    // Which option the keyboard is on, for the element that has the focus.
    let active_desc = move || (!shown.with(Vec::is_empty)).then(|| opt_id(active.get()));
    let labelled_by = match (&label, &field) {
        (None, Some(f)) => Some(format!("{} {}", f.title_id, value_id.get_value())),
        _ => None,
    };
    let aria_label = label.map(|l| {
        move || {
            let (text, _) = label_text();
            format!("{}: {text}", l.get())
        }
    });
    let described = field.as_ref().map(FieldCtx::described_by);
    let invalid = field.as_ref().map(FieldCtx::aria_invalid);

    view! {
        <div class="select">
            <button
                type="button"
                class="input select-btn"
                node_ref=btn
                aria-haspopup="listbox"
                aria-expanded=move || open.get().to_string()
                aria-labelledby=labelled_by
                aria-label=aria_label
                aria-describedby=described
                aria-invalid=move || invalid.as_ref().and_then(|i| i())
                disabled=move || disabled.get()
                on:pointerdown=move |_| was_open.set_value(open.get_untracked())
                on:click=move |_| {
                    let reopen = !was_open.get_value();
                    was_open.set_value(false);
                    if disabled.get_untracked() {
                        return;
                    }
                    open.set(reopen && !open.get_untracked());
                }
                on:keydown=move |ev| {
                    if open.get_untracked() || disabled.get_untracked() {
                        return;
                    }
                    if matches!(ev.key().as_str(), "ArrowDown" | "ArrowUp") {
                        ev.prevent_default();
                        open.set(true);
                    }
                }
            >
                {move || {
                    let (text, dim) = label_text();
                    view! { <span id=value_id.get_value() class:dim=dim>{text}</span> }
                }}
                <span class="select-arrow" aria-hidden="true">"▾"</span>
            </button>
            <Popover open=open anchor=btn class="select-pop">
                <div class="pop-inner" on:keydown=on_key>
                    <Show when=with_filter>
                        <div class="pop-filter">
                            <input
                                class="input"
                                type="search"
                                placeholder="Filter"
                                autocomplete="off"
                                spellcheck="false"
                                role="combobox"
                                aria-label="Filter"
                                aria-autocomplete="list"
                                aria-expanded="true"
                                aria-controls=list_id.get_value()
                                aria-activedescendant=active_desc
                                data-autofocus
                                data-untracked
                                prop:value=move || query.get()
                                on:input=move |ev| {
                                    query.set(event_target_value(&ev));
                                    active.set(0);
                                    if let Some(l) = list.get_untracked() {
                                        l.set_scroll_top(0);
                                    }
                                }
                            />
                            <span class="pop-count">
                                {move || {
                                    crate::fmt::of(
                                        shown.with(Vec::len),
                                        options.with(Vec::len),
                                    )
                                }}
                            </span>
                        </div>
                    </Show>
                    <div
                        class="pop-list"
                        role="listbox"
                        id=list_id.get_value()
                        tabindex="-1"
                        node_ref=list
                        aria-activedescendant=active_desc
                        data-autofocus=move || (!with_filter()).then_some("")
                    >
                        <For
                            each=move || shown.get().into_iter().enumerate()
                            key=|(i, (v, _))| (*i, v.clone())
                            let:item
                        >
                            {
                                let (i, (val, lbl)) = item;
                                let sel = {
                                    let val = val.clone();
                                    move || value.with(|v| *v == val)
                                };
                                view! {
                                    <div
                                        class="select-opt"
                                        id=opt_id(i)
                                        class:sel=sel.clone()
                                        class:active=move || active.get() == i
                                        role="option"
                                        aria-selected=move || sel().to_string()
                                        on:pointermove=move |_| {
                                            if active.get_untracked() != i {
                                                active.set(i);
                                            }
                                        }
                                        on:click=move |_| pick(val.clone())
                                    >
                                        {lbl}
                                    </div>
                                }
                            }
                        </For>
                        <Show when=move || shown.with(Vec::is_empty)>
                            <div class="pop-empty">
                                {move || {
                                    if options.with(Vec::is_empty) {
                                        "Nothing to choose from yet".to_string()
                                    } else {
                                        format!("Nothing matches \u{201c}{}\u{201d}", query.get().trim())
                                    }
                                }}
                            </div>
                        </Show>
                    </div>
                </div>
            </Popover>
        </div>
    }
}

/// The words a filter box holds, lowercased: every one has to match.
pub fn filter_words(q: &str) -> Vec<String> {
    q.split_whitespace().map(str::to_lowercase).collect()
}

/// Case-insensitive substring test for one lowercased filter word.
pub fn matches_word(hay: &str, word: &str) -> bool {
    hay.to_lowercase().contains(word)
}

fn is_typeahead(ev: &web_sys::KeyboardEvent, key: &str) -> bool {
    !ev.ctrl_key() && !ev.meta_key() && !ev.alt_key() && key.chars().count() == 1 && key != " "
}

/// The row a type-ahead buffer lands on. One letter — or the same letter
/// pressed again — steps to the next label starting with it after the current
/// row, wrapping, the way a native list walks its "b…" entries; a longer
/// buffer narrows from the current row itself.
fn typeahead(opts: &[(String, String)], cur: usize, buf: &str) -> Option<usize> {
    let n = opts.len();
    let first = buf.chars().next()?;
    let (prefix, from) = if buf.chars().all(|c| c == first) {
        (first.to_string(), cur + 1)
    } else {
        (buf.to_string(), cur)
    };
    (0..n)
        .map(|k| (from + k) % n)
        .find(|&i| opts[i].1.to_lowercase().starts_with(&prefix))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts(labels: &[&str]) -> Vec<(String, String)> {
        labels
            .iter()
            .map(|l| (l.to_string(), l.to_string()))
            .collect()
    }

    #[test]
    fn typeahead_finds_the_next_label_with_the_prefix() {
        let o = opts(&["alpha", "beta", "bravo", "charlie"]);
        assert_eq!(typeahead(&o, 0, "b"), Some(1));
        assert_eq!(typeahead(&o, 1, "b"), Some(2));
        // wraps around to the first match
        assert_eq!(typeahead(&o, 2, "b"), Some(1));
        // a longer buffer searches from the current row itself
        assert_eq!(typeahead(&o, 2, "br"), Some(2));
        assert_eq!(typeahead(&o, 0, "ch"), Some(3));
        assert_eq!(typeahead(&o, 0, "x"), None);
    }

    #[test]
    fn a_repeated_letter_cycles_through_that_letter() {
        let o = opts(&["alpha", "beta", "bravo", "charlie"]);
        assert_eq!(typeahead(&o, 1, "bb"), Some(2));
        assert_eq!(typeahead(&o, 2, "bbb"), Some(1));
    }

    #[test]
    fn a_failed_action_says_which_action_failed() {
        assert_eq!(
            err_line("Test", "Count must be 1 or more"),
            "Test failed: Count must be 1 or more"
        );
        assert_eq!(
            err_line("Saving the upstream", " Name is taken "),
            "Saving the upstream failed: Name is taken"
        );
        // Already a sentence about the action: as it is.
        assert_eq!(
            err_line(
                "Deleting the file",
                "deleting the file failed: it is in use"
            ),
            "deleting the file failed: it is in use"
        );
        // The server's casing is kept.
        assert_eq!(
            err_line("Test", "count must be 1"),
            "Test failed: count must be 1"
        );
    }

    #[test]
    fn every_filter_word_has_to_match() {
        let words = filter_words("  Gem 12 ");
        assert_eq!(words, ["gem", "12"]);
        let hit = |s: &str| words.iter().all(|w| matches_word(s, w));
        assert!(hit("gemma4-12b"));
        assert!(!hit("gemma4-26b"));
    }
}
