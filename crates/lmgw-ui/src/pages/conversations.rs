//! Stored responses — the /v1/responses chains the gateway keeps for
//! `previous_response_id`: observe and evict. The unit of eviction is always
//! the whole chain (deleting single responses would strand a chain a client
//! is still extending).
//!
//! A list beside the opened chain on the shared split view, the chain in the
//! path (`/traffic/conversations/<chain id>`; the old `?chain=` link lands
//! there). The list is what the server lists: the most recently active
//! chains, its cap said under the search when it holds some back.

use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_router::hooks::{use_location, use_navigate, use_params_map};
use lmgw_api_types::{ChainDetail, ChainRow, MessageAck, ResponseItem, ResponsesIndex};
use serde_json::json;

use super::traffic::TrafficSwitch;
use crate::fmt::{count_of, grouped, log_time};
use crate::url_state::use_query_signal;
use crate::widgets::list_pane::{
    query_without, seg, ListBox, ListEmpty, ListHead, ListNav, ListNotice, ListRefs, ListSearch,
    Nav,
};
use crate::widgets::nav_split::{
    provide_save_key, track_scroll, DetailHead, NavSplit, SplitConf, SplitState,
};
use crate::widgets::{
    err_line, filter_words, matches_word, use_toasts, ActionRow, ConfirmDelete, Dot, Ico, Icon,
    InfoRow, ListRow, LoadError, Loading, MenuItem, PrefGroup, RowMenu, StackRow, StateChip,
};

const CONF: SplitConf = SplitConf {
    class: "conv-split",
    width_key: "conversations.list.width",
    list_width: SplitConf::LONG_LIST,
    detail_min: 420,
    narrow_below: 800.0,
    handle_label: "Resize the list",
};

/// The dot of a stored response's status: at rest is neutral, work in
/// progress is the accent, a failure is red.
fn status_dot(status: &str) -> Dot {
    match status {
        "completed" => Dot::Stopped,
        "in_progress" => Dot::Busy,
        "failed" => Dot::Error,
        _ => Dot::Off,
    }
}

/// A stored response's status as a word: the wire value's words, capitalised.
fn status_word(status: &str) -> String {
    match status {
        "in_progress" => "In progress".to_string(),
        other => {
            let mut w = other.replace('_', " ");
            if let Some(f) = w.get_mut(0..1) {
                f.make_ascii_uppercase();
            }
            w
        }
    }
}

/// A chain's state as the list says it, and its hero chip with it: blocked
/// on an approval first, it is the one state that needs the owner.
fn state_of(c: &ChainRow) -> (Dot, String) {
    if c.awaiting_approval {
        return (Dot::Warn, "Awaiting approval".into());
    }
    (status_dot(&c.status), status_word(&c.status))
}

fn meta_of(c: &ChainRow) -> String {
    format!(
        "{} · {} · {} → {} tok · {} · {}",
        log_time(&c.last_at).when,
        count_of(c.responses.max(0) as usize, "turns"),
        grouped(c.input_tokens.max(0) as u64),
        grouped(c.output_tokens.max(0) as u64),
        c.size,
        c.chain_id
    )
}

/// The toast and error key of an eviction: by the rules, or all of them.
fn gc_action(scope: &str) -> &'static str {
    if scope == "all" {
        "Clearing the stored responses"
    } else {
        "Evicting the stored responses"
    }
}

fn matches(c: &ChainRow, q: &str) -> bool {
    let hay = format!("{} {} {}", c.chain_id, c.model, c.status);
    filter_words(q).iter().all(|w| matches_word(&hay, w))
}

fn chain_href(id: &str, search: &str) -> String {
    format!(
        "/traffic/conversations/{}{}",
        seg(id),
        query_without(search, &["chain"])
    )
}

