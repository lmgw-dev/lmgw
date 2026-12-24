//! One upstream's detail: the header with Test and a menu (Enable or
//! Disable, its catalog, its prices, Delete), the hero, what lmgw remembers
//! of it (out of quota, a llama.cpp server's facts), and the form as
//! preference groups — connection, authentication, limits, catalog,
//! pricing. Changed fields carry the accent dot, the save toast counts them,
//! Ctrl+S saves, and leaving it with changes asks first. `/upstreams/new`
//! is the same form, blank; its save moves to the row it made.

use leptos::prelude::*;
use leptos::task::spawn_local;
use lmgw_api_types::RowSaved;

use super::form::{blank, UpForm};
use super::groups::{catalog_href, prices_href, Groups, NewGroups};
use super::hero::Hero;
use super::llama_facts::LlamaGroup;
use super::quota::QuotaGroup;
use super::tiles::Picks;
use super::{Page, Sel, LLAMA_CPP};
use crate::widgets::nav_split::{track_scroll, DetailHead, SaveKey};
use crate::widgets::{ActionRow, Busy, LoadError, Loading, MenuItem, PrefGroup, SaveToast};

#[component]
pub(super) fn UpDetail(
    page: Page,
    /// The saved row; `None` makes a new one.
    id: Option<i64>,
    narrow: Memo<bool>,
    back: Callback<()>,
) -> impl IntoView {
    let toasts = page.toasts;
    let location = leptos_router::hooks::use_location();
    let row = Memo::new(move |_| id.and_then(|id| page.by_id(id)));
    // What a create made: later saves update it, and the page moves to it.
    let created = RwSignal::new(None::<i64>);
    // The names the other upstreams have: a name is the gateway's key.
    let taken = Signal::derive(move || {
        let own = id.or(created.get());
        page.list.with(|l| {
            l.iter()
                .flatten()
                .filter(|u| Some(u.id) != own)
                .map(|u| u.name.clone())
                .collect::<Vec<_>>()
        })
    });
    let form = UpForm::new(&row.get_untracked().unwrap_or_else(blank), taken);
    // A new upstream starts from a provider tile.
    let prefixes = Signal::derive(move || {
        let own = id.or(created.get());
        page.list.with(|l| {
            l.iter()
                .flatten()
                .filter(|u| Some(u.id) != own && !u.expose_prefix.trim().is_empty())
                .map(|u| u.expose_prefix.clone())
                .collect::<Vec<_>>()
        })
    });
    let picks = id.is_none().then(|| {
        let read = Signal::derive(move || page.list.with(Option::is_some));
        Picks::new(form, taken, prefixes, read)
    });
    // A deep link reads the list first: the form shows once it has the row.
    let loaded = Memo::new(move |_| id.is_none() || row.with(Option::is_some));
    // A deep link whose list read failed: the list's error stands in the
    // detail, not a form.
    let failed = Memo::new(move |_| {
        id.is_some() && row.with(Option::is_none) && page.error.with(Option::is_some)
    });
    // The row as the gateway has it now: unchanged values follow it.
    Effect::new(move |_| {
        if let Some(u) = row.get() {
            form.merge(&u);
        }
    });
    let dirty_count = form.dirty_count();
    let invalid = form.invalid();
    let here = id.map_or(Sel::New, Sel::Row);
    // A new draft that holds only its tile's fill has nothing typed to lose.
    let only_fill = picks.map(|p| p.only_fill());
    page.nav.guard().watch_in(
        "this upstream",
        Signal::derive(move || dirty_count.get() > 0 && !only_fill.is_some_and(|f| f.get())),
        Signal::stored(here.path()),
    );

    let saving = RwSignal::new(false);
    let save_error = RwSignal::new(None::<String>);
    // The field a refusal names: the pill's message goes to it.
    let save_field = RwSignal::new(None::<String>);
    let on_save = Callback::new(move |()| {
        if saving.get_untracked() || invalid.get_untracked() > 0 || dirty_count.get_untracked() == 0
        {
            return;
        }
        // A Base URL that does not read is said at the field, not sent.
        if form.url_refused() {
            crate::widgets::focus_selector_later(".mdetail-pane [data-field=\"base_url\"] input");
            return;
        }
        let target = id.or(created.get_untracked()).unwrap_or(0);
        let sent = form.snapshot();
        let body = match form.body(target) {
            Ok(b) => b,
            Err(e) => {
                save_error.set(Some(e));
                return;
            }
        };
        saving.set(true);
        save_error.set(None);
        save_field.set(None);
        spawn_local(async move {
            let res = crate::api::post::<RowSaved, _>("/api/op/upstream_set_full", &body).await;
            let _ = saving.try_set(false);
            match res {
                Ok(saved) => {
                    toasts.ok_for("Saving the upstream", saved.message);
                    // The same note Test shows, as a warning of its own.
                    if let Some(note) = saved.note {
                        toasts.warn(note);
                    }
                    // A new prefix rewrites the fallbacks naming its models.
                    for note in saved.fallback_notes {
                        toasts.warn(note);
                    }
                    page.refresh_catalog.try_run(());
                    // The URL or the key may be another now: its catalog is
                    // asked again.
                    // (a disabled one is not asked)
                    if sent[11] == "true" {
                        page.count(saved.id, None);
                    }
                    page.load();
                    if form.dirty.try_get_untracked().is_none() {
                        return;
                    }
                    form.rebase(sent);
                    if target == 0 {
                        created.set(Some(saved.id));
                    }
                }
                Err(e) => {
                    let _ = save_field.try_set(e.field().map(str::to_string));
                    let _ = save_error.try_set(Some(e.to_string()));
                }
            }
        });
    });
    // A create moves to its row once the list has it, while the form is
    // clean (edits typed after the create stay here; their save updates it).
    Effect::new(move |_| {
        let Some(new_id) = created.get() else { return };
        let there = page
            .list
            .with(|l| l.as_ref().is_some_and(|l| l.iter().any(|u| u.id == new_id)));
        if there && dirty_count.get() == 0 {
            let q = super::list_query(&location.search.get_untracked());
            page.nav
                .go_unasked(&format!("{}{q}", Sel::Row(new_id).path()), true);
            crate::pages::collection::focus_first_field_after_move();
        }
    });
    let on_discard = Callback::new(move |()| {
        form.discard();
        save_error.set(None);
        save_field.set(None);
        if id.is_none() && created.get_untracked().is_none() {
            // A new draft starts over: from the tiles, its required rows
            // drawn afresh, not marked until they are left again.
            if let Some(p) = picks {
                p.reset();
            }
            page.new_form.update(|n| *n = n.wrapping_add(1));
            crate::pages::collection::focus_first_field_after_move();
        }
    });
    SaveKey::install(on_save);

    let testing = RwSignal::new(false);
    let saved_name = Signal::derive(move || row.get().map(|u| u.name).unwrap_or_default());
    let more = Signal::derive(move || {
        let Some(u) = row.get() else {
            return Vec::new();
        };
        let id = u.id;
        let mut v = vec![
            MenuItem::new(if u.enabled { "Disable" } else { "Enable" }, move || {
                page.set(if u.enabled { "disable" } else { "enable" }, id)
            })
            .title(if u.enabled {
                "Stop routing to it; its aliases and catalog are not offered until it is enabled again"
            } else {
                "Route to it again"
            }),
        ];
        if u.expose_all {
            let href = catalog_href(&u.name);
            v.push(
                MenuItem::new("Open its catalog", move || {
                    page.nav.go(&href, false);
                })
                .title("Every model it exposes, in Models → Upstream catalogs"),
            );
        }
        let prices = prices_href(&u.name);
        v.push(MenuItem::new("Prices", move || {
            page.nav.go(&prices, false);
        }));
        let whole = StoredValue::new(u);
        v.push(
            MenuItem::new("Delete…", move || {
                page.deleting.set(Some(whole.get_value()))
            })
            .destructive()
            .title("Remove it and its aliases"),
        );
        v
    });

    // "New upstream" only on /upstreams/new: a deep link names its id while
    // the list is read (the loading line under it says so), and after a
    // failed read.
    let title = Signal::derive(move || match (row.get(), id) {
        (Some(u), _) => u.name,
        (None, Some(id)) => format!("Upstream {id}"),
        (None, None) => Some(form.name.get())
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| "New upstream".into()),
    });
    let sub = Signal::derive(move || {
        if id.is_some() && row.with(Option::is_none) {
            return String::new();
        }
        let url = row
            .get()
            .map(|u| u.base_url)
            .unwrap_or_else(|| form.base_url.get());
        if url.trim().is_empty() {
            "No base URL yet".to_string()
        } else {
            url
        }
    });
    let test = Callback::new(move |()| {
        if let Some(id) = id {
            page.test(id, saved_name.get_untracked(), testing);
        }
    });
    let scrolled = RwSignal::new(false);

    view! {
        <DetailHead
            narrow=narrow
            back=back
            title=title
            scrolled=scrolled
            // Once there is something in it (not while the row is read,
            // nor on a new one).
            more=more
            actions=move || {
                // Shown once the row is read.
                id.map(|_| {
                    view! {
                        <Show when=move || row.with(Option::is_some)>
                        <button
                            type="button"
                            class="btn"
                            aria-disabled=Busy::new(testing).aria_disabled()
                            aria-busy=Busy::new(testing).aria_busy()
                            title=move || {
                                if dirty_count.get() > 0 {
                                    "Ask it for its model list with the saved settings (save first to test the edits): checks the URL, the key and the protocol"
                                } else {
                                    "Ask it for its model list: checks the URL, the key and the protocol"
                                }
                            }
                            on:click=Busy::new(testing).press(move |_| test.run(()))
                        >
                            {move || if testing.get() { "Testing…" } else { "Test" }}
                        </button>
                        </Show>
                    }
                })
            }
        />
        <div
            class="detail-scroll mdetail-scroll"
            tabindex="-1"
            on:scroll=move |ev| track_scroll(&ev, scrolled)
        >
            <div class="detail-flow">
                <Hero page=page name=title sub=sub row=row testing=testing test=test/>
                <LoadError
                    what="the upstream list"
                    error=Signal::derive(move || failed.get().then(|| page.error.get()).flatten())
                    retry=Callback::new(move |()| page.retry())
                    class="up-load"
                />
                <Show
                    when=move || loaded.get()
                    fallback=move || {
                        view! {
                            <Show when=move || !failed.get()>
                                <Loading what="the upstream list" retry=Callback::new(move |()| page.retry())/>
                            </Show>
                        }
                    }
                >
                    // Remembered out of quota (openai egress design §14.6).
                    {move || {
                        row.get()
                            .and_then(|u| u.quota.map(|q| (u.id, q)))
                            .map(|(id, q)| {
                                view! {
                                    <QuotaGroup
                                        id=id
                                        quota=q
                                        toasts=toasts
                                        cleared=Callback::new(move |()| page.load())
                                    />
                                }
                            })
                    }}
                    // A llama.cpp row's server, per model.
                    <Show when=move || row.with(|r| r.as_ref().is_some_and(|u| u.protocol == LLAMA_CPP))>
                        <LlamaGroup facts=Signal::derive(move || {
                            row.get().map(|u| u.llama_facts).unwrap_or_default()
                        })/>
                    </Show>
                    {match picks {
                        Some(picks) => view! { <NewGroups page=page form=form row=row picks=picks/> }.into_any(),
                        None => view! { <Groups page=page form=form row=row/> }.into_any(),
                    }}
                    {id.map(|_| {
                        view! {
                            <PrefGroup>
                                <ActionRow
                                    title="Delete upstream…"
                                    sub="Removes it and the aliases that use it"
                                    danger=true
                                    on_click=Callback::new(move |()| {
                                        if let Some(u) = row.get_untracked() {
                                            page.deleting.set(Some(u));
                                        }
                                    })
                                />
                            </PrefGroup>
                        }
                    })}
                </Show>
            </div>
        </div>
        <SaveToast
            dirty_count=dirty_count
            invalid=invalid
            saving=saving
            error=save_error
            error_field=Signal::derive(move || save_field.get())
            on_save=on_save
            on_discard=on_discard
            save_label=move || if id.is_none() && created.get().is_none() { "Add upstream" } else { "Save" }
            reason={
                let missing = form.missing();
                Signal::derive(move || match picks {
                    Some(p) if p.picked.with(Option::is_none) => "Pick a provider".to_string(),
                    _ => missing.get(),
                })
            }
        />
    }
}
