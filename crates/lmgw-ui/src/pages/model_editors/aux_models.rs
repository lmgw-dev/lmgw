//! The aux model editor: embedding, rerank and decision rows
//! (decision-models design §3.9). The kind decides what is shown: pooling
//! only for an embedder, the name under the decision prefix for a decision
//! row. The five row fields (`aux_fields`) and "Fill from plan"
//! (`aux_plan`) live in their own modules.

use leptos::prelude::*;
use leptos::task::spawn_local;
use lmgw_api_types::{public_names, AuxModel, AuxModelDetail, AuxModelSaved, SettingsFull};

use super::aux_fields::{self, AuxFields, CpuGpuArgsNote, CpuHoldNote, EngineFields};
use super::aux_plan::{self, Filling, PlanCard, PlanTargets, ShownPlan};
use super::aux_save::{save_body, takes_no_pooling, Draft};
use super::field_input::{FieldArea, FieldInput};
use super::run_args_note;
use crate::model_ops::ContainerStatusRow;
use crate::pages::editor_host::FormSave;
use crate::pages::fallback_field::{fallback_value, same_type_tasks, FallbackField, Saves};
use crate::widgets::{
    use_toasts, Field, Ico, Icon, ImageClass, ImagePicker, Modal, ModalFooter, ModalSize, Select,
};

#[component]
pub fn AuxEditor(
    editing: RwSignal<Option<AuxModel>>,
    on_saved: impl Fn() + Copy + Send + Sync + 'static,
) -> impl IntoView {
    let open = RwSignal::new(false);
    // Guarded both ways: an unconditional set would notify even when the
    // value is unchanged and the two effects would ping-pong forever.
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
        <Modal open=open title="Embedding, rerank or decision model" size=ModalSize::Wide guard=true>
            {move || {
                editing
                    .get()
                    .map(|m| view! { <AuxForm m=m open=open on_saved=on_saved/> }.into_any())
            }}
        </Modal>
    }
}

