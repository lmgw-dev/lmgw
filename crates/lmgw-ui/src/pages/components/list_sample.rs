//! The sampler's list pane: the header, the search, the groups with their
//! counts, the rows with every dot, at a record list's width; the search
//! filters, the open row is in the address (`?pick=`) and can be deleted, so
//! where the selection and the focus go after a delete can be tried.

use leptos::prelude::*;

use super::{pane_rows, PaneRow};
use crate::widgets::list_pane::{
    GroupHead, ListBox, ListEmpty, ListHead, ListNav, ListRefs, ListSearch,
};
use crate::widgets::nav_split::SplitConf;
use crate::widgets::{Dot, Ico, Icon, ListRow, PrefGroup};

/// The list pane at `SplitConf::RECORD_LIST`'s floor width.
#[component]
pub(super) fn ListSample() -> impl IntoView {
    let query = RwSignal::new(String::new());
    let pick = crate::url_state::use_query_signal("pick");
    let sel = Signal::derive(move || Some(pick.get()).filter(|p| !p.is_empty()));
    let rows = RwSignal::new(pane_rows());
    let refs = ListRefs::<String>::new();
    let order = Signal::derive(move || {
        let q = query.get().to_lowercase();
        rows.with(|rs| {
            ["Models", "Aliases"]
                .into_iter()
                .flat_map(|g| rs.iter().filter(move |r| r.group == g))
                .filter(|r| r.name.to_lowercase().contains(&q))
                .map(|r| r.name.to_string())
                .collect::<Vec<_>>()
        })
    });
    let page = crate::widgets::list_pane::Nav::new();
    let path = |n: Option<&String>| match n {
        Some(n) => format!("/dev/components?pick={}", urlencoding(n)),
        None => "/dev/components".to_string(),
    };
    let nav = ListNav::new(
        refs,
        order,
        sel,
        Memo::new(|_| false),
        Callback::new(move |(id, replace): (String, bool)| {
            page.go(&path(Some(&id)), replace);
        }),
        String::clone,
    );
    let delete = move || {
        let Some(gone) = sel.get_untracked() else {
            return;
        };
        let deleting = nav.before_delete(&gone);
        rows.update(|rs| rs.retain(|r| r.name != gone));
        deleting.finish(page, true, path);
    };
    let groups = move || {
        let shown = order.get();
        rows.with(|rs| {
            ["Models", "Aliases"]
                .into_iter()
                .filter_map(|g| {
                    let rows: Vec<PaneRow> = rs
                        .iter()
                        .filter(|r| r.group == g && shown.iter().any(|n| n == r.name))
                        .cloned()
                        .collect();
                    (!rows.is_empty()).then_some((g, rows))
                })
                .collect::<Vec<_>>()
        })
    };
    let actions = move || {
        view! {
            <button
                class="icon-btn"
                title="Delete the open row"
                aria-label="Delete the open row"
                disabled=move || sel.get().is_none()
                on:click=move |_| delete()
            >
                <Icon ico=Ico::Trash/>
            </button>
            <button
                class="icon-btn"
                title="Bring the deleted rows back"
                aria-label="Bring the deleted rows back"
                on:click=move |_| rows.set(pane_rows())
            >
                <Icon ico=Ico::Refresh/>
            </button>
        }
    };
    view! {
        <PrefGroup
            title="List pane"
            desc="The header, the search, the groups with their counts and the rows with every dot, at a record list's width; the search filters, and the bin deletes the open row (the next one is opened, the previous one after the last)."
        >
            <div class="comp-pane" style=format!("width:{}px;max-width:100%", SplitConf::RECORD_LIST.0)>
                <ListHead
                    scrolled=refs.scrolled
                    narrow=Memo::new(|_| false)
                    title="Models"
                    sub=Signal::derive(move || format!("{} shown", order.get().len()))
                    actions=actions
                />
                <ListSearch nav=nav query=query placeholder="Search models"/>
                <ListBox nav=nav label="Models">
                    <ListEmpty
                        loaded=Signal::stored(true)
                        error=Signal::stored(None::<String>)
                        empty=Signal::derive(move || order.with(Vec::is_empty))
                        query=query
                        things="models"
                        action="the second button brings them back"
                        what="the model list"
                        retry=Callback::new(|()| {})
                    />
                    {move || {
                        groups()
                            .into_iter()
                            .map(|(g, rows)| {
                                let n = rows.len();
                                view! {
                                    <GroupHead label=g n=Signal::stored(n)/>
                                    {rows
                                        .into_iter()
                                        .map(|r| {
                                            let id = r.name.to_string();
                                            let sel_id = id.clone();
                                            view! {
                                                <ListRow
                                                    name=r.name
                                                    meta=r.meta
                                                    dot=Signal::stored(r.dot)
                                                    state=r.state
                                                    state_ico=r.state_ico.map(|(i, _)| i)
                                                    state_title=r.state_ico.map(|(_, t)| t).unwrap_or_default()
                                                    quiet_name=r.quiet
                                                    key=id.clone()
                                                    off=Signal::stored(r.dot == Dot::Off)
                                                    selected=Signal::derive(move || nav.lit(&sel_id))
                                                    on_click=Callback::new(move |()| nav.click(id.clone()))
                                                />
                                            }
                                        })
                                        .collect_view()}
                                }
                            })
                            .collect_view()
                    }}
                </ListBox>
            </div>
        </PrefGroup>
    }
}

/// A row's name in the address.
fn urlencoding(s: &str) -> String {
    js_sys::encode_uri_component(s).into()
}
