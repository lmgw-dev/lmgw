//! The list pane's markup: the header bar, the search entry, the listbox,
//! a group's sticky heading, and what the list says while it loads, failed
//! or holds nothing. The classes are the ones the Models page gave them
//! (`mlist-head`, `msearch`, `mlist`), which the drives select by.

use leptos::prelude::*;

use super::nav::{ListNav, RowId};
use crate::frame::{End, WindowButtons};
use crate::widgets::nav_split::track_scroll;
use crate::widgets::{Ico, Icon, LoadError, Loading};

/// The list's header bar: the title, a line under it, the actions; the
/// window buttons where the shell's frame wants them. `lead` goes before
/// the title (a back button). The title is the page's `h1` and its name in
/// the document title.
#[component]
pub fn ListHead(
    /// The list scrolled: the bar draws its line.
    scrolled: RwSignal<bool>,
    narrow: Memo<bool>,
    title: &'static str,
    /// The line under the title (how many, how they are).
    #[prop(optional, into)]
    sub: Option<Signal<String>>,
    /// The line's tooltip, when it is not the line itself.
    #[prop(optional)]
    sub_title: Option<&'static str>,
    /// Under the title in place of a line (the Models filter's button).
    #[prop(optional, into)]
    under: Option<ViewFn>,
    #[prop(optional, into)] actions: Option<ViewFn>,
    /// Before the title, at the bar's start (a back button).
    #[prop(optional, into)]
    lead: Option<ViewFn>,
) -> impl IntoView {
    let rail = expect_context::<crate::shell::SidebarState>().rail;
    crate::widgets::use_doc_page(Signal::stored(title.to_string()));
    let sub = sub.map(|sub| {
        let tip = move || sub_title.map_or_else(|| sub.get(), str::to_string);
        view! { <span class="sub" title=tip>{move || sub.get()}</span> }
    });
    view! {
        <header class="page-head mlist-head" class:scrolled=move || scrolled.get() data-window-header>
            <Show when=move || rail.get()>
                <WindowButtons end=End::Start/>
            </Show>
            <div class="head-main">
                {lead.map(|l| l.run())}
                <div class="head-text">
                    <h1>{title}</h1>
                    {sub}
                    {under.map(|u| u.run())}
                </div>
                {actions.map(|a| view! { <div class="actions">{a.run()}</div> })}
            </div>
            <Show when=move || narrow.get()>
                <WindowButtons end=End::End/>
            </Show>
        </header>
    }
}

/// The search entry under the list's header bar.
#[component]
pub fn ListSearch<K: RowId>(
    nav: ListNav<K>,
    /// What the box holds (a URL query, or a box over one).
    query: RwSignal<String>,
    placeholder: &'static str,
    /// The tooltip: what it matches; the keys are said after it.
    #[prop(optional)]
    title: Option<&'static str>,
    /// Its name for assistive technology, when not the placeholder.
    #[prop(optional)]
    label: Option<&'static str>,
    /// Typing in it is no edit the unsaved-edits guard counts.
    #[prop(optional)]
    untracked: bool,
    /// Its keydown, when the page's differs from [`ListNav::on_search_key`].
    #[prop(optional)]
    on_key: Option<Callback<web_sys::KeyboardEvent>>,
) -> impl IntoView {
    let title = title.map(|t| format!("{t} · / or Ctrl+F focuses, Esc clears"));
    view! {
        <label class="msearch" class:has=move || !query.with(String::is_empty)>
            <Icon ico=Ico::Search/>
            <input
                node_ref=nav.search
                data-slash
                data-untracked=untracked.then_some("")
                type="search"
                placeholder=placeholder
                spellcheck="false"
                autocomplete="off"
                aria-label=label.unwrap_or(placeholder)
                title=title
                prop:value=move || query.get()
                on:input=move |ev| query.set(event_target_value(&ev))
                on:keydown=move |ev| match on_key {
                    Some(k) => k.run(ev),
                    None => nav.on_search_key(query, ev),
                }
            />
            <button
                type="button"
                class="msearch-clear"
                title="Clear"
                on:click=move |ev| {
                    ev.prevent_default();
                    query.set(String::new());
                    if let Some(i) = nav.search.get_untracked() {
                        let _ = i.focus();
                    }
                }
            >
                <Icon ico=Ico::Close/>
            </button>
        </label>
    }
}

