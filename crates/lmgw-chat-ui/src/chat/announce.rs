//! What a screen reader hears of a turn: one polite live region on the page
//! (hidden on screen) says "Answering…" when a reply starts streaming in the
//! open conversation and the reply once it ended, as the page shows it: its
//! rendered text (no markdown source), else the sentence of the block or
//! note under it, else how it ended. Not per token: a region that changed
//! with every token would be read out over and over.

use leptos::prelude::*;
use lmgw_api_types::chat_threads::TurnEnd;
use wasm_bindgen::JsCast;

use super::Msg;

/// What the region says when a reply ended: `shown`, the text the page
/// shows of it (its rendered answer, else the sentence under it), else why
/// it has none.
pub(super) fn ended_words(shown: &str, end: Option<TurnEnd>) -> String {
    let shown = shown.trim();
    match (shown.is_empty(), end) {
        (false, _) => shown.to_string(),
        (true, Some(TurnEnd::Stopped)) => "Stopped".to_string(),
        (true, _) => "The reply has no text".to_string(),
    }
}

/// The text reply `key` shows now: its rendered answer, else the sentence
/// of its end block, note or graphics-card card.
fn shown_text(key: u64) -> String {
    let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
        return String::new();
    };
    let Ok(Some(art)) = doc.query_selector(&format!("article[data-key=\"{key}\"]")) else {
        return String::new();
    };
    let text_of = |sel: &str| {
        art.query_selector(sel)
            .ok()
            .flatten()
            .and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok())
            .map(|e| e.inner_text())
            .unwrap_or_default()
    };
    let answer = text_of(":scope > .md");
    if !answer.trim().is_empty() {
        return answer;
    }
    let end = text_of(".msg-end-text");
    if !end.trim().is_empty() {
        return end;
    }
    text_of(".chat-gpu-setup-head")
}

/// The page's live region for turns in the open conversation.
#[component]
pub(super) fn TurnAnnouncer(
    msgs: RwSignal<Vec<Msg>>,
    streaming: RwSignal<Option<i64>>,
    current_id: Memo<Option<i64>>,
) -> impl IntoView {
    let said = RwSignal::new(String::new());
    // The reply that streams: its key, taken as it starts.
    let replying = StoredValue::new(None::<u64>);
    Effect::new(move |prev: Option<Option<i64>>| {
        let now = streaming.get();
        let here = current_id.get_untracked();
        match (prev.flatten(), now) {
            (None, Some(t)) if Some(t) == here => {
                let key = msgs.with_untracked(|v| {
                    v.iter()
                        .rev()
                        .find(|m| m.role == "assistant")
                        .map(|m| m.key)
                });
                replying.set_value(key);
                said.set("Answering…".to_string());
            }
            (Some(t), None) if Some(t) == here => {
                let Some(key) = replying.get_value() else {
                    return now;
                };
                let end = msgs.with_untracked(|v| {
                    v.iter()
                        .find(|m| m.key == key)
                        .map(|m| m.end.get_untracked())
                });
                // The reply went (stopped before it said anything): the
                // composer's line says why.
                let Some(end) = end else {
                    said.set(super::super::chat_turn::STOPPED_BEFORE.to_string());
                    return now;
                };
                // Once the page has drawn how it ended.
                request_animation_frame(move || {
                    request_animation_frame(move || {
                        said.try_set(ended_words(&shown_text(key), end));
                    })
                });
            }
            _ => {}
        }
        now
    });
    view! { <div class="sr-only" aria-live="polite">{move || said.get()}</div> }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ended_reply_is_said_by_what_it_shows_else_by_how_it_ended() {
        assert_eq!(ended_words(" Hello. ", None), "Hello.");
        assert_eq!(ended_words("Half", Some(TurnEnd::Stopped)), "Half");
        assert_eq!(ended_words("", Some(TurnEnd::Stopped)), "Stopped");
        assert_eq!(
            ended_words("GPU hold: chat paused", Some(TurnEnd::Failed)),
            "GPU hold: chat paused"
        );
        assert_eq!(ended_words("", None), "The reply has no text");
    }
}