/// Conversations (`/traffic/conversations/:chain?`).
#[component]
pub fn TrafficConversations() -> impl IntoView {
    let toasts = use_toasts();
    let navigate = use_navigate();
    let params = use_params_map();
    let location = use_location();
    let reload = RwSignal::new(0u32);
    let bump = move || reload.update(|n| *n += 1);
    let index = LocalResource::new(move || {
        reload.get();
        crate::api::get::<ResponsesIndex>("/api/responses")
    });
    let load_error =
        Signal::derive(move || index.get().and_then(|r| r.err()).map(|e| e.to_string()));
    let retry = Callback::new(move |()| bump());
    let sel = Memo::new(move |_| {
        params
            .with(|p| p.get("chain"))
            .filter(|s| !s.trim().is_empty())
    });
    let has_sel = Memo::new(move |_| sel.with(Option::is_some));
    let query = use_query_signal("q");
    let go = StoredValue::new(move |to: String, replace: bool| {
        navigate(
            &to,
            leptos_router::NavigateOptions {
                replace,
                scroll: false,
                ..Default::default()
            },
        )
    });
    // The old link: `?chain=<id>` opens the chain at its path.
    let old = use_query_signal("chain");
    Effect::new(move |_| {
        let id = old.get();
        if !id.is_empty() {
            let to = chain_href(&id, &location.search.get_untracked());
            go.with_value(|g| g(to, true));
        }
    });

    let chains = Memo::new(move |_| {
        index
            .get()
            .and_then(|r| r.ok())
            .map(|i| i.chains)
            .unwrap_or_default()
    });
    let shown = Memo::new(move |_| {
        let q = query.get();
        chains.with(|c| {
            c.iter()
                .filter(|c| matches(c, &q))
                .cloned()
                .collect::<Vec<_>>()
        })
    });
    let count = Signal::derive(move || index.get().and_then(|r| r.ok()).map(|i| i.total_chains));
    let responses =
        Signal::derive(move || index.get().and_then(|r| r.ok()).map(|i| i.total_responses));

    let split = SplitState::new(CONF);
    let narrow = split.narrow;
    let save_key = provide_save_key();
    let open_row = Callback::new(move |(id, replace): (String, bool)| {
        if sel.get_untracked().as_deref() != Some(id.as_str()) {
            let to = chain_href(&id, &location.search.get_untracked());
            go.with_value(|g| g(to, replace));
        }
    });
    let order =
        Signal::derive(move || shown.with(|s| s.iter().map(|c| c.chain_id.clone()).collect()));
    let nav = ListNav::new(ListRefs::new(), order, sel, narrow, open_row, |id| {
        format!("/traffic/conversations/{id}")
    });
    let page = Nav::new();
    let back = Callback::new(move |()| {
        let q = query_without(&location.search.get_untracked(), &["chain"]);
        go.with_value(|g| g(format!("/traffic/conversations{q}"), false));
        request_animation_frame(move || nav.focus_list());
    });

    let clear_confirm = RwSignal::new(false);
    let clear_err = RwSignal::new(None::<String>);
    let clearing = RwSignal::new(false);
    let gc = move |scope: &'static str| {
        if scope == "all" {
            clearing.set(true);
        }
        spawn_local(async move {
            match crate::api::post::<MessageAck, _>(
                "/api/op/responses_gc",
                &json!({ "scope": scope }),
            )
            .await
            {
                Ok(done) => {
                    toasts.ok_for(gc_action(scope), done.message);
                    clear_confirm.try_set(false);
                    bump();
                }
                Err(e) if scope == "all" => {
                    clear_err.try_set(Some(err_line(gc_action(scope), e)));
                }
                Err(e) => toasts.err_for(gc_action(scope), e),
            }
            clearing.try_set(false);
        });
    };
    let menu = Signal::derive(move || {
        vec![
            MenuItem::new("Evict by rules now", move || gc("rules"))
                .title("Delete the chains the eviction rules would delete next"),
            MenuItem::new("Clear all…", move || clear_confirm.set(true))
                .title("Delete every stored response, ignoring the eviction rules"),
        ]
    });
    let sub = Signal::derive(move || match index.get() {
        None => "Loading…".to_string(),
        Some(Err(_)) => "not loaded".to_string(),
        Some(Ok(i)) => {
            let all = format!(
                "{}, {}",
                count_of(i.total_chains.max(0) as usize, "chains"),
                count_of(i.total_responses.max(0) as usize, "responses")
            );
            if query.with(|q| q.trim().is_empty()) {
                all
            } else {
                format!("{} shown · {all}", shown.with(Vec::len))
            }
        }
    });

    let list = ViewFn::from(move || {
        let actions = ViewFn::from(move || {
            view! { <RowMenu items=menu icon=Ico::More title="Stored responses"/> }
        });
        view! {
            <ListHead scrolled=nav.scrolled narrow=narrow title="Traffic" sub=sub actions=actions/>
            <TrafficSwitch conversations=true count=count/>
            <ListSearch
                nav=nav
                query=query
                placeholder="Search stored responses"
                title="Chain id, model or status"
            />
            {move || {
                index
                    .get()
                    .and_then(|r| r.ok())
                    .map(|idx| {
                        // The server lists the most recently active
                        // chains only; the total above counts all of
                        // them, so the gap is said.
                        let listed = idx.chains.len() as i64;
                        let mut lines = vec![idx.rules.clone()];
                        if listed < idx.total_chains || idx.capped {
                            lines.push(format!("Listing the {listed} most recently active."));
                        }
                        if !idx.store_enabled {
                            lines.push("Storing is off: new responses are not kept.".into());
                        }
                        view! { <div class="mlist-note">{lines.join(" · ")}</div> }
                    })
            }}
            <ListNotice error=load_error what="the stored response list" retry=retry/>
            <ListBox nav=nav label="Stored responses">
                <ListEmpty
                    loaded=Signal::derive(move || index.get().is_some_and(|r| r.is_ok()))
                    error=load_error
                    empty=Signal::derive(move || shown.with(Vec::is_empty))
                    query=query
                    things="stored responses"
                    action="/v1/responses chains appear here"
                    what="the stored response list"
                    retry=retry
                />
                <For
                    each=move || shown.get()
                    key=|c| {
                        (c.chain_id.clone(), c.last_at.clone(), c.status.clone(), c.awaiting_approval)
                    }
                    let:c
                >
                    {
                        let id = c.chain_id.clone();
                        let (lit, click) = (id.clone(), id.clone());
                        let (dot, word) = state_of(&c);
                        let meta = meta_of(&c);
                        let title = format!("{}\n{meta}", c.model);
                        view! {
                            <ListRow
                                key=format!("/traffic/conversations/{id}")
                                name=if c.model.is_empty() { id.clone() } else { c.model.clone() }
                                meta=meta
                                title=title
                                dot=Signal::derive(move || dot)
                                state=word
                                selected=Signal::derive(move || nav.lit(&lit))
                                on_click=Callback::new(move |()| nav.click(click.clone()))
                            />
                        }
                    }
                </For>
            </ListBox>
        }
    });

    let detail = ViewFn::from(move || {
        view! {
            <Show
                when=move || has_sel.get()
                fallback=move || {
                    view! {
                        <ConvStatus
                            narrow=narrow
                            back=back
                            index=Signal::derive(move || index.get().and_then(|r| r.ok()))
                        />
                    }
                }
            >
                <ChainView
                    id=Signal::derive(move || sel.get().unwrap_or_default())
                    row=Signal::derive(move || {
                        let id = sel.get().unwrap_or_default();
                        chains.with(|c| c.iter().find(|c| c.chain_id == id).cloned())
                    })
                    narrow=narrow
                    back=back
                    nav=nav
                    page=page
                    on_deleted=Callback::new(move |()| bump())
                />
            </Show>
        }
    });

    view! {
        <NavSplit
            split=split
            has_sel=has_sel
            save_key=save_key
            search=nav.search
            search_off=Signal::derive(move || narrow.get() && has_sel.get())
            list=list
            detail=detail
        />
        <ConfirmDelete
            open=clear_confirm
            kind="stored responses"
            verb="Clear"
            keep="Keep them"
            question=Signal::derive(move || {
                let n = count.get().unwrap_or(0).max(0) as usize;
                format!(
                    "Clear every stored response chain ({} with {}), ignoring the eviction rules? A client can no longer continue any of them.",
                    count_of(n, "chains"),
                    count_of(responses.get().unwrap_or(0).max(0) as usize, "responses"),
                )
            })
            busy=clearing
            error=clear_err
            on_confirm=Callback::new(move |()| gc("all"))
        />
    }
}

