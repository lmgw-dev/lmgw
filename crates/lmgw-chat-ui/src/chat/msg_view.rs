//! One message of the transcript: its bubble, actions, tools, citations
//! and attachments, and the stats row under a reply.

use super::*;

#[component]
pub(crate) fn MsgView(
    m: Msg,
    /// Whether the thread's current model is known not to see images — a
    /// history image then carries a note that it will not be resent.
    #[prop(into)]
    vision_no: Signal<bool>,
    on_open: Callback<AttachmentMeta>,
    ops: MsgOps,
) -> impl IntoView {
    // The message opened for editing in place (chat_actions.rs), and its
    // Edit button, where the focus goes back when the editor closes.
    let editing = RwSignal::new(false);
    let edit_btn: NodeRef<leptos::html::Button> = NodeRef::new();
    // Search hits find the message by this (`chat_search::reveal`).
    let db_id = m.db_id;
    let m_actions = m.clone();
    let m_editor = m.clone();
    let msg_key = m.key;
    let content = m.content;
    let reasoning = m.reasoning;
    let tools = m.tools;
    let streaming = m.streaming;
    let attachments = m.attachments;
    let kb_refs = m.kb_refs;
    let context = m.context;
    let unsaved = m.unsaved;
    let images_note = m.images_note;
    let notices = m.notices;
    let gpu_setup = m.gpu_setup;
    let voice = m.voice;
    let origin = m.origin;
    let model = m.model;
    let role = m.role.clone();
    // A late MCP task result has a card of its own (`chat_tasks`).
    if role == "tool" {
        return view! { <chat_tasks::TaskResultView m=m ops=ops/> }.into_any();
    }
    let kbui = KbUi::use_ui();
    // A reply's pictures take card actions once it is a stored message.
    let media_settled =
        Signal::derive(move || db_id.get().is_some() && !streaming.get() && !unsaved.get());
    // The rendered markdown is written from an effect rather than through
    // `inner_html` (and node by node, `morph`), so highlighting and the
    // toolbar always run on the DOM this pass produced — no ordering race
    // between two effects over one element.
    // Re-runs per streamed token (highlight only) and once more when the
    // message settles, which is when the toolbar and auto-detection happen.
    let md_ref: NodeRef<leptos::html::Div> = NodeRef::new();
    // What the last write left: each top-level node and the HTML it was
    // made from (`morph`).
    let md_made = StoredValue::new_local(morph::Made::default());
    Effect::new(move |_| {
        let Some(el) = md_ref.get() else { return };
        let html = md_to_html(&content.get());
        // `[n]` become badges for the excerpts this answer was given.
        let html = context.with(|c| match c {
            Some(c) if !c.excerpts.is_empty() => cite_html(&html, &c.titles()),
            _ => html,
        });
        let html = voice.with(|v| chat_voice::spoken_html(html, v.as_ref(), &role));
        // Only what changed: a whole new subtree per token moved the
        // transcript pane in WebKitGTK (`morph`).
        md_made.update_value(|made| morph::write(&el, &html, made));
        decorate_code(&el, !streaming.get());
    });
    if m.role == "user" {
        let has_images = move || attachments.with(|v| v.iter().any(|a| a.kind == "image"));
        // Each message is an article named by who speaks, so a screen
        // reader says the speaker before the text.
        view! {
            <article
                class="msg-item msg-item-user"
                aria-label="You"
                data-mid=move || db_id.get().map(|i| i.to_string())
                data-key=msg_key.to_string()
            >
            <div class="msg-user">
                <Show when=move || !attachments.with(Vec::is_empty)>
                    <div class="chip-row msg-attach-row">
                        <For each=move || attachments.get() key=|a| a.id let:a>
                            <SentChip a=a vision_no=vision_no on_open=on_open/>
                        </For>
                    </div>
                    <Show when=move || has_images() && vision_no.get()>
                        <div class="dim mini-note">
                            {move || {
                                let n = attachments
                                    .with(|v| v.iter().filter(|a| a.kind == "image").count());
                                if n == 1 {
                                    "The image above is not sent to this model".to_string()
                                } else {
                                    format!("The {n} images above are not sent to this model")
                                }
                            }}
                        </div>
                    </Show>
                </Show>
                <Show when=move || !editing.get() && !kb_refs.with(Vec::is_empty)>
                    <div class="chip-row msg-attach-row kb-chips">
                        <For each=move || kb_refs.get() key=|id| *id let:id>
                            <KbChip id=id/>
                        </For>
                    </div>
                </Show>
                <Show when=move || !editing.get() && !content.with(String::is_empty)>
                    <super::user_text::UserText content=content/>
                </Show>
                <chat_voice::MicBadge voice=voice/>
                <Show when=move || editing.get()>
                    <MsgEditor m=m_editor.clone() ops=ops editing=editing edit_btn=edit_btn/>
                </Show>
            </div>
            // Where it was written, as its app said: what the model reads
            // before it (chat-plane design §9.10).
            {move || {
                origin
                    .get()
                    .map(|o| {
                        let title = format!("Where this was written, as the app said; the model reads it before the message: {o}");
                        view! { <div class="mini-note msg-origin" title=title>{o}</div> }
                    })
            }}
            <MsgActions m=m_actions.clone() ops=ops editing=editing edit_btn=edit_btn/>
            </article>
        }
        .into_any()
    } else {
        let m_end = m.clone();
        // Whether the reasoning card is open: its body is drawn only then.
        let reasoning_open = RwSignal::new(false);
        // Named by the model that answered, else the thread's.
        let speaker = move || {
            model
                .get()
                .filter(|m| !m.is_empty())
                .unwrap_or_else(|| ops.thread_model.get())
        };
        view! {
            <article
                class="msg-item msg-assistant"
                class:msg-unsaved=move || unsaved.get()
                class:streaming=move || streaming.get()
                aria-label=speaker
                data-mid=move || db_id.get().map(|i| i.to_string())
                data-key=msg_key.to_string()
            >
                <RetrievalView ctx=context/>
                // The attached labels that offered the turn no tools: their
                // own block, never in the reply's text, and kept with it.
                <Show when=move || !notices.with(Vec::is_empty)>
                    <div class="msg-notices">
                        <For
                            each=move || notices.get()
                            key=|n| (n.server_label.clone(), n.code.as_str(), n.message.clone())
                            let:n
                        >
                            <div class="notice warn msg-notice" role="status">{n.message}</div>
                        </For>
                    </div>
                </Show>
                <Show when=move || !reasoning.with(String::is_empty)>
                    <details
                        class="reasoning"
                        on:toggle=move |ev| {
                            let d: web_sys::HtmlDetailsElement = event_target(&ev);
                            reasoning_open.set(d.open());
                        }
                    >
                        <summary>
                            <super::stats::ThinkLabel
                                streaming=streaming
                                answered=Signal::derive(move || !content.with(String::is_empty))
                                start=m.think_start
                                took=m.thought_ms
                            />
                        </summary>
                        <super::reasoning_view::ReasoningBody
                            text=reasoning
                            streaming=streaming
                            open=reasoning_open
                        />
                    </details>
                </Show>
                <For each=move || tools.get() key=|c| c.index let:card>
                    <ToolCardView card=card tools=tools key=msg_key ops=ops/>
                    <chat_media::CallMedia
                        card=card
                        tools=tools
                        files=attachments
                        settled=media_settled
                    />
                </For>
                <chat_media::LooseMedia tools=tools files=attachments settled=media_settled/>
                <ApprovalBatch tools=tools key=msg_key ops=ops/>
                <div
                    class="md"
                    node_ref=md_ref
                    style:display=move || editing.get().then_some("none")
                    on:click=move |ev| open_citation(&ev, context, kbui)
                    on:keydown=move |ev| {
                        if ev.key() == "Enter" || ev.key() == " " {
                            open_citation(&ev, context, kbui);
                        }
                    }
                ></div>
                <crate::chat_machine::GpuSetupCard message=gpu_setup/>
                <Show when=move || editing.get()>
                    <MsgEditor m=m_editor.clone() ops=ops editing=editing edit_btn=edit_btn/>
                </Show>
                // The caret follows the text's last word (chat.css); this one
                // stands alone only while there is no text yet.
                <Show when=move || streaming.get() && content.with(String::is_empty)>
                    <span class="caret"></span>
                </Show>
                <super::msg_end::MsgEnd m=m_end.clone() ops=ops/>
                <chat_voice::SpokenReply voice=voice/>
                {move || {
                    images_note
                        .get()
                        .map(|n| view! { <div class="mini-note msg-images-note">{n}</div> })
                }}
                <Show when=move || unsaved.get()>
                    <div class="mini-note msg-unsaved-note">{UNSAVED_NOTE}</div>
                </Show>
                <MsgActions m=m_actions.clone() ops=ops editing=editing edit_btn=edit_btn/>
            </article>
        }
        .into_any()
    }
}

