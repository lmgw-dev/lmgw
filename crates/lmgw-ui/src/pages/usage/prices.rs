use std::collections::HashMap;

use leptos::prelude::*;
use leptos::task::spawn_local;
use lmgw_api_types::{
    IdAck, KeysResponse, PriceRowView, PriceSaved, PriceSyncSummary, PriceTier, PriceUnit,
    PricesResponse, UpstreamsResponse,
};
use serde_json::json;

use crate::fmt::{count_of, grouped};
use crate::widgets::{
    err_line, focus_selector_later, reveal_required_all, use_toasts, Busy, ComboRow, ConfirmButton,
    EntryRow, Explain, Facet, FacetSet, FilterBar, GroupRow, Ico, Icon, InfoRow, Loading, Modal,
    ModalFooter, PageFrame, PageMode, PrefGroup,
};

use super::price_hosted::{HostedFeeLine, HostedFeeRow};
use super::price_tiers::{TierGapLine, TierGapRow};
use super::price_units;
use super::*;

/// Prices (`/usage/prices`): the price sheets decide how much of the spend on
/// Charts is knowable at all, so the unpriced models sit with them — pinned
/// first, each with its Price action.
///
/// One fill table: a band per upstream (by name, with its count and the
/// kind its rows share), every row in the one scroller. Each row is one
/// unit of one scope (billable-units design §8.1) and says which: a scope
/// priced in tokens and per request is two rows whose parts add up.
#[component]
pub fn UsagePrices() -> impl IntoView {
    let toasts = use_toasts();
    let refresh = RwSignal::new(0u32);
    reread_on_reconnect(refresh);
    let prices = src(LocalResource::new(move || {
        refresh.track();
        crate::api::get::<PricesResponse>("/api/usage/prices")
    }));
    // The Keys tab's count, once.
    let keys = src(LocalResource::new(|| {
        crate::api::get::<KeysResponse>("/api/usage/keys")
    }));
    // An upstream-model sheet is keyed `<upstream id>:<model>`; the band
    // says the upstream's name.
    let upstreams = LocalResource::new(|| crate::api::get::<UpstreamsResponse>("/api/upstreams"));
    let names = Memo::new(move |_| {
        upstreams
            .get()
            .and_then(|r| r.ok())
            .map(|r| {
                r.upstreams
                    .iter()
                    .map(|u| (u.id.to_string(), u.name.clone()))
                    .collect::<HashMap<String, String>>()
            })
            .unwrap_or_default()
    });

    let query = crate::url_state::use_query_signal("q");
    let source = crate::url_state::use_query_signal("source");
    let sort = crate::url_state::use_query_signal("sort");

    // The editor.
    let open = RwSignal::new(false);
    let scope_kind = RwSignal::new("alias".to_string());
    let scope_key = RwSignal::new(String::new());
    let p_in = RwSignal::new(String::new());
    let p_out = RwSignal::new(String::new());
    let p_cr = RwSignal::new(String::new());
    let p_cw = RwSignal::new(String::new());
    // A unit other than tokens has one rate (§8.1).
    let p_price = RwSignal::new(String::new());
    let unit = RwSignal::new(PriceUnit::PerMtok.as_str().to_string());
    // The OpenAI service tier the row is for (openai egress design §5.7).
    let tier = RwSignal::new(PriceTier::Standard.as_str().to_string());
    // A new row's unit follows its model's task until the owner picks one.
    let unit_picked = RwSignal::new(false);
    let edit_id = RwSignal::new(0i64);
    let catalog = crate::catalog::use_model_catalog();
    // The unit a new row for `key` starts in: its model's task, where the
    // gateway's catalog states one. An upstream-model key names the model
    // after its upstream id, and the catalog by its public name.
    let task_unit = move |key: &str| -> String {
        let key = key.trim();
        let model = key.split_once(':').map_or(key, |(_, m)| m);
        let task = catalog.entries.with_untracked(|es| {
            es.iter()
                .find(|e| {
                    e.id.eq_ignore_ascii_case(key)
                        || e.id.eq_ignore_ascii_case(model)
                        || e.id
                            .to_lowercase()
                            .ends_with(&format!("/{}", model.to_lowercase()))
                })
                .and_then(|e| e.task.clone())
        });
        price_units::default_unit(task.as_deref())
            .as_str()
            .to_string()
    };
    // The editor shows prices as typed numbers: `fmt::price`, never the
    // float noise the sheet stores (0.7999999999999999).
    let num = |v: Option<f64>| v.map(crate::fmt::price).unwrap_or_default();
    let load = move |r: Option<PriceRowView>, key: String| {
        match r {
            Some(r) => {
                edit_id.set(r.id);
                scope_kind.set(r.scope_kind);
                scope_key.set(r.scope_key);
                p_in.set(num(r.price_in));
                p_out.set(num(r.price_out));
                p_cr.set(num(r.price_cache_read));
                p_cw.set(num(r.price_cache_write));
                p_price.set(num(r.price));
                unit.set(r.unit);
                tier.set(r.service_tier);
                unit_picked.set(true);
            }
            None => {
                edit_id.set(0);
                scope_kind.set("alias".into());
                tier.set(PriceTier::Standard.as_str().into());
                unit.set(task_unit(&key));
                unit_picked.set(false);
                scope_key.set(key);
                p_in.set(String::new());
                p_out.set(String::new());
                p_cr.set(String::new());
                p_cw.set(String::new());
                p_price.set(String::new());
            }
        }
        catalog.refresh_if_older(crate::catalog::FRESH_SECS);
        open.set(true);
    };
    let edit = Callback::new(move |id: i64| {
        let row = prices.data.with_untracked(|d| {
            d.as_ref()
                .and_then(|p| p.prices.iter().find(|r| r.id == id).cloned())
        });
        if let Some(r) = row {
            load(Some(r), String::new());
        }
    });
    let price_it = Callback::new(move |name: String| load(None, name));
    // A new row's unit follows the model it names until the owner picks one.
    Effect::new(move |prev: Option<String>| {
        let key = scope_key.get();
        if prev.as_ref().is_some_and(|p| *p != key)
            && edit_id.get_untracked() == 0
            && !unit_picked.get_untracked()
        {
            unit.set(task_unit(&key));
        }
        key
    });
    // A model that answered at a tier with no row: a new row on the scope
    // the gateway named, at that tier, in tokens.
    // The unit is the first the gateway named as missing at that tier.
    let price_tier = Callback::new(move |(kind, key, t, u): (String, String, String, String)| {
        load(None, key);
        scope_kind.set(kind);
        tier.set(t);
        unit.set(u);
        unit_picked.set(true);
    });
    let delete = Callback::new(move |id: i64| {
        spawn_local(async move {
            match crate::api::post::<IdAck, _>("/api/op/price_delete", &json!({ "id": id })).await {
                Ok(_) => {
                    toasts.ok_for("Removing the price", "Price removed");
                    refresh.update(|v| *v = v.wrapping_add(1));
                }
                Err(e) => toasts.err_for("Removing the price", e),
            }
        });
    });
    // Catalog sync (usage-analytics §2.2). The only way to populate the price
    // table without typing every row by hand, and until now it existed solely
    // as an MCP tool — nothing in the dashboard could reach it, so a fresh
    // install's spend total stayed at zero with no way to find out why.
    let syncing = RwSignal::new(false);
    // Sync keeps the focus while it runs.
    let sync_busy = Busy::new(syncing);
    let sync = move || {
        if syncing.get_untracked() {
            return;
        }
        syncing.set(true);
        spawn_local(async move {
            match crate::api::post::<PriceSyncSummary, _>("/api/op/prices_sync", &json!({})).await {
                Ok(summary) => {
                    let msg = sync_message(&summary);
                    toasts.ok_for("Syncing prices", msg);
                    syncing.set(false);
                    refresh.update(|v| *v = v.wrapping_add(1));
                }
                Err(e) => {
                    toasts.err_for("Syncing prices", e);
                    syncing.set(false);
                }
            }
        });
    };
    // A new row, once the sheet read after its Save holds it: scrolled into
    // view and marked once, the filter as it was (a row the filter or a
    // folded band hides stays hidden).
    let show_saved = RwSignal::new(None::<PriceSaved>);
    Effect::new(move |_| {
        let id = prices.data.with(|d| {
            let (Some(p), Some(w)) = (d.as_ref(), show_saved.get_untracked()) else {
                return None;
            };
            p.prices
                .iter()
                .find(|r| {
                    r.scope_kind == w.scope_kind
                        && r.scope_key == w.scope_key
                        && r.unit == w.unit
                        && r.service_tier == w.service_tier
                        && r.source == w.source
                })
                .map(|r| r.id)
        });
        if let Some(id) = id {
            show_saved.set(None);
            request_animation_frame(move || mark_row(id));
        }
    });
    // The editor's own failures show in it, not under its backdrop.
    let save_err = RwSignal::new(None::<String>);
    // The request field a refusal names: the dialog points at its row.
    let save_err_field = RwSignal::new(None::<String>);
    // A box that says its own error already is where the focus goes; the
    // dialog's own line is for what the gateway answers.
    let show_invalid = || focus_selector_later(".price-form [aria-invalid=\"true\"]");
    let save = move |_| {
        if reveal_required_all() > 0 {
            return;
        }
        let Some(u) = price_units::parse(&unit.get_untracked()) else {
            save_err.set(Some(format!(
                "Unit \u{201c}{}\u{201d} is not one this dashboard can write",
                unit.get_untracked()
            )));
            return;
        };
        let Some(t) = PriceTier::parse(&tier.get_untracked()) else {
            save_err.set(Some(format!(
                "Service tier \u{201c}{}\u{201d} is not one this dashboard can write",
                tier.get_untracked()
            )));
            return;
        };
        // Empty clears that price; anything else has to be one. Text that is
        // not a number used to go out as null — clearing the price — and
        // toast "Price saved". Only the boxes the unit shows are read.
        let mut tokens = [None; 4];
        let mut price = None;
        if u.is_tokens() {
            let parsed = [
                ("input", p_in),
                ("output", p_out),
                ("cache read", p_cr),
                ("cache write", p_cw),
            ]
            .map(|(label, sig)| price_field(label, &sig.get_untracked()));
            if parsed.iter().any(Result::is_err) {
                show_invalid();
                return;
            }
            tokens = parsed.map(Result::unwrap_or_default);
        } else {
            match price_field(u.label(), &p_price.get_untracked()) {
                Ok(v) => price = v,
                Err(_) => {
                    show_invalid();
                    return;
                }
            }
        }
        let body = price_units::price_body(
            edit_id.get_untracked(),
            &scope_kind.get_untracked(),
            &scope_key.get_untracked(),
            u,
            t,
            tokens,
            price,
        );
        let new_row = edit_id.get_untracked() == 0;
        spawn_local(async move {
            match crate::api::post::<PriceSaved, _>("/api/op/price_set", &body).await {
                Ok(saved) => {
                    toasts.ok_for("Saving the price", "Price saved");
                    open.set(false);
                    if new_row {
                        show_saved.set(Some(saved));
                    }
                    refresh.update(|v| *v = v.wrapping_add(1));
                }
                Err(e) => {
                    save_err_field.set(e.field().map(str::to_string));
                    save_err.set(Some(err_line("Saving the price", e)));
                }
            }
        });
    };

    let cur = Memo::new(move |_| {
        prices
            .data
            .with(|p| p.as_ref().map(|p| p.currency.clone()).unwrap_or_default())
    });
    let sheet = Memo::new(move |_| {
        let Some(p) = prices.data.get() else {
            return PriceSheet::default();
        };
        PriceSheet::build(&p, &names.get(), &query.get(), &source.get(), &sort.get())
    });
    let facets = FacetSet {
        items: Signal::derive(move || {
            sheet.with(|s| {
                s.sources
                    .iter()
                    .map(|(id, n)| Facet {
                        id: id.clone(),
                        label: crate::labels::capitalise(id),
                        count: *n,
                    })
                    .collect()
            })
        }),
        active: source,
    };
    let sort_th = move |label: &'static str, key: &'static str, class: &'static str| {
        let state = move || {
            let s = sort.get();
            let (k, desc) = match s.strip_prefix('-') {
                Some(k) => (k.to_string(), true),
                None => (s.clone(), false),
            };
            let k = if k.is_empty() { "model".to_string() } else { k };
            (k == key).then_some(desc)
        };
        view! {
            <th
                class=class
                aria-sort=move || match state() {
                    Some(true) => "descending",
                    Some(false) => "ascending",
                    None => "none",
                }
            >
                <button
                    type="button"
                    class="th-sort"
                    title="Sort by this column; again to reverse"
                    on:click=move |_| {
                        let next = match state() {
                            // The default (model A→Z) is the absent parameter.
                            Some(false) => format!("-{key}"),
                            Some(true) if key != "model" => key.to_string(),
                            Some(true) => String::new(),
                            None if key == "model" => String::new(),
                            None => key.to_string(),
                        };
                        sort.set(next);
                    }
                >
                    {label}
                    <span class="th-arrow" aria-hidden="true">
                        {move || match state() {
                            Some(true) => "▼",
                            Some(false) => "▲",
                            None => "",
                        }}
                    </span>
                </button>
            </th>
        }
    };

    let render_group = move |g: PriceGroup| {
        let open = crate::prefs::persisted_bool(&format!("open.usage.prices.{}", g.id), true);
        let narrowed = Signal::derive(move || !query.with(String::is_empty));
        let rows = StoredValue::new(g.rows);
        let unpriced = StoredValue::new(g.unpriced);
        let gaps = StoredValue::new(g.tier_gaps);
        let hosted = StoredValue::new(g.hosted_fees);
        let meta = g.meta;
        view! {
            <GroupRow
                colspan=PRICE_COLS
                label=g.label
                count=Signal::stored(g.count)
                open=open
                meta=move || view! { <span title=meta.clone()>{meta.clone()}</span> }
            />
            <Show when=move || open.get() || narrowed.get()>
                <For each=move || unpriced.get_value() key=|u| u.clone() let:u>
                    <UnpricedRow u=u price=price_it/>
                </For>
                <For each=move || gaps.get_value() key=|g| g.clone() let:g>
                    <TierGapRow g=g price=price_tier/>
                </For>
                <For each=move || hosted.get_value() key=|h| h.clone() let:h>
                    <HostedFeeRow h=h/>
                </For>
                <For each=move || rows.get_value() key=|r| r.clone() let:r>
                    <PriceRow r=r edit=edit delete=delete/>
                </For>
            </Show>
        }
    };

    view! {
        <PageFrame
            title="Usage"
            sub="What each unit costs, per alias and per upstream model"
            mode=PageMode::Fill
            class="usage-prices"
            head_extra=move || view! { <UsageTabs keys=keys prices=prices/> }
            actions=move || {
                view! {
                    <button
                        class="icon-btn price-sync"
                        class:busy=move || syncing.get()
                        aria-disabled=sync_busy.aria_disabled()
                        aria-busy=sync_busy.aria_busy()
                        title=move || {
                            if syncing.get() {
                                "Syncing prices…"
                            } else {
                                "Sync prices: re-read every upstream's catalog and write the prices it advertises"
                            }
                        }
                        aria-label="Sync prices"
                        on:click=move |_| sync()
                    >
                        <Icon ico=Ico::Refresh/>
                    </button>
                    <button
                        class="icon-btn price-add"
                        title="Add price: a manual row, which always wins over a catalog row"
                        aria-label="Add price"
                        on:click=move |_| load(None, String::new())
                    >
                        <Icon ico=Ico::Plus/>
                    </button>
                }
            }
            toolbar=move || {
                view! {
                    <FilterBar
                        query=query
                        placeholder="Filter by model or upstream"
                        shown=Signal::derive(move || sheet.with(|s| s.shown))
                        total=Signal::derive(move || sheet.with(|s| s.total))
                        noun="prices"
                        facets=facets
                    />
                }
            }
        >
            <Explain
                summary="Catalog prices come from each upstream's own listing; a manual row always wins."
                persist="usage.explain.prices"
            >
                "An upstream that publishes no prices — Gemini, for one — needs a manual row for "
                "each model it serves. A model can be priced in several units — tokens, minutes of "
                "input audio, input characters, generated images, requests — one row each, and a "
                "request costs the sum of its rows. Leave a field empty and it stays unknown rather "
                "than becoming a zero. Sync prices re-reads every catalog; it never overwrites a "
                "manual row. The OpenAI platform prices one model at several service tiers "
                "(Standard, Flex, Fast, …): its answers say which tier served them, and are priced "
                "with that tier's rows — a tier with no row stays unpriced rather than charged at "
                "Standard, and is listed at the top until it has one. A hosted tool the upstream "
                "runs itself (web search, file search, a code container, image generation) bills "
                "beyond its tokens; lmgw does not price those fees yet, so such a request stays "
                "unpriced and is listed under Hosted tool fees."
            </Explain>
            <CardErr err=prices.err retry=prices.retry what="the price sheet"/>
            <div class="fill-pane boxed price-box" class:stale=move || prices.stale()>
                <table class="data price-table">
                    <thead>
                        <tr>
                            {sort_th("Model", "model", "")}
                            {sort_th("Unit", "unit", "")}
                            {sort_th("Tier", "tier", "")}
                            {sort_th("In", "in", "num-h")}
                            {sort_th("Out", "out", "num-h")}
                            {sort_th("Cache read", "cr", "num-h col-p2")}
                            {sort_th("Cache write", "cw", "num-h col-p2")}
                            {sort_th("Source", "source", "col-p3")}
                            <th></th>
                        </tr>
                    </thead>
                    <tbody>
                        <Show when=move || prices.data.with(Option::is_none) && prices.err.with(Option::is_none)>
                            <tr>
                                <td colspan=PRICE_COLS>
                                    <Loading what="the price sheet" retry=prices.retry/>
                                </td>
                            </tr>
                        </Show>
                        <For each=move || sheet.get().groups key=|g| g.clone() let:g>
                            {render_group(g)}
                        </For>
                        <Show when=move || sheet.with(|s| s.groups.is_empty()) && prices.data.with(Option::is_some)>
                            <tr>
                                <td colspan=PRICE_COLS class="empty">
                                    {move || {
                                        if sheet.with(|s| s.total == 0) {
                                            "No price sheets yet — Sync prices reads them from the upstreams' catalogs, Add price writes one by hand."
                                        } else {
                                            "No price matches."
                                        }
                                    }}
                                </td>
                            </tr>
                        </Show>
                    </tbody>
                </table>
            </div>
            <Modal
                open=open
                title="Price sheet"
                guard=true
                error=save_err
                error_field=Signal::derive(move || save_err_field.get())
            >
                <div class="form price-form">
                    <PrefGroup>
                        // Scope, unit and tier are an existing row's key: the
                        // op writes by them, so changing one would write a
                        // second row and leave this one standing (§8.1, openai
                        // egress design §5.3). An existing row shows them.
                        <Show
                            when=move || edit_id.get() == 0
                            fallback=move || {
                                view! {
                                    <InfoRow
                                        title="Scope"
                                        value=Signal::derive(move || scope_kind.get().replace('_', " "))
                                    />
                                    <InfoRow title="Model" value=Signal::derive(move || scope_key.get()) mono=true/>
                                    <InfoRow
                                        title="Unit"
                                        value=Signal::derive(move || {
                                            price_units::parse(&unit.get())
                                                .map(|u| u.label().to_string())
                                                .unwrap_or_else(|| unit.get())
                                        })
                                    />
                                    <InfoRow
                                        title="Service tier"
                                        value=Signal::derive(move || price_units::tier_label(&tier.get()))
                                    />
                                    <div class="prow notice-row">
                                        "Scope, unit and tier are fixed for an existing row: Add price writes another beside it."
                                    </div>
                                }
                            }
                        >
                            <ComboRow
                                title="Scope"
                                field="scope_kind"
                                value=scope_kind
                                options=Signal::derive(|| {
                                    vec![
                                        ("alias".to_string(), "Alias".to_string()),
                                        ("upstream_model".into(), "Upstream model".into()),
                                    ]
                                })
                            />
                            <EntryRow
                                title="Model"
                                sub=Signal::derive(move || {
                                    if scope_kind.get() == "upstream_model" {
                                        "<upstream id>:<model>".to_string()
                                    } else {
                                        "The alias as clients ask for it".to_string()
                                    }
                                })
                                value=scope_key
                                placeholder="claude-opus-5"
                                mono=true
                                required=true
                                field="scope_key"
                            />
                            <div class="prow-wrap" on:change=move |_| unit_picked.set(true)>
                                <ComboRow
                                    title="Unit"
                                    sub=Signal::derive(move || {
                                        price_units::parse(&unit.get())
                                            .map(|u| format!("Priced {}", u.scale()))
                                            .unwrap_or_default()
                                    })
                                    value=unit
                                    field="unit"
                                    options=Signal::derive(price_units::unit_options)
                                />
                            </div>
                            <ComboRow
                                title="Service tier"
                                sub="OpenAI's service tier; every other provider's rows are Standard"
                                value=tier
                                field="service_tier"
                                options=Signal::derive(price_units::tier_options)
                            />
                        </Show>
                    </PrefGroup>
                    <PrefGroup
                        title="Price"
                        desc=Signal::derive(move || {
                            let cur = cur.get();
                            let lead = match price_units::parse(&unit.get()) {
                                Some(u) if !u.is_tokens() => format!(
                                    "One rate, {}, in {cur}. A model's rows add up: this is paid on top of any other unit priced for it. ",
                                    u.scale(),
                                ),
                                _ => format!("Per 1M tokens, in {cur}. "),
                            };
                            format!(
                                "{lead}A manual row always wins over a catalog row for the same scope, unit and tier; leave a field empty and it stays unknown rather than becoming a zero."
                            )
                        })
                    >
                        {move || {
                            match price_units::parse(&unit.get()) {
                                Some(u) if !u.is_tokens() => {
                                    view! { <PriceField label=u.scale() value=p_price field="price"/> }.into_any()
                                }
                                _ => {
                                    view! {
                                        <PriceField label="Input" value=p_in field="price_in"/>
                                        <PriceField label="Output" value=p_out field="price_out"/>
                                        <PriceField label="Cache read" value=p_cr field="price_cache_read"/>
                                        <PriceField label="Cache write" value=p_cw field="price_cache_write"/>
                                    }
                                        .into_any()
                                }
                            }
                        }}
                    </PrefGroup>
                    <ModalFooter>
                        <button class="btn ghost" on:click=move |_| open.set(false)>
                            "Cancel"
                        </button>
                        <button class="btn suggested" on:click=save>
                            "Save"
                        </button>
                    </ModalFooter>
                </div>
            </Modal>
        </PageFrame>
    }
}

