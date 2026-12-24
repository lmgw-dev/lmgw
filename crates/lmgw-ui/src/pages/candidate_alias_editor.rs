//! The candidate-alias editor (candidate-aliases design §4.1, §4.6, §6): a
//! second family of alias alongside the plain cloud alias
//! (`model_editors.rs`'s `AliasEditor`) — a client-facing name backed by a
//! primary local chat model plus alternates, used only when already loaded,
//! one fallback and five capability toggles. Its own file (not
//! `model_editors.rs`, already 2500+ lines, and not `models.rs`) per the
//! modularisation note; those two files get only the glue that wires this
//! in (a `mod` line, the "Candidate aliases" group, the "Add candidate
//! alias" button, the editor's mount point, the State-cell branch).
//!
//! **Unsaved-draft derivation.** `candidate_alias_set action=preview`
//! (`ops::candidate_alias::preview`, candidates design §6) runs the same
//! validation and derivation a real save would, over whatever is in this
//! form right now, without writing — so `common_facets`/`unsupported_by`/
//! `problems`/`fallback_usable` are always the server's own answer, never a
//! client-side reimplementation of the positive-support rule (which has a
//! genuine subtlety: `reasoning`'s "toggle/levels, or fixed+enabled" rule,
//! `candidates::facets::supports`'s own doc comment). Debounced a beat after
//! the last edit (`debounce`, below) so a pause in typing costs one request,
//! not one per keystroke — the same idea the ladder's `debounce_key` (models/detail/local/ladder.rs)
//! uses for the ladder rung plan. Its `addable` field (every enabled local
//! chat model not yet a candidate, and which enabled facet each would drop)
//! is the "add candidate" list's filter, computed once server-side instead
//! of one request per row a client-only picker would otherwise cost.
//!
//! **Reordering.** Primary and alternates are two visually distinct slots
//! (the primary is a fixed single slot; "make primary" promotes an
//! alternate into it) — only the alternates reorder among themselves, by
//! native HTML5 drag-and-drop (a `dragstart`/`dragover`/`drop` cycle
//! tracking the dragged index in a plain signal, no `DataTransfer` payload
//! needed since source and target are the same page) with up/down buttons
//! as the always-present keyboard/no-drag path — nothing else in this
//! codebase reorders a list, so both are new here.

use std::collections::HashSet;
use std::time::Duration;

use leptos::prelude::*;
use leptos::task::spawn_local;
use lmgw_api_types::{CandidateAliasPreview, CandidateAliasSaved, CandidateAliasView, ModelsFull};
use serde_json::{json, Value};

use super::model_editors::field_input::FieldInput;
use crate::catalog::CatalogEntry;
use crate::widgets::{use_toasts, Field, Modal, ModalFooter, ModalSize, ModelPicker};

use super::fallback_field::{fallback_value, FallbackField, Saves};

/// The five capability facets (candidates design §4.6, fact 13) — wire name
/// and editor label. Duplicated from `lmgw_core::candidates::facets::Facet`
/// on purpose: this WASM crate cannot depend on lmgw-core (that is the
/// server binary's crate), and this is the one place the UI needs the
/// vocabulary — same five, same order, as `/v1/models` and the MCP tool.
const FACETS: [(&str, &str); 5] = [
    ("vision", "Vision (image input)"),
    ("audio", "Audio input"),
    ("tool_calls", "Tool calls"),
    ("reasoning", "Reasoning"),
    ("structured_output", "Structured output"),
];

/// A draft's fallback as the preview sends it: `null` for none, which the
/// draft's `clear` names.
fn draft_fallback(f: String) -> Value {
    match f.trim() {
        "" => Value::Null,
        f => json!(f),
    }
}

/// A blank candidate alias (id 0) opens the editor in "create" mode — the
/// defaults `ops::candidate_alias_set` applies to a create that leaves them
/// out (background off, no fallback, enabled). `capabilities_disabled`
/// stays empty here on purpose: the save omits it entirely until the owner
/// touches a toggle, so a fresh alias with nothing chosen yet still saves
/// with every common facet on, the same lenient default a bare MCP `create`
/// gets (§12 entry 49).
pub(super) fn blank_candidate_alias() -> CandidateAliasView {
    CandidateAliasView {
        enabled: true,
        ..Default::default()
    }
}