/// Nothing opened: what stored responses are, and what is kept of them.
#[component]
fn ConvStatus(
    narrow: Memo<bool>,
    back: Callback<()>,
    index: Signal<Option<ResponsesIndex>>,
) -> impl IntoView {
    let scrolled = RwSignal::new(false);
    let navigate = use_navigate();
    let to_rules = Callback::new(move |()| {
        navigate(
            &crate::pages::settings_href("responses_retention_hours"),
            Default::default(),
        )
    });
    view! {
        <DetailHead
            narrow=narrow
            back=back
            back_label="Back to the stored responses"
            title=Signal::derive(|| "Stored responses".to_string())
            scrolled=scrolled
        />
        <div
            class="detail-scroll mdetail-scroll"
            tabindex="-1"
            on:scroll=move |ev| track_scroll(&ev, scrolled)
        >
            <div class="detail-flow conv-status">
                <div class="detail-hero">
                    <div class="glyph">
                        <Icon ico=Ico::Chat/>
                    </div>
                    <div class="hero-text">
                        <h2>"Stored responses"</h2>
                        <div class="sub">"Response chains stored for previous_response_id"</div>
                        <div class="sub">
                            "A client keeps them on the gateway through /v1/responses (store: true). "
                            "Pick one to read its turns; a whole chain is what is deleted, never one turn."
                        </div>
                    </div>
                </div>
                <PrefGroup title="Kept">
                    <ActionRow
                        title="Eviction rules"
                        sub=move || {
                            index
                                .get()
                                .map(|i| crate::labels::capitalise(&i.rules))
                                .unwrap_or_default()
                        }
                        chevron=true
                        on_click=to_rules
                    />
                    {move || {
                        index
                            .get()
                            .map(|i| {
                                view! {
                                    <InfoRow
                                        title="Chains"
                                        value=grouped(i.total_chains.max(0) as u64)
                                    />
                                    <InfoRow
                                        title="Responses"
                                        value=grouped(i.total_responses.max(0) as u64)
                                    />
                                }
                            })
                    }}
                </PrefGroup>
            </div>
        </div>
    }
}

