//! Upstreams — cloud and self-hosted providers the gateway routes to, as a
//! list beside the selected one's detail on the shared split view
//! (docs/design/ui-rebuild/modern-sample.html). The selection is the path
//! (`/upstreams/<id>`, `/upstreams/new`), so a link opens the page with that
//! upstream selected, and leaving one with unsaved edits asks first.
//!
//! Secrets follow the house convention: an empty API-key field keeps the
//! stored key, header values round-trip as "<set>".

use std::collections::{HashMap, HashSet};

use leptos::prelude::*;
use leptos::task::spawn_local;
use lmgw_api_types::{RowSaved, UpstreamModelsResponse, UpstreamView, UpstreamsResponse};
use serde_json::json;

use super::models::ModelsData;
use crate::catalog::use_model_catalog;
use crate::fmt::count_of;
use crate::scope::Latest;
use crate::widgets::list_pane::{query_keeping, ListNav, ListRefs, Nav};
use crate::widgets::nav_split::{provide_save_key, NavSplit, SplitConf, SplitState};
use crate::widgets::{err_line, use_toasts, ConfirmDelete, Toasts};

/// What the delete question says goes with an upstream.
mod delete_words;
/// The detail pane: nothing selected, an upstream, a new one, or gone.
mod detail;
/// One upstream: the header, the hero, the groups, the save toast.
mod editor;
/// The form's signals, its baseline and its body.
mod form;
/// The form's groups: a saved row's, and a new one's after its tile.
mod groups;
/// The hero: glyph, name, URL and the chips of its state.
mod hero;
/// The list pane's rows.
mod list;
mod llama_facts;
mod quota;
/// The provider tiles a new upstream starts from.
mod tiles;

const CONF: SplitConf = SplitConf {
    class: "upstreams-split",
    width_key: "upstreams.list.width",
    list_width: SplitConf::RECORD_LIST,
    detail_min: 440,
    narrow_below: 800.0,
    handle_label: "Resize the list",
};

/// One upstream's live catalog on this page: how many models it lists, or
/// why it could not be read.
#[derive(Clone, PartialEq)]
enum Catalog {
    Loading,
    Ready(usize),
    Failed(String),
}

/// What the path selects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sel {
    /// An upstream that is not saved yet.
    New,
    Row(i64),
}

impl Sel {
    fn parse(id: Option<&str>) -> Option<Self> {
        match id? {
            "new" => Some(Self::New),
            id => id.parse().ok().map(Self::Row),
        }
    }

    fn path(self) -> String {
        match self {
            Self::New => "/upstreams/new".into(),
            Self::Row(id) => format!("/upstreams/{id}"),
        }
    }
}

/// The list's own query (`q`), carried from one selection to the next.
const LIST_KEYS: &[&str] = &["q"];

/// The list's own query out of a search string.
fn list_query(search: &str) -> String {
    query_keeping(search, LIST_KEYS)
}

/// What the panes share, captured at render: handlers run without an owner
/// to look context up in.
#[derive(Clone, Copy)]
struct Page {
    toasts: Toasts,
    /// The upstreams as last read; a failed refresh keeps them.
    list: RwSignal<Option<Vec<UpstreamView>>>,
    error: RwSignal<Option<String>>,
    latest: Latest,
    catalogs: RwSignal<HashMap<i64, Catalog>>,
    /// The upstreams whose last catalog read was refused the output-modality
    /// question, so their plain catalog is listed.
    refused: RwSignal<HashSet<i64>>,
    /// The newest catalog read per upstream: an older one landing late is
    /// dropped.
    counting: StoredValue<HashMap<i64, u64>>,
    models: ModelsData,
    deleting: RwSignal<Option<UpstreamView>>,
    refresh_catalog: Callback<()>,
    nav: Nav,
    /// The list pane's keys, once it is drawn: a delete asks it where the
    /// selection goes.
    list_nav: StoredValue<Option<ListNav<String>>>,
    /// Bumped by Discard on a new upstream's draft: the form starts over,
    /// with nothing marked as needed.
    new_form: RwSignal<u32>,
}

impl Page {
    fn load(self) {
        let Some(ticket) = self.latest.next() else {
            return;
        };
        spawn_local(async move {
            let res = crate::api::get::<UpstreamsResponse>("/api/upstreams").await;
            if !self.latest.is(ticket) {
                return;
            }
            match res {
                Ok(r) => {
                    for u in r.upstreams.iter().filter(|u| u.enabled) {
                        if self.catalogs.with_untracked(|m| !m.contains_key(&u.id)) {
                            self.count(u.id, None);
                        }
                    }
                    self.list.set(Some(r.upstreams));
                    self.error.set(None);
                }
                Err(e) => self.error.set(Some(e.to_string())),
            }
        });
        self.models.load();
    }