/// "N deferred/24h" beside a row's state when background requests for its
/// name were deferred (`gpu_deferred`) in the last 24 hours — a candidate
/// alias's (§6), or a local model's asked for with `x-lmgw-background: on`
/// (per-request background design §10). Nothing when there were none.
#[component]
pub(super) fn DeferredBadge(deferrals_24h: Option<u64>) -> impl IntoView {
    deferrals_24h.filter(|n| *n > 0).map(|n| {
        view! {
            <span
                class="type-badge"
                style="margin-left:4px"
                title="Background requests refused in the last 24 hours: they found no room that disturbs nobody and no fallback to answer them, and were told to retry later"
            >
                {format!("{n} deferred/24h")}
            </span>
        }
    })
}

/// Settle a fast-changing value a beat after it stops changing — the same
/// one-request-per-pause idea the ladder's `debounce_key` uses for the
/// ladder rung plan, generalised past `Option<String>` since the preview's
/// draft key is a whole JSON body.
fn debounce<T: Clone + PartialEq + Send + Sync + 'static>(key: Memo<T>) -> Signal<T> {
    let out = RwSignal::new(key.get_untracked());
    let gen = StoredValue::new(0u64);
    Effect::new(move |prev: Option<()>| {
        let k = key.get();
        if prev.is_none() {
            out.set(k);
            return;
        }
        gen.update_value(|g| *g += 1);
        let mine = gen.get_value();
        set_timeout(
            move || {
                if gen.try_get_value() == Some(mine) {
                    out.set(k);
                }
            },
            Duration::from_millis(250),
        );
    });
    out.into()
}

#[component]
pub fn CandidateAliasEditor(
    editing: RwSignal<Option<CandidateAliasView>>,
    /// `/api/models/full`, already held by the Models page — the local chat
    /// rows the "add candidate" and fallback pickers offer, and every other
    /// candidate alias's name (the fallback's "must not be another candidate
    /// alias" rule, checked here only for the picker's grey-out; the save
    /// itself is refused server-side regardless).
    full: RwSignal<Option<ModelsFull>>,
    on_saved: impl Fn() + Copy + Send + Sync + 'static,
) -> impl IntoView {
    let open = RwSignal::new(false);
    Effect::new(move |_| {
        let want = editing.get().is_some();
        if open.get_untracked() != want {
            open.set(want);
        }
    });
    Effect::new(move |_| {
        if !open.get() && editing.get_untracked().is_some() {
            editing.set(None);
        }
    });
    view! {
        <Modal open=open title="Candidate alias" size=ModalSize::Wide guard=true>
            {move || {
                editing
                    .get()
                    .map(|c| {
                        view! { <CandidateAliasForm c=c full=full open=open on_saved=on_saved/> }
                            .into_any()
                    })
            }}
        </Modal>
    }
}

