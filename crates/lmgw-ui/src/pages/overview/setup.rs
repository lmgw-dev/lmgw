//! Overview — the setup checklist of an empty install: four rows that tick
//! themselves (this computer, a local model, a cloud account, an app or
//! Kai), each with a button to the page that does it, and a Dismiss under
//! them. While no model of any class exists and nothing runs it stands in
//! the Running models section alone ("Getting started"); once one does, it
//! stands above the section's table, which never hides behind it.
//!
//! Whether it shows is decided once per browser, on the first visit whose
//! reads answered (`lmgw.ui.overview.setup`): an install with no model of
//! any class and no upstream but local llama.cpp ones stores `shown`, any
//! other stores `not-needed` and never shows it. A shown list stays until it
//! is dismissed (`dismissed`) or every row is ticked (`done`).

use leptos::prelude::*;
use leptos::task::spawn_local;
use lmgw_api_types::machine::MachineVerdict;
use lmgw_api_types::{KeysResponse, ModelsFull, UpstreamsResponse};

use crate::live::use_live;
use crate::widgets::{ActionRow, PrefGroup};

/// The stored decision, under `lmgw.ui.`.
const PREF: &str = "overview.setup";
const SHOWN: &str = "shown";

/// What the checklist needs to be known: whether it shows, and its rows'
/// reads.
#[derive(Clone, Copy)]
pub(super) struct Setup {
    pref: RwSignal<String>,
    upstreams: RwSignal<Option<UpstreamsResponse>>,
    keys: RwSignal<Option<KeysResponse>>,
    models: LocalResource<crate::api::Result<ModelsFull>>,
}

impl Setup {
    /// The checklist shows.
    pub(super) fn shown(self) -> bool {
        self.pref.with(|p| p == SHOWN)
    }

    /// A local model of any class exists.
    pub(super) fn has_model(self) -> bool {
        self.models.with(|m| {
            m.as_ref()
                .and_then(|r| r.as_ref().ok())
                .is_some_and(any_model)
        })
    }

    /// An upstream that is not a local llama.cpp one exists.
    fn has_cloud(self) -> bool {
        self.upstreams.with(|u| u.as_ref().is_some_and(any_cloud))
    }

    /// A client key or a paired device exists.
    fn has_app(self) -> bool {
        self.keys.with(|k| {
            k.as_ref().is_some_and(|k| {
                k.keys
                    .iter()
                    .any(|k| matches!(k.kind.as_str(), "key" | "device"))
            })
        })
    }
}

fn any_model(m: &ModelsFull) -> bool {
    !(m.local.is_empty() && m.aux.is_empty() && m.audio.is_empty() && m.image.is_empty())
}

fn any_cloud(u: &UpstreamsResponse) -> bool {
    u.upstreams.iter().any(|u| u.kind != "llama_server")
}

/// The checklist's state for this visit: decided when undecided, its reads
/// made while it shows (the keys again on every key change).
pub(super) fn use_setup(models: LocalResource<crate::api::Result<ModelsFull>>) -> Setup {
    let live = use_live();
    let pref = crate::prefs::persisted_string(PREF, "");
    let upstreams = RwSignal::new(None::<UpstreamsResponse>);
    let keys = RwSignal::new(None::<KeysResponse>);
    let s = Setup {
        pref,
        upstreams,
        keys,
        models,
    };
    let wanted = move || pref.with(|p| p.is_empty() || p == SHOWN);
    if wanted() {
        spawn_local(async move {
            if let Ok(u) = crate::api::get::<UpstreamsResponse>("/api/upstreams").await {
                upstreams.try_set(Some(u));
            }
        });
    }
    Effect::new(move |_| {
        live.keys.track();
        if !s.shown() {
            return;
        }
        spawn_local(async move {
            if let Ok(k) = crate::api::get::<KeysResponse>("/api/usage/keys").await {
                keys.try_set(Some(k));
            }
        });
    });
    // Undecided: shown on an empty install, never on another.
    Effect::new(move |_| {
        if !pref.with(String::is_empty) {
            return;
        }
        let Some(Ok(empty_models)) = models.with(|m| {
            m.as_ref()
                .map(|r| r.as_ref().map(|m| !any_model(m)).map_err(|_| ()))
        }) else {
            return;
        };
        let Some(no_cloud) = upstreams.with(|u| u.as_ref().map(|u| !any_cloud(u))) else {
            return;
        };
        pref.set(
            if empty_models && no_cloud {
                SHOWN
            } else {
                "not-needed"
            }
            .to_string(),
        );
    });
    // Every row ticked: done for good.
    Effect::new(move |_| {
        if s.shown()
            && machine_ok(live.machine.with(|m| m.as_ref().map(|m| m.verdict)))
            && s.has_model()
            && s.has_cloud()
            && s.has_app()
        {
            pref.set("done".to_string());
        }
    });
    s
}