    /// Retry: the list again, and every enabled row's catalog asked again
    /// (a count that failed stays failed until it is).
    fn retry(self) {
        let enabled: Vec<i64> = self.list.with_untracked(|l| {
            l.iter()
                .flatten()
                .filter(|u| u.enabled)
                .map(|u| u.id)
                .collect()
        });
        self.catalogs.update(|m| {
            for id in enabled {
                m.remove(&id);
            }
        });
        self.load();
    }

    fn by_id(self, id: i64) -> Option<UpstreamView> {
        self.list.with(|l| {
            l.as_ref()
                .and_then(|l| l.iter().find(|u| u.id == id).cloned())
        })
    }

    /// Read one upstream's catalog size; with `tested`, toast the connection
    /// test's result with it.
    fn count(self, id: i64, tested: Option<String>) {
        let Some(n) = self.counting.try_update_value(|m| {
            let n = m.entry(id).or_default();
            *n += 1;
            *n
        }) else {
            return;
        };
        self.catalogs.update(|m| {
            m.insert(id, Catalog::Loading);
        });
        spawn_local(async move {
            let res =
                crate::api::get::<UpstreamModelsResponse>(format!("/api/upstream-models?id={id}"))
                    .await;
            let refused = res.as_ref().ok().map(|r| r.modalities_refused);
            let state = match res {
                Ok(r) => Catalog::Ready(r.entries.len().max(r.models.len())),
                Err(e) => Catalog::Failed(e.to_string()),
            };
            if let Some(name) = tested {
                match &state {
                    Catalog::Ready(n) => self.toasts.ok_for(
                        TESTING,
                        format!("{name}: connection OK · lists {}", count_of(*n, "models")),
                    ),
                    Catalog::Failed(e) => self.toasts.warn_for(
                        TESTING,
                        format!("{name}: connection OK, but its catalog did not load — {e}"),
                    ),
                    Catalog::Loading => {}
                }
            }
            if self.counting.try_with_value(|m| m.get(&id) == Some(&n)) != Some(true) {
                return;
            }
            if let Some(refused) = refused {
                self.refused.update(|s| {
                    if refused {
                        s.insert(id);
                    } else {
                        s.remove(&id);
                    }
                });
            }
            self.catalogs.update(|m| {
                m.insert(id, state);
            });
        });
    }

    /// Enable or disable; what the gateway serves changes with it.
    fn set(self, action: &'static str, id: i64) {
        let doing = if action == "enable" {
            "Enabling the upstream"
        } else {
            "Disabling the upstream"
        };
        spawn_local(async move {
            let res = crate::api::post::<RowSaved, _>(
                "/api/op/upstream_set",
                &json!({ "action": action, "id": id }),
            )
            .await;
            match res {
                Ok(v) => {
                    self.toasts.ok_for(doing, v.message);
                    // A delete names the fallbacks it leaves without a
                    // target: its aliases and passthrough ids go with it.
                    for note in v.fallback_notes {
                        self.toasts.warn(note);
                    }
                    self.refresh_catalog.try_run(());
                    if action == "enable" {
                        // Enabled again: its catalog is asked again.
                        self.count(id, None);
                    }
                    self.load();
                }
                Err(e) => self.toasts.err_for(doing, e),
            }
        });
    }

    /// Delete it, asked in `dialog`: the open row's neighbour in the list
    /// is selected once it is gone; a refusal stays in the question.
    fn delete(self, id: i64, dialog: Asking) {
        if dialog.busy.get_untracked() {
            return;
        }
        let deleting = self
            .list_nav
            .get_value()
            .map(|n| n.before_delete(&Sel::Row(id).path()));
        let q = self.nav.kept(LIST_KEYS);
        dialog.busy.set(true);
        spawn_local(async move {
            let res = crate::api::post::<RowSaved, _>(
                "/api/op/upstream_set",
                &json!({ "action": "delete", "id": id }),
            )
            .await;
            let _ = dialog.busy.try_set(false);
            if res.is_ok() {
                let _ = dialog.open.try_set(false);
            }
            if let Some(d) = deleting {
                d.finish(self.nav, res.is_ok(), |next| {
                    format!("{}{q}", next.map_or("/upstreams", String::as_str))
                });
            }
            match res {
                Ok(v) => {
                    self.toasts.ok_for(DELETING, v.message);
                    // A delete names the fallbacks it leaves without a
                    // target: its aliases and passthrough ids go with it.
                    for note in v.fallback_notes {
                        self.toasts.warn(note);
                    }
                    self.refresh_catalog.try_run(());
                    self.load();
                }
                Err(e) => {
                    let _ = dialog.error.try_set(Some(err_line(DELETING, e)));
                }
            }
        });
    }

