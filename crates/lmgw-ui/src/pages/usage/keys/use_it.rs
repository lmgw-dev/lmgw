//! How a key is used: lmgw's address with /v1, a model, and a curl and a
//! Python snippet filled with the three, each with Copy. Under a key just
//! made, for as long as its shown-once box is, the snippets carry that key;
//! without one (Apps & devices) they carry `<your key>` and link to where a
//! key is made. With client keys off, one line says any key works. A key
//! made with a model scope is offered only the models it may ask for.
//! The model they start on is one that can answer now: a cloud or
//! passthrough model, or a local one that is running and not held.

use leptos::prelude::*;
use lmgw_api_types::ConnectInfo;

use crate::catalog::CatalogEntry;

use crate::widgets::{CopyBtn, Ico, Icon, ModelPicker, PrefGroup, Select};

/// What a snippet says where the reader puts their own key.
const YOUR_KEY: &str = "<your key>";
const NO_MODEL: &str = "<model>";

/// The curl that asks `model` one question through `base` with `key`.
pub(super) fn curl_snippet(base: &str, key: &str, model: &str) -> String {
    format!(
        "curl {base}/chat/completions \\\n  \
         -H \"Authorization: Bearer {key}\" \\\n  \
         -H \"Content-Type: application/json\" \\\n  \
         -d '{{\"model\": \"{model}\", \"messages\": [{{\"role\": \"user\", \"content\": \"Hello\"}}]}}'"
    )
}

/// The same question with the `openai` Python client.
pub(super) fn python_snippet(base: &str, key: &str, model: &str) -> String {
    format!(
        "from openai import OpenAI\n\n\
         client = OpenAI(base_url=\"{base}\", api_key=\"{key}\")\n\
         reply = client.chat.completions.create(\n    \
         model=\"{model}\",\n    \
         messages=[{{\"role\": \"user\", \"content\": \"Hello\"}}],\n\
         )\n\
         print(reply.choices[0].message.content)"
    )
}

/// The addresses a caller can use, each with /v1: this page's own first,
/// then the others lmgw answers on.
fn bases_of(origin: &str, info: Option<&ConnectInfo>) -> Vec<String> {
    let mut out = vec![format!("{}/v1", origin.trim_end_matches('/'))];
    for b in info.map(|i| i.bases.as_slice()).unwrap_or_default() {
        let v1 = format!("{}/v1", b.url.trim_end_matches('/'));
        if !out.contains(&v1) {
            out.push(v1);
        }
    }
    out
}

/// A key's model scope as it was made: the mode (`all`, `allow`, `deny`)
/// and its patterns.
#[derive(Clone, Debug, Default, PartialEq)]
pub(in crate::pages::usage) struct ModelScope {
    pub mode: String,
    pub patterns: String,
}

impl ModelScope {
    /// Whether a key with this scope may ask for `id` (the gateway's rule).
    pub fn admits(&self, id: &str) -> bool {
        lmgw_api_types::scope::admits(&self.mode, &self.patterns, id)
    }
}

/// The model the snippets start on: among the chat models `scope` admits,
/// the first that can answer now (a cloud or passthrough model; a local one
/// while it runs and the GPU is not held), else the first of them.
/// `running`: the local models whose containers are ready.
pub(super) fn default_model(
    entries: &[CatalogEntry],
    scope: Option<&ModelScope>,
    running: &[String],
    held: bool,
) -> Option<String> {
    let mut chat = entries.iter().filter(|e| {
        e.routable && e.task.as_deref() == Some("chat") && scope.is_none_or(|s| s.admits(&e.id))
    });
    let first = chat.clone().next();
    chat.find(|e| !e.local || (!held && running.contains(&e.id)))
        .or(first)
        .map(|e| e.id.clone())
}

