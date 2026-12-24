//! SSE → signal bridge. One EventSource on `/api/events` feeds every live
//! surface (sidebar pulse, overview tiles, feeds, runtime badges); pages
//! read the slices they care about instead of opening their own streams.
//!
//! The stream is kept open here, not by the browser: one that fails (the
//! gateway gone, a refused reconnect, a stream closed from outside, an open
//! stream silent too long, `stall`) is closed and opened again after 1, 2,
//! 3 s, then every 3 s, and at once when the reader comes back to the page
//! (`wake`); its state is the app's [`ConnState`] (`conn`), which a page's
//! own read the gateway did not answer also lowers while the stream is
//! overdue as well ([`note_reach`]). Frames
//! that fail to decode are logged and skipped, the stream stays alive.

mod conn;
mod reach;
mod stall;
mod wake;

pub use conn::{clock, use_connection, use_reconnect, ConnState};
pub use reach::note_reach;

use std::sync::atomic::{AtomicU64, Ordering};

use futures::StreamExt;
use leptos::prelude::*;
use leptos::task::spawn_local;
use lmgw_api_types::builds::UpdatesSummary;
use lmgw_api_types::machine::MachineSummary;
use lmgw_api_types::{
    ChatChanged, JobRow, KeysChanged, McpStatus, RequestRow, RuntimeStatus, StatsView,
    StreamRevoked, VramStatus,
};
use wasm_bindgen::closure::Closure;
use wasm_bindgen::JsCast;
use web_sys::EventSource;

/// The Chat's inbox of what its live updates named (lmgw-chat-ui's): the
/// shell's `chat` frames are posted into it.
pub use lmgw_chat_ui::live::ChatInbox;

#[derive(Clone, Copy)]
pub struct LiveBus {
    /// Refreshed on connect and after every finished request.
    pub stats: ReadSignal<Option<StatsView>>,
    /// One value per finished request/tool call (consumers react per set).
    pub request: ReadSignal<Option<RequestRow>>,
    /// Every per-model container lmgw believes is up (per-model-containers
    /// §3.2): on connect, and whenever the registry changes. Replaces the
    /// fixed three-container list router mode broadcast.
    pub runtime: ReadSignal<Option<Vec<RuntimeStatus>>>,
    /// Full southbound MCP status list on any change.
    pub mcp: ReadSignal<Option<Vec<McpStatus>>>,
    /// Every *running* background job (§9c), refreshed on every progress tick
    /// and on every status transition. A job leaving the list is how consumers
    /// learn it finished — there is no separate completion frame.
    pub jobs: ReadSignal<Option<Vec<JobRow>>>,
    /// The GPU ledger and the admission queue (§9b): on connect, whenever a
    /// request starts or stops waiting for VRAM, and on the 5 s tick.
    pub vram: ReadSignal<Option<VramStatus>>,
    /// The Backends update counts (container builds §8): on connect, and
    /// whenever a check ends, a run finishes, a build is saved, promoted or
    /// verified, or an image is pulled.
    pub updates: ReadSignal<Option<UpdatesSummary>>,
    /// A key's state moved without a request landing (client-apps design
    /// §1.6): a device's connection opened or closed, a key disabled,
    /// rotated or deleted. One value per change; the Keys page refetches on
    /// it instead of polling.
    pub keys: ReadSignal<Option<KeysChanged>>,
    /// The machine check's summary (machine-check design D183): on connect
    /// once a check finished, and whenever its last result changes (a run,
    /// the settings judged again, a start that failed because of the
    /// computer). The app's machine state reads the check again on it.
    pub machine: ReadSignal<Option<MachineSummary>>,
    /// What every writer changed in the Chat — this window's own writes
    /// too, which read back as what it shows: threads, folders, messages
    /// (client-apps design §3.6, 2026-10-08). The dashboard hands it to the
    /// Chat page as its live updates (chat-plane design D1), which takes
    /// the merged frames and reads what they name again; one with `resync`
    /// comes on every (re)connect.
    pub chat: ChatInbox,
    /// Whether the gateway answers: the stream's connection ([`ConnState`]).
    pub connected: ReadSignal<ConnState>,
    /// Bumps on every reopen after an outage ([`use_reconnect`]).
    pub reconnect: ReadSignal<u64>,
}

pub fn use_live() -> LiveBus {
    expect_context::<LiveBus>()
}

