//! While the GPU is held, the composer says so for a conversation whose
//! model runs on the graphics card: "qwen3.5-0.8b is paused (GPU hold)".
//! Send stays as it is: a fallback may answer. A cloud model's conversation
//! says nothing; nor does any while the hold is off.
//!
//! A local row placed on the CPU answers under the hold too, but the
//! catalog does not say a row's placement yet: such a row reads "paused"
//! here all the same until it does.

use super::*;
use lmgw_api_types::chat_feed::FeedHold;

/// What the composer says about `model` under `hold`; `None` when nothing
/// holds it. `local`: the catalog lists it as a local model (no provider
/// prefix).
pub(super) fn held_line(model: &str, local: bool, hold: Option<&FeedHold>) -> Option<String> {
    let hold = hold?;
    if model.is_empty() || !local {
        return None;
    }
    if hold.active {
        Some(format!("{model} is paused (GPU hold)"))
    } else if hold.benchmark {
        Some(format!("{model} is paused (a benchmark run holds the GPU)"))
    } else {
        None
    }
}

/// The line, from the page's live updates and the model catalog.
pub(super) fn use_held_line(model_sel: RwSignal<String>) -> Signal<Option<String>> {
    let hold = crate::chat_live::use_chat_updates().hold;
    let catalog = lmgw_ui_kit::catalog::use_model_catalog();
    Signal::derive(move || {
        let model = model_sel.get();
        let local = catalog
            .entries
            .with(|e| e.iter().any(|m| m.id == model && m.local));
        hold.with(|h| held_line(&model, local, h.as_ref()))
    })
}

/// The line over the composer, while there is one.
#[component]
pub(super) fn HeldNote(line: Signal<Option<String>>) -> impl IntoView {
    move || {
        line.get().map(|l| {
            view! {
                <div class="chip-row composer-held">
                    <div class="mini-note" role="status">{l}</div>
                </div>
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_held_local_model_is_said_paused_and_a_cloud_one_never() {
        let on = FeedHold {
            active: true,
            benchmark: false,
        };
        assert_eq!(
            held_line("qwen3.5-0.8b", true, Some(&on)).as_deref(),
            Some("qwen3.5-0.8b is paused (GPU hold)")
        );
        assert_eq!(held_line("kilo/gpt", false, Some(&on)), None);
        let off = FeedHold::default();
        assert_eq!(held_line("qwen3.5-0.8b", true, Some(&off)), None);
        assert_eq!(held_line("qwen3.5-0.8b", true, None), None);
        let bench = FeedHold {
            active: false,
            benchmark: true,
        };
        assert!(held_line("q", true, Some(&bench))
            .unwrap()
            .contains("benchmark"));
    }
}
