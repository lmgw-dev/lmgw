//! The list pane of a page that is a collection of editable things on the
//! shared split view ([`crate::widgets::nav_split`]): Upstreams and MCP
//! servers. A header bar with the title, a line under it and the page's
//! actions, the search, and the rows under sticky group headings, each a
//! two-line [`ListRow`] whose key is the path that selects it.
//!
//! The header, the search, the keys and the rest are the shared list pane's
//! ([`crate::widgets::list_pane`]).

use leptos::prelude::*;

use crate::widgets::list_pane::{
    GroupHead, ListBox, ListEmpty, ListHead, ListNav, ListNotice, ListRefs, ListSearch,
};
use crate::widgets::{Dot, Ico, ListRow};

/// One line of the list.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Line {
    /// A group's sticky heading and how many rows it shows.
    Head(String, usize),
    Row(Item),
}

/// A row: the path that selects it, and what it shows.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Item {
    /// The path that selects it (`/upstreams/3`).
    pub key: String,
    pub name: String,
    pub meta: String,
    pub dot: Dot,
    pub state: String,
    /// Dimmed: switched off.
    pub off: bool,
    pub icon: Ico,
}

impl Line {
    fn key(&self) -> Option<&str> {
        match self {
            Self::Row(i) => Some(&i.key),
            Self::Head(..) => None,
        }
    }
}

/// The search's words, lowercased: a row is kept when its text holds all.
pub(crate) fn matches(hay: &str, words: &[String]) -> bool {
    let hay = hay.to_lowercase();
    words.iter().all(|w| hay.contains(w.as_str()))
}

#[component]
pub(crate) fn CollectionPane(
    title: &'static str,
    /// The line under the title: how many, how they are.
    #[prop(into)]
    sub: Signal<String>,
    /// The list's name for assistive technology.
    label: &'static str,
    /// The search's placeholder ("Search upstreams").
    placeholder: &'static str,
    query: RwSignal<String>,
    #[prop(into)] lines: Signal<Vec<Line>>,
    /// Loaded (rows or none), still loading, or why loading failed.
    #[prop(into)]
    loaded: Signal<bool>,
    #[prop(into)] error: Signal<Option<String>>,
    retry: Callback<()>,
    /// What the list holds, in the plural ("upstreams"), for its sentences.
    things: &'static str,
    /// What fills an empty list ("add one with +").
    action: &'static str,
    /// The list, in the singular ("the upstream list").
    what: &'static str,
    sel: Memo<Option<String>>,
    narrow: Memo<bool>,
    refs: ListRefs<String>,
    /// Open a row (a click, Enter, or the selection moving in a wide window).
    open_row: Callback<(String, bool)>,
    /// Where the pane leaves its keys for the page (a delete asks them where
    /// the selection goes).
    #[prop(optional)]
    nav_out: Option<StoredValue<Option<ListNav<String>>>>,
    /// The header's actions (Add).
    actions: ViewFn,
) -> impl IntoView {
    let order = Memo::new(move |_| {
        lines.with(|ls| {
            ls.iter()
                .filter_map(|l| l.key().map(str::to_string))
                .collect::<Vec<_>>()
        })
    });
    let nav = ListNav::new(refs, order, sel, narrow, open_row, String::clone);
    if let Some(out) = nav_out {
        out.set_value(Some(nav));
    }
    let render = move |l: Line| -> AnyView {
        match l {
            Line::Head(label, n) => view! { <GroupHead label=label n=n/> }.into_any(),
            Line::Row(i) => {
                let key = StoredValue::new(i.key.clone());
                let tip = if i.meta.is_empty() {
                    i.name.clone()
                } else {
                    format!("{}\n{}", i.name, i.meta)
                };
                view! {
                    <ListRow
                        key=i.key.clone()
                        name=i.name
                        meta=i.meta
                        title=tip
                        dot=Signal::stored(i.dot)
                        state=i.state
                        icon=i.icon
                        selected=Signal::derive(move || key.with_value(|k| nav.lit(k)))
                        off=Signal::stored(i.off)
                        on_click=Callback::new(move |()| nav.click(key.get_value()))
                    />
                }
                .into_any()
            }
        }
    };

    view! {
        <ListHead scrolled=nav.scrolled narrow=narrow title=title sub=sub actions=actions/>
        <ListSearch nav=nav query=query placeholder=placeholder/>
        <ListNotice error=error what=what retry=retry/>
        <ListBox nav=nav label=label>
            <ListEmpty
                loaded=loaded
                error=error
                empty=Signal::derive(move || order.with(Vec::is_empty))
                query=query
                things=things
                action=action
                what=what
                retry=retry
            />
            <For each=move || lines.get() key=|l| format!("{l:?}") let:l>
                {render(l)}
            </For>
        </ListBox>
    }
}

