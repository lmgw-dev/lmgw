//! The upstream form's groups. A saved row shows them all: connection,
//! authentication, limits, catalog, pricing. A new one starts with the
//! provider tiles; once one is picked, the form asks for the name and the
//! key (and the Base URL of the owner's own server), and everything else
//! is under a closed "More options".

use leptos::prelude::*;
use lmgw_api_types::UpstreamView;

use super::form::UpForm;
use super::tiles::{Picks, Tiles};
use super::{Page, LLAMA_CPP, OPENAI, OPENAI_COMPATIBLE, PROTOCOLS};
use crate::widgets::{
    ActionRow, ComboRow, EntryRow, NumberRow, PrefGroup, Section, Spin, SwitchRow, TextRow,
};

/// What a provider that refuses the output-modality question gets instead,
/// said once, under the hero.
pub(super) const PLAIN_CATALOG: &str =
    "This provider does not take output_modalities; its plain catalog is listed";

pub(super) fn catalog_href(name: &str) -> String {
    format!(
        "/models/catalog?upstream={}",
        String::from(js_sys::encode_uri_component(name))
    )
}

pub(super) fn prices_href(name: &str) -> String {
    format!(
        "/usage/prices?q={}",
        String::from(js_sys::encode_uri_component(name))
    )
}

/// A saved row's groups.
#[component]
pub(super) fn Groups(page: Page, form: UpForm, row: Memo<Option<UpstreamView>>) -> impl IntoView {
    let saved_catalog = move || {
        row.with(|r| {
            r.as_ref()
                .filter(|u| u.expose_all)
                .map(|u| catalog_href(&u.name))
        })
    };
    view! {
        <PrefGroup title="Connection">
            {enabled_row(form)}
            {name_row(page, form)}
            {protocol_rows(form)}
            {url_row(page, form)}
        </PrefGroup>
        <PrefGroup title="Authentication">
            {key_row(form, row)}
            {headers_row(form)}
        </PrefGroup>
        {limits_group(form)}
        <PrefGroup title="Catalog">
            {catalog_rows(form)}
            {move || {
                saved_catalog()
                    .map(|href| {
                        view! {
                            <ActionRow
                                title="Open its catalog"
                                sub="Every model it exposes, in Models → Upstream catalogs"
                                chevron=true
                                on_click=Callback::new(move |()| {
                                    page.nav.go(&href, false);
                                })
                            />
                        }
                    })
            }}
        </PrefGroup>
        {move || {
            row.get()
                .map(|u| {
                    let href = prices_href(&u.name);
                    view! {
                        <PrefGroup title="Pricing">
                            <ActionRow
                                title="Prices"
                                sub="What each unit of its models costs: the prices its catalog advertises, and the rows set by hand (Usage → Prices)"
                                chevron=true
                                on_click=Callback::new(move |()| {
                                    page.nav.go(&href, false);
                                })
                            />
                        </PrefGroup>
                    }
                })
        }}
    }
}

/// A new upstream's form: the tiles, then the name and the key, then the
/// rest folded.
#[component]
pub(super) fn NewGroups(
    page: Page,
    form: UpForm,
    row: Memo<Option<UpstreamView>>,
    picks: Picks,
) -> impl IntoView {
    let own = picks.own_server();
    view! {
        <Tiles picks=picks/>
        <Show when=move || picks.picked.with(Option::is_some)>
            <section class="pref-group up-connection">
                <div class="pref-head">
                    <h2>"Connection"</h2>
                </div>
                <div class="boxed">
                    {name_row(page, form)}
                    <Show when=move || own.get()>{url_row(page, form)}</Show>
                    {key_row(form, row)}
                </div>
            </section>
            <Section title="More options" default_open=false>
                <PrefGroup>
                    {enabled_row(form)}
                    {protocol_rows(form)}
                    <Show when=move || !own.get()>{url_row(page, form)}</Show>
                </PrefGroup>
                <PrefGroup title="Authentication">{headers_row(form)}</PrefGroup>
                {limits_group(form)}
                <PrefGroup title="Catalog">
                    {catalog_rows(form)}
                </PrefGroup>
            </Section>
        </Show>
    }
}

fn enabled_row(form: UpForm) -> impl IntoView {
    view! {
        <SwitchRow
            title="Enabled"
            sub="Requests are routed to it; off, its aliases and catalog are not offered"
            value=form.enabled
            dirty=form.is_dirty("enabled")
        />
    }
}

fn name_row(page: Page, form: UpForm) -> impl IntoView {
    move || {
        page.new_form.track();
        view! {
            <EntryRow
                title="Name"
                value=form.name
                dirty=form.is_dirty("name")
                required=true
                field="name"
                error=Signal::derive(move || form.name_error.get())
            />
        }
    }
}

fn url_row(page: Page, form: UpForm) -> impl IntoView {
    view! {
        <div class="prow-wrap" on:focusout=move |_| form.url_left()>
            {move || {
                page.new_form.track();
                view! {
                    <EntryRow
                        title="Base URL"
                        value=form.base_url
                        mono=true
                        wide=true
                        placeholder="https://api.example/v1"
                        dirty=form.is_dirty("base_url")
                        required=true
                        field="base_url"
                        error=Signal::derive(move || form.url_error.get())
                    />
                }
            }}
        </div>
    }
}