    /// Ask it for its model list: checks the URL, the key and the protocol.
    fn test(self, id: i64, name: String, testing: RwSignal<bool>) {
        if testing.get_untracked() {
            return;
        }
        testing.set(true);
        spawn_local(async move {
            let res = crate::api::post::<lmgw_api_types::UpstreamTested, _>(
                "/api/op/upstream_test",
                &json!({ "id": id }),
            )
            .await;
            let _ = testing.try_set(false);
            match res {
                // The count comes with the OK: a connection that works but
                // lists nothing is worth knowing about. An `openai` row on a
                // host that is not OpenAI's says so as well (openai egress
                // design, decision 13).
                Ok(tested) => {
                    if let Some(note) = tested.note {
                        self.toasts.warn(note);
                    }
                    self.count(id, Some(name));
                    // A llama.cpp row's facts were asked again.
                    self.load();
                }
                Err(e) => self.toasts.err_for(TESTING, e),
            }
        });
    }
}

#[component]
pub fn Upstreams() -> impl IntoView {
    let catalog = use_model_catalog();
    let page = Page {
        toasts: use_toasts(),
        list: RwSignal::new(None),
        error: RwSignal::new(None),
        latest: Latest::new(),
        catalogs: RwSignal::new(HashMap::new()),
        refused: RwSignal::new(HashSet::new()),
        counting: StoredValue::new(HashMap::new()),
        models: ModelsData::new(),
        deleting: RwSignal::new(None),
        refresh_catalog: Callback::new(move |()| catalog.refresh()),
        nav: Nav::new(),
        list_nav: StoredValue::new(None),
        new_form: RwSignal::new(0),
    };
    page.load();
    let params = leptos_router::hooks::use_params_map();
    let sel = Memo::new(move |_| params.with(|p| Sel::parse(p.get_str("id"))));
    let key = Memo::new(move |_| sel.get().map(Sel::path));
    let split = SplitState::new(CONF);
    let narrow = split.narrow;
    let refs = ListRefs::new();
    let save_key = provide_save_key();
    let open_row = Callback::new(move |(to, replace): (String, bool)| {
        page.nav.open(&to, LIST_KEYS, replace);
    });
    let back = Callback::new(move |()| page.nav.back("/upstreams", LIST_KEYS, refs));
    view! {
        <NavSplit
            split=split
            has_sel=Signal::derive(move || sel.with(Option::is_some))
            save_key=save_key
            search=refs.search
            search_off=super::collection::search_off(narrow, key)
            list=ViewFn::from(move || {
                view! { <list::UpList page=page sel=key narrow=narrow refs=refs open_row=open_row/> }
            })
            detail=ViewFn::from(move || {
                view! { <detail::DetailPane page=page sel=sel narrow=narrow back=back/> }
            })
        />
        <DeleteModal page=page/>
    }
}

/// What a toast and a refusal of Test say they were doing.
// The gateway's own refusal of a test starts "The connection test failed: …",
// which the toast then shows as it is rather than after a second "failed".
const TESTING: &str = "The connection test";
const DELETING: &str = "Deleting the upstream";

/// The delete question's state, which the delete itself moves.
#[derive(Clone, Copy)]
struct Asking {
    open: RwSignal<bool>,
    busy: RwSignal<bool>,
    error: RwSignal<Option<String>>,
}

/// Deleting an upstream takes its aliases and its offered catalog with it:
/// the question says how many, and which fallbacks lose their target.
#[component]
fn DeleteModal(page: Page) -> impl IntoView {
    let dialog = Asking {
        open: RwSignal::new(false),
        busy: RwSignal::new(false),
        error: RwSignal::new(None),
    };
    let open = dialog.open;
    Effect::new(move |_| {
        let want = page.deleting.with(Option::is_some);
        if open.get_untracked() != want {
            open.set(want);
        }
    });
    Effect::new(move |_| {
        if !open.get() && page.deleting.with_untracked(Option::is_some) {
            page.deleting.set(None);
        }
    });
    let name = Signal::derive(move || {
        page.deleting
            .with(|u| u.as_ref().map(|u| u.name.clone()))
            .unwrap_or_default()
    });
    let consequence = Signal::derive(move || {
        let Some(u) = page.deleting.get() else {
            return String::new();
        };
        // Its whole catalog, when it is offered: the models under its prefix.
        let passthrough = (u.expose_all && u.enabled).then(|| delete_words::Passthrough {
            prefix: u.expose_prefix.trim().to_string(),
            models: page.catalogs.with(|m| match m.get(&u.id) {
                Some(Catalog::Ready(n)) => Some(*n),
                _ => None,
            }),
        });
        page.models.full.with(|f| {
            let empty = lmgw_api_types::ModelsFull::default();
            delete_words::consequence(f.as_ref().unwrap_or(&empty), u.id, passthrough.as_ref())
        })
    });
    view! {
        <ConfirmDelete
            open=open
            kind="upstream"
            name=name
            consequence=consequence
            busy=dialog.busy
            error=dialog.error
            on_confirm=Callback::new(move |()| {
                if let Some(id) = page.deleting.with_untracked(|u| u.as_ref().map(|u| u.id)) {
                    page.delete(id, dialog);
                }
            })
        />
    }
}

