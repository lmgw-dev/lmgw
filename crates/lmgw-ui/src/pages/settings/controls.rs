//! Settings — the controls that act at once: GPU hold, apply, check now, theme and scale.

use super::prow::SetField;
use super::*;

// ---------------------------------------------------------------------------
// Controls that apply at once
// ---------------------------------------------------------------------------

/// The manual GPU hold (gpu-hold design §3.1, §6): its state as the row's
/// subtitle and one button. `active` is never part of the draft — only
/// `ops::hold_set` may flip it, since engaging it stops containers (§5) —
/// the same op the titlebar pill and the tray call.
#[component]
pub(super) fn HoldRow(page: Page, id: String, hidden: Signal<bool>) -> impl IntoView {
    let toasts = use_toasts();
    let live = use_live();
    // Seeded from the settings snapshot, then the live bus wins — a toggle
    // from the tray, MCP or another tab shows up here unprompted.
    let active = Memo::new(move |_| {
        live.vram
            .get()
            .map(|v| v.hold_active)
            .unwrap_or_else(|| page.server_flag("/hold/active"))
    });
    let busy = RwSignal::new(false);
    // The button keeps the focus while the hold switches.
    let b = crate::widgets::Busy::new(busy);
    let toggle = move |_| crate::model_ops::hold_set(toasts, busy, !active.get_untracked());
    view! {
        <SetField
            label="GPU hold"
            unit="applies now"
            hint=Signal::derive(move || {
                if active.get() {
                    "On: local models are paused".to_string()
                } else {
                    "Off: local models start on demand".to_string()
                }
            })
            inline=true
            class="set-hold"
            id=id
            hidden=hidden
        >
            <span class="dot" class:warn=move || active.get()></span>
            <button
                class="btn"
                class:destructive=move || !active.get()
                aria-disabled=b.aria_disabled()
                aria-busy=b.aria_busy()
                title=move || {
                    if active.get() {
                        "Let local models start again"
                    } else {
                        "Stop every local model and refuse or reroute local requests until released"
                    }
                }
                on:click=b.press(toggle)
            >
                {move || match (busy.get(), active.get()) {
                    (true, _) => "Working…",
                    (false, true) => "Release hold",
                    (false, false) => "Put on hold",
                }}
            </button>
        </SetField>
    }
}

/// Recreate every *running* model of a class with its freshly rendered argv
/// (`ops::container` group `apply`) — the follow-up step after a class
/// settings save when a running model was inheriting the value that just
/// changed. A no-op (and says so) when nothing of the class is up.
///
/// It recreates from the *saved* definition, so while this class's section
/// has unsaved edits it waits for Save: applying then would restart every
/// model of the class on the old values (review code:S5).
#[component]
pub(super) fn ClassApplyButton(
    target: &'static str,
    #[prop(into)] unsaved: Signal<bool>,
) -> impl IntoView {
    let ops = use_ops();
    let toasts = use_toasts();
    let busy = move || ops.busy(&class_key(target));
    let b = crate::widgets::Busy::new(Signal::derive(busy));
    let run = move |_| {
        let key = class_key(target);
        if !ops.start(&key) {
            return;
        }
        spawn_local(async move {
            let res = crate::api::post::<lmgw_api_types::ContainerAnswer, _>(
                "/api/op/container",
                &json!({ "target": target, "action": "apply" }),
            )
            .await;
            ops.finish(&key);
            match res {
                Ok(v) => toasts.ok_for(
                    "Applying the settings",
                    v.message().unwrap_or("Applied").to_string(),
                ),
                Err(e) => toasts.err_for("Applying the settings", e),
            }
        });
    };
    view! {
        <button
            class="btn"
            disabled=move || unsaved.get()
            aria-disabled=b.aria_disabled()
            aria-busy=b.aria_busy()
            title=move || {
                if unsaved.get() {
                    "Save first: this recreates the running models from the saved settings, not the edits above"
                } else {
                    "Recreate every running model of this class with the saved settings above"
                }
            }
            on:click=b.press(run)
        >
            {move || if busy() { "Applying…" } else { "Apply" }}
        </button>
    }
}

#[component]
pub(super) fn CheckNowButton() -> impl IntoView {
    let toasts = use_toasts();
    let checking = RwSignal::new(false);
    let check = move |_| {
        if checking.get_untracked() {
            return;
        }
        checking.set(true);
        spawn_local(async move {
            let res = crate::api::post::<MessageAck, _>("/api/op/update_check", &json!({})).await;
            checking.set(false);
            match res {
                Ok(v) => toasts.ok_for("Checking for new versions", v.message),
                Err(e) => toasts.err_for("Checking for new versions", e),
            }
        });
    };
    view! {
        <button
            class="btn"
            aria-disabled=crate::widgets::Busy::new(checking).aria_disabled()
            aria-busy=crate::widgets::Busy::new(checking).aria_busy()
            on:click=check
        >
            {move || if checking.get() { "Checking…" } else { "Check now" }}
        </button>
    }
}

/// Theme: this window's own (crate::theme, which the main menu sets too).
#[component]
pub(super) fn ThemeField(id: String, hidden: Signal<bool>) -> impl IntoView {
    let theme = crate::theme::use_theme();
    let opts = Signal::derive(move || theme.options());
    view! {
        <SetField label="Theme" unit="applies now" inline=true class="combo" id=id hidden=hidden>
            <Select value=theme.choice options=opts/>
        </SetField>
    }
}

/// Interface scale. The value lives in the shared signal (the hotkeys write
/// it too), the select only mirrors it — hence the two effects instead of a
/// plain binding: one carries a Ctrl+= into the dropdown, the other carries
/// a pick back out. Both are guarded on "actually different", so they do not
/// chase each other.
#[component]
pub(super) fn ScaleField(id: String, hidden: Signal<bool>) -> impl IntoView {
    let scale = crate::ui_scale::use_ui_scale();
    let in_shell = crate::ui_scale::supported();
    let sel = RwSignal::new(scale.pct.get_untracked().to_string());
    Effect::new(move |_| {
        let pct = scale.pct.get().to_string();
        if sel.get_untracked() != pct {
            sel.set(pct);
        }
    });
    Effect::new(move |_| {
        if let Ok(pct) = sel.get().parse::<i32>() {
            if pct != scale.pct.get_untracked() {
                scale.set(pct);
            }
        }
    });
    let opts = Signal::derive(|| {
        crate::ui_scale::steps()
            .iter()
            .map(|p| (p.to_string(), format!("{p}%")))
            .collect::<Vec<_>>()
    });
    view! {
        <SetField
            label="Interface scale"
            unit="applies now"
            hint=if in_shell { "" } else { "In a browser tab, the browser's zoom: Ctrl + and Ctrl -" }
            inline=true
            class="combo"
            id=id
            hidden=hidden
        >
            {in_shell.then(|| view! { <Select value=sel options=opts/> })}
        </SetField>
    }
}
