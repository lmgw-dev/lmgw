//! The form column: the voice (a description, a voice, or both — as the
//! model takes them), the text (the language's sentence, editable, savable
//! as that language's own) and the candidates (how many, from which seed).

use leptos::prelude::*;
use lmgw_api_types::voice_lab::{VoiceDescriptionMode, VoiceSentences};
use serde_json::json;

use super::page::{Facts, Lab};
use crate::api;
use crate::widgets::Busy;
use crate::widgets::{ActionRow, ComboRow, EntryRow, LoadError, PrefGroup, StackRow};

#[component]
pub(super) fn FormCards(lab: Lab) -> impl IntoView {
    view! {
        <Notices lab=lab/>
        <VoiceCard lab=lab/>
        <TextCard lab=lab/>
        <CandidatesCard lab=lab/>
    }
}

/// Why the form cannot be trusted yet: the facts did not load, or what it
/// holds cannot be sent (a failed round is said in the results).
#[component]
fn Notices(lab: Lab) -> impl IntoView {
    view! {
        {move || match lab.facts.get() {
            Facts::Failed(e) => Some(view! {
                <div class="notice err">
                    {e}
                    <button class="btn ghost sm" on:click=move |_| lab.load_facts()>"Retry"</button>
                </div>
            }),
            _ => None,
        }}
        {move || {
            let e = lab.run_err.get();
            (!e.is_empty()).then(|| view! { <div class="notice err">{e}</div> })
        }}
    }
}

/// The description's label and the line under it, by what the model does
/// with one.
fn description_words(mode: VoiceDescriptionMode, required: bool) -> (&'static str, &'static str) {
    match mode {
        VoiceDescriptionMode::VoiceDesign if required => (
            "Voice description",
            "This model designs its voice from the description and cannot speak without one.",
        ),
        VoiceDescriptionMode::VoiceDesign => (
            "Voice description",
            "This model designs its voice from the description; empty, its row's own \
             description is used.",
        ),
        VoiceDescriptionMode::Style => (
            "Speaking style",
            "This model speaks the voice below in the style described.",
        ),
        VoiceDescriptionMode::Passthrough => (
            "Voice description",
            "Sent to the model as instructions; what it makes of them is the model's own.",
        ),
        VoiceDescriptionMode::None => ("", ""),
    }
}

#[component]
fn VoiceCard(lab: Lab) -> impl IntoView {
    let mode = move || {
        lab.facts()
            .map(|f| (f.description, f.description_required, f.takes_voice))
    };
    let placeholder = move || {
        lab.facts()
            .and_then(|f| f.default_voice)
            .map(|d| format!("model default ({d})"))
            .unwrap_or_else(|| "model default".into())
    };
    view! {
        {move || match mode() {
            None => view! {
                <PrefGroup title="Voice">
                    <StackRow>
                        <span class="dim">"Pick a model: the form shows what it takes."</span>
                    </StackRow>
                </PrefGroup>
            }
            .into_any(),
            Some((desc, required, takes_voice)) => {
                let (label, hint) = description_words(desc, required);
                let note = match (desc == VoiceDescriptionMode::None, takes_voice) {
                    (true, false) => "This model takes neither a description nor a voice.",
                    (true, true) => "This model reads no voice description.",
                    _ => "",
                };
                view! {
                    {(desc != VoiceDescriptionMode::None).then(|| view! {
                        <section class="pref-group lab-prompt">
                            <div class="pref-head"><h2>{label}</h2></div>
                            <p class="pref-desc">{hint}</p>
                            <textarea
                                class="input ta lab-prompt-field vl-desc"
                                aria-label=label
                                placeholder="e.g. a warm, calm female voice in her forties, \
                                             slightly husky, unhurried"
                                prop:value=move || lab.description.get()
                                on:input=move |ev| lab.description.set(event_target_value(&ev))
                            ></textarea>
                        </section>
                    })}
                    {(takes_voice || !note.is_empty()).then(|| view! {
                    <PrefGroup title="Voice" desc=note>
                        {takes_voice.then(|| view! {
                            <ActionRow
                                title="Voice"
                                sub="A voice the model speaks: one it ships, a preset, or a library sample"
                            >
                                <input
                                    class="prow-entry vl-voice"
                                    list="vl-voices"
                                    aria-label="Voice"
                                    spellcheck="false"
                                    placeholder=placeholder
                                    prop:value=move || lab.voice.get()
                                    on:input=move |ev| lab.voice.set(event_target_value(&ev))
                                />
                                <datalist id="vl-voices">
                                    {move || {
                                        lab.voices
                                            .get()
                                            .into_iter()
                                            .map(|v| view! { <option value=v></option> })
                                            .collect_view()
                                    }}
                                </datalist>
                            </ActionRow>
                        })}
                    </PrefGroup>
                    })}
                }
                .into_any()
            }
        }}
    }
}