/// The protocol value of llama.cpp's own server (llama-server, ik_llama.cpp).
const LLAMA_CPP: &str = "llama_cpp";

/// The protocol value of the OpenAI platform (api.openai.com).
const OPENAI: &str = "openai";

/// The protocol value of every other OpenAI-shaped provider.
const OPENAI_COMPATIBLE: &str = "openai_compatible";

/// The protocols, with their words.
const PROTOCOLS: [(&str, &str); 5] = [
    (OPENAI, "OpenAI"),
    (OPENAI_COMPATIBLE, "OpenAI-compatible"),
    ("anthropic", "Anthropic"),
    ("gemini", "Gemini"),
    (LLAMA_CPP, "llama.cpp"),
];

/// A protocol in words: what the picker, a list row and the hero say.
fn protocol_label(p: &str) -> &str {
    PROTOCOLS
        .iter()
        .find(|(v, _)| *v == p)
        .map_or(p, |(_, l)| l)
}

/// The kind once the protocol moved from `prev` to `next`: `llama_cpp` is
/// always `llama_server` and `openai` always `generic`, leaving `llama_cpp`
/// resets the kind to `generic`, `llama_server` survives only under
/// `anthropic` and `audio_cpp` only under `openai_compatible` (llama egress
/// design §5, openai egress design §1.5, what `settle` accepts). Any other
/// move keeps the owner's pick.
fn kind_after_protocol(prev: &str, next: &str, kind: &str) -> String {
    if next == LLAMA_CPP {
        "llama_server".into()
    } else if next == OPENAI
        || prev == LLAMA_CPP
        || (next != "anthropic" && kind == "llama_server")
        || (next != OPENAI_COMPATIBLE && kind == "audio_cpp")
    {
        "generic".into()
    } else {
        kind.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_names_its_selection_and_back() {
        for sel in [Sel::New, Sel::Row(7)] {
            let path = sel.path();
            assert_eq!(
                Sel::parse(path.strip_prefix("/upstreams/")),
                Some(sel),
                "{path}"
            );
        }
        assert_eq!(Sel::parse(None), None);
        assert_eq!(Sel::parse(Some("x")), None);
        assert_eq!(list_query("?q=open&x=1"), "?q=open");
        assert_eq!(list_query(""), "");
    }

    #[test]
    fn the_kind_follows_the_protocol_into_and_out_of_llama_cpp() {
        assert_eq!(
            kind_after_protocol("openai_compatible", "llama_cpp", "generic"),
            "llama_server"
        );
        assert_eq!(
            kind_after_protocol("anthropic", "llama_cpp", "audio_cpp"),
            "llama_server"
        );
        // Leaving llama_cpp: never openai_compatible + llama_server, which the
        // server refuses.
        assert_eq!(
            kind_after_protocol("llama_cpp", "openai_compatible", "llama_server"),
            "generic"
        );
        assert_eq!(
            kind_after_protocol("llama_cpp", "anthropic", "llama_server"),
            "generic"
        );
        // Elsewhere the owner's pick stands.
        assert_eq!(
            kind_after_protocol("openai_compatible", "anthropic", "llama_server"),
            "llama_server"
        );
        // llama_server only survives under anthropic.
        assert_eq!(
            kind_after_protocol("anthropic", "gemini", "llama_server"),
            "generic"
        );
        assert_eq!(
            kind_after_protocol("anthropic", "openai_compatible", "llama_server"),
            "generic"
        );
        assert_eq!(
            kind_after_protocol("anthropic", "anthropic", "llama_server"),
            "llama_server"
        );
    }

    /// The OpenAI platform is always generic; an audio.cpp server lives under
    /// openai_compatible only (openai egress design, decision 7).
    #[test]
    fn the_kind_follows_the_protocol_into_and_out_of_the_openai_platform() {
        for kind in ["generic", "audio_cpp", "llama_server"] {
            for prev in ["openai_compatible", "anthropic", "gemini", "llama_cpp"] {
                assert_eq!(kind_after_protocol(prev, "openai", kind), "generic");
            }
        }
        // audio_cpp survives only under openai_compatible.
        assert_eq!(
            kind_after_protocol("openai_compatible", "openai_compatible", "audio_cpp"),
            "audio_cpp"
        );
        assert_eq!(
            kind_after_protocol("openai", "openai_compatible", "generic"),
            "generic"
        );
        for next in ["anthropic", "gemini"] {
            assert_eq!(
                kind_after_protocol("openai_compatible", next, "audio_cpp"),
                "generic"
            );
        }
    }
}