/// The host (and port) of a URL, for a row's line: `https://openrouter.ai/api/v1`
/// → `openrouter.ai`.
pub(crate) fn host_of(url: &str) -> String {
    let rest = url
        .split_once("://")
        .map_or(url, |(_, r)| r)
        .trim_end_matches('/');
    rest.split('/').next().unwrap_or(rest).to_string()
}

/// An `http://` or `https://` address with a host, as the gateway takes
/// it (an upstream's Base URL, an MCP server's URL): the scheme in any case, then a host that is neither empty nor holds
/// a space.
pub(crate) fn web_address_ok(raw: &str) -> bool {
    let raw = raw.trim();
    let lower = raw.to_ascii_lowercase();
    let Some(rest) = ["http://", "https://"]
        .iter()
        .find(|s| lower.starts_with(*s))
        .map(|s| &raw[s.len()..])
    else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host_port = authority.rsplit('@').next().unwrap_or_default();
    let host = if host_port.starts_with('[') {
        host_port
            .split_once(']')
            .map_or("", |(h, _)| h.trim_start_matches('['))
    } else {
        host_port.split(':').next().unwrap_or_default()
    };
    !host.is_empty() && !host.contains(char::is_whitespace)
}

/// The focus to the shown detail's first field (or the control it marks
/// `data-autofocus`) once a create moved the page to its row, or a Discard
/// started a draft over, if the move left it nowhere: the pressed button went with the
/// form it was in, and the save pill hands its focus to the pane's scroller.
pub(crate) fn focus_first_field_after_move() {
    request_animation_frame(|| {
        request_animation_frame(|| {
            let on_scroller = document()
                .active_element()
                .is_some_and(|a| a.matches(".mdetail-pane .mdetail-scroll").unwrap_or(false));
            if !on_scroller && !crate::widgets::focus_lost() {
                return;
            }
            use wasm_bindgen::JsCast;
            // A form's own first mark (a new upstream's first tile), else its
            // first field.
            let field = document()
                .query_selector(".mdetail-pane [data-autofocus], .mdetail-pane .prow-entry")
                .ok()
                .flatten()
                .and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok());
            if let Some(f) = field {
                crate::widgets::focus_el(&f);
            }
        });
    });
}

/// Keep the browser's own Ctrl+F away while a narrow window shows a
/// detail: its list and search are hidden then.
pub(crate) fn search_off(narrow: Memo<bool>, sel: Memo<Option<String>>) -> Signal<bool> {
    Signal::derive(move || narrow.get() && sel.with(Option::is_some))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_url_names_its_host() {
        assert_eq!(host_of("https://openrouter.ai/api/v1"), "openrouter.ai");
        assert_eq!(host_of("http://127.0.0.1:9393/"), "127.0.0.1:9393");
        assert_eq!(host_of("api.example/v1"), "api.example");
        assert_eq!(host_of(""), "");
    }

    #[test]
    fn a_web_address_is_http_or_https_with_a_host() {
        for ok in [
            "https://api.openai.com/v1",
            "http://127.0.0.1:9090",
            "HTTPS://Example.org",
            " https://x/ ",
            "http://user:pw@host:8080/path?q#f",
            "http://[::1]:8080/v1",
        ] {
            assert!(web_address_ok(ok), "{ok}");
        }
        for bad in [
            "not a url",
            "api.openai.com/v1",
            "ftp://host",
            "https://",
            "http:///path",
            "https://:443",
            "http://a b/",
            "",
        ] {
            assert!(!web_address_ok(bad), "{bad}");
        }
    }

    #[test]
    fn a_search_keeps_a_row_holding_every_word() {
        let w = vec!["open".to_string(), "router".to_string()];
        assert!(matches("OpenRouter · openai_compatible", &w));
        assert!(!matches("Anthropic", &w));
        assert!(matches("anything", &[]));
    }
}
