//! The strip over the content while the gateway does not answer (the live
//! stream's [`ConnState::Down`]): what the figures on screen are as of, and
//! that it is being asked again (in a header bar's room, only the latter). It goes when the stream is back; signed
//! out the sign-in card says what there is to say.

mod band;

use leptos::prelude::*;

use crate::live::{clock, use_connection, ConnState};

/// Laid over the route under its header bars ([`band`]), so nothing on the
/// page moves when it comes or goes. Its live region (`role="status"`) is
/// mounted for the app's life and empty while the gateway answers: a screen
/// reader announces what is put into a region it already knows, where one
/// created with its words in it may go unread.
#[component]
pub fn ConnStrip() -> impl IntoView {
    let conn = use_connection();
    let locked = crate::session::locked_signal();
    // `Some(figures_at)` while it shows.
    let shown = Memo::new(move |_| match conn.get() {
        ConnState::Down { figures_at } if !locked.get() => Some(figures_at),
        _ => None,
    });
    // A page opened since the gateway stopped answering read nothing it
    // could show from before: the strip says nothing about its figures.
    let opened_since = page_opened_since(Signal::derive(move || shown.get().is_some()));
    let top = band::follow(Signal::derive(move || shown.get().is_some()));
    let in_head = Memo::new(move |_| top.get().is_some_and(|p| p.in_head));
    view! {
        <div
            class="conn-live"
            class:in-head=move || in_head.get()
            role="status"
            style:top=move || top.get().map(|p| format!("{}px", p.top))
            style:left=move || top.get().and_then(|p| p.left).map(|l| format!("{l}px"))
            style:right=move || top.get().and_then(|p| p.right).map(|r| format!("{r}px"))
        >
            {move || {
                shown
                    .get()
                    .map(|figures_at| {
                        let all = words(figures_at.filter(|_| !opened_since.get()).map(clock));
                        let (said, tip) = if in_head.get() {
                            (SHORT.to_string(), Some(all))
                        } else {
                            (all, None)
                        };
                        view! { <div class="notice warn conn-strip" title=tip>{said}</div> }
                    })
            }}
        </div>
    }
}

/// Whether the page on screen was opened after `down` turned true (a move
/// to another page while the gateway does not answer): its reads failed, so
/// it holds no figures from before. Cleared when `down` turns false.
fn page_opened_since(down: Signal<bool>) -> Signal<bool> {
    let location = leptos_router::hooks::use_location();
    let since = RwSignal::new(false);
    Effect::new(move |prev: Option<(bool, String)>| {
        let now = (down.get(), location.pathname.get());
        match &prev {
            Some((was_down, path)) if now.0 && *was_down && *path != now.1 => since.set(true),
            _ if !now.0 && since.get_untracked() => since.set(false),
            _ => {}
        }
        now
    });
    since.into()
}

/// The strip's sentence where it stands in a header bar's free room (the
/// whole one is its tooltip).
const SHORT: &str = "lmgw is not answering; retrying\u{2026}";

/// The strip's sentence; `as_of` is the clock time of the last frame.
fn words(as_of: Option<String>) -> String {
    match as_of {
        Some(t) => {
            format!("lmgw is not answering. The figures below are from {t}; retrying\u{2026}")
        }
        None => SHORT.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::words;

    #[test]
    fn the_strip_names_the_time_of_the_figures() {
        assert_eq!(
            words(Some("11:52:48".into())),
            "lmgw is not answering. The figures below are from 11:52:48; retrying\u{2026}"
        );
        assert_eq!(words(None), "lmgw is not answering; retrying\u{2026}");
    }
}
