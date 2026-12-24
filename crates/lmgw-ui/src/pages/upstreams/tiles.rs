//! The provider tiles a new upstream starts with: OpenAI, Anthropic,
//! Gemini, OpenRouter and any other OpenAI-compatible server. A pick fills
//! the form (protocol, base URL, a name and a passthrough prefix nobody has
//! yet, the whole catalog exposed), so the owner types only the key; a pick
//! of another tile re-fills only what the last pick filled. Until the
//! upstream list is read the tiles are busy: a free name and prefix need it.

use leptos::prelude::*;

use super::form::UpForm;
use super::OPENAI_COMPATIBLE;
use crate::widgets::Busy;

/// One provider the form can start from.
pub(super) struct Tile {
    pub title: &'static str,
    pub sub: &'static str,
    pub protocol: &'static str,
    /// Its address; `None` for the server the owner names.
    pub url: Option<&'static str>,
    /// The name and prefix its upstream gets; `None` for the owner's own.
    pub name: Option<&'static str>,
    pub prefix: Option<&'static str>,
}

pub(super) const TILES: [Tile; 5] = [
    Tile {
        title: "OpenAI",
        sub: "api.openai.com",
        protocol: super::OPENAI,
        url: Some("https://api.openai.com/v1"),
        name: Some("OpenAI"),
        prefix: Some("openai"),
    },
    Tile {
        title: "Anthropic",
        sub: "api.anthropic.com",
        protocol: "anthropic",
        url: Some("https://api.anthropic.com"),
        name: Some("Anthropic"),
        prefix: Some("anthropic"),
    },
    Tile {
        title: "Gemini",
        sub: "Google's Gemini API",
        protocol: "gemini",
        url: Some("https://generativelanguage.googleapis.com"),
        name: Some("Gemini"),
        prefix: Some("gemini"),
    },
    Tile {
        title: "OpenRouter",
        sub: "Many providers with one key",
        protocol: OPENAI_COMPATIBLE,
        url: Some("https://openrouter.ai/api/v1"),
        name: Some("OpenRouter"),
        prefix: Some("openrouter"),
    },
    Tile {
        title: "Other OpenAI-compatible",
        sub: "Any server that speaks the OpenAI API",
        protocol: OPENAI_COMPATIBLE,
        url: None,
        name: None,
        prefix: None,
    },
];

/// `base`, or "base 2", "base 3" … when another upstream has the name (the
/// gateway's key, compared as the form's own check does: trimmed, exact).
pub(super) fn free_name(base: &str, taken: &[String]) -> String {
    let has = |n: &str| taken.iter().any(|t| t.trim() == n);
    if !has(base) {
        return base.to_string();
    }
    (2..)
        .map(|i| format!("{base} {i}"))
        .find(|n| !has(n))
        .unwrap_or_default()
}

/// `base`, or "base-2", "base-3" … when another upstream's models are
/// requested under it already. An empty prefix stays empty.
pub(super) fn free_prefix(base: &str, taken: &[String]) -> String {
    let has = |p: &str| taken.iter().any(|t| t.trim() == p);
    if base.is_empty() || !has(base) {
        return base.to_string();
    }
    (2..)
        .map(|i| format!("{base}-{i}"))
        .find(|p| !has(p))
        .unwrap_or_default()
}

/// A name as a prefix: lower case, letters, digits and "-" only, a run of
/// anything else one "-".
pub(super) fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.trim().chars().flat_map(char::to_lowercase) {
        if c.is_alphanumeric() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_end_matches('-').to_string()
}

/// The tile picked, and what its pick wrote, which the next pick may
/// replace (a value typed since stays).
#[derive(Clone, Copy)]
pub(super) struct Picks {
    pub picked: RwSignal<Option<usize>>,
    form: UpForm,
    /// The names and prefixes the other upstreams have.
    names: Signal<Vec<String>>,
    prefixes: Signal<Vec<String>>,
    /// The upstream list is read: until then no pick knows which name and
    /// prefix are free.
    ready: Signal<bool>,
    name_filled: StoredValue<Option<String>>,
    prefix_filled: StoredValue<Option<String>>,
    /// The form as the last pick left it: a draft that still holds only
    /// that has nothing typed into it.
    fill: RwSignal<Option<Vec<String>>>,
}