#[component]
fn ChainView(
    id: Signal<String>,
    row: Signal<Option<ChainRow>>,
    narrow: Memo<bool>,
    back: Callback<()>,
    /// The list, for the row the selection moves on to after a delete.
    nav: ListNav<String>,
    page: Nav,
    /// The chain went: the list reads again.
    on_deleted: Callback<()>,
) -> impl IntoView {
    let toasts = use_toasts();
    let location = use_location();
    // The answer carries the id it was asked for: one for a chain no longer
    // opened is not shown. Read again when the gateway is back after an
    // outage.
    let reconnect = crate::live::use_reconnect();
    let detail = LocalResource::new(move || {
        reconnect.track();
        let chain_id = id.get();
        async move {
            let res = crate::api::get::<ChainDetail>(format!(
                "/api/responses/chain?id={}",
                seg(&chain_id)
            ))
            .await
            .map_err(|e| e.to_string());
            (chain_id, res)
        }
    });
    let current = Memo::new(move |_| {
        let want = id.get();
        detail.get().filter(|(i, _)| *i == want).map(|(_, r)| r)
    });
    let confirm = RwSignal::new(false);
    let deleting = RwSignal::new(false);
    let delete_err = RwSignal::new(None::<String>);
    let delete = move || {
        let chain_id = id.get_untracked();
        // The row the selection moves on to, planned from the list as drawn.
        let after = nav.before_delete(&chain_id);
        deleting.set(true);
        spawn_local(async move {
            let res = crate::api::post::<MessageAck, _>(
                "/api/op/response_chain_delete",
                &json!({ "chain_id": chain_id }),
            )
            .await;
            deleting.try_set(false);
            let gone = res.is_ok();
            match res {
                Ok(_) => {
                    toasts.ok_for(
                        "Deleting the stored response chain",
                        "Stored response chain deleted",
                    );
                    confirm.try_set(false);
                    on_deleted.run(());
                }
                Err(e) => {
                    delete_err.try_set(Some(err_line("Deleting the stored response chain", e)));
                }
            }
            let search = location.search.get_untracked();
            after.finish(page, gone, |next| match next {
                Some(n) => chain_href(n, &search),
                None => format!(
                    "/traffic/conversations{}",
                    query_without(&search, &["chain"])
                ),
            });
        });
    };
    let more = Signal::derive(move || {
        vec![
            MenuItem::new("Delete stored response chain…", move || confirm.set(true))
                .destructive()
                .title("Delete this chain and all its responses"),
        ]
    });
    let scrolled = RwSignal::new(false);
    let title = Signal::derive(move || {
        row.get()
            .map(|r| r.model)
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| id.get())
    });
    view! {
        <DetailHead
            narrow=narrow
            back=back
            back_label="Back to the stored responses"
            title=title
            scrolled=scrolled
            more=more
        />
        <div
            class="detail-scroll mdetail-scroll"
            tabindex="-1"
            on:scroll=move |ev| track_scroll(&ev, scrolled)
        >
            <div class="detail-flow conv-detail">
                <div class="detail-hero">
                    <div class="glyph">
                        <Icon ico=Ico::Chat/>
                    </div>
                    <div class="hero-text">
                        <h2>{move || title.get()}</h2>
                        <div class="sub mono-sub">{move || id.get()}</div>
                        {move || {
                            row.get()
                                .map(|c| {
                                    let (dot, word) = state_of(&c);
                                    view! {
                                        <div class="chips">
                                            <StateChip dot=dot word=word/>
                                            <span class="chip">
                                                {count_of(c.responses.max(0) as usize, "turns")}
                                            </span>
                                        </div>
                                    }
                                })
                        }}
                    </div>
                </div>
                {move || {
                    row.get()
                        .map(|c| {
                            view! {
                                <PrefGroup title="Chain">
                                    <InfoRow title="Model" value=c.model.clone() mono=true/>
                                    <InfoRow title="Turns" value=c.responses.to_string()/>
                                    <InfoRow
                                        title="Tokens"
                                        value=format!(
                                            "{} in → {} out",
                                            grouped(c.input_tokens.max(0) as u64),
                                            grouped(c.output_tokens.max(0) as u64),
                                        )
                                    />
                                    <InfoRow title="Size" value=c.size.clone()/>
                                    <InfoRow title="Started" value=log_time(&c.first_at).when/>
                                    <InfoRow title="Last activity" value=log_time(&c.last_at).when/>
                                    <InfoRow title="Last response" value=c.head_id.clone() mono=true/>
                                </PrefGroup>
                            }
                        })
                }}
                {move || match current.get() {
                    None => {
                        view! { <Loading what="the response chain" retry=Callback::new(move |()| detail.refetch())/> }
                            .into_any()
                    }
                    Some(Err(e)) => {
                        view! {
                            <LoadError
                                what="the response chain"
                                error=Signal::derive(move || Some(e.clone()))
                                retry=Callback::new(move |()| detail.refetch())
                            />
                        }
                            .into_any()
                    }
                    Some(Ok(d)) => {
                        d.responses
                            .into_iter()
                            .enumerate()
                            .map(|(i, r)| view! { <TurnGroup n=i + 1 r=r/> })
                            .collect_view()
                            .into_any()
                    }
                }}
            </div>
        </div>
        // Named by its id (a model has many chains), with the model and its
        // last activity in what goes with it.
        <ConfirmDelete
            open=confirm
            kind="stored response chain"
            name=Signal::derive(move || id.get())
            consequence=Signal::derive(move || {
                row.get()
                    .map(|c| {
                        let n = count_of(c.responses.max(0) as usize, "responses");
                        let model = if c.model.is_empty() { String::new() } else { format!(" with {}", c.model) };
                        format!(
                            "The chain and its {n}{model} go; the last was {}. A client can no longer continue it.",
                            log_time(&c.last_at).when,
                        )
                    })
                    .unwrap_or_else(|| "The chain and all its responses go. A client can no longer continue it.".into())
            })
            busy=deleting
            error=delete_err
            on_confirm=Callback::new(move |()| delete())
        />
    }
}