/// The scrolling list itself: a listbox the keys work in. Its
/// `aria-activedescendant` names the highlighted row (the selection, the
/// cursor in a narrow window), so a screen reader follows the arrows; a row
/// without an `id` is given one.
///
/// `links`: the rows are links that each open a page (a category rail,
/// every [`crate::widgets::ListRow`] inside its `<a>`). The list is then a
/// navigation landmark named `label`, not a listbox: its rows are no
/// options, the link of the page shown says `aria-current="page"`, and the
/// highlighted row's link is the list's one Tab stop. The keys and the looks
/// stay a listbox's: ↑ ↓ Home End move the highlight (and, in a wide window,
/// open the row) with the focus going along the links, Enter opens it.
///
/// ```ignore
/// <ListBox nav=nav label="Settings categories" class="set-cats" links=true>
///     <a class="lrow-link" href="/settings/gpu" tabindex="-1"><ListRow key="gpu" name="GPU" …/></a>
/// </ListBox>
/// ```
#[component]
pub fn ListBox<K: RowId>(
    nav: ListNav<K>,
    label: &'static str,
    /// The page's own class beside `mlist` (`kb-list`).
    #[prop(optional)]
    class: &'static str,
    /// The rows are links in a navigation list (see above).
    #[prop(optional)]
    links: bool,
    children: Children,
) -> impl IntoView {
    let class = if class.is_empty() {
        "mlist".to_string()
    } else {
        format!("mlist {class}")
    };
    if links {
        provide_context(crate::widgets::prefs::RowsAreLinks);
        nav.track_links();
        // Focused from code (the search's ↓, a back button, F6): the focus
        // goes on to the highlighted link.
        return view! {
            <div
                class=class
                node_ref=nav.list
                tabindex="-1"
                role="navigation"
                aria-label=label
                on:focus=move |_| nav.focus_lit_link()
                on:keydown=move |ev| nav.on_list_key(ev)
                on:scroll=move |ev| track_scroll(&ev, nav.scrolled)
            >
                {children()}
            </div>
        }
        .into_any();
    }
    nav.track_active();
    view! {
        <div
            class=class
            node_ref=nav.list
            tabindex="0"
            role="listbox"
            aria-label=label
            on:keydown=move |ev| nav.on_list_key(ev)
            on:scroll=move |ev| track_scroll(&ev, nav.scrolled)
        >
            {children()}
        </div>
    }
    .into_any()
}

/// A group's sticky heading, with how many rows it shows.
///
/// `fold`: the heading folds the group's rows. It is then a button with the
/// caret, the label and the count, `aria-expanded` (never an option of the
/// listbox: Enter and Space on it fold, the list's keys are not its), and
/// `fold` is whether it is open, stored as the other folds are
/// (`crate::prefs::persisted_bool("open.<page>.group.<name>", false)`); the
/// page leaves the folded rows out. `forced` holds it open (a search, one of
/// its rows selected): the button is disabled and says why.
///
/// ```ignore
/// let open = crate::prefs::persisted_bool("open.keys.group.internal", false);
/// <GroupHead label="Internal" n=8usize fold=open forced=Signal::derive(move || searching())/>
/// ```
#[component]
pub fn GroupHead(
    #[prop(into)] label: String,
    #[prop(optional, into)] n: Option<Signal<usize>>,
    #[prop(optional)] fold: Option<RwSignal<bool>>,
    #[prop(optional, into)] forced: Option<Signal<bool>>,
) -> impl IntoView {
    let count = move || n.map(|n| view! { <span class="n">{move || n.get()}</span> });
    let Some(open) = fold else {
        return view! {
            <div class="list-head" role="presentation">
                {label}
                {count}
            </div>
        }
        .into_any();
    };
    let forced = move || forced.is_some_and(|f| f.get());
    let shown = move || open.get() || forced();
    view! {
        <div class="list-head list-fold" role="presentation">
            <button
                type="button"
                class="list-fold-btn"
                aria-expanded=move || shown().to_string()
                disabled=forced
                title=move || forced().then_some("Shown while a search or one of its rows needs it")
                on:click=move |_| open.update(|o| *o = !*o)
            >
                <span class="caret-icon" aria-hidden="true">"▸"</span>
                {label}
                {count}
            </button>
        </div>
    }
    .into_any()
}

/// Why the list could not be read, with Retry: the list it had stays. The
/// kit's failed-read box, "Could not load <what>: <reason>".
///
/// Also the list's way back from an outage: each time the live stream opens
/// again after one ([`crate::live::use_reconnect`]) it runs `retry`, failed
/// or not, so the list is read afresh without a press. A page whose list
/// read goes through here does not track the reconnect for it as well.
///
/// ```ignore
/// <ListNotice error=err what="the agent list" retry=reload/>
/// // → "Could not load the agent list: database is locked  [Retry]"
/// ```
#[component]
pub fn ListNotice(
    #[prop(into)] error: Signal<Option<String>>,
    /// The list, as the sentence names it, in the singular ("the agent list").
    what: &'static str,
    /// When the rows still shown were read (unix seconds): the notice then
    /// says so. Without it nothing is said about them.
    #[prop(optional, into)]
    read_at: Option<Signal<Option<f64>>>,
    retry: Callback<()>,
) -> impl IntoView {
    let reconnect = crate::live::use_reconnect();
    Effect::new(move |prev: Option<u64>| {
        let n = reconnect.get();
        if prev.is_some_and(|p| p != n) {
            retry.run(());
        }
        n
    });
    let read_at = Signal::derive(move || read_at.and_then(|r| r.get()));
    view! {
        <LoadError what=what error=error retry=retry stale_since=read_at class="mlist-notice"/>
    }
}