const PRICE_COLS: u32 = 9;

/// A price row's element id.
fn row_dom_id(id: i64) -> String {
    format!("price-row-{id}")
}

/// Scroll a price row into the middle of the sheet and mark it once (the
/// `.flash` a Settings search result gets).
fn mark_row(id: i64) {
    let Some(el) = document().get_element_by_id(&row_dom_id(id)) else {
        return;
    };
    let opts = web_sys::ScrollIntoViewOptions::new();
    opts.set_block(web_sys::ScrollLogicalPosition::Center);
    el.scroll_into_view_with_scroll_into_view_options(&opts);
    let _ = el.class_list().remove_1("flash");
    // Re-adding the class in the same frame would not restart the animation.
    let again = el.clone();
    request_animation_frame(move || {
        let _ = again.class_list().add_1("flash");
    });
    set_timeout(
        move || {
            let _ = el.class_list().remove_1("flash");
        },
        std::time::Duration::from_millis(1800),
    );
}

/// The toast a price sync answers with: rows written, models that
/// advertise no price, catalog fee rows removed because the catalog stopped
/// publishing them, the advertised fields not synced ([`not_synced`]), and
/// every upstream it could not ask — each said, never folded into a count.
fn sync_message(s: &PriceSyncSummary) -> String {
    let mut msg = format!(
        "{} written · {}",
        count_of(s.rows_written, "price rows"),
        if s.unpriced_models == 1 {
            "1 model advertises no price".to_string()
        } else {
            format!(
                "{} models advertise no price",
                grouped(s.unpriced_models as u64)
            )
        },
    );
    // A catalog fee the provider stopped publishing is removed rather than
    // left to bill: said, not done silently.
    if s.rows_removed > 0 {
        msg.push_str(&format!(
            " · {} removed, no longer published",
            count_of(s.rows_removed, "catalog fee rows")
        ));
    }
    // Advertised fields the sync does not carry (billable-units §6): counted,
    // never silently dropped.
    let skipped = not_synced(s);
    if !skipped.is_empty() {
        msg.push_str(&format!(" · not synced: {skipped}"));
    }
    // An upstream whose catalog fetch failed is named rather than folded into
    // the count: "0 rows" and "could not ask" are different answers.
    let failed: Vec<&str> = s
        .upstreams
        .iter()
        .filter(|u| u.error.is_some())
        .map(|u| {
            if u.upstream.is_empty() {
                "upstream"
            } else {
                u.upstream.as_str()
            }
        })
        .collect();
    if !failed.is_empty() {
        msg.push_str(&format!(" · could not ask: {}", failed.join(", ")));
    }
    msg
}