#[component]
pub(crate) fn AuxForm(
    m: AuxModel,
    open: RwSignal<bool>,
    on_saved: impl Fn() + Copy + Send + Sync + 'static,
) -> impl IntoView {
    let toasts = use_toasts();
    let create = m.id == 0;
    // A second save is an update of what the first created (review C-a).
    let saves = Saves::new(m.id);
    let model_id = RwSignal::new(m.model_id.clone());
    let gguf_path = RwSignal::new(m.gguf_path.clone());
    // The plan compares a saved row on the file it was saved with.
    let saved_gguf_path = StoredValue::new(m.gguf_path.clone());
    let kind = RwSignal::new(m.kind.clone());
    let pooling = RwSignal::new(m.pooling.clone().unwrap_or_default());
    let ctx_size = RwSignal::new(m.ctx_size.map(|v| v.to_string()).unwrap_or_default());
    let fields = AuxFields::new(&m);
    let idle = RwSignal::new(m.idle_seconds.to_string());
    let args = RwSignal::new(m.args.join("\n"));
    // Per-model container overrides (per-model-containers §3.1) — empty
    // inherits the aux class settings (Settings → Model containers → Embeddings, rerank and decisions).
    let image = RwSignal::new(m.image.clone().unwrap_or_default());
    let extra_run_args = RwSignal::new(
        m.extra_run_args
            .clone()
            .map(|a| a.join("\n"))
            .unwrap_or_default(),
    );
    let warm_start = RwSignal::new(m.warm_start);
    let fallback = fallback_value(&m.fallback);
    let saved_model_id = RwSignal::new(if create {
        String::new()
    } else {
        m.model_id.clone()
    });
    let class_settings =
        LocalResource::new(|| crate::api::get::<SettingsFull>("/api/settings-full"));
    let settings = Signal::derive(move || class_settings.get().and_then(|r| r.ok()));
    // The server's view of the saved row: what it finds wrong with it (a
    // projector that is not a file, a flag the kind refuses).
    // Bumped by a save: the row is read again (its problems, and a fit note
    // a save of another context dropped).
    let reread = RwSignal::new(0u32);
    let detail = LocalResource::new(move || {
        reread.get();
        let mid = saved_model_id.get();
        async move {
            if mid.trim().is_empty() {
                return None;
            }
            crate::api::get::<AuxModelDetail>(format!(
                "/api/local-model?target=aux&model_id={}",
                String::from(js_sys::encode_uri_component(&mid))
            ))
            .await
            .ok()
        }
    });
    // The cards it may run on (device-ledger design §8), from its read.
    let pin = crate::pages::gpu_pin::EditorPin::new(create);
    Effect::new(move |_| {
        if let Some(d) = detail.get().flatten() {
            pin.read(d.gpu_pin.as_deref());
        }
    });
    let fs = FormSave::new();
    let saving = fs.saving;
    let planning = RwSignal::new(false);
    let plan = RwSignal::new(None::<ShownPlan>);
    let plan_targets = PlanTargets {
        model_id,
        kind,
        pooling,
        ctx_size,
        fields,
    };
    // The control disappears for a kind that takes no pooling rather than
    // offering a value the server will reject.
    let takes_no_pooling = move || kind.with(|k| takes_no_pooling(k));
    let kind_opts = Signal::derive(|| {
        [
            ("embed", "embedding"),
            ("rerank", "rerank"),
            ("decision", "decision"),
        ]
        .into_iter()
        .map(|(v, l)| (v.to_string(), l.to_string()))
        .collect::<Vec<_>>()
    });
    let pooling_opts = Signal::derive(|| {
        [
            ("", "Model default"),
            ("none", "none"),
            ("mean", "mean"),
            ("cls", "cls"),
            ("last", "last"),
            ("rank", "rank"),
        ]
        .into_iter()
        .map(|(v, l)| (v.to_string(), l.to_string()))
        .collect::<Vec<_>>()
    });
    // The name clients will call the row by, as drafted.
    let public_name = move || {
        let mid = model_id.with(|m| m.trim().to_string());
        if mid.is_empty() {
            return None;
        }
        settings.with(|s| {
            s.as_ref()
                .map(|s| aux_fields::public_name(&kind.get(), &mid, s))
        })
    };

    let save = move |_| {
        if saving.get_untracked() {
            return;
        }
        let body = save_body(&Draft {
            id: (!saves.creating()).then(|| saves.id()),
            model_id: model_id.get_untracked(),
            gguf_path: gguf_path.get_untracked(),
            kind: kind.get_untracked(),
            pooling: pooling.get_untracked(),
            ctx_size: ctx_size.get_untracked(),
            idle_seconds: idle.get_untracked(),
            args: args.get_untracked(),
            image: image.get_untracked(),
            extra_run_args: extra_run_args.get_untracked(),
            warm_start: warm_start.get_untracked(),
            fallback: fallback.get_untracked(),
            fields: fields.draft(),
        });
        let mut body = match body {
            Ok(b) => b,
            Err((field, e)) => {
                fs.refused(e, Some(field));
                return;
            }
        };
        pin.add_to(&mut body);
        fs.begin();
        spawn_local(async move {
            let res = crate::api::post::<AuxModelSaved, _>("/api/op/aux_model_set", &body).await;
            fs.end();
            match res {
                Ok(v) => {
                    toasts.ok(v.message);
                    // What the saves said about the fallback stays on the
                    // form, under the field, until the owner closes it.
                    if saves.answered(v.id, v.fallback_notes) {
                        open.set(false);
                    }
                    reread.update(|n| *n += 1);
                    on_saved();
                }
                Err(e) => {
                    if !saves.refused(&e) {
                        fs.failed(&e);
                    }
                }
            }
        });
    };

    view! {
        {move || {
            let problems = detail.get().flatten().map(|d| d.problems).unwrap_or_default();
            (!problems.is_empty())
                .then(|| {
                    view! {
                        <section class="card edit-section problems editor-top">
                            <h3>"Problems"</h3>
                            {problems
                                .iter()
                                .map(|p| view! { <div class="problem">{p.clone()}</div> })
                                .collect_view()}
                        </section>
                    }
                })
        }}
        // The note of a context Get it fitted to the card, and "Fit again"
        // (find-a-model design D26): a save of it is the row's, so the
        // form takes the saved values.
        <Show when=move || !saved_model_id.with(|m| m.trim().is_empty())>
            <super::fit_again::FitAgainNote
                target="aux"
                model_id=Signal::derive(move || saved_model_id.get())
                note=Signal::derive(move || detail.get().flatten().and_then(|d| d.fit_note))
                on_saved=Callback::new(move |changes: Vec<lmgw_api_types::model_get::FitChange>| {
                    for c in changes {
                        let to = c.to.map(|v| v.to_string()).unwrap_or_default();
                        match c.key.as_str() {
                            "ctx_size" => ctx_size.set(to),
                            "ubatch_size" => fields.ubatch_size.set(to),
                            "batch_size" => fields.batch_size.set(to),
                            _ => {}
                        }
                    }
                    on_saved();
                })
            />
        </Show>
        <div class="card-flow editor-flow">
            <section class="card edit-section">
                <h3>"Model"</h3>
                <div class="field-grid">
                    <Field label="Model id" field="model_id"><FieldInput value=model_id/></Field>
                    <Field label="Served as" field="kind"><Select value=kind options=kind_opts/></Field>
                </div>
                {move || {
                    public_name()
                        .map(|name| {
                            view! {
                                <p class="dim mini-note">
                                    "Clients call it " <span class="mono-sm">{name}</span> " on "
                                    <span class="mono-sm">{public_names::aux_endpoint(&kind.get())}</span> "."
                                </p>
                            }
                        })
                }}
                <div class="field-grid">
                    <Field label="GGUF path" unit="relative to the embeddings models directory" wide=true field="gguf_path"><FieldInput value=gguf_path/></Field>
                    <Field label="Projector" unit="relative to the embeddings models directory · blank = none" wide=true field="mmproj_path"><FieldInput value=fields.mmproj_path/></Field>
                    <Show when=move || !takes_no_pooling()>
                        <Field label="Pooling"><Select value=pooling options=pooling_opts/></Field>
                    </Show>
                    <Field label="Context size" field="ctx_size"><FieldInput value=ctx_size/></Field>
                    <Field label="Unload when idle" unit="s" hint=super::aux_save::IDLE_HINT field="idle_seconds"><FieldInput value=idle/></Field>
                </div>
                <div class="row" style="margin-top:8px; gap:8px">
                    <button
                        class="btn sm"
                        disabled=move || planning.get()
                        title="Read the GGUF's header and fill the kind, pooling, context, batch sizes, projector and (for a new row) where it runs; nothing is saved"
                        on:click=move |_| {
                            let path = gguf_path.get_untracked();
                            let filling = if saves.creating() {
                                Filling::New
                            } else {
                                Filling::Saved {
                                    id: saves.id(),
                                    same_file: saved_gguf_path
                                        .with_value(|s| s.trim() == path.trim()),
                                }
                            };
                            aux_plan::fill_from_plan(
                                path,
                                filling,
                                plan_targets,
                                plan,
                                planning,
                                toasts,
                            )
                        }
                    >
                        <Icon ico=Ico::Wand/>
                        {move || if planning.get() { "Planning…" } else { "Fill from plan" }}
                    </button>
                </div>
                <Field label="Extra llama-server flags (one argument per line)"><FieldArea value=args/></Field>
            </section>
            <section class="card edit-section">
                <h3>"Engine"</h3>
                <EngineFields f=fields args=args settings=settings/>
            </section>
            <PlanCard plan=plan/>
            <section class="card edit-section">
                <h3>"Container"</h3>
                <label class="row dim" style="gap:5px">
                    <input
                        type="checkbox"
                        prop:checked=move || warm_start.get()
                        on:change=move |ev| warm_start.set(event_target_checked(&ev))
                    />
                    "Start with lmgw"
                </label>
                <p class="field-hint">"Loads the model when lmgw starts, so the first request does not wait"</p>
                <FallbackField
                    value=fallback
                    tasks=Signal::derive(move || same_type_tasks(&kind.get()))
                    own_name=Signal::derive(move || public_name().unwrap_or_default())
                    saves=saves
                    hint="Answers whenever this model can't: while the GPU is held (a row on the \
                          CPU is not), when VRAM outside lmgw is short, for background requests \
                          that would disturb other work, and while the row is disabled. A model \
                          of the same kind: a different embedder writes vectors of another space, \
                          so a fallback for a vector index is a choice to make knowingly."
                />
                <CpuHoldNote f=fields/>
                <Field label="Image override"><ImagePicker
                        value=image
                        class=ImageClass::Aux
                        clearable=true
                        placeholder=Signal::derive(move || {
                            settings
                                .with(|s| s.as_ref().map(|s| s.aux_router.image.clone()))
                                .unwrap_or_default()
                        })
                    /></Field>
                <Field label="Extra podman run arguments override" unit="one argument per line"><FieldArea value=extra_run_args placeholder=Signal::derive(move || {
                            settings
                                .with(|s| {
                                    s.as_ref()
                                        .map(|s| aux_fields::inherited_run_args(fields.on_cpu(), s))
                                })
                                .unwrap_or_default()
                        })/></Field>
                <CpuGpuArgsNote f=fields own=extra_run_args/>
                <p class="dim mini-note">
                    "Blank image and arguments inherit the embedding class settings (Settings → Model containers → Embeddings, rerank and decisions)." " " {run_args_note::OVERRIDE_REPLACES}
                </p>
                <crate::pages::gpu_pin::GpuPinField
                    value=pin.value
                    note=Signal::derive(move || {
                        detail.get().flatten().and_then(|d| d.command_line_note)
                    })
                />
                <ContainerStatusRow class="aux" model_id=saved_model_id/>
            </section>
        </div>
        <ModalFooter>
            <button class="btn ghost" on:click=move |_| open.set(false)>
                "Cancel"
            </button>
            <button class="btn primary" disabled=move || saving.get() on:click=save>
                {move || if saving.get() { "Saving…" } else { "Save model" }}
            </button>
        </ModalFooter>
    }
}
