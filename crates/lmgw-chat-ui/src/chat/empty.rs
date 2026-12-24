//! An open conversation with nothing in it yet shows its model in the
//! transcript: the model's name, what it can do (pictures, tools, thinking,
//! its context), and how to begin. It goes with the first message.

use super::*;
use lmgw_ui_kit::catalog::CatalogEntry;
use lmgw_ui_kit::widgets::{Ico, StatusPage};

/// What a model can do, as the chips under its name say it.
pub(super) fn capability_chips(e: &CatalogEntry) -> Vec<String> {
    let mut out = Vec::new();
    if e.vision == Some(true) {
        out.push("vision".to_string());
    }
    if e.tools {
        out.push("tools".to_string());
    }
    if e.reasoning {
        out.push("thinking".to_string());
    }
    if let Some(c) = e.ctx.filter(|c| *c > 0) {
        out.push(super::stats::ctx_figure(c as i64, true));
    }
    out
}

/// The status in the empty transcript of the open conversation.
#[component]
pub(super) fn EmptyConversation(
    model_sel: RwSignal<String>,
    /// The composer's line about a model the GPU hold pauses (`held`).
    held: Signal<Option<String>>,
) -> impl IntoView {
    let catalog = lmgw_ui_kit::catalog::use_model_catalog();
    let entry = Memo::new(move |_| {
        let sel = model_sel.get();
        catalog
            .entries
            .with(|e| e.iter().find(|m| m.id == sel).cloned())
    });
    let title = Signal::derive(move || {
        let sel = model_sel.get();
        if sel.is_empty() {
            "No model picked".to_string()
        } else {
            sel
        }
    });
    let text = Signal::derive(move || {
        if model_sel.with(String::is_empty) {
            "Pick a model above to start.".to_string()
        } else if let Some(h) = held.get() {
            h
        } else {
            "Ask anything · Shift+Enter for a new line".to_string()
        }
    });
    view! {
        <div class="chat-new-model">
            <StatusPage icon=Ico::Chat title=title text=text>
                {move || {
                    entry
                        .get()
                        .map(|e| {
                            capability_chips(&e)
                                .into_iter()
                                .map(|c| view! { <span class="chat-cap">{c}</span> })
                                .collect_view()
                        })
                }}
            </StatusPage>
        </div>
    }
}