/// What `prices_sync` did not sync — the advertised price fields it has no
/// unit for, with how many models publish each: "image 12, web_search 37"
/// (billable-units §6). The summary's own total when it has one, else the
/// upstreams' summed. A gateway that does not report it reads as nothing, so
/// the toast shows nothing rather than failing.
fn not_synced(s: &PriceSyncSummary) -> String {
    let mut by: std::collections::BTreeMap<&str, usize> = Default::default();
    let maps: Vec<&std::collections::BTreeMap<String, usize>> = if s.not_synced.is_empty() {
        s.upstreams.iter().map(|u| &u.not_synced).collect()
    } else {
        vec![&s.not_synced]
    };
    for map in maps {
        for (field, n) in map {
            *by.entry(field.as_str()).or_default() += n;
        }
    }
    by.into_iter()
        .filter(|(_, n)| *n > 0)
        .map(|(f, n)| format!("{f} {}", grouped(n as u64)))
        .collect::<Vec<_>>()
        .join(", ")
}

/// One price box as the sheet stores it, per its unit's scale: empty is no
/// price (null), a decimal comma is a point, anything else must be a finite
/// number ≥ 0.
fn price_field(label: &str, text: &str) -> Result<Option<f64>, String> {
    let t = text.trim().replace(',', ".");
    if t.is_empty() {
        return Ok(None);
    }
    t.parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0)
        .map(Some)
        .ok_or_else(|| {
            format!(
                "{} price: \u{201c}{}\u{201d} is not a price",
                crate::labels::capitalise(label),
                text.trim()
            )
        })
}