impl Picks {
    pub fn new(
        form: UpForm,
        names: Signal<Vec<String>>,
        prefixes: Signal<Vec<String>>,
        ready: Signal<bool>,
    ) -> Self {
        let p = Self {
            picked: RwSignal::new(None),
            form,
            names,
            prefixes,
            ready,
            name_filled: StoredValue::new(None),
            prefix_filled: StoredValue::new(None),
            fill: RwSignal::new(None),
        };
        // The server the owner names: its prefix follows the name as typed,
        // until the prefix is edited.
        Effect::new(move |_| {
            let name = form.name.get();
            if p.picked.get().and_then(|i| TILES[i].prefix).is_some() || p.picked.get().is_none() {
                return;
            }
            p.fill_prefix(&slug(&name));
        });
        p
    }

    /// A new draft starts over: no tile picked, nothing filled.
    pub fn reset(self) {
        self.picked.set(None);
        self.name_filled.set_value(None);
        self.prefix_filled.set_value(None);
        self.fill.set(None);
    }

    /// The draft holds nothing but what the picked tile filled in (tracked):
    /// leaving it loses nothing anyone typed.
    pub fn only_fill(self) -> Signal<bool> {
        let (fill, form) = (self.fill, self.form);
        Signal::derive(move || fill.with(|f| f.as_ref().is_some_and(|f| *f == form.values())))
    }

    /// Whether `i` is the tile picked.
    pub fn is(self, i: usize) -> Signal<bool> {
        let picked = self.picked;
        Signal::derive(move || picked.get() == Some(i))
    }

    /// The owner's own server: its Base URL is typed, so it stands with the
    /// name and the key.
    pub fn own_server(self) -> Signal<bool> {
        let picked = self.picked;
        Signal::derive(move || picked.get().is_some_and(|i| TILES[i].url.is_none()))
    }

    pub fn pick(self, i: usize) {
        if !self.ready.get_untracked() {
            return;
        }
        let t = &TILES[i];
        let f = self.form;
        let untouched = f.dirty.with_untracked(Vec::is_empty) || untrack(|| self.only_fill().get());
        f.pick_provider(t.protocol, t.url);
        let name = t
            .name
            .map(|n| self.names.with_untracked(|taken| free_name(n, taken)))
            .unwrap_or_default();
        let now = f.name.get_untracked();
        let ours = self
            .name_filled
            .get_value()
            .is_some_and(|n| n == now.trim());
        if now.trim().is_empty() || ours {
            self.name_filled.set_value(Some(name.clone()));
            if name != now {
                f.name.set(name.clone());
            }
        }
        f.expose_all.set(true);
        self.picked.set(Some(i));
        let prefix = match t.prefix {
            Some(p) => p.to_string(),
            None => slug(&f.name.get_untracked()),
        };
        self.fill_prefix(&prefix);
        // A pick keeps what was typed: only a draft that held nothing typed
        // before it holds only the fill after it.
        self.fill.set(untouched.then(|| f.snapshot()));
    }

    /// `base` (or a free form of it) into a prefix that is empty or holds
    /// the last fill.
    fn fill_prefix(self, base: &str) {
        let f = self.form;
        let now = f.expose_prefix.get_untracked();
        let ours = self
            .prefix_filled
            .get_value()
            .is_some_and(|p| p == now.trim());
        if !now.trim().is_empty() && !ours {
            return;
        }
        let next = self
            .prefixes
            .with_untracked(|taken| free_prefix(base, taken));
        self.prefix_filled.set_value(Some(next.clone()));
        if next != now {
            f.expose_prefix.set(next);
        }
    }
}

