//! Settings → Network & access → Accounts (headless server design §5.6,
//! §5.11): on a desktop with accounts off, the switch and a line of what is
//! kept; with accounts on, the no-password banner, the accounts with their
//! sessions, adding one, its set-password link, and on the desktop the
//! switch back off; below them the audit log's list (§5.8). Every change
//! here goes through the account ops; only a session's lifetime and the
//! audit log's retention are rows of the draft.

use leptos::prelude::*;
use leptos::task::spawn_local;
use lmgw_api_types::{AccountDone, AccountLink, AccountList, AccountView, AccountsStatus};
use serde_json::json;

use super::{f, labels, Ctl, Def, Page};
use crate::fmt::count_of;
use crate::widgets::{use_toasts, ConfirmDelete, MenuItem, RowMenu};

/// The audit log's list.
mod audit;
/// A minted link on screen.
mod link_shown;
/// Setting a password here.
mod password_form;
/// An account's sessions.
mod sessions;

pub(super) use audit::AuditPanel;
use link_shown::LinkShown;
use password_form::PasswordForm;
use sessions::Sessions;

/// The group's rows, in page order.
pub(super) const ACCOUNTS: &[Def] = &[
    f(
        "network",
        "accounts",
        "accounts.status",
        labels::SIGN_IN_ACCOUNTS,
        Ctl::Accounts,
    )
    .terms("accounts users sign in login password session admin people switch"),
    f(
        "network",
        "accounts",
        "accounts.session_days",
        labels::SESSION_LIFETIME,
        Ctl::Int(1),
    )
    .s()
    .unit("days")
    .hint(
        "how long a browser stays signed in, and how long it counts as a known browser of its \
         account; applies to sign-ins from now on. 1 to 3650",
    )
    .terms("session lifetime days expiry sign in remember"),
    f(
        "network",
        "accounts",
        "accounts.audit_days",
        labels::AUDIT_KEEP,
        Ctl::Int(0),
    )
    .s()
    .unit("days")
    .hint(
        "how long the audit log keeps an entry; 0 keeps every entry. A change is written to the \
         log before it removes anything. 0 to 3650",
    )
    .terms("audit log retention keep days prune history"),
    f(
        "network",
        "accounts",
        "accounts.audit",
        labels::AUDIT_LOG,
        Ctl::AuditLog,
    )
    .terms("audit log history who did what activity changes sign in"),
];

/// The status the settings answer carries.
fn status(page: Page) -> Option<AccountsStatus> {
    page.data.with(|d| {
        d.as_ref()
            .and_then(|v| serde_json::from_value(v["accounts_status"].clone()).ok())
    })
}

/// An RFC 3339 instant in the browser's local time.
fn when(t: &str) -> String {
    let ms = js_sys::Date::new(&leptos::wasm_bindgen::JsValue::from_str(t)).get_time();
    if ms.is_nan() {
        t.to_string()
    } else {
        crate::fmt::local_datetime(ms / 1000.0)
    }
}

/// What turning accounts on says before it does it (§5.11).
pub(super) const TURN_ON: &str = "Everyone who signs in to this dashboard will need an account. \
    Other browsers signed in now sign in again; this one stays signed in.";

/// What turning accounts off says, with the numbers (§5.11).
pub(super) fn turn_off(s: &AccountsStatus) -> String {
    let n = |v: i64| v.max(0) as usize;
    format!(
        "Turning accounts off signs every browser out and pauses the keys of {} ({}). The \
         {}, their passwords and the audit log (its size is under Audit log, below) are kept \
         and come back when you turn accounts on again.",
        count_of(n(s.other_accounts), "other accounts"),
        count_of(n(s.other_keys), "keys"),
        count_of(n(s.accounts), "accounts"),
    )
}

/// The line of what is kept while accounts are off (§5.11).
pub(super) fn kept_line(s: &AccountsStatus) -> Option<String> {
    (s.accounts > 1 || s.known_browsers > 0 || s.links > 0 || s.audit_kept).then(|| {
        let log = if s.audit_kept {
            ", the audit log (its size is under Audit log, below)"
        } else {
            ""
        };
        let n = |v: i64| v.max(0) as usize;
        format!(
            "Kept from when accounts were on: {} with their passwords, {}, {}{log}; the keys \
             of the {} are paused.",
            count_of(n(s.accounts), "accounts"),
            count_of(n(s.known_browsers), "known browsers"),
            count_of(n(s.links), "set-password links"),
            count_of(n(s.other_accounts), "other accounts"),
        )
    })
}