/// What the list says without rows: the kit's loading line until it is
/// read ("Loading the agent list…", Retry once it is stuck), then one of
/// three sentences built from `things`: "No agents yet: <action>" for an
/// empty list, "No agents match “q”" with a Clear button for a search that
/// found nothing, and "No agents match the filter" with Clear filter for a
/// filter other than the search that hid every row. A failed read says
/// nothing here ([`ListNotice`] does). A line in a list's own group (a list
/// with other groups beside it) is that group's quiet line.
///
/// ```ignore
/// <ListEmpty loaded=… error=err empty=… query=query things="models"
///     action="add one with +" what="the model list" retry=reload
///     filtered=Signal::derive(move || !show.with(String::is_empty) && has_rows())
///     clear_filter=Callback::new(move |()| show.set(String::new()))/>
/// ```
#[component]
pub fn ListEmpty(
    /// Read (rows or none).
    #[prop(into)]
    loaded: Signal<bool>,
    #[prop(into)] error: Signal<Option<String>>,
    /// Nothing is shown.
    #[prop(into)]
    empty: Signal<bool>,
    /// The search; Clear empties it.
    query: RwSignal<String>,
    /// What the list holds, in the plural ("agents").
    things: &'static str,
    /// What fills an empty list, after "No <things> yet: " ("add one with
    /// +"); no full stop at its end.
    #[prop(optional)]
    action: Option<&'static str>,
    /// The list, in the singular, for the loading line ("the agent list").
    what: &'static str,
    /// Reads the list again (the loading line's Retry).
    retry: Callback<()>,
    /// A filter other than the search is set (the Models filter's
    /// "Running") and the list has rows without it: an empty list is then
    /// the filter's doing.
    #[prop(optional, into)]
    filtered: Option<Signal<bool>>,
    /// Clears that filter (Clear filter).
    #[prop(optional)]
    clear_filter: Option<Callback<()>>,
    /// The line stands in one group of the list, under its heading.
    #[prop(optional)]
    in_group: bool,
) -> impl IntoView {
    let class = if in_group {
        "mlist-empty-class"
    } else {
        "mlist-empty"
    };
    let filtered = move || filtered.is_some_and(|f| f.get());
    view! {
        <Show when=move || !loaded.get() && error.with(Option::is_none)>
            <div class=class>
                <Loading what=what retry=retry/>
            </div>
        </Show>
        <Show when=move || loaded.get() && empty.get()>
            <div class=class>
                {move || {
                    let q = query.get();
                    let q = q.trim();
                    if !q.is_empty() {
                        view! {
                            {no_match_line(things, q)}
                            " "
                            <button
                                type="button"
                                class="link-btn"
                                on:click=move |_| query.set(String::new())
                            >
                                "Clear"
                            </button>
                        }
                            .into_any()
                    } else if filtered() {
                        view! {
                            {filter_line(things)}
                            {clear_filter
                                .map(|c| {
                                    view! {
                                        " "
                                        <button
                                            type="button"
                                            class="link-btn"
                                            on:click=move |_| c.run(())
                                        >
                                            "Clear filter"
                                        </button>
                                    }
                                })}
                        }
                            .into_any()
                    } else {
                        empty_line(things, action).into_any()
                    }
                }}
            </div>
        </Show>
    }
}

/// "No agents yet", with what fills the list after a colon.
fn empty_line(things: &str, action: Option<&str>) -> String {
    match action {
        Some(a) => format!("No {things} yet: {a}"),
        None => format!("No {things} yet"),
    }
}

/// "No agents match “q”".
fn no_match_line(things: &str, q: &str) -> String {
    format!("No {things} match \u{201c}{q}\u{201d}")
}

/// "No agents match the filter".
fn filter_line(things: &str) -> String {
    format!("No {things} match the filter")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_list_and_a_search_without_rows_are_worded_alike_everywhere() {
        assert_eq!(
            empty_line("agents", Some("add one with +")),
            "No agents yet: add one with +"
        );
        assert_eq!(empty_line("keys", None), "No keys yet");
        assert_eq!(
            no_match_line("agents", "mail"),
            "No agents match \u{201c}mail\u{201d}"
        );
        assert_eq!(filter_line("models"), "No models match the filter");
    }
}
