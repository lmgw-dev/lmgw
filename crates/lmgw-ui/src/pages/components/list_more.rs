//! More of the sampler's list pieces: a list of links (a category rail that
//! navigates), and the filter bar before and after its list is read.

use leptos::prelude::*;

use crate::widgets::list_pane::{ListBox, ListNav, ListRefs};
use crate::widgets::nav_split::SplitConf;
use crate::widgets::{Facet, FacetSet, FilterBar, Ico, ListRow, PrefGroup, Switch};

/// The categories of the link list: slug, name, icon.
const CATS: [(&str, &str, Ico); 4] = [
    ("network", "Network", Ico::Globe),
    ("gpu", "GPU", Ico::Chip),
    ("chat", "Chat", Ico::Chat),
    ("retention", "Retention", Ico::Clock),
];

/// A rail of links, as Settings' categories: a navigation list, the shown
/// one `aria-current`, the arrows moving along the links and opening them.
#[component]
pub(super) fn LinkListSample() -> impl IntoView {
    let cat = crate::url_state::use_query_signal("cat");
    let sel = Signal::derive(move || Some(cat.get()).filter(|c| !c.is_empty()));
    let refs = ListRefs::<String>::new();
    let order = Signal::stored(
        CATS.iter()
            .map(|(s, ..)| (*s).to_string())
            .collect::<Vec<_>>(),
    );
    let page = crate::widgets::list_pane::Nav::new();
    let path = |c: &str| format!("/dev/components?cat={c}");
    let nav = ListNav::new(
        refs,
        order,
        sel,
        Memo::new(|_| false),
        Callback::new(move |(id, replace): (String, bool)| {
            page.go(&path(&id), replace);
        }),
        String::clone,
    );
    view! {
        <PrefGroup
            title="List of links"
            desc="A category rail whose rows open pages: a navigation list, the shown one marked current. One Tab stop; the arrows move along it as in a list."
        >
            <div class="comp-pane cs-links" style=format!("width:{}px;max-width:100%", SplitConf::RECORD_LIST.0)>
                <ListBox nav=nav label="Sample categories" class="set-cats" links=true>
                    {CATS
                        .iter()
                        .map(|(slug, name, ico)| {
                            let slug = (*slug).to_string();
                            let lit = slug.clone();
                            let clicked = slug.clone();
                            view! {
                                <a
                                    class="lrow-link"
                                    href=path(&slug)
                                    tabindex="-1"
                                    on:click=move |_| nav.cursor.set(Some(clicked.clone()))
                                >
                                    <ListRow
                                        key=slug.clone()
                                        name=*name
                                        icon=*ico
                                        selected=Signal::derive(move || nav.lit(&lit))
                                    />
                                </a>
                            }
                        })
                        .collect_view()}
                </ListBox>
            </div>
        </PrefGroup>
    }
}

/// The filter bar before its list is read ("—" in every count) and after.
#[component]
pub(super) fn FilterBarSample() -> impl IntoView {
    let read = RwSignal::new(false);
    let query = RwSignal::new(String::new());
    let active = RwSignal::new(String::new());
    let items = Signal::derive(move || {
        if read.get() {
            vec![
                Facet {
                    id: "running".into(),
                    label: "Running".into(),
                    count: 2,
                },
                Facet {
                    id: "stopped".into(),
                    label: "Stopped".into(),
                    count: 5,
                },
            ]
        } else {
            Vec::new()
        }
    });
    let shown = Signal::derive(move || {
        let n = match active.get().as_str() {
            "running" => 2,
            "stopped" => 5,
            _ => 7,
        };
        if read.get() {
            n
        } else {
            0
        }
    });
    let total = Signal::derive(move || if read.get() { 7 } else { 0 });
    view! {
        <PrefGroup
            title="Filter bar before its read"
            desc="Until the list is read every count says “—”, never “All 0”; one bar serves before and after."
        >
            <div class="comp-controls cs-filter-bar">
                <FilterBar
                    query=query
                    placeholder="Filter models"
                    shown=shown
                    total=total
                    noun="models"
                    facets=FacetSet { items, active }
                    counts_known=read
                />
                <div class="row">
                    <Switch value=read label="The list is read"/>
                </div>
            </div>
        </PrefGroup>
    }
}
