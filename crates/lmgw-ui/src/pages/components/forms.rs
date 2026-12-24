//! The sampler's forms and dialogs: required fields in a fold, behind a
//! filter and in a dialog, number rows with bounds, a dialog's own errors against the page's,
//! a step that replaces the focused control, and dialogs whose opener goes.

use leptos::prelude::*;

/// A dialog's foot button busy with its body form's signal.
mod busy_foot;
/// The delete question.
mod deletes;
/// A refused save that leads to its field.
mod fixes;
/// A guarded dialog's foot and its Esc question.
mod guarded;
/// The loading line and the status page.
mod states;

use crate::widgets::voice_picker::VoiceInput;
use crate::widgets::{
    err_line, focus_selector_later, number_error, reveal_required_all, use_toasts, ConfirmDelete,
    EntryRow, Field, MenuItem, Modal, ModalFooter, NumberRow, PrefGroup, RowMenu, Section, Select,
    Spin,
};

/// The groups, in the page's pane (its save pill counts the page's fields).
#[component]
pub(super) fn FormSamples() -> impl IntoView {
    let toasts = use_toasts();
    let folded_name = RwSignal::new(String::new());
    let filtered_name = RwSignal::new(String::new());
    let filtered_out = RwSignal::new(false);
    let form_open = RwSignal::new(false);
    let n_tokens = RwSignal::new("16384".to_string());
    let n_ratio = RwSignal::new(String::new());
    let tokens = Spin {
        step: 512.0,
        min: Some(512.0),
        max: Some(131_072.0),
        digits: 0,
        money: false,
    };
    let ratio = Spin {
        step: 0.05,
        min: Some(0.0),
        max: Some(1.0),
        digits: 2,
        money: false,
    };
    let rows = RwSignal::new(vec!["alpha", "beta", "gamma", "delta"]);
    let del_target = RwSignal::new(None::<&'static str>);
    let del_open = RwSignal::new(false);
    let del_failed = RwSignal::new(None::<String>);
    let hide_open = RwSignal::new(false);
    let hider_shown = RwSignal::new(true);
    // No speech model: the box asks nothing and says so under it.
    let voice = RwSignal::new(String::new());
    let voices = crate::widgets::voice_picker::use_voices(Signal::stored(String::new()));
    view! {
        <PrefGroup
            title="Required in a fold"
            desc="Folded, it still belongs to the page's form: a refused Save unfolds it and moves the focus there."
        >
            <Section title="More fields" default_open=false>
                <PrefGroup>
                    <EntryRow title="Folded name" value=folded_name required=true placeholder="A name"/>
                </PrefGroup>
            </Section>
        </PrefGroup>
        <PrefGroup
            title="Required behind a filter"
            desc="Filtered out, it still counts but cannot be shown: a refused Save names it in the save pill."
        >
            <div class="cs-filtered" hidden=move || filtered_out.get()>
                <EntryRow title="Filtered name" value=filtered_name required=true placeholder="A name"/>
            </div>
            <div class="comp-controls">
                <div class="row">
                    <button
                        class="btn"
                        id="cs-filter"
                        on:click=move |_| filtered_out.update(|f| *f = !*f)
                    >
                        {move || if filtered_out.get() { "Show it again" } else { "Filter it out" }}
                    </button>
                </div>
            </div>
        </PrefGroup>
        <PrefGroup
            title="Form dialog"
            desc="Its required field never blocks the page's Save, open or closed. Its own error shows in it; one raised by the page stays a toast."
        >
            <div class="comp-controls">
                <div class="row">
                    <button class="btn" id="cs-form-open" on:click=move |_| form_open.set(true)>
                        "Open a form dialog"
                    </button>
                    <button
                        class="btn"
                        id="cs-page-err"
                        on:click=move |_| {
                            set_timeout(
                                move || toasts.err("A page read failed."),
                                std::time::Duration::from_millis(1500),
                            )
                        }
                    >
                        "A page error in 1.5 s"
                    </button>
                </div>
            </div>
        </PrefGroup>
        <FormDialog open=form_open/>
        <PrefGroup title="Number rows" desc="Blank is the default; the bounds stop the keys and the buttons; typed text is judged by the row.">
            <NumberRow
                title="Context"
                sub="512 to 131 072, in steps of 512"
                value=n_tokens
                spin=tokens
                unit="tokens"
                placeholder="default"
                buttons=true
                error=Signal::derive(move || number_error(&tokens, &n_tokens.get()))
            />
            <NumberRow
                title="Ratio"
                sub="0 to 1"
                value=n_ratio
                spin=ratio
                placeholder="default"
                buttons=true
                error=Signal::derive(move || number_error(&ratio, &n_ratio.get()))
            />
        </PrefGroup>
        <PrefGroup title="Voice box in a field" desc="Named and described by the Field around it, as the kit's other inputs are.">
            <div class="comp-controls cs-voice">
                <Field label="Sample voice" hint="A voice of the speech model, or empty for its own">
                    <VoiceInput
                        value=voice
                        on_input=Callback::new(move |v: String| voice.set(v))
                        list=voices
                        list_id="cs-voice-list".to_string()
                    />
                </Field>
            </div>
        </PrefGroup>
        <PrefGroup title="Dialogs whose opener goes" desc="The focus goes to what took the opener's place: the next row's menu, not its first control, also when the list is drawn anew; the row before's for the last row; else the pane.">
            <div class="comp-controls">
                // Drawn anew on every change, as a list drawn over its read is:
                // no element of the rows outlives a delete.
                <div class="cs-rows">
                    {move || {
                        rows.get()
                            .into_iter()
                            .map(|r| {
                                let items = vec![
                                    MenuItem::new("Delete…", move || {
                                        del_target.set(Some(r));
                                        del_open.set(true);
                                    })
                                    .destructive(),
                                ];
                                view! {
                                    <div class="row cs-row" data-row=r>
                                        <span>{r}</span>
                                        <button type="button" class="btn ghost sm">"Open"</button>
                                        <RowMenu items=items for_name=r/>
                                    </div>
                                }
                            })
                            .collect_view()
                    }}
                </div>
                <div class="row">
                    <button
                        class="btn"
                        id="cs-hider"
                        hidden=move || !hider_shown.get()
                        on:click=move |_| hide_open.set(true)
                    >
                        "Open, and hide this button"
                    </button>
                    <button class="btn" id="cs-hider-back" on:click=move |_| hider_shown.set(true)>
                        "Show it again"
                    </button>
                </div>
            </div>
        </PrefGroup>
        <ConfirmDelete
            open=del_open
            kind="sample row"
            name=Signal::derive(move || del_target.get().unwrap_or_default().to_string())
            error=del_failed
            on_confirm=Callback::new(move |()| {
                if let Some(t) = del_target.get_untracked() {
                    rows.update(|l| l.retain(|x| *x != t));
                }
                del_open.set(false);
            })
        />
        <deletes::DeleteSamples/>
        <busy_foot::BusyFootSample/>
        <fixes::FixSamples/>
        <guarded::GuardedSamples/>
        <guarded::GuardedPaneSample/>
        <guarded::HeldInputSample/>
        <states::StateSamples/>
        <Modal
            open=hide_open
            title="Hide the opener"
            restore=Callback::new(|()| focus_selector_later("#cs-hider-back"))
        >
            <p>"Done hides the button that opened this."</p>
            <ModalFooter>
                <button
                    class="btn suggested"
                    id="cs-hide-done"
                    on:click=move |_| {
                        hider_shown.set(false);
                        hide_open.set(false);
                    }
                >
                    "Done"
                </button>
            </ModalFooter>
        </Modal>
    }
}

/// A dialog with a form: a required field, two steps, its own error, a
/// dialog inside it, and one it hands over to as it closes.
#[component]
fn FormDialog(open: RwSignal<bool>) -> impl IntoView {
    let toasts = use_toasts();
    // Its own action's failure, shown in it.
    let failed = RwSignal::new(None::<String>);
    let name = RwSignal::new(String::new());
    let second = RwSignal::new(false);
    let inner_open = RwSignal::new(false);
    let chain_open = RwSignal::new(false);
    // Past twelve options the list leads with a filter box that takes the focus.
    let pick = RwSignal::new("1".to_string());
    let picks = Signal::stored(
        (1..=14)
            .map(|i| (i.to_string(), format!("Option {i}")))
            .collect::<Vec<_>>(),
    );
    let save = move |_| {
        if reveal_required_all() > 0 {
            return;
        }
        toasts.ok("The form dialog saved.");
        open.set(false);
    };
    view! {
        // It opens before the dialog that opens it closes: its opener is a
        // button in a dialog that is closed now.
        <Modal open=chain_open title="Opened from a closed dialog">
            <p>"The button that opened this is in a dialog that is closed now."</p>
            <ModalFooter>
                <button class="btn suggested" id="cs-chain-close" on:click=move |_| chain_open.set(false)>
                    "Close"
                </button>
            </ModalFooter>
        </Modal>
        <Modal open=open title="A form dialog" error=failed>
            <Show
                when=move || second.get()
                fallback=move || {
                    view! {
                        <PrefGroup>
                            <EntryRow title="Dialog name" value=name required=true placeholder="A name"/>
                        </PrefGroup>
                        <div class="row">
                            <button class="btn" id="cs-next" on:click=move |_| second.set(true)>
                                "Next step"
                            </button>
                        </div>
                    }
                }
            >
                <p>"The second step: the button that was pressed is gone."</p>
                <div class="row">
                    <button class="btn" id="cs-back" on:click=move |_| second.set(false)>
                        "Back"
                    </button>
                </div>
            </Show>
            <div class="row">
                <Select value=pick options=picks label="A list"/>
                <button
                    class="btn"
                    id="cs-own-err"
                    on:click=move |_| failed.set(Some(err_line("Saving the sample", "Name is taken")))
                >
                    "Fail here"
                </button>
                <button class="btn" id="cs-inner-open" on:click=move |_| inner_open.set(true)>
                    "Open a dialog inside"
                </button>
                <button
                    class="btn"
                    id="cs-chain"
                    on:click=move |_| {
                        chain_open.set(true);
                        open.set(false);
                    }
                >
                    "Close, and open another"
                </button>
            </div>
            <InnerDialog open=inner_open/>
            <ModalFooter>
                <button class="btn" on:click=move |_| open.set(false)>"Cancel"</button>
                <button class="btn suggested" id="cs-form-save" on:click=save>"Save"</button>
            </ModalFooter>
        </Modal>
    }
}

/// A dialog opened from inside another: its errors are its own.
#[component]
fn InnerDialog(open: RwSignal<bool>) -> impl IntoView {
    let failed = RwSignal::new(None::<String>);
    view! {
        <Modal open=open title="A dialog inside" error=failed>
            <p>"Its error shows here, not in the dialog under it."</p>
            <ModalFooter>
                <button
                    class="btn"
                    id="cs-inner-err"
                    on:click=move |_| failed.set(Some(err_line("The inner step", "It did not work")))
                >
                    "Fail here"
                </button>
                <button class="btn suggested" on:click=move |_| open.set(false)>"Close"</button>
            </ModalFooter>
        </Modal>
    }
}
