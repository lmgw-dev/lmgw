//! The theme, one choice for the window: "dark", "light" or "system", which
//! follows the system's mode: the Windows app window's `data-system-theme`
//! (src-tauri's desktop_palette/win.rs), else the KDE app window's
//! `desk-dark` / `desk-light` mark (desktop_palette.rs), else the browser's
//! `prefers-color-scheme`. It follows a change of any of them while the page
//! is open. Stored under `lmgw-theme`, where boot.js reads it before first
//! paint and resolves "system" the same way; without a stored choice (a first
//! start) the theme is "system". Settings' Theme field and the main menu both
//! set it here.

use leptos::prelude::*;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

/// Where the choice lives between runs (boot.js reads the same key).
const KEY: &str = "lmgw-theme";

/// The browser's dark mode query ("system" without a desktop shell's mark).
const DARK_QUERY: &str = "(prefers-color-scheme: dark)";

#[derive(Clone, Copy)]
pub struct Theme {
    /// "dark", "light" or "system".
    pub choice: RwSignal<String>,
}

/// What "system" is now: the Windows shell's mode, the KDE shell's mark,
/// else the browser's preference.
fn system() -> &'static str {
    if let Some(el) = document().document_element() {
        match el.get_attribute("data-system-theme").as_deref() {
            Some("dark") => return "dark",
            Some("light") => return "light",
            _ => {}
        }
        let marks = el.class_list();
        if marks.contains("desk-dark") {
            return "dark";
        }
        if marks.contains("desk-light") {
            return "light";
        }
    }
    let dark = window()
        .match_media(DARK_QUERY)
        .ok()
        .flatten()
        .is_some_and(|m| m.matches());
    if dark {
        "dark"
    } else {
        "light"
    }
}

/// Bump `tick` whenever what [`system`] reads changes: the shells' marks on
/// `<html>` and the browser's preference. For the app's life.
fn follow_system(tick: RwSignal<u64>) {
    let bump = move || tick.try_update(|n| *n += 1).unwrap_or(());
    if let Some(el) = document().document_element() {
        let obs = crate::dom_watch::observe(
            &el,
            crate::dom_watch::Watch::Attributes(&["class", "data-system-theme"]),
            bump,
        );
        // The app lives as long as the page does.
        std::mem::forget(obs);
    }
    if let Ok(Some(query)) = window().match_media(DARK_QUERY) {
        let cb = Closure::<dyn FnMut()>::new(bump);
        let _ = query.add_event_listener_with_callback("change", cb.as_ref().unchecked_ref());
        cb.forget();
    }
}

/// Install the theme state and apply it. Called once from `App`.
pub fn provide_theme() {
    let choice = RwSignal::new(
        window()
            .local_storage()
            .ok()
            .flatten()
            .and_then(|s| s.get_item(KEY).ok().flatten())
            .filter(|t| matches!(t.as_str(), "dark" | "light" | "system"))
            .unwrap_or_else(|| "system".into()),
    );
    let tick = RwSignal::new(0_u64);
    follow_system(tick);
    Effect::new(move |_| {
        tick.track();
        let shown = choice.with(|t| match t.as_str() {
            "system" => system().to_string(),
            t => t.to_string(),
        });
        if let Some(el) = document().document_element() {
            if el.get_attribute("data-theme").as_deref() != Some(shown.as_str()) {
                let _ = el.set_attribute("data-theme", &shown);
            }
        }
    });
    Effect::new(move |_| {
        let t = choice.get();
        if let Ok(Some(storage)) = window().local_storage() {
            let _ = storage.set_item(KEY, &t);
        }
    });
    provide_context(Theme { choice });
}

pub fn use_theme() -> Theme {
    expect_context::<Theme>()
}

impl Theme {
    /// The choices, as (value, label): "System" first.
    pub fn options(&self) -> Vec<(String, String)> {
        [("system", "System"), ("dark", "Dark"), ("light", "Light")]
            .into_iter()
            .map(|(v, l)| (v.to_string(), l.to_string()))
            .collect()
    }
}
