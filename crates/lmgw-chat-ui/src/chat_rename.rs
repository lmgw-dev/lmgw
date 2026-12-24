//! Renaming a conversation from its row in the list: the title turns into a
//! text box (Enter saves, Esc cancels, leaving the box saves), the way a
//! folder's name does.
//!
//! Leaving means the focus went to something else, or a press elsewhere
//! took it. A change of the list from another client does not end the
//! edit: the list holds its rows still while a box is open (`chat::list`),
//! and a row it built again (moved into a folder elsewhere) gets the box
//! back with what was typed in it.

use leptos::prelude::*;
use wasm_bindgen::JsCast;

/// What is typed in the box of the conversation being renamed, kept by the
/// list so a box built again starts from it. `Copy`.
#[derive(Clone, Copy)]
pub(crate) struct RenameDraft(StoredValue<Option<(i64, String)>>);

impl RenameDraft {
    pub(crate) fn new() -> Self {
        Self(StoredValue::new(None))
    }

    fn of(self, id: i64) -> Option<String> {
        self.0
            .try_with_value(|d| d.as_ref().filter(|(t, _)| *t == id).map(|(_, s)| s.clone()))
            .flatten()
    }

    fn set(self, id: i64, text: String) {
        self.0.try_set_value(Some((id, text)));
    }

    fn clear(self) {
        self.0.try_set_value(None);
    }
}

/// The title box of the thread `id` being renamed, filled with `start` (or
/// what was typed in it before it was built again). Ends by clearing
/// `renaming` and, unless the title is unchanged or Esc was pressed, running
/// `on_rename` with the typed text — an empty one too, so the server's
/// refusal is what the user reads.
#[component]
pub(super) fn RenameBox(
    id: i64,
    start: String,
    renaming: RwSignal<Option<i64>>,
    on_rename: Callback<(i64, String)>,
    draft: RenameDraft,
) -> impl IntoView {
    let input: NodeRef<leptos::html::Input> = NodeRef::new();
    let resumed = draft.of(id);
    let again = resumed.is_some();
    Effect::new(move |_| {
        if let Some(el) = input.get() {
            let _ = el.focus();
            if again {
                // Where the typing was: at the end of it.
                let end = el.value().encode_utf16().count() as u32;
                let _ = el.set_selection_range(end, end);
            } else {
                el.select();
            }
        }
    });
    // Enter, Esc and leaving each end the edit, and only the first counts:
    // taking the box away fires a blur of its own.
    let finished = std::rc::Rc::new(std::cell::Cell::new(false));
    let unchanged = start.clone();
    // An `Rc`, not a `Callback`: the box is disposed with the edit, and the
    // blur its removal fires still calls this.
    let finish = std::rc::Rc::new(move |text: Option<String>| {
        if finished.get() {
            return;
        }
        finished.set(true);
        draft.clear();
        renaming.try_set(None);
        if let Some(text) = text.filter(|t| t.trim() != unchanged) {
            on_rename.run((id, text));
        }
    });
    // A press anywhere but in the box: what follows the blur is a leave.
    let pressed = std::rc::Rc::new(std::cell::Cell::new(false));
    let press = {
        let pressed = pressed.clone();
        window_event_listener(leptos::ev::pointerdown, move |ev| {
            let on_box = input.try_get_untracked().flatten().is_some_and(|i| {
                ev.target()
                    .and_then(|t| t.dyn_into::<web_sys::Node>().ok())
                    .is_some_and(|t| AsRef::<web_sys::Node>::as_ref(&i).contains(Some(&t)))
            });
            if !on_box {
                pressed.set(true);
            }
        })
    };
    on_cleanup(move || press.remove());
    let (on_key, on_blur) = (finish.clone(), finish);
    let on_focus = pressed.clone();
    let start = resumed.unwrap_or(start);
    view! {
        <input
            class="input sm thread-rename"
            node_ref=input
            value=start
            aria-label="Conversation title"
            on:click=|ev| ev.stop_propagation()
            on:input=move |ev| draft.set(id, event_target_value(&ev))
            on:focus=move |_| on_focus.set(false)
            on:keydown=move |ev| {
                ev.stop_propagation();
                match ev.key().as_str() {
                    "Enter" => on_key(Some(event_target_value(&ev))),
                    "Escape" => on_key(None),
                    _ => return,
                }
                // The box goes with the focus in it: the row has it back.
                lmgw_ui_kit::widgets::focus_selector_later(format!(
                    ".thread-list .thread-row[data-thread=\"{id}\"]"
                ));
            }
            on:blur=move |ev| {
                let Some(el) = ev
                    .target()
                    .and_then(|t| t.dyn_into::<web_sys::HtmlInputElement>().ok())
                else {
                    return;
                };
                let (finish, pressed) = (on_blur.clone(), pressed.clone());
                // Decided a frame later, once the document settled: a box
                // taken out and put back, or built again, is not left.
                request_animation_frame(move || {
                    let text = el.value();
                    if !el.is_connected() {
                        // Built again (its row moved into a folder elsewhere)
                        // or gone with its row: the edit goes on in the new
                        // box, or ends unsaved with the row.
                        let rebuilt = document()
                            .query_selector(&format!(
                                ".thread-list .thread-row[data-thread=\"{id}\"] .thread-rename"
                            ))
                            .ok()
                            .flatten()
                            .is_some();
                        if !rebuilt {
                            finish(None);
                        }
                        return;
                    }
                    let active = document().active_element();
                    let on_box = active
                        .as_ref()
                        .is_some_and(|a| AsRef::<web_sys::Element>::as_ref(&el) == a);
                    if on_box || !document().has_focus().unwrap_or(true) {
                        // The window was left: the box is where it was.
                        return;
                    }
                    if lmgw_ui_kit::widgets::focus_lost() && !pressed.get() {
                        lmgw_ui_kit::widgets::focus_el(&el);
                        return;
                    }
                    finish(Some(text));
                });
            }
        />
    }
}