#[component]
fn TextCard(lab: Lab) -> impl IntoView {
    let options = Signal::derive(move || {
        let mut out: Vec<(String, String)> = lab.sentences.with(|v| {
            v.iter()
                .map(|s| (s.language.clone(), format!("{} ({})", s.name, s.language)))
                .collect()
        });
        // The model's own languages, and the form's, are pickable too: a
        // language without a sentence starts with an empty box.
        let mut more: Vec<String> = lab.facts().map(|f| f.languages).unwrap_or_default();
        more.push(lab.language.get());
        for code in more {
            if !code.is_empty() && !out.iter().any(|(c, _)| *c == code) {
                out.push((code.clone(), code));
            }
        }
        out
    });
    let entry = move || lab.sentence(&lab.language.get());
    let in_effect = move || entry().map(|s| s.text).unwrap_or_default();
    let edited = move || lab.text.get().trim() != in_effect().trim();
    let saving = RwSignal::new(false);
    let save = move |text: String| {
        let language = lab.language.get_untracked();
        saving.set(true);
        lab.scope.spawn(async move {
            let body = json!({"language": language, "text": text});
            match api::post::<VoiceSentences, _>("/voice-lab/api/sentences", &body).await {
                Ok(t) => {
                    lab.set_sentences(t);
                    lab.toasts.ok_for(
                        "Saving the sentence",
                        if text.trim().is_empty() {
                            "Back to the built-in sentence"
                        } else {
                            "Saved: this is the sentence for the language now"
                        },
                    );
                    if text.trim().is_empty() {
                        let s = lab.sentence(&language).map(|s| s.text).unwrap_or_default();
                        lab.text.set(s);
                    }
                }
                Err(e) => lab.toasts.err_for("Saving the sentence", e),
            }
            saving.set(false);
        });
    };
    let name = move || {
        entry()
            .map(|s| s.name)
            .unwrap_or_else(|| lab.language.get())
    };
    view! {
        <PrefGroup title="Text">
            <ComboRow title="Language" value=lab.language options=options placeholder="pick a language"/>
        </PrefGroup>
        <section class="pref-group lab-prompt">
            <div class="pref-head">
                <h2>"What every candidate says"</h2>
                <span class="pref-suffix dim vl-sentence-state">
                    {move || match entry() {
                        Some(s) if s.saved => "your saved sentence".to_string(),
                        Some(_) => "the built-in sentence".to_string(),
                        None => "no sentence for this language".to_string(),
                    }}
                </span>
            </div>
            <textarea
                class="input ta lab-prompt-field vl-text"
                aria-label="What every candidate says"
                placeholder="No sentence for this language yet: write one, then save it for the language."
                prop:value=move || lab.text.get()
                on:input=move |ev| lab.text.set(event_target_value(&ev))
            ></textarea>
            <p class="pref-desc vl-text-hint">
                "A cloning model learns the voice from this clip, so a phonetically rich passage "
                "of about ten seconds works best. It becomes the sample's transcript as the model was sent it, "
                "so listen to the end before saving: a model that skips words leaves a transcript a cloning model trips over."
            </p>
            <div class="row vl-text-actions">
                <Show when=move || edited() && !lab.text.get().trim().is_empty()>
                    <button
                        class="btn sm"
                        aria-disabled=Busy::new(saving).aria_disabled()
                        aria-busy=Busy::new(saving).aria_busy()
                        title="Keep this text as the language's sentence: it is the prefill from now on"
                        on:click=Busy::new(saving).press(move |_| save(lab.text.get_untracked()))
                    >
                        {move || format!("Save as the {} sentence", name())}
                    </button>
                    <button
                        class="btn flat sm"
                        title="Put the language's sentence back in the box"
                        on:click=move |_| lab.text.set(in_effect())
                    >
                        "Undo edits"
                    </button>
                </Show>
                <Show when=move || entry().is_some_and(|s| s.saved && s.builtin.is_some())>
                    <button
                        class="btn flat sm"
                        aria-disabled=Busy::new(saving).aria_disabled()
                        aria-busy=Busy::new(saving).aria_busy()
                        title="Drop your saved sentence: the built-in one is the prefill again"
                        on:click=Busy::new(saving).press(move |_| save(String::new()))
                    >
                        "Back to the built-in sentence"
                    </button>
                </Show>
            </div>
            <LoadError
                what="your saved sentences"
                error=Signal::derive(move || Lab::failure(lab.sentences_read))
                retry=Callback::new(move |()| lab.load_sentences())
            />
            {move || {
                let e = lab.sentences_err.get();
                (!e.is_empty()).then(|| view! {
                    <div class="notice err vl-file-err">{format!("Your saved sentences are not used: {e}")}</div>
                })
            }}
            {move || {
                lab.facts()
                    .and_then(|f| f.language_note)
                    .map(|n| view! { <p class="pref-desc vl-warn">{n}</p> })
            }}
        </section>
    }
}

#[component]
fn CandidatesCard(lab: Lab) -> impl IntoView {
    let reads_seed = move || lab.facts().is_some_and(|f| f.reads_seed);
    let desc = move || match lab.facts() {
        Some(f) if f.reads_seed && f.row_pins_seed => {
            "Each candidate is sent a seed of its own (the next ones count up from \
             the first). This row also pins a seed in its default request options."
        }
        Some(f) if f.reads_seed => {
            "Each candidate is sent a seed of its own; the next ones count up from \
             the first. Rendered one after another."
        }
        Some(f) if !f.local => {
            "A cloud model is sent no seed: its candidates differ by its own chance."
        }
        Some(_) => "This engine takes no seed: its candidates may come out alike.",
        None => "Rendered one after another.",
    };
    view! {
        <PrefGroup title="Candidates" desc=desc>
            <EntryRow title="How many" value=lab.count/>
            <Show when=reads_seed>
                <EntryRow title="First seed" value=lab.seed placeholder="random per candidate"/>
            </Show>
        </PrefGroup>
    }
}