/// One price as a row: its label, the number, why it is not one.
#[component]
fn PriceField(
    label: &'static str,
    value: RwSignal<String>,
    /// The request key it sets (`price_in`, `price`).
    field: &'static str,
) -> impl IntoView {
    let err = Signal::derive(move || value.with(|v| price_field(label, v).err()));
    view! { <EntryRow title=label value=value placeholder="unknown" mono=true error=err field=field/> }
}

/// One price as the table prints it: numbers through `fmt::price`, the
/// scope key without the upstream id its band already names.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct PriceLine {
    id: i64,
    model: String,
    title: String,
    /// What the row counts ([`PriceUnit::label`]), and its scale in full.
    unit: String,
    unit_title: String,
    /// The row's service tier, labelled, and whether it is Standard (shown
    /// quieter, as the one tier every provider has).
    tier: String,
    standard: bool,
    /// A unit other than tokens: its one rate and what it is per. `None` on
    /// a token row, whose four rates follow.
    rate: Option<(String, &'static str)>,
    price_in: String,
    price_out: String,
    cache_read: String,
    cache_write: String,
    source: String,
}

/// A model no sheet covers, as its pinned row prints it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct UnpricedLine {
    name: String,
    requests: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct PriceGroup {
    /// Stable id for the persisted fold state.
    id: String,
    label: String,
    /// "12 of 371" while filtered.
    count: String,
    meta: String,
    unpriced: Vec<UnpricedLine>,
    tier_gaps: Vec<TierGapLine>,
    hosted_fees: Vec<HostedFeeLine>,
    rows: Vec<PriceLine>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct PriceSheet {
    groups: Vec<PriceGroup>,
    /// Price sheets matching the filters, and all of them.
    shown: usize,
    total: usize,
    /// Source facet counts, over everything the query leaves.
    sources: Vec<(String, usize)>,
}

impl PriceSheet {
    fn build(
        p: &PricesResponse,
        names: &HashMap<String, String>,
        query: &str,
        source: &str,
        sort: &str,
    ) -> PriceSheet {
        let words = crate::widgets::filter_words(query);
        let fmt = |v: Option<f64>| v.map(crate::fmt::price).unwrap_or_else(|| "—".into());
        // Which band a sheet sits in, and its name there.
        let band = |r: &PriceRowView| -> (String, String, String) {
            if r.scope_kind == "upstream_model" {
                if let Some((id, model)) = r.scope_key.split_once(':') {
                    let name = names
                        .get(id)
                        .cloned()
                        .unwrap_or_else(|| format!("upstream {id}"));
                    return (format!("up.{name}"), name, model.to_string());
                }
            }
            if r.scope_kind == "alias" {
                return ("alias".into(), "Aliases".into(), r.scope_key.clone());
            }
            (
                format!("kind.{}", r.scope_kind),
                r.scope_kind.clone(),
                r.scope_key.clone(),
            )
        };
        let matches = |hay: &[&str]| {
            words
                .iter()
                .all(|w| hay.iter().any(|h| crate::widgets::matches_word(h, w)))
        };

        let mut sources: std::collections::BTreeMap<String, usize> = Default::default();
        let mut by: std::collections::BTreeMap<(u8, String), (String, Vec<&PriceRowView>, usize)> =
            Default::default();
        let mut shown = 0usize;
        for r in &p.prices {
            let (id, label, model) = band(r);
            let rank = if id == "alias" { 1 } else { 2 };
            let entry = by
                .entry((rank, label.clone()))
                .or_insert_with(|| (id.clone(), Vec::new(), 0));
            entry.2 += 1;
            if !matches(&[&model, &label]) {
                continue;
            }
            *sources.entry(r.source.clone()).or_default() += 1;
            if !source.is_empty() && r.source != source {
                continue;
            }
            shown += 1;
            entry.1.push(r);
        }

        let (key, desc) = match sort.strip_prefix('-') {
            Some(k) => (k, true),
            None => (sort, false),
        };
        let unit_rank = |r: &PriceRowView| price_units::rank(&r.unit);
        let tier_rank = |r: &PriceRowView| price_units::tier_rank(&r.service_tier);
        let num_key = |r: &PriceRowView| match key {
            "in" => r.price_in,
            "out" => r.price_out,
            "cr" => r.price_cache_read,
            "cw" => r.price_cache_write,
            _ => None,
        };
        let mut groups = Vec::new();

        // Pinned first: spend no total can include, waiting on the owner.
        let unpriced: Vec<UnpricedLine> = p
            .unpriced_models
            .iter()
            .filter(|u| matches(&[&u.name, "unpriced"]))
            .map(|u| UnpricedLine {
                name: u.name.clone(),
                requests: u.requests,
            })
            .collect();
        if !unpriced.is_empty() && source.is_empty() {
            let reqs: i64 = unpriced.iter().map(|u| u.requests.max(0)).sum();
            groups.push(PriceGroup {
                id: "unpriced".into(),
                label: "Unpriced".into(),
                count: crate::fmt::of(unpriced.len(), p.unpriced_models.len()),
                meta: format!(
                    "{} req so far · spend no total can include — price each below",
                    grouped(reqs as u64)
                ),
                unpriced,
                tier_gaps: Vec::new(),
                hosted_fees: Vec::new(),
                rows: Vec::new(),
            });
        }
        // Then what answered at an OpenAI service tier with no row: priced
        // at no tier, so outside every budget until one is set (§5.6).
        let gaps: Vec<TierGapLine> = p
            .unpriced_tiers
            .iter()
            .filter(|u| {
                matches(&[
                    &u.name,
                    &u.service_tier,
                    &u.reported,
                    &u.scope_key,
                    "unpriced",
                ])
            })
            .map(TierGapLine::of)
            .collect();
        if !gaps.is_empty() && source.is_empty() {
            groups.push(PriceGroup {
                id: "unpriced-tiers".into(),
                label: "Unpriced tiers".into(),
                count: crate::fmt::of(gaps.len(), p.unpriced_tiers.len()),
                meta: super::price_tiers::band_meta(&gaps),
                unpriced: Vec::new(),
                tier_gaps: gaps,
                hosted_fees: Vec::new(),
                rows: Vec::new(),
            });
        }
        // Then what a hosted tool's fees left unpriced: no unit prices
        // them yet, so no action fixes it (openai egress design §6.1).
        let hosted: Vec<HostedFeeLine> = p
            .unpriced_hosted_tools
            .iter()
            .filter(|u| matches(&[&u.name, &u.scope_key, "unpriced", "hosted"]))
            .map(HostedFeeLine::of)
            .collect();
        if !hosted.is_empty() && source.is_empty() {
            groups.push(PriceGroup {
                id: "unpriced-hosted".into(),
                label: "Hosted tool fees".into(),
                count: crate::fmt::of(hosted.len(), p.unpriced_hosted_tools.len()),
                meta: super::price_hosted::band_meta(&hosted),
                unpriced: Vec::new(),
                tier_gaps: Vec::new(),
                hosted_fees: hosted,
                rows: Vec::new(),
            });
        }

        for ((_, label), (id, mut rows, total)) in by {
            if rows.is_empty() {
                continue;
            }
            rows.sort_by(|a, b| {
                use std::cmp::Ordering::*;
                let o = match key {
                    "in" | "out" | "cr" | "cw" => match (num_key(a), num_key(b)) {
                        (Some(x), Some(y)) => x.partial_cmp(&y).unwrap_or(Equal),
                        // Unknown sorts last either way: no price is not free.
                        (Some(_), None) => return Less,
                        (None, Some(_)) => return Greater,
                        (None, None) => Equal,
                    },
                    "source" => a.source.cmp(&b.source),
                    "unit" => unit_rank(a).cmp(&unit_rank(b)),
                    "tier" => tier_rank(a).cmp(&tier_rank(b)),
                    _ => Equal,
                };
                let o = if desc { o.reverse() } else { o };
                o.then_with(|| {
                    let o = band(a).2.to_lowercase().cmp(&band(b).2.to_lowercase());
                    if desc
                        && !matches!(key, "in" | "out" | "cr" | "cw" | "source" | "unit" | "tier")
                    {
                        o.reverse()
                    } else {
                        o
                    }
                })
                // One scope's rows sit together, tokens first: parts that
                // add up (§8.1); within a unit, Standard first.
                .then_with(|| unit_rank(a).cmp(&unit_rank(b)))
                .then_with(|| tier_rank(a).cmp(&tier_rank(b)))
            });
            // The kind every row of the band shares goes in its head, with
            // the currency; each row says its own unit (§8.1).
            let kinds: std::collections::BTreeSet<&str> =
                rows.iter().map(|r| r.scope_kind.as_str()).collect();
            let kind = match kinds.iter().next() {
                Some(k) if kinds.len() == 1 => k.replace('_', " "),
                _ => "mixed kinds".into(),
            };
            let lines = rows
                .iter()
                .map(|r| {
                    let model = band(r).2;
                    let u = price_units::parse(&r.unit);
                    let (unit, unit_title) = match u {
                        Some(u) => (
                            u.label().to_string(),
                            format!("{} — {}", u.as_str(), u.scale()),
                        ),
                        None => (
                            r.unit.clone(),
                            format!("{} — a unit this dashboard does not know", r.unit),
                        ),
                    };
                    let rate = match u {
                        Some(u) if u.is_tokens() => None,
                        Some(u) => Some((fmt(r.price), price_units::rate_suffix(u))),
                        None => Some((fmt(r.price), "")),
                    };
                    PriceLine {
                        id: r.id,
                        title: format!(
                            "{} · {} · {} · {} · {} · updated {}",
                            r.scope_key,
                            r.scope_kind,
                            r.unit,
                            r.service_tier,
                            r.source,
                            r.updated_at
                        ),
                        model,
                        unit,
                        unit_title,
                        tier: price_units::tier_label(&r.service_tier),
                        standard: r.service_tier == PriceTier::Standard.as_str(),
                        rate,
                        price_in: fmt(r.price_in),
                        price_out: fmt(r.price_out),
                        cache_read: fmt(r.price_cache_read),
                        cache_write: fmt(r.price_cache_write),
                        source: r.source.clone(),
                    }
                })
                .collect::<Vec<_>>();
            groups.push(PriceGroup {
                id: id.clone(),
                label,
                count: crate::fmt::of(lines.len(), total),
                meta: format!("{kind} · rates in {}", p.currency),
                unpriced: Vec::new(),
                tier_gaps: Vec::new(),
                hosted_fees: Vec::new(),
                rows: lines,
            });
        }
        PriceSheet {
            groups,
            shown,
            total: p.prices.len(),
            sources: sources.into_iter().collect(),
        }
    }
}

#[component]
fn PriceRow(r: PriceLine, edit: Callback<i64>, delete: Callback<i64>) -> impl IntoView {
    let id = r.id;
    // Named by their row: out of the table, "Edit" alone says nothing.
    let edit_name = format!("Edit {}", r.model);
    let remove_name = format!("Remove the price of {}", r.model);
    // A unit other than tokens has one rate: it takes the In and Out cells,
    // and the two cache cells stay empty (and fold with their headers at a
    // narrow width, so the columns keep their places).
    let rates = match r.rate {
        Some((rate, per)) => {
            let tip = r.unit_title.clone();
            view! {
                <td class="price-rate" colspan="2" title=tip>
                    <span class="num-v">{rate}</span>
                    " "
                    <span class="dim">{per}</span>
                </td>
                <td class="col-p2"></td>
                <td class="col-p2"></td>
            }
            .into_any()
        }
        None => view! {
            <td class="num">{r.price_in}</td>
            <td class="num">{r.price_out}</td>
            <td class="num col-p2">{r.cache_read}</td>
            <td class="num col-p2">{r.cache_write}</td>
        }
        .into_any(),
    };
    view! {
        <tr id=row_dom_id(id)>
            <td class="clip mono-sm" title=r.title>{r.model}</td>
            <td class="dim price-unit" title=r.unit_title>{r.unit}</td>
            <td class="price-tier" class:dim=r.standard>{r.tier}</td>
            {rates}
            <td class="dim col-p3">{r.source}</td>
            <td class="actions">
                <div class="row-acts">
                    <button class="btn ghost sm" aria-label=edit_name on:click=move |_| edit.run(id)>
                        "Edit"
                    </button>
                    <ConfirmButton
                        label=""
                        icon=|| view! { <Icon ico=Ico::Close/> }
                        confirm="Remove this price?"
                        title=remove_name
                        on_confirm=Callback::new(move |()| delete.run(id))
                    />
                </div>
            </td>
        </tr>
    }
}

/// A model no price sheet covers: its spend is unknown, never zero, and the
/// row's one action prices it.
#[component]
fn UnpricedRow(u: UnpricedLine, price: Callback<String>) -> impl IntoView {
    let name = u.name.clone();
    view! {
        <tr class="unpriced-row">
            <td class="clip mono-sm" title=format!("{} — no price sheet covers it", u.name)>
                {u.name.clone()}
            </td>
            <td></td>
            <td></td>
            <td class="num" colspan="2">
                <span class="chip warn">
                    {format!("{} req unpriced", grouped(u.requests.max(0) as u64))}
                </span>
            </td>
            <td class="col-p2"></td>
            <td class="col-p2"></td>
            <td class="col-p3"></td>
            <td class="actions">
                <div class="row-acts">
                    <button
                        class="btn sm row-main"
                        title="Write a price for this model"
                        on:click=move |_| price.run(name.clone())
                    >
                        "Price"
                    </button>
                </div>
            </td>
        </tr>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_price_box_is_empty_or_a_price_never_silently_null() {
        assert_eq!(price_field("input", ""), Ok(None));
        assert_eq!(price_field("input", " 0,8 "), Ok(Some(0.8)));
        assert_eq!(price_field("input", "15"), Ok(Some(15.0)));
        assert!(price_field("output", "1.2.3")
            .unwrap_err()
            .contains("Output price"));
        assert!(price_field("input", "-1").is_err());
        assert!(price_field("input", "inf").is_err());
    }

    /// A summary as the gateway sends it, so a test can leave out what an
    /// older gateway leaves out.
    fn summary(v: serde_json::Value) -> PriceSyncSummary {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn the_sync_toast_says_what_was_removed_skipped_and_unreachable() {
        let v = summary(serde_json::json!({
            "rows_written": 12,
            "unpriced_models": 3,
            "rows_removed": 2,
            "not_synced": {"web_search": 37},
            "upstreams": [
                {"upstream": "kilo", "not_synced": {"web_search": 37}},
                {"upstream": "gemini", "error": "connection refused"}
            ]
        }));
        assert_eq!(
            sync_message(&v),
            "12 price rows written · 3 models advertise no price · 2 catalog fee rows \
             removed, no longer published · not synced: web_search 37 · could not ask: gemini"
        );
        // An older summary without the new fields reads as it always did.
        let v =
            summary(serde_json::json!({"rows_written": 0, "unpriced_models": 0, "upstreams": []}));
        assert_eq!(
            sync_message(&v),
            "0 price rows written · 0 models advertise no price"
        );
    }

    #[test]
    fn the_sync_toast_sums_what_each_upstream_did_not_sync() {
        let v = summary(serde_json::json!({
            "upstreams": [
                {"upstream": "kilo", "not_synced": {"web_search": 30, "image": 12}},
                {"upstream": "or", "not_synced": {"web_search": 7}},
                {"upstream": "old"}
            ]
        }));
        assert_eq!(not_synced(&v), "image 12, web_search 37");
        assert_eq!(
            not_synced(&summary(serde_json::json!({"upstreams": []}))),
            ""
        );
        // The summary's total, when it carries one, is the figure: the
        // upstreams' maps are its parts, not more of it.
        let v = summary(serde_json::json!({
            "not_synced": {"web_search": 37, "image": 12},
            "upstreams": [{"upstream": "kilo", "not_synced": {"web_search": 30, "image": 12}}]
        }));
        assert_eq!(not_synced(&v), "image 12, web_search 37");
    }
}