#[component]
pub(in crate::pages::usage) fn UseIt(
    /// The group's heading.
    title: &'static str,
    /// The key the snippets carry; `<your key>` without one.
    #[prop(optional, into)]
    key: Option<Signal<String>>,
    /// That key's model scope: the picker and the default keep to it.
    #[prop(default = None)]
    scope: Option<ModelScope>,
) -> impl IntoView {
    let connect = LocalResource::new(|| crate::api::get::<ConnectInfo>("/api/connect"));
    let info = Signal::derive(move || connect.get().and_then(Result::ok));
    let origin = window().location().origin().unwrap_or_default();
    let bases = Signal::derive(move || info.with(|i| bases_of(&origin, i.as_ref())));
    let base = RwSignal::new(bases.get_untracked()[0].clone());
    let model = RwSignal::new(String::new());
    let scope = StoredValue::new(scope);
    // A model to start from (see [`default_model`]), until one is picked. It
    // follows the facts as they arrive (the catalog, the running models, the
    // hold) and stays put once all three are known.
    let catalog = crate::catalog::use_model_catalog();
    let live = crate::live::use_live();
    let auto = StoredValue::new(None::<String>);
    let settled = StoredValue::new(false);
    Effect::new(move |_| {
        let held = live.vram.with(|v| v.as_ref().map(|v| v.hold_active));
        let running = live.runtime.with(|r| {
            r.as_ref().map(|r| {
                r.iter()
                    .filter(|s| s.class == "chat" && s.state == "ready")
                    .map(|s| s.model_id.clone())
                    .collect::<Vec<_>>()
            })
        });
        let pick = catalog.entries.with(|es| {
            scope.with_value(|s| {
                default_model(
                    es,
                    s.as_ref(),
                    running.as_deref().unwrap_or_default(),
                    held.unwrap_or(false),
                )
            })
        });
        let Some(m) = pick else { return };
        if settled.get_value() {
            return;
        }
        let now = model.get_untracked();
        if now.is_empty() || auto.with_value(|a| a.as_deref() == Some(now.as_str())) {
            auto.set_value(Some(m.clone()));
            if m != now {
                model.set(m);
            }
        }
        if held.is_some() && running.is_some() && catalog.read_yet() {
            settled.set_value(true);
        }
    });
    // The models outside the key's scope are listed apart, not offered.
    let outside = scope.with_value(|s| {
        s.clone()
            .filter(|s| s.mode == "allow" || s.mode == "deny")
            .map(|s| {
                (
                    Callback::new(move |e: CatalogEntry| !s.admits(&e.id)),
                    "outside this key's scope",
                )
            })
    });
    let key_text = move || key.map_or_else(|| YOUR_KEY.to_string(), |k| k.get());
    let model_text = move || {
        let m = model.get();
        if m.trim().is_empty() {
            NO_MODEL.to_string()
        } else {
            m
        }
    };
    let curl = Signal::derive(move || curl_snippet(&base.get(), &key_text(), &model_text()));
    let python = Signal::derive(move || python_snippet(&base.get(), &key_text(), &model_text()));
    let auth_off = move || info.with(|i| i.as_ref().is_some_and(|i| !i.auth_enabled));
    let several = move || bases.with(|b| b.len() > 1);
    let base_opts = Signal::derive(move || {
        bases.with(|b| b.iter().map(|u| (u.clone(), u.clone())).collect::<Vec<_>>())
    });
    let snippet = move |label: &'static str, copy_title: &'static str, code: Signal<String>| {
        view! {
            <div class="prow stack block use-it-snippet">
                <div class="use-it-head">
                    <span class="prow-title">{label}</span>
                    {move || view! { <CopyBtn text=code.get() title=copy_title/> }}
                </div>
                <pre class="code-block use-it-code" data-scrolls-sideways>{move || code.get()}</pre>
            </div>
        }
    };
    view! {
        <PrefGroup title=title>
            <Show when=auth_off>
                <div class="prow notice-row">
                    "Any key works until you "
                    <a href="/settings/network?q=client%20key">"switch keys on"</a>
                </div>
            </Show>
            <div class="prow use-it-base">
                <div class="prow-text">
                    <span class="prow-title">"Base URL"</span>
                    <span class="prow-sub">"Where an OpenAI client points"</span>
                </div>
                <div class="prow-end">
                    <Show
                        when=several
                        fallback=move || view! { <span class="mono-sm use-it-url">{move || base.get()}</span> }
                    >
                        <Select value=base options=base_opts label="Base URL"/>
                    </Show>
                    {move || view! { <CopyBtn text=base.get() title="Copy the base URL"/> }}
                </div>
            </div>
            <div class="prow stack field-row">
                <div class="prow-text">
                    <span class="prow-title">"Model"</span>
                    <span class="prow-sub">"What the snippets ask"</span>
                </div>
                <div class="prow-end">
                    {match outside {
                        Some(d) => view! { <ModelPicker value=model tasks=&["chat"] label="Model" disallow=d/> }.into_any(),
                        None => view! { <ModelPicker value=model tasks=&["chat"] label="Model"/> }.into_any(),
                    }}
                </div>
            </div>
            {snippet("curl", "Copy the curl snippet", curl)}
            {snippet("Python", "Copy the Python snippet", python)}
            {key.is_none().then(|| view! {
                <a class="prow action" href="/usage/keys">
                    <div class="prow-text">
                        <span class="prow-title">"Make a key"</span>
                        <span class="prow-sub">"Keys & budgets shows these snippets with it filled in"</span>
                    </div>
                    <Icon ico=Ico::Right class="prow-chevron"/>
                </a>
            })}
        </PrefGroup>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lmgw_api_types::BaseUrl;

    #[test]
    fn the_snippets_carry_the_base_the_key_and_the_model() {
        let c = curl_snippet("http://127.0.0.1:8001/v1", "sk-x", "gemma");
        assert!(c.starts_with("curl http://127.0.0.1:8001/v1/chat/completions"));
        assert!(c.contains("Bearer sk-x"));
        assert!(c.contains("\"model\": \"gemma\""));
        let p = python_snippet("http://127.0.0.1:8001/v1", "sk-x", "gemma");
        assert!(p.contains("OpenAI(base_url=\"http://127.0.0.1:8001/v1\", api_key=\"sk-x\")"));
        assert!(p.contains("model=\"gemma\""));
        assert!(p.ends_with("print(reply.choices[0].message.content)"));
    }

    fn entry(id: &str, local: bool) -> CatalogEntry {
        CatalogEntry {
            id: id.into(),
            source: String::new(),
            group_label: String::new(),
            vendor: None,
            task: Some("chat".into()),
            ctx: None,
            price_in: None,
            price_out: None,
            price_varies: false,
            vision: None,
            tools: false,
            reasoning: false,
            reasoning_facts: None,
            local,
            routable: true,
        }
    }

    #[test]
    fn the_default_model_is_one_that_can_answer_now_and_the_key_may_ask_for() {
        let es = vec![
            entry("gemma4-12b", true),
            entry("qwen3.5-0.8b", true),
            entry("kilo/triage", false),
            CatalogEntry {
                task: Some("embedding".into()),
                ..entry("embed/x", false)
            },
        ];
        let running = vec!["qwen3.5-0.8b".to_string()];
        // A running local model or a cloud one, in the catalog's order.
        assert_eq!(
            default_model(&es, None, &running, false).as_deref(),
            Some("qwen3.5-0.8b")
        );
        assert_eq!(
            default_model(&es, None, &[], false).as_deref(),
            Some("kilo/triage")
        );
        // Under the hold no local model answers, running or not.
        assert_eq!(
            default_model(&es, None, &running, true).as_deref(),
            Some("kilo/triage")
        );
        // Nothing that answers now: the first chat model, as before.
        assert_eq!(
            default_model(&es[..2], None, &[], true).as_deref(),
            Some("gemma4-12b")
        );
        // A scope keeps to the models it admits.
        let kilo = ModelScope {
            mode: "allow".into(),
            patterns: "kilo/*".into(),
        };
        assert_eq!(
            default_model(&es, Some(&kilo), &running, false).as_deref(),
            Some("kilo/triage")
        );
        let no_kilo = ModelScope {
            mode: "deny".into(),
            patterns: "kilo/*".into(),
        };
        assert_eq!(
            default_model(&es, Some(&no_kilo), &[], true).as_deref(),
            Some("gemma4-12b")
        );
        let nothing = ModelScope {
            mode: "allow".into(),
            patterns: "openai/*".into(),
        };
        assert_eq!(default_model(&es, Some(&nothing), &running, false), None);
    }

    #[test]
    fn the_page_s_own_address_comes_first_and_none_twice() {
        let info = ConnectInfo {
            bases: vec![
                BaseUrl {
                    url: "http://127.0.0.1:8001".into(),
                    label: "loopback".into(),
                },
                BaseUrl {
                    url: "http://192.0.2.4:8001/".into(),
                    label: "LAN".into(),
                },
            ],
            auth_enabled: true,
            models: Vec::new(),
            catalog_prefixes: Vec::new(),
            device_port: None,
            device_urls: Vec::new(),
        };
        assert_eq!(
            bases_of("http://127.0.0.1:8001", Some(&info)),
            ["http://127.0.0.1:8001/v1", "http://192.0.2.4:8001/v1"]
        );
        assert_eq!(bases_of("http://x/", None), ["http://x/v1"]);
    }
}
