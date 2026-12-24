//! "Jump to the latest message": a round button centred over the bottom
//! edge of the transcript while the reader is more than `tail`'s 120 px from
//! its end, or anywhere off it once they scrolled away from it themselves
//! (nothing follows them then), with an accent dot while this conversation's
//! reply streams. A
//! press scrolls to the end, and the transcript follows again from there.
//! A click leaves the focus where it was; pressed from the keyboard, the
//! button goes with the press and the composer takes the keys.

use super::*;
use lmgw_ui_kit::widgets::{Ico, Icon};

#[component]
pub(super) fn JumpButton(
    /// The reader is away from the end (`tail::install`).
    away: Signal<bool>,
    #[prop(into)] has_msgs: Signal<bool>,
    /// This conversation's reply streams.
    #[prop(into)]
    streaming: Signal<bool>,
) -> impl IntoView {
    let shown = Memo::new(move |_| away.get() && has_msgs.get());
    view! {
        <div class="jump-anchor">
            <Show when=move || shown.get()>
                <button
                    type="button"
                    class="jump-latest"
                    aria-label="Jump to the latest message"
                    title="Jump to the latest message"
                    on:mousedown=|ev| ev.prevent_default()
                    on:click=move |ev| {
                        let from_keys = ev.detail() == 0;
                        scroll_down(true);
                        if from_keys {
                            request_animation_frame(super::focus_composer);
                        }
                    }
                >
                    <Icon ico=Ico::Down/>
                    <Show when=move || streaming.get()>
                        <span class="jump-dot" aria-hidden="true"></span>
                    </Show>
                </button>
            </Show>
        </div>
    }
}