/// The counts could not be read: said, so a zero is not taken as fact.
fn counts_error(s: &AccountsStatus) -> Option<impl IntoView> {
    s.counts_error.clone().map(|e| {
        view! { <div class="notice err">{format!("The numbers on this card {e}")}</div> }
    })
}

async fn op<T: serde::de::DeserializeOwned>(
    name: &str,
    args: serde_json::Value,
) -> crate::api::Result<T> {
    crate::api::post::<T, _>(format!("/api/op/{name}"), &args).await
}

#[component]
pub(super) fn AccountsPanel(page: Page, id: String, hidden: Signal<bool>) -> impl IntoView {
    let toasts = use_toasts();
    let confirming = RwSignal::new(false);
    let busy = RwSignal::new(false);
    let switch = move |enabled: bool| {
        busy.set(true);
        spawn_local(async move {
            let res = op::<AccountDone>("accounts_switch", json!({ "enabled": enabled })).await;
            busy.set(false);
            confirming.set(false);
            match res {
                Ok(d) => {
                    // The cookie changed with the answer: the page re-reads
                    // who it is, and says what the switch did once it has.
                    toasts.ok_after_reload(d.message);
                    let _ = window().location().reload();
                }
                Err(e) => toasts.err_for("Switching accounts", e),
            }
        });
    };
    view! {
        <div class="set-about" id=id hidden=move || hidden.get()>
            {move || {
                let Some(s) = status(page) else {
                    return view! { <crate::widgets::Loading what="the accounts"/> }.into_any();
                };
                let transport = (!s.secure_transport).then(|| {
                    view! {
                        <p class="dim">
                            "Passwords from other machines need the TLS listener (above) or a TLS \
                             proxy in front (proxy mode); from this machine they work as they are."
                        </p>
                    }
                });
                let unread = counts_error(&s);
                if !s.on {
                    let kept = kept_line(&s);
                    return view! {
                        {unread}
                        <p>
                            "Accounts are off: this dashboard has one owner, signed in through \
                             the lmgw window or the login link in the log."
                        </p>
                        {kept.map(|k| view! { <p class="dim">{k}</p> })}
                        {transport}
                        <SwitchRow
                            label="Turn accounts on…"
                            sentence=TURN_ON.to_string()
                            confirming=confirming
                            busy=busy
                            go=Callback::new(move |()| switch(true))
                        />
                    }
                    .into_any();
                }
                let banner = s.door_without_password.then(|| {
                    view! {
                        <div class="notice warn">
                            "Account 'owner' has no password: set one before signing in from \
                             another browser"
                        </div>
                    }
                });
                view! {
                    {unread}
                    {banner}
                    <p class="dim">
                        "Everyone with an account here administers this gateway and sees its \
                         chats and usage."
                    </p>
                    {transport}
                }
                .into_any()
            }}
            // Drawn once while accounts are on, not again with every read of
            // the status (a delete reads it again): its table keeps its rows,
            // and a deleted row's focus goes to the row that took its place.
            <Show when=move || status(page).is_some_and(|s| s.on)>
                <AccountsCard page=page/>
            </Show>
            {move || {
                let s = status(page).filter(|s| s.on)?;
                let off = (!s.container).then(|| {
                    view! {
                        <SwitchRow
                            label="Turn accounts off…"
                            sentence=turn_off(&s)
                            confirming=confirming
                            busy=busy
                            go=Callback::new(move |()| switch(false))
                        />
                    }
                });
                let always = s.container.then(|| {
                    view! { <p class="dim">"Always on in the server image."</p> }
                });
                Some(view! {
                    {always}
                    {off}
                })
            }}
        </div>
    }
}

