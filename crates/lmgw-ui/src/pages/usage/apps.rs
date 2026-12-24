//! Apps & devices (`/apps`): how an app uses lmgw (its address with /v1, a
//! model and the snippets), and the paired devices: Pair a device… with its
//! dialog, the device link and the transfers between devices. The devices
//! themselves are keys and stay listed in Keys & budgets, where each one's
//! page is.

use leptos::prelude::*;
use lmgw_api_types::KeysResponse;

use super::devices::{device_acts, LinkStrip, TransfersSection};
use super::keys::UseIt;
use super::*;
use crate::live::use_live;
use crate::widgets::{ActionRow, PageFrame, PrefGroup, StackRow};

#[component]
pub fn AppsAndDevices() -> impl IntoView {
    let live = use_live();
    let refresh = RwSignal::new(0u32);
    let keys = src(LocalResource::new(move || {
        refresh.track();
        crate::api::get::<KeysResponse>("/api/usage/keys")
    }));
    // A device that pairs, goes online or is revoked says so in the `keys`
    // frame; a transfer is the Transfers section's own.
    Effect::new(move |_| {
        if live
            .keys
            .with(|k| k.as_ref().is_some_and(|k| k.what != "transfer"))
        {
            refresh.update(|v| *v = v.wrapping_add(1));
        }
    });
    // No list here: a device's Delete is on its page in Keys & budgets.
    let (devices, dialogs) = device_acts(
        keys,
        refresh,
        StoredValue::new(None),
        crate::widgets::list_pane::Nav::new(),
    );
    let paired = Memo::new(move |_| {
        keys.data.with(|d| {
            d.as_ref()
                .map(|k| k.keys.iter().filter(|r| r.kind == "device").count())
        })
    });
    view! {
        <PageFrame
            title="Apps & devices"
            sub="Pair Kai or another device, or use lmgw from your own app"
            class="apps-page"
        >
            <div class="detail-flow apps-flow">
                <UseIt title="Connect an app"/>
                <PrefGroup
                    title="Devices"
                    desc="A client app — a desktop assistant, a phone — pairs with a link that carries a key of its own: the Chat API and /v1 under that key's scope and budget, and nothing of this dashboard."
                >
                    <ActionRow
                        title="Pair a device…"
                        sub=Signal::derive(move || match paired.get() {
                            None => String::new(),
                            Some(0) => "No device is paired yet".to_string(),
                            Some(n) => format!(
                                "{} paired: each one's page is under Devices in Keys & budgets",
                                crate::fmt::count_of(n, "devices")
                            ),
                        })
                        chevron=true
                        on_click=Callback::new(move |()| devices.pair_open.set(true))
                    />
                    <StackRow title="Device link" class="dev-strip-row">
                        <LinkStrip keys=keys refresh=refresh/>
                    </StackRow>
                </PrefGroup>
                <PrefGroup title="Transfers">
                    <StackRow class="xfer-row">
                        <TransfersSection/>
                    </StackRow>
                </PrefGroup>
            </div>
        </PageFrame>
        {dialogs}
    }
}