/// The protocol, and the kind where the protocol leaves one to pick.
fn protocol_rows(form: UpForm) -> impl IntoView {
    let protocol_opts = Signal::derive(|| {
        PROTOCOLS
            .iter()
            .map(|(v, l)| (v.to_string(), l.to_string()))
            .collect::<Vec<_>>()
    });
    let protocol = form.protocol;
    // llama-server is a kind of the Anthropic protocol only: llama.cpp's own
    // server is the llama_cpp protocol (llama egress design §5). An external
    // audio.cpp server is OpenAI-compatible (openai egress design §1.5).
    let kind_opts = Signal::derive(move || {
        let anthropic = protocol.with(|p| p == "anthropic");
        let compatible = protocol.with(|p| p == OPENAI_COMPATIBLE);
        [
            ("generic", "Generic"),
            ("llama_server", "llama-server"),
            ("audio_cpp", "audio.cpp"),
        ]
        .into_iter()
        .filter(|(v, _)| anthropic || *v != "llama_server")
        .filter(|(v, _)| compatible || *v != "audio_cpp")
        .map(|(v, l)| (v.to_string(), l.to_string()))
        .collect::<Vec<_>>()
    });
    let llama_cpp = move || protocol.with(|p| p == LLAMA_CPP);
    let platform = move || protocol.with(|p| p == OPENAI);
    view! {
        <ComboRow
            title="Protocol"
            sub=move || {
                match protocol.get().as_str() {
                    LLAMA_CPP => "llama.cpp's own server: llama-server or ik_llama.cpp",
                    OPENAI => "The OpenAI platform, api.openai.com",
                    OPENAI_COMPATIBLE => "Any other provider with OpenAI's API shape",
                    _ => "",
                }
            }
            value=form.protocol
            options=protocol_opts
            dirty=form.is_dirty("protocol")
            field="protocol"
        />
        // llama_cpp is always a llama-server and openai always generic: no
        // kind to pick.
        <Show when=move || !llama_cpp() && !platform()>
            <ComboRow
                title="Kind"
                sub="What answers at the URL, when it is a server lmgw knows"
                value=form.kind
                options=kind_opts
                dirty=form.is_dirty("kind")
                field="kind"
            />
        </Show>
    }
}

fn key_row(form: UpForm, row: Memo<Option<UpstreamView>>) -> impl IntoView {
    let has_key = move || row.with(|r| r.as_ref().is_some_and(|u| u.has_api_key));
    let key_dirty = form.is_dirty("api_key");
    view! {
        <div class="prow entry" class:dirty=move || key_dirty.get()>
            <div class="prow-text">
                <span class="prow-title">"API key"</span>
                <span class="prow-sub">
                    {move || {
                        if has_key() {
                            "Stored: empty keeps it, a key typed here replaces it"
                        } else {
                            "None stored"
                        }
                    }}
                </span>
            </div>
            <div class="prow-end">
                <input
                    class="prow-entry mono up-key"
                    type="password"
                    autocomplete="off"
                    spellcheck="false"
                    aria-label="API key"
                    placeholder=move || if has_key() { "(unchanged)" } else { "" }
                    prop:value=move || form.api_key.get()
                    on:input=move |ev| form.api_key.set(event_target_value(&ev))
                    // Enter presses Save, as in the kit's rows.
                    on:keydown=move |ev| {
                        crate::widgets::enter_saves(&ev);
                    }
                />
            </div>
        </div>
    }
}

fn headers_row(form: UpForm) -> impl IntoView {
    view! {
        <TextRow
            mono=true
            title="Extra headers"
            sub="Name: Value per line; stored values show as <set>"
            value=form.headers
            dirty=form.is_dirty("headers")
            error=Signal::derive(move || form.headers_error.get())
        />
    }
}

fn limits_group(form: UpForm) -> impl IntoView {
    view! {
        <PrefGroup title="Limits">
            <NumberRow
                title="Timeout"
                sub="How long lmgw waits for an answer to start, and, once a streamed answer has begun, how long it may go silent before lmgw ends it with an error. 0 = no limit."
                value=form.timeout
                spin=Spin { min: Some(0.0), ..Spin::default() }
                unit="ms"
                dirty=form.is_dirty("timeout")
                error=Signal::derive(move || form.timeout_error.get())
            />
        </PrefGroup>
    }
}

/// The catalog's switches.
fn catalog_rows(form: UpForm) -> impl IntoView {
    let protocol = form.protocol;
    let platform = move || protocol.with(|p| p == OPENAI);
    let compatible = move || protocol.with(|p| p == OPENAI_COMPATIBLE);
    view! {
        <SwitchRow
            title="Expose the whole catalog"
            sub="Passthrough: every model it lists can be requested as prefix/model, without an alias"
            value=form.expose_all
            dirty=form.is_dirty("expose_all")
        />
        <EntryRow
            title="Passthrough prefix"
            sub="Empty requests its models by their own ids"
            value=form.expose_prefix
            mono=true
            dirty=form.is_dirty("expose_prefix")
        />
        // OpenRouter lists its non-text models (decisions, embeddings,
        // speech, images…) only when asked; Gemini's OpenAI-compatible
        // endpoint refuses the question (decision-models design §6.2).
        <Show when=compatible>
            <SwitchRow
                title="List every output modality"
                sub="Asks GET …/models?output_modalities=all; off for an endpoint that refuses it, such as Gemini's OpenAI-compatible one"
                value=form.catalog_all_modalities
                dirty=form.is_dirty("catalog_all_modalities")
            />
            <SwitchRow
                title="Native /v1/responses"
                sub="Forwards /v1/responses to it as it is, instead of answering it from /v1/chat/completions"
                value=form.supports_responses
                dirty=form.is_dirty("supports_responses")
            />
        </Show>
        <Show when=platform>
            <ActionRow
                title="Native /v1/responses"
                sub="Always on the OpenAI platform. Requests with MCP tools lmgw serves, or continuing a response lmgw stored, stay in lmgw's own loop."
            />
        </Show>
    }
}