/// A switch button behind its sentence: the first click shows what follows,
/// the second does it.
#[component]
fn SwitchRow(
    label: &'static str,
    sentence: String,
    confirming: RwSignal<bool>,
    busy: RwSignal<bool>,
    go: Callback<()>,
) -> impl IntoView {
    let sentence = StoredValue::new(sentence);
    view! {
        <div class="set-line" style="margin-top:12px">
            <Show
                when=move || confirming.get()
                fallback=move || {
                    view! {
                        <button class="btn" on:click=move |_| confirming.set(true)>
                            {label}
                        </button>
                    }
                }
            >
                <div class="notice warn">{sentence.get_value()}</div>
                <div class="row" style="gap:8px;margin-top:8px">
                    <button
                        class="btn primary"
                        aria-disabled=crate::widgets::Busy::new(busy).aria_disabled()
                        aria-busy=crate::widgets::Busy::new(busy).aria_busy()
                        on:click=crate::widgets::Busy::new(busy).press(move |_| go.run(()))
                    >
                        "Confirm"
                    </button>
                    <button class="btn ghost" on:click=move |_| confirming.set(false)>
                        "Cancel"
                    </button>
                </div>
            </Show>
        </div>
    }
}

/// The accounts, read with `account_list`, and adding one.
#[component]
fn AccountsCard(page: Page) -> impl IntoView {
    let toasts = use_toasts();
    let tick = RwSignal::new(0u32);
    let list = LocalResource::new(move || {
        tick.get();
        async move { op::<AccountList>("account_list", json!({})).await }
    });
    let refresh = Callback::new(move |()| {
        tick.update(|t| *t = t.wrapping_add(1));
        page.settings_written.run(());
    });
    let link = RwSignal::new(None::<AccountLink>);
    let login = RwSignal::new(String::new());
    let display = RwSignal::new(String::new());
    let add = move || {
        let (l, d) = (login.get_untracked(), display.get_untracked());
        spawn_local(async move {
            match op::<AccountLink>("account_create", json!({ "login": l, "display_name": d }))
                .await
            {
                Ok(v) => {
                    login.set(String::new());
                    display.set(String::new());
                    link.set(Some(v));
                    refresh.run(());
                }
                Err(e) => toasts.err_for("Adding the account", e),
            }
        });
    };
    view! {
        // A read again (after an add or a delete) keeps the table until its
        // answer is in: the rows are drawn anew once, and a deleted row's
        // focus goes to the row that took its place.
        <Transition fallback=|| view! { <p class="dim">"reading the accounts…"</p> }>
            {move || {
                list.get()
                    .map(|r| match r {
                        Err(e) => {
                        let e = e.to_string();
                        view! {
                            <crate::widgets::LoadError
                                what="the accounts"
                                error=Signal::stored(Some(e))
                                retry=Callback::new(move |()| tick.update(|t| *t = t.wrapping_add(1)))
                            />
                        }
                            .into_any()
                    }
                        Ok(l) => {
                            let limits = format!(
                                "Passwords: at least {} characters, up to {}. After a failed \
                                 sign-in the next waits {} s, doubling up to {} min; {} \
                                 sign-ins are checked at once ({} of them kept for browsers \
                                 that signed in here before, {} of memory together); {} \
                                 entries in the wait list now. Set-password links last {} h, \
                                 one-time sign-in links {} s.",
                                l.limits.password_min_chars,
                                lmgw_api_types::units::fmt_bytes(l.limits.body_limit_bytes),
                                l.limits.backoff_start_s,
                                l.limits.backoff_max_s / 60,
                                l.limits.verifications_at_once,
                                l.limits.kept_for_known_browsers,
                                lmgw_api_types::units::fmt_bytes(l.limits.verification_memory_bytes),
                                l.limits.throttle_entries,
                                l.limits.link_ttl_s / 3600,
                                l.limits.login_link_ttl_s,
                            );
                            view! {
                                <table class="data">
                                    <thead>
                                        <tr>
                                            <th class="nowrap">"Sign-in name"</th>
                                            <th>"Name"</th>
                                            <th>"Password"</th>
                                            <th class="nowrap">"Last sign-in"</th>
                                            <th class="num">"Failed"</th>
                                            <th class="num">"Keys"</th>
                                            <th class="num">"Sessions"</th>
                                            <th></th>
                                        </tr>
                                    </thead>
                                    <tbody>
                                        {l.accounts
                                            .into_iter()
                                            .map(|a| view! { <AccountRow a=a refresh=refresh/> })
                                            .collect_view()}
                                    </tbody>
                                </table>
                                <p class="dim">{limits}</p>
                            }
                            .into_any()
                        }
                    })
            }}
        </Transition>
        <div class="row" style="gap:8px;margin-top:8px;align-items:end">
            <input
                class="input"
                placeholder="sign-in name"
                autocapitalize="none"
                prop:value=move || login.get()
                on:input=move |ev| login.set(event_target_value(&ev))
            />
            <input
                class="input"
                placeholder="display name"
                prop:value=move || display.get()
                on:input=move |ev| display.set(event_target_value(&ev))
            />
            <button class="btn" on:click=move |_| add()>"Add account"</button>
        </div>
        <LinkShown link=link/>
    }
}