/// Open the shared stream and install [`LiveBus`] in context. Call once, in
/// `App`.
pub fn provide_live_bus() {
    let (stats, set_stats) = signal(None);
    let (request, set_request) = signal(None);
    let (runtime, set_runtime) = signal(None);
    let (mcp, set_mcp) = signal(None);
    let (jobs, set_jobs) = signal(None);
    let (vram, set_vram) = signal(None);
    let (updates, set_updates) = signal(None);
    let (keys, set_keys) = signal(None);
    let (machine, set_machine) = signal(None);
    let (chat, post_chat) = lmgw_chat_ui::live::inbox();
    let link = conn::Link::new();
    wake::install();
    reach::install(link);
    // Every `/api` read says whether lmgw answered: a read with no answer at
    // all lowers the connection without waiting for the stream.
    lmgw_ui_kit::http::on_reachability(|r| {
        note_reach(matches!(r, lmgw_ui_kit::http::Reach::Answered))
    });

    provide_context(LiveBus {
        stats,
        request,
        runtime,
        mcp,
        jobs,
        vram,
        updates,
        keys,
        machine,
        chat,
        connected: link.state(),
        reconnect: link.reconnect(),
    });

    // `/api/events` needs a principal (principals §3.5). While the gate is up
    // every reconnect is another 401 the browser would keep retrying, so the
    // stream is opened when the session is good and let go when it is not: the
    // effect re-runs on the way back down and opens a fresh one, which is what
    // a login does.
    let locked = crate::session::locked_signal();
    Effect::new(move |prev: Option<bool>| {
        let now = locked.get();
        if now {
            link.idle();
        }
        if !now && prev != Some(false) {
            // A sign-in that kept the page under it: its reads the missing
            // session refused run again with the stream's opening.
            if crate::session::take_kept_page() {
                link.owe_reconnect();
            }
            open_stream(Setters {
                stats: set_stats,
                request: set_request,
                runtime: set_runtime,
                mcp: set_mcp,
                jobs: set_jobs,
                vram: set_vram,
                updates: set_updates,
                keys: set_keys,
                machine: set_machine,
                chat: post_chat,
                link,
            });
        }
        now
    });
}

/// Which stream owns the bus.
///
/// A stream opened *before* the gate went up can still be connected — the
/// gateway checks the cookie when it accepts the connection and never again —
/// so a login would otherwise leave two EventSources feeding the same signals.
/// The newest opener wins; the older one stops at its next frame.
static STREAM_GEN: AtomicU64 = AtomicU64::new(0);

/// The bus's write ends, one per frame name.
#[derive(Clone, Copy)]
struct Setters {
    stats: WriteSignal<Option<StatsView>>,
    request: WriteSignal<Option<RequestRow>>,
    runtime: WriteSignal<Option<Vec<RuntimeStatus>>>,
    mcp: WriteSignal<Option<Vec<McpStatus>>>,
    jobs: WriteSignal<Option<Vec<JobRow>>>,
    vram: WriteSignal<Option<VramStatus>>,
    updates: WriteSignal<Option<UpdatesSummary>>,
    keys: WriteSignal<Option<KeysChanged>>,
    machine: WriteSignal<Option<MachineSummary>>,
    chat: lmgw_chat_ui::live::ChatPost,
    link: conn::Link,
}

/// The frame names the bus subscribes to.
const FRAMES: [&str; 11] = [
    "stats", "request", "runtime", "mcp", "jobs", "vram", "updates", "keys", "machine", "chat",
    "revoked",
];

/// How one stream ended.
enum End {
    /// A newer opener owns the bus.
    Superseded,
    /// The session is gone: no stream until a sign-in.
    Locked,
    /// The connection dropped (the gateway gone or restarting) or went
    /// silent (`stall`); the browser would retry a drop on its own, the loop
    /// does it on its schedule instead.
    Dropped { opened: bool },
    /// The stream is closed for good: a reconnect answered with something
    /// other than the stream (a 401, a proxy's 502), or closed from outside.
    Closed { opened: bool },
    /// The stream's `revoked` frame (D58), with its message.
    Revoked(String),
}

/// One stream for the bus, opened again whenever it ends, until a newer
/// opener takes over or the gate goes up.
fn open_stream(set: Setters) {
    let mine = STREAM_GEN.fetch_add(1, Ordering::Relaxed) + 1;
    let link = set.link;
    spawn_local(async move {
        let mut attempt = 0;
        loop {
            if STREAM_GEN.load(Ordering::Relaxed) != mine || crate::session::is_locked() {
                return;
            }
            let opened = match run(set, mine).await {
                End::Superseded => return,
                End::Locked => {
                    link.idle();
                    return;
                }
                // The browser may hold a newer credential already (the Keys
                // card's rotate signs in again at once), so it asks: still
                // signed in, a fresh stream at once; else the gate goes up
                // with the reason on the sign-in card.
                End::Revoked(message) => {
                    if crate::session::still_signed_in().await {
                        attempt = 0;
                        continue;
                    }
                    link.idle();
                    crate::session::revoked(message);
                    return;
                }
                End::Dropped { opened } => opened,
                End::Closed { opened } => {
                    link.down();
                    // A closed stream does not say why. A 401 means the
                    // cookie ended: that is the sign-in card, not a retry.
                    if session_ended().await {
                        link.idle();
                        crate::session::lock();
                        return;
                    }
                    opened
                }
            };
            link.down();
            if opened {
                attempt = 0;
            }
            if wake::nap(conn::backoff_ms(attempt)).await {
                attempt = 0;
            } else {
                attempt += 1;
            }
        }
    });
}