/// One response of the chain as a boxed group: its status on the heading's
/// line, its outline under it, its tokens, its text, what it waits for, and
/// its JSON folded.
#[component]
fn TurnGroup(n: usize, r: ResponseItem) -> impl IntoView {
    let status = r.status.clone();
    let tokens = format!(
        "{} → {} tok · {}",
        r.input_tokens.unwrap_or(0),
        r.output_tokens.unwrap_or(0),
        log_time(&r.created_at).when,
    );
    let suffix = ViewFn::from(move || {
        let status = status.clone();
        view! { <StateChip dot=status_dot(&status) word=status_word(&status)/> }
    });
    view! {
        <PrefGroup title=format!("Turn {n}") desc=r.outline.clone() suffix=suffix>
            <InfoRow title="Response" value=r.id.clone() mono=true/>
            <InfoRow title="Tokens" value=tokens/>
            {(!r.pending.is_empty())
                .then(|| {
                    view! {
                        <div class="prow notice-row warn">
                            {format!("Awaiting approval: {}", r.pending.join(", "))}
                        </div>
                    }
                })}
            {(!r.text.is_empty())
                .then(|| {
                    view! {
                        <StackRow class="conv-text">
                            <div class="chain-text">{r.text.clone()}</div>
                        </StackRow>
                    }
                })}
            <StackRow class="conv-json">
                <details class="chain-json">
                    <summary>"Full response JSON"</summary>
                    <pre class="code-block">{r.body.clone()}</pre>
                </details>
            </StackRow>
        </PrefGroup>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chain(status: &str, awaiting: bool) -> ChainRow {
        ChainRow {
            status: status.into(),
            awaiting_approval: awaiting,
            ..Default::default()
        }
    }

    #[test]
    fn list_and_hero_read_one_state() {
        let cases = [
            (chain("completed", false), Dot::Stopped, "chip"),
            (chain("in_progress", false), Dot::Busy, "chip info"),
            (chain("failed", false), Dot::Error, "chip err"),
            (chain("cancelled", false), Dot::Off, "chip off"),
            (chain("in_progress", true), Dot::Warn, "chip warn"),
        ];
        for (c, dot, chip) in cases {
            let (d, _) = state_of(&c);
            assert_eq!(d, dot);
            assert_eq!(d.chip_class(), chip);
        }
        assert_eq!(state_of(&chain("in_progress", true)).1, "Awaiting approval");
        assert_eq!(state_of(&chain("in_progress", false)).1, "In progress");
        assert_eq!(state_of(&chain("completed", false)).1, "Completed");
    }
}