/// One account's row, its actions, and its sessions when opened.
#[component]
fn AccountRow(a: AccountView, refresh: Callback<()>) -> impl IntoView {
    let toasts = use_toasts();
    let id = a.id;
    let mine = a.you;
    let open = RwSignal::new(false);
    let pw_open = RwSignal::new(false);
    let link = RwSignal::new(None::<AccountLink>);
    let done = move |action: &'static str, res: crate::api::Result<AccountDone>| match res {
        Ok(d) => {
            toasts.ok_for(action, d.message);
            refresh.run(());
        }
        Err(e) => toasts.err_for(action, e),
    };
    let set_enabled = move |on: bool| {
        let action = if on {
            "Enabling the account"
        } else {
            "Disabling the account"
        };
        spawn_local(async move {
            done(
                action,
                op("account_set", json!({ "id": id, "enabled": on })).await,
            )
        })
    };
    // Asked once in the one delete dialog, then really done.
    let asking = RwSignal::new(false);
    let deleting = RwSignal::new(false);
    let failed = RwSignal::new(None::<String>);
    let delete = move || {
        if deleting.get_untracked() {
            return;
        }
        deleting.set(true);
        spawn_local(async move {
            let res = op::<AccountDone>("account_delete", json!({ "id": id })).await;
            deleting.try_set(false);
            match res {
                Ok(d) => {
                    asking.try_set(false);
                    toasts.ok_for("Deleting the account", d.message);
                    refresh.run(());
                }
                Err(e) => {
                    failed.try_set(Some(crate::widgets::err_line("Deleting the account", e)));
                }
            }
        })
    };
    let login = a.login.clone();
    let mint = move || {
        spawn_local(async move {
            match op::<AccountLink>("account_password_link", json!({ "id": id })).await {
                Ok(l) => link.set(Some(l)),
                Err(e) => toasts.err_for("Making the set-password link", e),
            }
        })
    };
    let everywhere = move || {
        spawn_local(async move {
            let res = op::<AccountDone>("session_end", json!({ "account": id })).await;
            match res {
                Ok(_) if mine => {
                    let _ = crate::session::sign_out().await;
                }
                other => done("Ending the sessions", other),
            }
        })
    };
    let last = a
        .last_login_at
        .as_deref()
        .map_or_else(|| "never".to_string(), when);
    let you = a.you;
    let door = a.door;
    let first = door && !a.has_password;
    let on = a.enabled;
    let mut items = vec![
        MenuItem::new("Set password…", move || pw_open.update(|o| *o = !*o)).title(if you {
            "change your password; your other sessions end"
        } else {
            "set this account's password; its sessions end"
        }),
    ];
    if !you {
        items.push(
            MenuItem::new("Set-password link", mint)
                .title("a one-time link to hand over, valid 24 h; replaces an earlier one"),
        );
    }
    items.push(
        MenuItem::new("Sessions", move || open.update(|o| *o = !*o))
            .title("where this account is signed in, each with End"),
    );
    items.push(
        MenuItem::new("Sign out everywhere", everywhere)
            .danger()
            .title("end every session of this account"),
    );
    if !you && !door {
        items.push(
            MenuItem::new(if on { "Disable" } else { "Enable" }, move || set_enabled(!on))
                .title(if on {
                    "its sessions end and its owner keys authenticate nothing; the keys it made keep working"
                } else {
                    "it may sign in again"
                }),
        );
        if on {
            items.last_mut().unwrap().danger = true;
        }
        // Its dialog asks: the item opens it at the first pick.
        items.push(MenuItem::new("Delete…", move || asking.set(true)).destructive().title(
            "deletes the account with its owner keys and sessions; the keys it made keep working",
        ));
    }
    view! {
        <tr>
            <td class="mono-sm nowrap">
                {a.login.clone()}
                {you.then(|| view! { " " <span class="chip">"You"</span> })}
                {(!a.enabled).then(|| view! { " " <span class="chip off">"Disabled"</span> })}
            </td>
            <td class="clip">{a.display_name.clone()}</td>
            <td class="nowrap">{if a.has_password { "Set" } else { "None yet" }}</td>
            <td class="dim nowrap">{last}</td>
            <td class="num" title="failed sign-ins since the last good one">{a.failed_logins}</td>
            <td class="num" title="its owner keys, its sign-in key included">{a.keys}</td>
            <td class="num">
                <button class="btn ghost sm" title="its sessions" on:click=move |_| open.update(|o| *o = !*o)>
                    {a.sessions}
                </button>
            </td>
            <td class="actions">
                <div class="row-acts">
                    <RowMenu items=Signal::stored(items) title="Account actions" for_name=a.login.clone()/>
                    <ConfirmDelete
                        open=asking
                        kind="account"
                        name=Signal::stored(login)
                        consequence=Signal::stored(delete_consequence(a.keys, a.sessions))
                        busy=deleting
                        error=failed
                        on_confirm=Callback::new(move |()| delete())
                    />
                </div>
            </td>
        </tr>
        <Show when=move || pw_open.get()>
            <tr>
                <td colspan="8">
                    <PasswordForm id=id you=you has=a.has_password first=first refresh=refresh/>
                </td>
            </tr>
        </Show>
        <Show when=move || link.get().is_some()>
            <tr>
                <td colspan="8"><LinkShown link=link/></td>
            </tr>
        </Show>
        <Show when=move || open.get()>
            <tr>
                <td colspan="8"><Sessions id=id refresh=refresh/></td>
            </tr>
        </Show>
    }
}

