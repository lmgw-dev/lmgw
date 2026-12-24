//! The one dialog that asks before something is deleted: [`ConfirmDelete`].

use std::cell::RefCell;
use std::collections::HashMap;

use leptos::prelude::*;

use super::{Modal, ModalFooter};

/// Asks once before a delete, then really does it. The dialog is titled
/// "<Verb> <kind>" ("Delete model", "Revoke key"); its one sentence names the
/// thing and what goes with it ("Delete 'gemma4-12b'? Its container is
/// stopped; the files on disk stay."); the foot is "Keep it" and "<Verb>
/// <kind>". The focus starts on "Keep it", so Enter keeps; Esc and the
/// backdrop keep too; Tab reaches the red button. While `busy` the red button
/// reads "Deleting…", is `aria-disabled` and `aria-busy` and ignores presses;
/// it keeps the focus, so Enter again does nothing and a failure finds the
/// reader where they were.
///
/// The caller closes it (`open.set(false)`) once the delete went through. A
/// failure is set into `error` (`err.set(Some(err_line("Deleting the model",
/// e)))`), which the dialog shows inside itself wherever the caller renders
/// it, and clears again when it opens or closes and on the next press in it;
/// one that comes after the dialog was closed goes to the toast stack. Do not
/// toast the failure yourself: the toast stack is under the backdrop.
///
/// ```ignore
/// let failed = RwSignal::new(None::<String>);
/// <ConfirmDelete open=asking kind="model" name=Signal::derive(move || id.get())
///     consequence=Signal::derive(|| "Its container is stopped; the files on disk stay.".to_string())
///     busy=deleting error=failed on_confirm=Callback::new(move |()| delete())/>
/// // in delete(): Ok(_) => asking.set(false), Err(e) => failed.set(Some(err_line("Deleting the model", e)))
/// ```
///
/// `verb`: "Revoke" for a key; "Delete" when unset. Inside the rows of a data
/// table, or of a list in a popover, the inline two-step
/// [`super::ConfirmButton`] asks instead.
///
/// A delete of many that quotes no one name (a bulk clear) passes `question`,
/// the whole sentence, in place of `name` and `consequence`, and `keep` for
/// the word that keeps them ("Keep them"):
///
/// ```ignore
/// <ConfirmDelete open=o kind="stored responses" verb="Clear" keep="Keep them"
///     question=Signal::derive(move || format!("Clear every stored response chain ({n})?"))
///     busy=clearing error=err on_confirm=clear/>
/// ```
///
/// `children` stand under the sentence: a note on what else goes, one
/// option the delete takes (a checkbox the caller reads in `on_confirm`).
/// `done` + `result`: a delete whose answer says more than "deleted" (what
/// it removed and what it kept) shows `result` in place of the question
/// while `done` holds, with Close; the caller closes it on success when
/// there is nothing to say.
///
/// Focus on close: back to the opener when it is still there, else to
/// `restore` when given (where the page wants it after a delete), else to
/// what took the opener's place (the next row's control), else the pane
/// ([`Modal`]'s rule).
#[component]
pub fn ConfirmDelete(
    open: RwSignal<bool>,
    /// What is deleted, in lower case after the verb ("model", "MCP server").
    kind: &'static str,
    /// Its name, quoted in the sentence; for a delete that names one thing.
    #[prop(optional, into)]
    name: Option<Signal<String>>,
    /// The whole sentence, for a delete of many that quotes no name
    /// (instead of `name` and `consequence`).
    #[prop(optional, into)]
    question: Option<Signal<String>>,
    /// The button that keeps it: "Keep it" when unset ("Keep them").
    #[prop(optional)]
    keep: Option<&'static str>,
    /// The action's word; "Delete" when unset.
    #[prop(optional)]
    verb: Option<&'static str>,
    /// What goes with it, after the question ("Its container is stopped.").
    #[prop(optional, into)]
    consequence: Option<Signal<String>>,
    /// The delete is on its way: the red button waits.
    #[prop(optional, into)]
    busy: Signal<bool>,
    /// Why the delete did not go through, set by the caller: shown in the
    /// dialog.
    error: RwSignal<Option<String>>,
    on_confirm: Callback<()>,
    /// Where the focus goes on close when the opener is gone.
    #[prop(optional, into)]
    restore: Option<Callback<()>>,
    /// The answer says more than "deleted": `result` shows instead of the
    /// question while this holds.
    #[prop(optional, into)]
    done: Option<Signal<bool>>,
    /// What the delete did, shown while `done` holds.
    #[prop(optional, into)]
    result: Option<ViewFn>,
    /// Under the sentence: a note, one option of the delete.
    #[prop(optional)]
    children: Option<ChildrenFn>,
) -> impl IntoView {
    let verb = verb.unwrap_or("Delete");
    let keep = keep.unwrap_or("Keep it");
    // `try_`: the signals are the caller's, read by the dialog's foot.
    let busy_now = move || busy.try_get().unwrap_or(false);
    let answered = move || done.is_some_and(|d| d.try_get().unwrap_or(false));
    let result = StoredValue::new(result);
    let children = StoredValue::new(children);
    let action = action_label(verb, kind);
    // The name in its own direction (a right-to-left name keeps the quotes
    // and the question mark where they belong).
    let after = move || match consequence.map(|c| c.get()) {
        Some(c) if !c.trim().is_empty() => format!("'? {}", c.trim()),
        _ => "'?".to_string(),
    };
    let sentence = move || match question {
        Some(q) => view! { <p class="confirm-q">{move || q.get()}</p> }.into_any(),
        None => view! {
            <p class="confirm-q">
                {verb} " '" <bdi>{move || name.map(|n| n.get()).unwrap_or_default()}</bdi> {after}
            </p>
        }
        .into_any(),
    };
    view! {
        <Modal
            open=open
            title=action
            error=error
            // None given: it focuses nothing, and the dialog's own rule
            // goes on a frame later (what took the opener's place).
            restore=Callback::new(move |()| {
                if let Some(r) = restore {
                    r.run(());
                }
            })
        >
            <Show
                when=move || !answered()
                fallback=move || {
                    view! {
                        {result.get_value().map(|r| r.run())}
                        <ModalFooter>
                            <button
                                type="button"
                                class="btn suggested"
                                data-autofocus
                                on:click=move |_| open.set(false)
                            >
                                "Close"
                            </button>
                        </ModalFooter>
                    }
                }
            >
                {sentence()}
                {children.get_value().map(|c| c())}
                <ModalFooter>
                    <button type="button" class="btn" data-autofocus on:click=move |_| open.set(false)>
                        {keep}
                    </button>
                    <button
                        type="button"
                        class="btn danger"
                        // Not `disabled`: a disabled button drops the focus.
                        aria-disabled=move || busy_now().then_some("true")
                        aria-busy=move || busy_now().then_some("true")
                        on:click=move |ev| {
                            // The second press of a double-click is not a decision.
                            if busy_now() || ev.detail() > 1 {
                                return;
                            }
                            on_confirm.run(());
                        }
                    >
                        {move || {
                            if busy_now() {
                                format!("{}\u{2026}", gerund(verb))
                            } else {
                                action.to_string()
                            }
                        }}
                    </button>
                </ModalFooter>
            </Show>
        </Modal>
    }
}

/// "Delete" → "Deleting", "Revoke" → "Revoking".
fn gerund(verb: &str) -> String {
    format!("{}ing", verb.strip_suffix('e').unwrap_or(verb))
}

thread_local! {
    static LABELS: RefCell<HashMap<(&'static str, &'static str), &'static str>> =
        RefCell::new(HashMap::new());
}

/// "<Verb> <kind>", made once per pair for the whole run: the dialog's title
/// is a `&'static str`, and the pairs are the program's own words.
fn action_label(verb: &'static str, kind: &'static str) -> &'static str {
    LABELS.with(|l| {
        *l.borrow_mut()
            .entry((verb, kind))
            .or_insert_with(|| Box::leak(format!("{verb} {kind}").into_boxed_str()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_button_says_what_it_is_doing() {
        assert_eq!(gerund("Delete"), "Deleting");
        assert_eq!(gerund("Revoke"), "Revoking");
    }

    #[test]
    fn a_title_is_made_once_per_pair() {
        let a = action_label("Delete", "model");
        assert_eq!(a, "Delete model");
        assert!(std::ptr::eq(a, action_label("Delete", "model")));
        assert_eq!(action_label("Revoke", "key"), "Revoke key");
    }
}