/// A click (or Enter) on a citation badge: open the excerpt it names.
fn open_citation(ev: &web_sys::Event, context: RwSignal<Option<KbContext>>, ui: KbUi) {
    let Some(n) = cite_target(ev) else { return };
    if let Some(target) = context.with_untracked(|c| c.as_ref().and_then(|c| c.source(n))) {
        ev.prevent_default();
        ui.source.set(Some(target));
    }
}

/// The stats row under the latest reply: the context it used, always (a
/// bar and "16.0 K / 16 K", amber from 80 %, red when full), and its
/// timings, folded unless `timings` (the reply's token count opens them,
/// `chat_actions`). What was not sent is a warning: always shown.
#[component]
pub(crate) fn StatsRow(
    #[prop(into)] stats: Signal<Option<Stats>>,
    #[prop(into)] timings: Signal<bool>,
) -> impl IntoView {
    view! {
        {move || {
            stats
                .get()
                .map(|s| {
                    let parts = super::timings::parts(&s);
                    let ctx = match (s.prompt_tokens, s.completion_tokens, s.ctx_max) {
                        (Some(p), Some(c), Some(max)) if max > 0 => {
                            Some(((p + c) as f64 / max as f64, p + c, max))
                        }
                        _ => None,
                    };
                    let ignored = (!s.ignored.is_empty())
                        .then(|| {
                            let names = s
                                .ignored
                                .iter()
                                .map(|k| if k == "enabled" { "on/off" } else { k.as_str() })
                                .collect::<Vec<_>>()
                                .join(", ");
                            let title = match &s.reasoning_note {
                                Some(note) => format!("{note}. Reasoning off was not applied as asked ({names})."),
                                None => format!(
                                    "The route that answered has no field for this conversation's reasoning or sampling override ({names}) — the model never saw it",
                                ),
                            };
                            view! {
                                <span
                                    class="type-badge fallback-badge"
                                    title=title
                                >
                                    {format!("not sent: {names}")}
                                </span>
                            }
                        });
                    let shown = timings.get() && !parts.is_empty();
                    view! {
                        <div class="stats-row" class:live=s.live>
                            {shown
                                .then(|| {
                                    view! {
                                        <span class="mono-sm dim" id="chat-timings">
                                            {parts
                                                .iter()
                                                .enumerate()
                                                .map(|(i, p)| {
                                                    // A part takes the separator before it, so a
                                                    // line never ends on " ·".
                                                    view! {
                                                        {(i > 0).then_some(" ")}
                                                        <span class="stat">
                                                            {(i > 0).then_some("· ")}
                                                            {p.clone()}
                                                        </span>
                                                    }
                                                })
                                                .collect_view()}
                                        </span>
                                    }
                                })}
                            {ignored}
                            {ctx
                                .map(|(frac, used, max)| {
                                    let level = super::stats::ctx_level(used, max);
                                    let title = format!(
                                        "Context: {} of {} tokens",
                                        lmgw_ui_kit::fmt::grouped(used.max(0) as u64),
                                        lmgw_ui_kit::fmt::grouped(max.max(0) as u64),
                                    );
                                    view! {
                                        <span class="ctx" title=title>
                                            <span class=format!("ctx-bar {level}")>
                                                <i style=format!(
                                                    "width:{}%",
                                                    (frac * 100.0).min(100.0),
                                                )></i>
                                            </span>
                                            <span class=format!("ctx-fig {level}")>
                                                {format!(
                                                    "{} / {}",
                                                    super::stats::ctx_figure(used, false),
                                                    super::stats::ctx_figure(max, true),
                                                )}
                                            </span>
                                        </span>
                                    }
                                })}
                        </div>
                    }
                })
        }}
    }
}