/// What deleting an account takes with it, with the row's counts: "Its 1
/// owner key and 2 sessions go with it; the keys it made keep working."
fn delete_consequence(keys: i64, sessions: i64) -> String {
    let n = |v: i64| usize::try_from(v).unwrap_or(0);
    let (keys, sessions) = (n(keys), n(sessions));
    let goes = match (keys, sessions) {
        (0, 0) => "It has no owner keys and no sessions".to_string(),
        (k, 0) => format!("Its {} {}", count_of(k, "owner keys"), verb(k)),
        (0, s) => format!("Its {} {}", count_of(s, "sessions"), verb(s)),
        (k, s) => format!(
            "Its {} and {} go with it",
            count_of(k, "owner keys"),
            count_of(s, "sessions")
        ),
    };
    format!("{goes}; the keys it made keep working.")
}

fn verb(n: usize) -> &'static str {
    if n == 1 {
        "goes with it"
    } else {
        "go with it"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_delete_names_what_goes_with_its_counts() {
        assert_eq!(
            delete_consequence(1, 0),
            "Its 1 owner key goes with it; the keys it made keep working."
        );
        assert_eq!(
            delete_consequence(2, 1),
            "Its 2 owner keys and 1 session go with it; the keys it made keep working."
        );
        assert_eq!(
            delete_consequence(0, 3),
            "Its 3 sessions go with it; the keys it made keep working."
        );
        assert_eq!(
            delete_consequence(0, 0),
            "It has no owner keys and no sessions; the keys it made keep working."
        );
    }

    #[test]
    fn the_switch_names_its_numbers() {
        let s = AccountsStatus {
            accounts: 3,
            other_accounts: 2,
            other_keys: 4,
            known_browsers: 1,
            ..Default::default()
        };
        let off = turn_off(&s);
        assert!(
            off.contains("2 other accounts (4 keys)") && off.contains("The 3 accounts,"),
            "{off}"
        );
        assert!(kept_line(&s).unwrap().contains("1 known browser,"));
        assert_eq!(
            kept_line(&AccountsStatus {
                accounts: 1,
                ..Default::default()
            }),
            None
        );
    }
}