fn machine_ok(v: Option<MachineVerdict>) -> bool {
    matches!(v, Some(MachineVerdict::Ready | MachineVerdict::CloudOnly))
}

/// The four rows and Dismiss.
#[component]
pub(super) fn SetupList(setup: Setup) -> impl IntoView {
    let live = use_live();
    let machine = move || live.machine.get();
    let machine_sub = move || match machine() {
        None => "Checking…".to_string(),
        Some(m) => match m.verdict {
            MachineVerdict::Ready => "Ready for local models".to_string(),
            MachineVerdict::CloudOnly => "No graphics card: cloud models only".to_string(),
            _ => m.headline,
        },
    };
    let machine_end = move || {
        let v = machine().map(|m| m.verdict);
        if machine_ok(v) {
            done().into_any()
        } else if v.is_some() {
            view! { <a class="btn" href="/settings/gpu">"Set it up"</a> }.into_any()
        } else {
            ().into_any()
        }
    };
    let step = move |ticked: bool, label: &'static str, href: &'static str| {
        if ticked {
            done().into_any()
        } else {
            view! { <a class="btn" href=href>{label}</a> }.into_any()
        }
    };
    // The list's footer, under the rows: where it is drawn and where Tab
    // reaches it agree. Its press takes it away, so the focus goes to the
    // section's toggle.
    let dismiss = move || {
        view! {
            <button
                type="button"
                class="link-btn"
                title="Hide this list; it does not come back"
                on:click=move |ev| {
                    let to = super::hand_focus::section_toggle(&ev);
                    setup.pref.set("dismissed".to_string());
                    if let Some(to) = to {
                        super::hand_focus::catch(to);
                    }
                }
            >
                "Hide this list"
            </button>
        }
    };
    view! {
        <div class="ov-setup">
            <PrefGroup>
                <ActionRow title="This computer" sub=machine_sub>
                    {machine_end}
                </ActionRow>
                <ActionRow
                    title="Get a model by its name"
                    sub="Find a model for this computer and download it"
                >
                    {move || step(setup.has_model(), "Find a model", "/models/find")}
                </ActionRow>
                <ActionRow
                    title="Add a cloud account"
                    sub="OpenAI, Anthropic, Gemini or OpenRouter, with your key"
                >
                    {move || step(setup.has_cloud(), "Add an account", "/upstreams/new")}
                </ActionRow>
                <ActionRow title="Connect an app or Kai" sub="Use lmgw from your own apps, or pair Kai">
                    {move || step(setup.has_app(), "Connect", "/apps")}
                </ActionRow>
            </PrefGroup>
            <div class="ov-setup-hide">{dismiss}</div>
        </div>
    }
}

/// A ticked row's end.
fn done() -> impl IntoView {
    view! { <span class="ov-setup-done">"✓ Done"</span> }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lmgw_api_types::UpstreamView;

    #[test]
    fn only_local_llama_upstreams_leave_an_install_without_cloud() {
        let up = |kind: &str| UpstreamView {
            kind: kind.to_string(),
            ..Default::default()
        };
        let none = UpstreamsResponse {
            upstreams: vec![up("llama_server")],
        };
        assert!(!any_cloud(&none));
        let some = UpstreamsResponse {
            upstreams: vec![up("llama_server"), up("openai_compatible")],
        };
        assert!(any_cloud(&some));
        assert!(!any_model(&ModelsFull::default()));
    }

    #[test]
    fn the_machine_row_ticks_for_ready_and_cloud_only() {
        assert!(machine_ok(Some(MachineVerdict::Ready)));
        assert!(machine_ok(Some(MachineVerdict::CloudOnly)));
        assert!(!machine_ok(Some(MachineVerdict::NeedsDriver)));
        assert!(!machine_ok(None));
    }
}