/// The tiles, as a group of toggle buttons; the first takes the focus on
/// `/upstreams/new`. Busy (they keep the focus, a press does nothing) until
/// the upstream list is read.
#[component]
pub(super) fn Tiles(picks: Picks) -> impl IntoView {
    let busy = Busy::new(Signal::derive(move || !picks.ready.get()));
    view! {
        <section class="pref-group up-tiles-group">
            <div class="pref-head">
                <h2>"Provider"</h2>
            </div>
            <div class="up-tiles" role="group" aria-label="Provider">
                {TILES
                    .iter()
                    .enumerate()
                    .map(|(i, t)| {
                        let on = picks.is(i);
                        view! {
                            <button
                                type="button"
                                class="up-tile"
                                data-autofocus=(i == 0).then_some("")
                                aria-pressed=move || on.get().to_string()
                                aria-disabled=busy.aria_disabled()
                                aria-busy=busy.aria_busy()
                                on:click=busy.press(move |_| {
                                    picks.pick(i);
                                    focus_after_pick(i);
                                })
                            >
                                <span class="up-tile-title">{t.title}</span>
                                <span class="up-tile-sub">{t.sub}</span>
                            </button>
                        }
                    })
                    .collect_view()}
            </div>
        </section>
    }
}

/// After a pick the focus goes on to what is left to type: the key, or for
/// the owner's own server its name while that is empty.
fn focus_after_pick(i: usize) {
    let own = TILES[i].url.is_none();
    request_animation_frame(move || {
        let doc = document();
        let pick = |sel: &str| {
            use wasm_bindgen::JsCast;
            doc.query_selector(sel)
                .ok()
                .flatten()
                .and_then(|e| e.dyn_into::<web_sys::HtmlInputElement>().ok())
        };
        let name = pick(".mdetail-pane .up-connection [data-field=\"name\"] input")
            .filter(|n| own && n.value().trim().is_empty());
        if let Some(el) = name.or_else(|| pick(".mdetail-pane .up-connection input.up-key")) {
            crate::widgets::focus_el(&el);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_taken_name_gets_the_next_number() {
        assert_eq!(free_name("OpenAI", &names(&[])), "OpenAI");
        assert_eq!(free_name("OpenAI", &names(&["OpenAI"])), "OpenAI 2");
        assert_eq!(
            free_name("OpenAI", &names(&["OpenAI", "OpenAI 2"])),
            "OpenAI 3"
        );
        // The gateway's names are exact: another case is another name.
        assert_eq!(free_name("OpenAI", &names(&["openai"])), "OpenAI");
    }

    #[test]
    fn a_taken_prefix_gets_the_next_number() {
        assert_eq!(free_prefix("openai", &names(&["anthropic"])), "openai");
        assert_eq!(free_prefix("openai", &names(&["openai"])), "openai-2");
        assert_eq!(free_prefix("", &names(&[""])), "");
    }

    #[test]
    fn a_name_as_a_prefix_keeps_letters_digits_and_dashes() {
        assert_eq!(slug("My Server"), "my-server");
        assert_eq!(slug("  vLLM @ box_2  "), "vllm-box-2");
        assert_eq!(slug("a--b"), "a-b");
        assert_eq!(slug("!!"), "");
    }

    #[test]
    fn every_named_tile_has_its_address_and_the_last_none() {
        for t in &TILES[..4] {
            assert!(
                t.url.is_some_and(|u| u.starts_with("https://")),
                "{}",
                t.title
            );
            assert!(t.name.is_some() && t.prefix.is_some(), "{}", t.title);
        }
        assert!(TILES[4].url.is_none() && TILES[4].name.is_none());
        // The named providers' addresses are the ones picking their
        // protocol puts in.
        for t in &TILES[..3] {
            assert_eq!(super::super::form::provider_url(t.protocol), t.url);
        }
    }
}
