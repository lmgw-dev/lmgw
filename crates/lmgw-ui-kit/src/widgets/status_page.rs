//! A whole pane with nothing to show yet: [`StatusPage`].

use leptos::prelude::*;

use super::icon::{Ico, Icon};

/// What a whole pane says while it has nothing to show (nothing selected, no
/// records yet): the accent tile with its glyph, a title, a sentence and the
/// ways on as buttons, centred in the pane. A list or a table with no rows
/// says so in one quiet line instead, not with this.
///
/// ```ignore
/// <StatusPage icon=Ico::Model title="No models yet" text="Add a local model or a cloud alias.">
///     <button class="btn suggested" on:click=add>"Add a model"</button>
/// </StatusPage>
/// ```
///
/// The title is an `h2` (the page's `h1` is its header bar's). Say it only
/// after the read that found nothing has answered (`Loading` before).
#[component]
pub fn StatusPage(
    icon: Ico,
    #[prop(into)] title: TextProp,
    /// One or two sentences under the title.
    #[prop(optional, into)]
    text: Option<TextProp>,
    /// Buttons or links, in a row under the sentence.
    #[prop(optional)]
    children: Option<Children>,
) -> impl IntoView {
    view! {
        <div class="status-page">
            <span class="sp-tile">
                <Icon ico=icon/>
            </span>
            <h2 class="sp-title">{move || title.get()}</h2>
            {text.map(|t| view! { <p class="sp-text">{move || t.get()}</p> })}
            {children.map(|c| view! { <div class="sp-actions">{c()}</div> })}
        </div>
    }
}
