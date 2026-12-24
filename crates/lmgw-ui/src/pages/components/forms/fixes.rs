//! The sampler's refused save: the save pill's message leads to the field it
//! is about, and "N fields to fix" to the first one.

use leptos::prelude::*;

use leptos::html;

use crate::widgets::{
    use_toast_anchor, use_toasts, EntryRow, PrefGroup, SaveToast, Select, Spin, SpinRow, Switch,
};

/// A pane of its own with two named rows, two spin rows and its save pill.
#[component]
pub(in crate::pages::components) fn FixSamples() -> impl IntoView {
    let toasts = use_toasts();
    let name = RwSignal::new(String::new());
    let url = RwSignal::new("https://api.example".to_string());
    let slots = RwSignal::new(1.0);
    let batch = RwSignal::new(512.0);
    let slots_bad = RwSignal::new(None::<String>);
    let batch_bad = RwSignal::new(None::<String>);
    let saved = RwSignal::new((String::new(), "https://api.example".to_string(), 1.0, 512.0));
    let error = RwSignal::new(None::<String>);
    let error_field = RwSignal::new(None::<String>);
    let pane: NodeRef<html::Div> = NodeRef::new();
    let anchored = RwSignal::new(false);
    let outcome = RwSignal::new("name".to_string());
    let outcomes = Signal::stored(vec![
        ("name".to_string(), "Refused about Name".to_string()),
        ("cs_url".to_string(), "Refused about Base URL".to_string()),
        ("none".to_string(), "Refused about no field".to_string()),
        ("ok".to_string(), "Goes through".to_string()),
    ]);
    let dirty = Signal::derive(move || {
        let (n, u, s, b) = saved.get();
        usize::from(name.get() != n)
            + usize::from(url.get() != u)
            + usize::from(slots.get() != s)
            + usize::from(batch.get() != b)
    });
    let invalid = Signal::derive(move || {
        usize::from(slots_bad.with(Option::is_some)) + usize::from(batch_bad.with(Option::is_some))
    });
    let save = Callback::new(move |()| match outcome.get_untracked().as_str() {
        "ok" => {
            saved.set((
                name.get_untracked(),
                url.get_untracked(),
                slots.get_untracked(),
                batch.get_untracked(),
            ));
            error.set(None);
            error_field.set(None);
            toasts.ok_for("Saving the sample", "Saved the sample.");
        }
        "name" => {
            error.set(Some("A name is needed".into()));
            error_field.set(Some("cs_name".into()));
            toasts.err_for("Saving the sample", "A name is needed");
        }
        "cs_url" => {
            error.set(Some(
                "Base URL 'x' is not an http:// or https:// address".into(),
            ));
            error_field.set(Some("cs_url".into()));
        }
        _ => {
            error.set(Some("database is locked".into()));
            error_field.set(None);
        }
    });
    let discard = Callback::new(move |()| {
        let (n, u, s, b) = saved.get_untracked();
        name.set(n);
        url.set(u);
        slots.set(s);
        batch.set(b);
        error.set(None);
    });
    view! {
        <PrefGroup
            title="A refused save"
            desc="Not saved: … leads to the field the refusal names; N fields to fix leads to the first one."
        >
            <div class="comp-controls">
                <div class="row">
                    <Select value=outcome options=outcomes label="The next save"/>
                    <Switch value=anchored label="Toasts over this pane"/>
                    <button class="btn" id="cs-toast-ok" on:click=move |_| toasts.ok_for("Saving the sample", "Saved the sample.")>
                        "Saved"
                    </button>
                    <button
                        class="btn"
                        id="cs-toast-err"
                        on:click=move |_| toasts.err_for("Saving the sample", "The upstream refused it")
                    >
                        "Refused"
                    </button>
                    <button class="btn" id="cs-toast-same" on:click=move |_| toasts.ok("The same words.")>
                        "The same words"
                    </button>
                </div>
            </div>
        </PrefGroup>
        <Show when=move || anchored.get()>
            <AnchorHere pane=pane/>
        </Show>
        <div
            id="cs-fix-pane"
            node_ref=pane
            style="position:relative;display:flex;flex-direction:column;height:420px;margin-bottom:22px;break-inside:avoid;background:var(--bg1)"
        >
            <div class="detail-scroll" style="flex:1;min-height:0;overflow:auto;padding:12px 16px 96px">
                <PrefGroup title="Upstream">
                    <EntryRow title="Name" value=name field="cs_name" placeholder="A name"/>
                    <EntryRow title="Base URL" value=url field="cs_url" mono=true/>
                </PrefGroup>
                <PrefGroup title="Slots">
                    <SpinRow
                        title="Parallel slots"
                        value=slots
                        spin=Spin { step: 1.0, min: Some(1.0), max: Some(64.0), digits: 0, money: false }
                        invalid=slots_bad
                    />
                    <SpinRow
                        title="Batch"
                        value=batch
                        spin=Spin { step: 64.0, min: Some(64.0), max: Some(8192.0), digits: 0, money: false }
                        invalid=batch_bad
                    />
                </PrefGroup>
            </div>
            <SaveToast
                dirty_count=dirty
                invalid=invalid
                saving=Signal::stored(false)
                error=error
                error_field=error_field
                on_save=save
                on_discard=discard
            />
        </div>
    }
}

/// Stands the toasts over `pane` while it is mounted.
#[component]
fn AnchorHere(pane: NodeRef<html::Div>) -> impl IntoView {
    if let Some(a) = use_toast_anchor() {
        a.anchor(pane);
    }
}
