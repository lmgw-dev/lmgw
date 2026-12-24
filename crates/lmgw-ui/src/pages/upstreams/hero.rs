//! The detail's hero: the upstream's glyph, its name and URL, and chips for
//! what it is now — its state (ready, asking, out of quota, unreachable,
//! disabled), its protocol and kind, what its catalog holds (a link to it
//! in Models → Upstream catalogs when the whole catalog is exposed),
//! whether a key is stored, and the note of an `openai` row on a host that
//! is not OpenAI's. A catalog that did not load says why under the chips,
//! with Test beside it; one listed without the output-modality question
//! the provider refused says so there.

use leptos::prelude::*;
use lmgw_api_types::UpstreamView;

use super::groups::PLAIN_CATALOG;
use super::list::state_of;
use super::{protocol_label, Catalog, Page, LLAMA_CPP};
use crate::fmt::{count_of, grouped};
use crate::widgets::{Busy, Ico, Icon, StateChip};

#[component]
pub(super) fn Hero(
    page: Page,
    #[prop(into)] name: Signal<String>,
    #[prop(into)] sub: Signal<String>,
    #[prop(into)] row: Signal<Option<UpstreamView>>,
    /// Test is under way.
    testing: RwSignal<bool>,
    /// Test it again.
    test: Callback<()>,
) -> impl IntoView {
    let icon = move || {
        if row.with(|r| r.as_ref().is_some_and(|u| u.protocol == LLAMA_CPP)) {
            Ico::Chip
        } else {
            Ico::Cloud
        }
    };
    view! {
        <div class="detail-hero">
            <div class="glyph">{move || view! { <Icon ico=icon()/> }}</div>
            <div class="hero-text">
                <h2>{move || name.get()}</h2>
                <div
                    class=move || if sub.with(|s| s.contains("://")) { "sub mono-sub" } else { "sub" }
                    title=move || sub.get()
                >{move || sub.get()}</div>
                <div class="chips">{move || row.get().map(|u| chips(page, u))}</div>
                {move || {
                    plain_catalog(page, row.get().as_ref()).then(|| {
                        view! {
                            <p class="mini-note up-plain-cat">
                                <Icon ico=Ico::Info/>
                                {PLAIN_CATALOG}
                            </p>
                        }
                    })
                }}
                {move || row.get().and_then(|u| failure(page, &u)).map(|e| {
                    view! {
                        <div class="notice err load-error up-cat-fail" role="status">
                            <span class="load-error-text">{format!("Could not load its catalog: {e}")}</span>
                            <button
                                type="button"
                                class="btn sm"
                                aria-disabled=Busy::new(testing).aria_disabled()
                                aria-busy=Busy::new(testing).aria_busy()
                                title="Ask it for its model list again: checks the URL, the key and the protocol"
                                on:click=Busy::new(testing).press(move |_| test.run(()))
                            >
                                {move || if testing.get() { "Testing…" } else { "Test" }}
                            </button>
                        </div>
                    }
                })}
            </div>
        </div>
    }
}

/// Whether its catalog read was refused the output-modality question and
/// listed the plain catalog instead.
fn plain_catalog(page: Page, u: Option<&UpstreamView>) -> bool {
    u.is_some_and(|u| {
        u.enabled
            && page.refused.with(|s| s.contains(&u.id))
            && page
                .catalogs
                .with(|m| matches!(m.get(&u.id), Some(Catalog::Ready(_))))
    })
}

/// Why its catalog did not load, for an enabled row that is not out of quota
/// (those say why on their own).
fn failure(page: Page, u: &UpstreamView) -> Option<String> {
    if !u.enabled || u.quota.is_some() {
        return None;
    }
    page.catalogs.with(|m| match m.get(&u.id) {
        Some(Catalog::Failed(e)) => Some(e.clone()),
        _ => None,
    })
}

fn chips(page: Page, u: UpstreamView) -> impl IntoView {
    let id = u.id;
    let cat = Memo::new(move |_| page.catalogs.with(|m| m.get(&id).cloned()));
    let state = {
        let u = u.clone();
        move || {
            let c = cat.get();
            let (dot, word) = state_of(&u, c.as_ref());
            let tip = match &c {
                Some(Catalog::Failed(e)) if u.enabled && u.quota.is_none() => e.clone(),
                _ if !u.enabled => "A disabled upstream is not asked".into(),
                _ => String::new(),
            };
            view! { <StateChip dot=dot word=word title=tip/> }
        }
    };
    let name = u.name.clone();
    let expose_all = u.expose_all;
    let enabled = u.enabled;
    let catalog = move || {
        if !enabled {
            return None;
        }
        let Some(Catalog::Ready(n)) = cat.get() else {
            return None;
        };
        if !expose_all {
            return Some(
                view! {
                    <span class="chip" title="Not exposed as a whole catalog: its models are reachable through aliases">
                        {format!("{} · aliases only", count_of(n, "models"))}
                    </span>
                }
                .into_any(),
            );
        }
        let hidden = page.models.full.with(|f| {
            f.as_ref()
                .and_then(|f| f.passthrough.iter().find(|p| p.id == id))
                .map_or(0, |p| p.hidden.len())
        });
        let href = format!(
            "/models/catalog?upstream={}",
            String::from(js_sys::encode_uri_component(&name))
        );
        Some(
            view! {
                <a class="chip chip-link" href=href title="Open it in Models → Upstream catalogs">
                    {format!("{} · {} hidden", count_of(n, "models"), grouped(hidden as u64))}
                </a>
            }
            .into_any(),
        )
    };
    let kind = match u.kind.as_str() {
        "llama_server" if u.protocol != LLAMA_CPP => Some("llama-server"),
        "audio_cpp" => Some("audio.cpp"),
        _ => None,
    };
    let protocol = match kind {
        Some(k) => format!("{} · {k}", protocol_label(&u.protocol)),
        None => protocol_label(&u.protocol).to_string(),
    };
    let key = if u.has_api_key {
        "API key stored"
    } else {
        "No API key"
    };
    view! {
        {state}
        <span class="chip">{protocol}</span>
        {catalog}
        <span class="chip">{key}</span>
        {u.host_note.clone().map(|note| view! { <span class="chip warn" title=note>"Not OpenAI's host"</span> })}
    }
}