#[component]
pub(crate) fn CandidateAliasForm(
    c: CandidateAliasView,
    full: RwSignal<Option<ModelsFull>>,
    open: RwSignal<bool>,
    on_saved: impl Fn() + Copy + Send + Sync + 'static,
) -> impl IntoView {
    let toasts = use_toasts();
    let create = c.id == 0;
    // A second save is an update of what the first created (review C-a).
    let saves = Saves::new(c.id);
    // The list's buttons (add, move, make primary, remove, a drag) fire no
    // input event: they tell the modal or pane themselves, so closing or
    // leaving asks about them as it does after typing.
    let host = super::editor_host::use_editor_host();
    let touch = move || {
        if let Some(h) = host {
            h.touch();
        }
    };
    let alias = RwSignal::new(c.alias.clone());
    let candidates = RwSignal::new(c.candidates.clone());
    let background = RwSignal::new(c.background);
    let fallback = fallback_value(&c.fallback);
    // `None` only for a brand-new draft that has never had a stored opinion
    // — the save then omits `capabilities_disabled` entirely, same
    // leniency a bare `create` gets over MCP (§12 entry 49's `Option`
    // split). Editing an existing row always starts `Some`, carrying its
    // stored value forward, exactly like `update`'s own convention.
    //
    // A new alias starts with nothing ticked, so the add picker offers every
    // enabled local chat model: until its first candidate the draft names
    // all five as off. That first candidate's abilities become the ticks
    // (the save omits `capabilities_disabled` again), unless a tick was
    // changed by hand; later candidates and edits never change them.
    let disabled_facets: RwSignal<Option<HashSet<String>>> = RwSignal::new(if create {
        Some(FACETS.iter().map(|(f, _)| f.to_string()).collect())
    } else {
        Some(c.capabilities_disabled.iter().cloned().collect())
    });
    let ticked_by_hand = RwSignal::new(false);
    let notes = RwSignal::new(c.notes.clone());
    let fs = super::editor_host::FormSave::new();
    let saving = fs.saving;
    // Why the last save did not go through, at the modal's foot; in the
    // pane the save pill says it.
    let save_error = RwSignal::new(None::<String>);
    let say = move |msg: String, field: Option<&str>| {
        if fs.in_pane() {
            fs.refused(msg, field);
        } else {
            save_error.set(Some(msg));
        }
    };
    let dragging = RwSignal::new(None::<usize>);
    // An empty candidate list is said once a save was tried, or once a
    // candidate was taken off again: a form that has not been touched yet
    // is not wrong.
    let tried = RwSignal::new(false);

    let local = Signal::derive(move || {
        full.with(|f| f.as_ref().map(|f| f.local.clone()).unwrap_or_default())
    });
    let name_of = move |id: &str| {
        local.with(|rows| {
            rows.iter()
                .find(|r| r.model.model_id == id)
                .map(|r| r.public_name.clone())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| id.to_string())
        })
    };

    // --- Live preview (§6): re-derived a beat after every edit ----------
    let draft = Memo::new(move |_| {
        json!({
            "action": "preview",
            "id": saves.target().1,
            "alias": alias.get().trim(),
            "candidates": candidates.get().join(","),
            "background": background.get(),
            "fallback": draft_fallback(fallback.get()),
            "clear": if fallback.get().trim().is_empty() { "fallback" } else { "" },
            "capabilities_disabled": disabled_facets.get().map(|s| {
                let mut v: Vec<String> = s.into_iter().collect();
                v.sort();
                v.join(",")
            }),
        })
    });
    let draft = debounce(draft);
    let preview = LocalResource::new(move || {
        let body = draft.get();
        async move {
            crate::api::post::<CandidateAliasPreview, _>("/api/op/candidate_alias_set", &body)
                .await
                .ok()
        }
    });
    // Nothing yet, or a preview that failed to arrive: every list empty, no
    // error, the fallback not usable.
    let answer = move || preview.get().flatten().unwrap_or_default();
    let common_facets = move || answer().common_facets;
    let problems = move || answer().problems;
    let advisories = move || answer().advisories;
    let preview_error = move || {
        answer()
            .error
            .filter(|_| tried.get() || candidates.with(|c| !c.is_empty()))
    };
    let fallback_usable = move || answer().fallback_usable;
    let unsupported_by = move |facet: &str| -> Vec<String> {
        answer().unsupported_by.remove(facet).unwrap_or_default()
    };
    // Every enabled local chat model not already a candidate, and which of
    // it supports every facet the draft currently enables — "listing only
    // enabled local chat models that support every enabled facet" (§6),
    // computed once server-side (`ops::candidate_alias::preview`'s
    // `addable`) instead of one request per row a client-only picker would
    // otherwise cost.
    let addable = move || -> Vec<String> {
        answer()
            .addable
            .into_iter()
            .filter(|e| e.missing.is_empty())
            .map(|e| e.id)
            .collect()
    };
    let excluded_count = move || {
        answer()
            .addable
            .iter()
            .filter(|e| !e.missing.is_empty())
            .count()
    };

    // --- Candidate list edits --------------------------------------------
    // The add picker lists the addable models by the names clients reach
    // them by, with the shared filter; a pick is taken back to its id.
    let add_pick = RwSignal::new(String::new());
    let add_entries = Signal::derive(move || {
        addable()
            .into_iter()
            .map(|id| CatalogEntry {
                id: name_of(&id),
                source: "llama-server".into(),
                group_label: "Local llama.cpp".into(),
                vendor: None,
                task: Some("chat".into()),
                ctx: None,
                price_in: None,
                price_out: None,
                price_varies: false,
                vision: None,
                tools: false,
                reasoning: false,
                reasoning_facts: None,
                local: true,
                routable: true,
            })
            .collect::<Vec<_>>()
    });
    Effect::new(move |_| {
        let picked = add_pick.get();
        if picked.is_empty() {
            return;
        }
        let id = addable()
            .into_iter()
            .find(|id| name_of(id) == picked)
            .unwrap_or(picked);
        if create && !ticked_by_hand.get_untracked() && candidates.with_untracked(Vec::is_empty) {
            disabled_facets.set(None);
        }
        candidates.update(|v| v.push(id));
        touch();
        add_pick.set(String::new());
    });

    let toggle_facet = move |name: &'static str| {
        let now_common = common_facets().iter().any(|f| f == name);
        if !now_common {
            return;
        }
        ticked_by_hand.set(true);
        disabled_facets.update(|opt| {
            // First manual touch materialises `Some` as an *empty* set, not
            // today's non-common facets — the patch must carry only the
            // owner's own switches (never a greyed, unsupported facet the
            // owner never touched), so the server can tell a real switch
            // from a facet that is merely uncommon right now (§4.6 rule 2).
            let set = opt.get_or_insert_with(HashSet::new);
            if set.contains(name) {
                set.remove(name);
            } else {
                set.insert(name.to_string());
            }
        });
    };
    let is_checked = move |name: &str| {
        common_facets().iter().any(|f| f == name)
            && !disabled_facets.with(|d| d.as_ref().is_some_and(|d| d.contains(name)))
    };

    // Alternates are `candidates[1..]`; the primary is `candidates[0]`.
    // Every mutator below takes an alternate's own 0-based index among the
    // alternates, and adds 1 for the absolute position.
    let move_alt = move |i: usize, delta: isize| {
        candidates.update(|v| {
            let ai = i + 1;
            let target = ai as isize + delta;
            if target < 1 || (target as usize) >= v.len() {
                return;
            }
            v.swap(ai, target as usize);
        });
        touch();
    };
    let make_primary = move |i: usize| {
        candidates.update(|v| {
            let ai = i + 1;
            if ai < v.len() {
                v.swap(0, ai);
            }
        });
        touch();
    };
    let remove_at = move |ai: usize| {
        tried.set(true);
        candidates.update(|v| {
            if ai < v.len() {
                v.remove(ai);
            }
        });
        touch();
    };
    let reorder_alt = move |from: usize, to: usize| {
        candidates.update(|v| {
            let (fi, ti) = (from + 1, to + 1);
            if fi >= v.len() || ti >= v.len() || fi == ti {
                return;
            }
            let item = v.remove(fi);
            v.insert(ti, item);
        });
        touch();
    };

    // A plain binding rather than an inline closure in the `<For each=…>`
    // attribute below: a turbofish (`::<Vec<_>>`) inside a `view!` tag's
    // attribute value trips up its tag parser (the `<`/`>` read as markup),
    // so the collection is built here where it is an ordinary expression.
    let alt_items = move || -> Vec<(usize, String)> {
        candidates.get().into_iter().skip(1).enumerate().collect()
    };

    let save = move |_| {
        if saving.get_untracked() {
            return;
        }
        save_error.set(None);
        fs.clear();
        tried.set(true);
        let cands = candidates.get_untracked();
        if cands.is_empty() {
            say(
                "Pick a primary model first: the first candidate is the primary".to_string(),
                Some("candidates"),
            );
            return;
        }
        let notes_v = notes.get_untracked();
        let mut clear: Vec<&str> = Vec::new();
        if notes_v.trim().is_empty() {
            clear.push("notes");
        }
        let fb = super::fallback_field::fallback_arg(&mut clear, fallback);
        let (action, id) = saves.target();
        let args = json!({
            "action": action,
            "id": id,
            "alias": alias.get_untracked().trim(),
            "candidates": cands.join(","),
            "background": background.get_untracked(),
            "fallback": fb,
            "capabilities_disabled": disabled_facets.get_untracked().map(|s| {
                let mut v: Vec<String> = s.into_iter().collect();
                v.sort();
                v.join(",")
            }),
            "notes": notes_v,
            "clear": clear.join(","),
        });
        fs.begin();
        spawn_local(async move {
            let res =
                crate::api::post::<CandidateAliasSaved, _>("/api/op/candidate_alias_set", &args)
                    .await;
            fs.end();
            match res {
                Ok(v) => {
                    toasts.ok(v.message);
                    // What the saves said about the fallback stays on the
                    // form, under the field, until the owner closes it.
                    if saves.answered(v.id, v.fallback_notes) {
                        open.set(false);
                    }
                    on_saved();
                }
                Err(e) => {
                    if !saves.refused(&e) {
                        say(e.to_string(), e.field());
                    }
                }
            }
        });
    };

    view! {
        <div class="card-flow editor-flow">
            <section class="card edit-section">
                <h3>"Route"</h3>
                <div class="field-grid">
                    <Field label="Alias" unit="the name clients request" field="alias"><FieldInput value=alias/></Field>
                    <label class="row" style="margin-top:10px">
                        <input
                            type="checkbox"
                            prop:checked=move || background.get()
                            on:change=move |ev| background.set(event_target_checked(&ev))
                        />
                        "Background"
                    </label>
                </div>
                <p class="field-hint">
                    "A background request never unloads or interrupts your own models and \
                     never waits: it uses the primary only when it is already up or can start \
                     without disturbing you, else a loaded candidate, else the fallback."
                </p>

                <h3 style="margin-top:14px">"Primary"</h3>
                {move || match candidates.get().first().cloned() {
                    Some(p) => {
                        view! {
                            <div class="candidate-row candidate-primary">
                                <span class="type-badge">"Primary"</span>
                                <span class="mono-sm">{name_of(&p)}</span>
                                <button
                                    type="button"
                                    class="btn ghost sm"
                                    disabled=move || candidates.with(Vec::len) < 2
                                    title=if candidates.get().len() < 2 {
                                        "add an alternate first, or delete the alias"
                                    } else {
                                        "remove the primary — the first alternate becomes primary"
                                    }
                                    on:click=move |_| remove_at(0)
                                >
                                    "Remove"
                                </button>
                            </div>
                        }
                            .into_any()
                    }
                    None => {
                        view! {
                            <p class="dim mini-note">
                                "None yet — pick a local chat model below; it becomes the primary."
                            </p>
                        }
                            .into_any()
                    }
                }}

                <h3 style="margin-top:14px">
                    "Alternates"
                    <span class="field-unit">"used only when already loaded"</span>
                </h3>
                <ul class="candidate-alt-list">
                    <For
                        each=alt_items
                        key=|(i, id)| (*i, id.clone())
                        let:item
                    >
                        {
                            let (i, cid) = item;
                            let n_alts = candidates.with(Vec::len).saturating_sub(1);
                            let is_first = i == 0;
                            let is_last = i + 1 >= n_alts;
                            view! {
                                <li
                                    class="candidate-alt-row"
                                    draggable="true"
                                    on:dragstart=move |_| dragging.set(Some(i))
                                    on:dragover=move |ev| ev.prevent_default()
                                    on:drop=move |ev| {
                                        ev.prevent_default();
                                        if let Some(from) = dragging.get_untracked() {
                                            reorder_alt(from, i);
                                        }
                                        dragging.set(None);
                                    }
                                    on:dragend=move |_| dragging.set(None)
                                >
                                    <span class="drag-handle" title="Drag to reorder">"⠿"</span>
                                    <span class="mono-sm">{name_of(&cid)}</span>
                                    <span class="candidate-alt-actions">
                                        <button
                                            type="button"
                                            class="btn ghost sm"
                                            disabled=is_first
                                            title="Move up"
                                            on:click=move |_| move_alt(i, -1)
                                        >
                                            "↑"
                                        </button>
                                        <button
                                            type="button"
                                            class="btn ghost sm"
                                            disabled=is_last
                                            title="Move down"
                                            on:click=move |_| move_alt(i, 1)
                                        >
                                            "↓"
                                        </button>
                                        <button
                                            type="button"
                                            class="btn ghost sm"
                                            on:click=move |_| make_primary(i)
                                        >
                                            "Make primary"
                                        </button>
                                        <button
                                            type="button"
                                            class="btn ghost sm"
                                            on:click=move |_| remove_at(i + 1)
                                        >
                                            "Remove"
                                        </button>
                                    </span>
                                </li>
                            }
                        }
                    </For>
                </ul>

                // A refusal about the candidate list (none picked yet)
                // points at the picker that adds one.
                <div style="margin-top:6px">
                    <Field
                        label="Add candidate"
                        wide=true
                        field="candidates"
                        hint=move || {
                            let n = excluded_count();
                            if n == 0 {
                                "Only enabled local chat models that support every facet this alias \
                                 enables are offered."
                                    .to_string()
                            } else {
                                format!(
                                    "Only enabled local chat models that support every facet this \
                                     alias enables are offered — {n} more do not and are left out.",
                                )
                            }
                        }
                    >
                        <ModelPicker value=add_pick entries=add_entries/>
                    </Field>
                </div>
            </section>

            <section class="card edit-section">
                <h3>"When none of its models can answer"</h3>
                <FallbackField
                    value=fallback
                    tasks=Signal::derive(|| &["chat"][..])
                    own_name=Signal::derive(move || alias.get().trim().to_string())
                    saves=saves
                    hint="Answers for the whole alias whenever none of its models can: under the \
                          GPU hold, when VRAM this gateway cannot free is short, for a background \
                          job whose primary cannot start without disturbing your own work, and \
                          when no candidate is usable. A chat model; never a candidate's own \
                          fallback."
                />
                {move || {
                    (!fallback.get().trim().is_empty() && !fallback_usable())
                        .then(|| {
                            view! {
                                <p class="field-err" role="alert">
                                    "This fallback cannot stand in right now — see the problems \
                                     below."
                                </p>
                            }
                        })
                }}
            </section>

            <section class="card edit-section">
                <h3>"Capabilities"</h3>
                <div class="field-grid">
                    <For each=move || FACETS.to_vec() key=|(n, _)| n.to_string() let:facet>
                        {
                            let (name, label) = facet;
                            let common = move || common_facets().iter().any(|f| f == name);
                            view! {
                                <label class="row" class:dim=move || !common()>
                                    <input
                                        type="checkbox"
                                        prop:checked=move || is_checked(name)
                                        disabled=move || !common()
                                        on:change=move |_| toggle_facet(name)
                                    />
                                    {label}
                                    {move || {
                                        let who = unsupported_by(name);
                                        (!common() && !who.is_empty())
                                            .then(|| {
                                                view! {
                                                    <span class="dim cell-note">
                                                        {format!("not supported by: {}", who.join(", "))}
                                                    </span>
                                                }
                                            })
                                    }}
                                </label>
                            }
                        }
                    </For>
                </div>
            </section>

            <section class="card edit-section">
                <h3>"Notes"</h3>
                <textarea
                    class="input ta"
                    prop:value=move || notes.get()
                    on:input=move |ev| notes.set(event_target_value(&ev))
                ></textarea>
            </section>

            {move || {
                let probs = problems();
                let advs = advisories();
                let err = preview_error();
                (err.is_some() || !probs.is_empty() || !advs.is_empty())
                    .then(|| {
                        view! {
                            <section class="card edit-section">
                                {err.map(|e| view! { <p class="field-err" role="alert">{e}</p> })}
                                {(!probs.is_empty())
                                    .then(|| {
                                        view! {
                                            <ul class="mini-note">
                                                <For each=move || problems() key=|p| p.clone() let:p>
                                                    <li class="field-warn">{p}</li>
                                                </For>
                                            </ul>
                                        }
                                    })}
                                {(!advs.is_empty())
                                    .then(|| {
                                        view! {
                                            <ul class="mini-note dim">
                                                <For each=move || advisories() key=|a| a.clone() let:a>
                                                    <li>{a}</li>
                                                </For>
                                            </ul>
                                        }
                                    })}
                            </section>
                        }
                    })
            }}
        </div>
        <ModalFooter>
            {move || {
                save_error
                    .get()
                    .map(|e| view! { <p class="field-err" role="alert">{e}</p> })
            }}
            <button class="btn ghost" on:click=move |_| open.set(false)>
                "Cancel"
            </button>
            <button class="btn primary" disabled=move || saving.get() on:click=save>
                {move || if saving.get() { "Saving…" } else { "Save candidate alias" }}
            </button>
        </ModalFooter>
    }
}