/// Whether `GET /api/session` says this browser is signed out. A failed
/// read is not (a gateway that is down says nothing about the cookie).
async fn session_ended() -> bool {
    match crate::api::get::<lmgw_api_types::SessionView>("/api/session").await {
        Ok(s) => !s.authenticated,
        Err(crate::api::Error::Api(e)) => e.code == "session_required",
        Err(_) => false,
    }
}

/// What the stream's listeners post to the loop.
enum Msg {
    Open,
    Error,
    /// The once-a-second look at the stream: one closed from outside fires
    /// no event, and one that hangs fires none either (`stall`).
    Check,
    Frame(&'static str, Option<String>),
}

/// An event name and its listener, held until the stream is let go.
type Listener = (&'static str, Closure<dyn FnMut(web_sys::Event)>);

/// One EventSource, until it ends; closed and let go on the way out.
async fn run(set: Setters, mine: u64) -> End {
    let link = set.link;
    let Ok(es) = EventSource::new("/api/events") else {
        leptos::logging::error!("SSE connect /api/events failed");
        return End::Dropped { opened: false };
    };
    let (tx, mut rx) = futures::channel::mpsc::unbounded::<Msg>();
    let mut held: Vec<Listener> = Vec::new();
    let mut listen = |kind: &'static str, msg: fn(&web_sys::Event, &'static str) -> Msg| {
        let tx = tx.clone();
        let cb = Closure::<dyn FnMut(web_sys::Event)>::new(move |ev: web_sys::Event| {
            let _ = tx.unbounded_send(msg(&ev, kind));
        });
        let _ = es.add_event_listener_with_callback(kind, cb.as_ref().unchecked_ref());
        held.push((kind, cb));
    };
    listen("open", |_, _| Msg::Open);
    listen("error", |_, _| Msg::Error);
    for name in FRAMES {
        listen(name, |ev, name| {
            let data = ev
                .dyn_ref::<web_sys::MessageEvent>()
                .and_then(|m| m.data().as_string());
            Msg::Frame(name, data)
        });
    }
    let check = {
        let tx = tx.clone();
        set_interval_with_handle(
            move || {
                let _ = tx.unbounded_send(Msg::Check);
            },
            std::time::Duration::from_millis(stall::CHECK_MS),
        )
        .ok()
    };
    drop(tx);
    let mut opened = false;
    let mut silence = stall::Silence::new(js_sys::Date::now());
    let end = loop {
        let Some(msg) = rx.next().await else {
            break End::Dropped { opened };
        };
        if STREAM_GEN.load(Ordering::Relaxed) != mine {
            break End::Superseded;
        }
        let text = match msg {
            Msg::Open => {
                opened = true;
                silence.heard(js_sys::Date::now());
                link.up();
                continue;
            }
            Msg::Error | Msg::Check => {
                let state = es.ready_state();
                if state == EventSource::OPEN && matches!(msg, Msg::Check) {
                    if silence.stalled(js_sys::Date::now(), document().hidden()) {
                        break End::Dropped { opened };
                    }
                    continue;
                }
                if state == EventSource::OPEN
                    || (state == EventSource::CONNECTING && matches!(msg, Msg::Check))
                {
                    continue;
                }
                if crate::session::is_locked() {
                    break End::Locked;
                }
                if state == EventSource::CONNECTING {
                    break End::Dropped { opened };
                }
                break End::Closed { opened };
            }
            Msg::Frame(name, text) => {
                link.frame();
                opened = true;
                silence.heard(js_sys::Date::now());
                (name, text)
            }
        };
        let (name, Some(text)) = text else {
            continue;
        };
        fn put<T: serde::de::DeserializeOwned + Send + Sync + 'static>(
            set: WriteSignal<Option<T>>,
            text: &str,
        ) {
            match serde_json::from_str::<T>(text) {
                Ok(v) => set.set(Some(v)),
                Err(err) => leptos::logging::error!("SSE decode: {err}"),
            }
        }
        match name {
            "stats" => put(set.stats, &text),
            "request" => put(set.request, &text),
            "runtime" => put(set.runtime, &text),
            "mcp" => put(set.mcp, &text),
            "jobs" => put(set.jobs, &text),
            "vram" => put(set.vram, &text),
            "updates" => put(set.updates, &text),
            "keys" => put(set.keys, &text),
            "machine" => put(set.machine, &text),
            "chat" => match serde_json::from_str::<ChatChanged>(&text) {
                Ok(c) => set.chat.post(c),
                Err(err) => leptos::logging::error!("SSE decode: {err}"),
            },
            // The stream's last frame (headless server design D58): the
            // credential it was opened with ended. This stream ends here
            // rather than reconnecting into a 401.
            "revoked" => {
                let message = serde_json::from_str::<StreamRevoked>(&text)
                    .map(|r| r.message)
                    .unwrap_or_else(|err| {
                        leptos::logging::error!("SSE decode: {err}");
                        "this browser's sign-in ended; sign in again".to_string()
                    });
                break End::Revoked(message);
            }
            _ => {}
        }
    };
    if let Some(check) = check {
        check.clear();
    }
    es.close();
    for (kind, cb) in held {
        let _ = es.remove_event_listener_with_callback(kind, cb.as_ref().unchecked_ref());
    }
    end
}
