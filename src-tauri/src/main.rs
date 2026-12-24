//! lmgw Tauri v2 shell (§12): system tray + a window showing the local web
//! UI; the Axum gateway runs in-process and tray actions call core functions
//! directly.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio_out;
/// The window's caption from the page's title, isolated for the desktop.
mod caption;
/// Closing the main window: to the tray, said once, or minimized without one.
mod close_hint;
#[cfg(target_os = "linux")]
mod context_menu;
mod desktop_palette;
mod dev_guard;
/// The shell's message dialogs, over the window while it is shown.
mod dialogs;
/// Every download of the window asks where to save it (Save As).
mod downloads;
mod gateway;
/// The machine check's fix: the root helper behind the shell's own
/// confirmation and one password (machine-check design §4.3, WP7).
mod machine;
/// The tray's word on the graphics card (machine-check design §2.4).
mod machine_tray;
#[cfg(target_os = "linux")]
mod media;
/// A device's `lmgw-pair:` link, handed to the desktop (client-apps §1.4).
mod pairing;
/// The desktop's own file dialogs through GTK's file-chooser portal.
mod portal;
#[cfg(target_os = "linux")]
mod reveal;
/// Links handed to the shell's `open` verb on Windows (Windows design §4.4).
#[cfg(any(windows, test))]
mod shell_open;
/// The tray menu's lines that change while lmgw runs.
mod tray_text;
mod updater;
/// The main window's own frame (the shell's by default on Linux, `LMGW_WINDOW=kwin` for the desktop's).
mod window_chrome;
mod window_size;

use std::net::SocketAddr;

use gateway::Gateway;
use lmgw_core::state::{default_data_dir, AppState, SharedState};
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};

fn bind_addr(state: &SharedState) -> SocketAddr {
    state
        .snapshot()
        .settings
        .bind_addr
        .parse()
        .unwrap_or_else(|_| SocketAddr::from(([127, 0, 0, 1], 8787)))
}

/// Where a **newly created** window — or the tray's *Open in browser* — opens:
/// the login route, carrying a nonce this process just minted (principals
/// design §3.4), on the address this process is bound to (`addr`, from
/// [`Gateway::status`]).
///
/// Loopback for a wildcard bind, as it has always been, and the bound address
/// otherwise ([`gateway::base_url`]); the nonce is single-use, so the
/// webview's first history entry is a dead credential rather than the durable
/// key. The gateway runs in this same process, so the nonce is minted through
/// the managed [`SharedState`] and never travels anywhere to be issued. Every
/// caller mints its own at the moment it navigates: the 60 s life means a URL
/// held anywhere — a menu item built at startup — is already spent.
fn login_url(state: &SharedState, addr: &SocketAddr) -> String {
    let nonce = lmgw_core::web::session::mint_login_nonce(state);
    format!(
        "{}/api/session/login?nonce={nonce}",
        gateway::base_url(*addr)
    )
}

/// Show the window, creating it if it is not there yet.
///
/// Takes no URL: a window that already exists holds the session cookie and is
/// simply raised, and a window that has to be built gets a **fresh** nonce
/// (§3.4) — one per creation, which is what makes it single-use. The state it
/// mints from is the one `setup` managed, so every caller (the tray, the
/// second launch, the first start) reaches it the same way. A window is built
/// only on the address this process holds; while it holds none, the reason
/// is shown instead.
fn show_main_window(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
        return;
    }
    let gw: tauri::State<Gateway> = app.state();
    let addr = match gw.status() {
        Ok(addr) => addr,
        Err(why) => return gateway::not_serving(app, &why),
    };
    let state: tauri::State<SharedState> = app.state();
    // The design sample instead of the dashboard (`window_chrome::demo`):
    // no login, the page is the shell's own.
    let url = if window_chrome::demo::wanted() {
        window_chrome::demo::url()
    } else {
        login_url(&state, &addr)
    };
    let frame = window_chrome::frame();
    // Every judgement of the window's document reads what this process
    // serves at that moment, not the origin the window was built for.
    let serving = gw.serving();
    #[cfg(target_os = "linux")]
    let media_serving = serving.clone();
    gw.set_window_origin(Some(gateway::origin_of(addr)));
    let shared: SharedState = (*state).clone();
    let webview_dir = dev_guard::webview_data_dir(&state.data_dir, cfg!(debug_assertions));
    // The colour scheme's title-bar shade, which the sidebar takes up.
    let desktop = desktop_palette::Desktop::read();
    // Where the window will open is the compositor's call, not known before
    // it exists: the primary monitor, else the first (GTK on Wayland names
    // no primary).
    let monitor = app.primary_monitor().ok().flatten().or_else(|| {
        app.available_monitors()
            .ok()
            .and_then(|m| m.into_iter().next())
    });
    // The size it was left at, in this instance's own data dir.
    if app.try_state::<window_size::Tracker>().is_none() {
        app.manage(window_size::Tracker::new(&state.data_dir));
    }
    let saved = app.state::<window_size::Tracker>().saved();
    let ((width, height), maximized) = window_size::initial(monitor.as_ref(), saved.as_ref());
    let mut builder = WebviewWindowBuilder::new(
        app,
        "main",
        WebviewUrl::External(url.parse().expect("valid local url")),
    )
    .title("lmgw")
    // The caption follows the page ("gemma4-12b — Models — lmgw"), in the
    // task switcher and the title bar alike, whoever draws the frame.
    .on_document_title_changed(|window, title| {
        if let Err(e) = window.set_title(&caption::caption(&title)) {
            tracing::debug!("window caption: {e}");
        }
    })
    .inner_size(width, height)
    // Below this the header bar's buttons would leave the window
    // (with the shell's own frame `window_chrome` sets it on the content).
    .min_inner_size(window_chrome::MIN_SIZE.0, window_chrome::MIN_SIZE.1)
    .maximized(maximized)
    // The UI links out to the backend containers' own web UIs
    // (target="_blank"). Inside the shell those must go to the system
    // browser — the window has no browser chrome, so a navigation away from
    // the gateway UI would strand the user with no back button.
    .on_new_window(|url, _features| {
        // Only web and mail links may leave for the system browser; a
        // file:, data:, javascript: or custom-scheme URL is dropped.
        if new_window_may_open(&url) {
            if let Err(e) = xdg_open(url.as_str()) {
                tracing::warn!("xdg-open {url}: {e}");
            }
        }
        tauri::webview::NewWindowResponse::Deny
    })
    // Every navigation, top level or iframe (the HTML preview), that is not
    // the gateway's own origin is denied silently. The one thing a
    // navigation may hand to the desktop is the pairing link the owner just
    // minted, once (`pairing`); nothing here opens a browser, so a frame
    // cannot be used to launch one.
    .on_navigation(move |url| {
        // A device's pairing link from the Devices card (client-apps design
        // §1.4): WebKitGTK launches no scheme handler itself, so the shell
        // hands it to the desktop — only the exact link this process minted,
        // once, and only to a client registered for the scheme (`pairing`)
        // — and the webview stays put. The link carries a credential, so it
        // is never logged.
        if pairing::is_pairing_link(url) {
            pairing::hand_off(url, &shared, |link| {
                let link = link.to_string();
                // Off the UI thread: asking the desktop for its handler runs
                // a process.
                std::thread::spawn(move || {
                    if !pairing::handler_registered() {
                        tracing::warn!(
                            "no client is registered for lmgw-pair: links, so the pairing \
                             link was not opened — use Copy and paste it into the client"
                        );
                        return;
                    }
                    if let Err(e) = xdg_open(&link) {
                        tracing::warn!("xdg-open of a pairing link: {e}");
                    }
                });
            });
            return false;
        }
        if window_chrome::demo::admits(url) {
            return true;
        }
        let Some(origin) = serving.origin() else {
            return false;
        };
        let settings = shared.snapshot().settings.clone();
        navigation_allowed(url, &origin, &|h| {
            lmgw_core::agents::service::origin_label(&settings, h).is_some()
        })
    })
    // Before the first paint, and again after every load: a reload keeps
    // the reading and focus of the moment, not the window's first ones.
    .initialization_script(desktop.init_script())
    .on_page_load({
        let desktop = desktop.clone();
        move |window, payload| {
            if payload.event() == tauri::webview::PageLoadEvent::Finished {
                let focused = window.is_focused().unwrap_or(true);
                let _ = window.eval(desktop.apply_js(focused));
            }
        }
    })
    // The desktop draws the frame: KWin's title bar, shadow, outline and
    // resize borders, like every other window. An undecorated window had none
    // of them and read as a picture pasted onto the screen.
    .decorations(true);
    // The frame's page end (`window_chrome`), only when the shell draws it.
    if frame == window_chrome::Frame::Csd {
        builder = builder.initialization_script(window_chrome::PAGE_JS);
    }
    // Hidden until the frame is settled (below): GTK picks client- or
    // server-side decorations when the window is realized, which showing it
    // does. And then until the app has drawn itself (reveal.rs).
    #[cfg(target_os = "linux")]
    {
        builder = builder.visible(false);
    }
    // Exports (and any other `Content-Disposition: attachment`): on Linux the
    // shell answers WebKitGTK's downloads itself with a Save As dialog
    // (`downloads::save_dialog`, installed below); elsewhere wry's handler
    // saves into the Downloads folder.
    #[cfg(not(target_os = "linux"))]
    {
        builder = builder.on_download(downloads::to_downloads_folder);
    }
    if let Some(dir) = webview_dir {
        builder = builder.data_directory(dir);
    }
    match builder.build() {
        // The microphone for the voice features (chat-voice §13.1).
        #[cfg(target_os = "linux")]
        Ok(window) => {
            window_chrome::decorate(&window, frame);
            desktop_palette::follow(&window, desktop);
            context_menu::install(&window);
            reveal::when_mounted(&window);
            downloads::save_dialog::install(&window);
            media::install(&window, media_serving)
        }
        #[cfg(not(target_os = "linux"))]
        Ok(window) => desktop_palette::follow(&window, desktop),
        Err(e) => {
            gw.set_window_origin(None);
            tracing::error!("failed to create window: {e}");
        }
    }
}

/// Hand a URL to the desktop. The browser it may start is not lmgw's audio,
/// so it does not inherit lmgw's stream identity (chat-voice §12.3).
#[cfg(not(windows))]
fn xdg_open(url: &str) -> std::io::Result<()> {
    let mut cmd = std::process::Command::new("xdg-open");
    cmd.arg(url);
    audio_out::scrub_identity_env(&mut cmd);
    portal::scrub(&mut cmd);
    cmd.spawn().map(drop)
}

/// Windows (Windows design §4.4): the URL handed to the shell's `open` verb,
/// with `"`, whitespace and control characters percent-encoded first, since
/// the handler's own command line gets it as it is (`shell_open`).
#[cfg(windows)]
fn xdg_open(url: &str) -> std::io::Result<()> {
    shell_open::open(url)
}

/// The origin the window was opened with: scheme, host and port.
#[derive(Clone, Debug, PartialEq)]
struct WindowOrigin {
    scheme: String,
    host: String,
    port: Option<u16>,
}

impl WindowOrigin {
    fn of(url: &tauri::Url) -> Self {
        Self {
            scheme: url.scheme().to_string(),
            host: url.host_str().unwrap_or_default().to_ascii_lowercase(),
            port: url.port_or_known_default(),
        }
    }

    fn same_scheme_and_port(&self, url: &tauri::Url) -> bool {
        url.scheme() == self.scheme
            && url.port_or_known_default() == self.port
            // `http://127.0.0.1:8001@evil/` has the host `evil`; a URL that
            // carries userinfo at all is never the gateway.
            && url.username().is_empty()
            && url.password().is_none()
    }
}

/// Whether the window may navigate to `url`: only the gateway's own origin
/// (scheme, host and port as opened), an agent's app origin on the same port
/// (`<id>.<agent_origin_suffix>`, told by `is_agent_host`), `about:blank`, and
/// `blob:` URLs minted by one of those origins. Everything else — other hosts,
/// other ports, `file:`, `javascript:`, top-level `data:`, custom schemes — is
/// refused.
fn navigation_allowed(
    url: &tauri::Url,
    origin: &WindowOrigin,
    is_agent_host: &dyn Fn(&str) -> bool,
) -> bool {
    let host_ok = |u: &tauri::Url| {
        let h = u.host_str().unwrap_or_default().to_ascii_lowercase();
        origin.same_scheme_and_port(u) && (h == origin.host || is_agent_host(&h))
    };
    match url.scheme() {
        // `about:srcdoc` is the HTML preview's own iframe: inert, its content
        // is the page's own attribute.
        "about" => matches!(url.as_str(), "about:blank" | "about:srcdoc"),
        "blob" => url.as_str()["blob:".len()..]
            .parse::<tauri::Url>()
            .map(|inner| inner.scheme() != "blob" && host_ok(&inner))
            .unwrap_or(false),
        _ => origin.same_scheme_and_port(url) && host_ok(url),
    }
}

/// `target=_blank` links: web and mail only.
fn new_window_may_open(url: &tauri::Url) -> bool {
    matches!(url.scheme(), "http" | "https" | "mailto")
}

/// Show the window on `route` (a path and an optional anchor on the gateway's
/// own origin). A window that exists is raised and sent there: it holds the
/// session cookie, so no login is needed, and the dashboard moves inside the
/// page, so what it holds (a setup's progress, a draft) stays (machine-check
/// D162, [`move_js`]). A window that has to be built opens at the
/// dashboard's front page, because the login hands back to `/` only (not
/// yet: the route after a fresh login).
fn show_main_window_at(app: &tauri::AppHandle, route: &str) {
    let existing = app.get_webview_window("main");
    show_main_window(app);
    let (Some(window), Ok(addr)) = (existing, app.state::<Gateway>().status()) else {
        return;
    };
    match format!("{}{route}", gateway::base_url(addr)).parse::<tauri::Url>() {
        Ok(url) => {
            if let Err(e) = window.eval(move_js(route, &url)) {
                tracing::warn!("the window could not be asked to go to {route}: {e}");
                if let Err(e) = window.navigate(url) {
                    tracing::warn!("the window could not go to {route}: {e}");
                }
            }
        }
        Err(e) => tracing::warn!("{route} is not a URL: {e}"),
    }
}

/// The script that sends the window's page to `route`, at `url` (D162): a
/// cancelable `lmgw-navigate` event with `{to}` that the dashboard's router
/// takes (lmgw-ui's `shell::moves`), cancelling it; when no page took it (the
/// login page, a page still loading, an agent's app, which is never asked
/// since it is another origin), the route is loaded as the window's new
/// document, as `navigate` did.
fn move_js(route: &str, url: &tauri::Url) -> String {
    let json = |s: &str| serde_json::Value::String(s.to_string()).to_string();
    format!(
        "(function(){{var to={to},url={url};\
         if(location.origin==={origin}){{\
         var e=new CustomEvent(\"lmgw-navigate\",{{detail:{{to:to}},cancelable:true}});\
         if(!window.dispatchEvent(e))return;}}\
         location.assign(url);}})();",
        to = json(route),
        url = json(url.as_str()),
        origin = json(&url.origin().ascii_serialization()),
    )
}

/// What the tray shows of the machine check (`machine_tray`): the decision,
/// and the menu item it adds and removes.
struct MachineTray {
    watch: std::sync::Mutex<machine_tray::Watch>,
}

impl MachineTray {
    /// The plain sentence while the graphics card needs attention.
    fn sentence(&self) -> Option<String> {
        let watch = self.watch.lock().unwrap_or_else(|e| e.into_inner());
        watch.sentence().map(str::to_string)
    }
}

/// The tray's Quit item, said "Quitting…" while the quit runs.
struct QuitItem(MenuItem<tauri::Wry>);

/// The tray's first line and who it says the tray is (`head`): the updater
/// says its download there (`updater::download_line`).
pub(crate) struct StatusLine {
    pub(crate) item: MenuItem<tauri::Wry>,
    pub(crate) head: String,
}

/// What the tray's status line and tooltip say while the quit runs.
const QUITTING: &str = "quitting: stopping the gateway, then the model containers…";

/// The quit sequence started (review P-11): the window goes at once, the
/// tray's tooltip and status line say it is quitting, and its Quit item
/// reads "Quitting…", greyed out, so a Quit that takes its time (the
/// server's bound, then the containers') is seen to be under way.
pub(crate) fn quit_feedback(app: &tauri::AppHandle) {
    tracing::info!("quit: started; the window is hidden and the tray says so");
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.hide();
    }
    let label = dev_guard::tray_label(cfg!(debug_assertions));
    if let Some(tray) = app.tray_by_id("lmgw-tray") {
        let _ = tray.set_tooltip(Some(format!("{label} — {QUITTING}")));
    }
    if let Some(item) = app.try_state::<QuitItem>() {
        let _ = item.0.set_text("Quitting…");
        let _ = item.0.set_enabled(false);
    }
}

/// Push the GPU-hold state to every tray surface it drives: the checkbox,
/// the icon (`tray.png` ↔ `tray-hold.png`) and the tooltip (§6). Shared by
/// the menu handler — so a click flips the tray immediately — and the 5 s
/// status loop, which calls it only when the value changed so a toggle from
/// the dashboard or MCP reaches the tray within one tick without re-setting
/// the icon every 5 s.
fn sync_hold(app: &tauri::AppHandle, hold_item: &CheckMenuItem<tauri::Wry>, active: bool) {
    let _ = hold_item.set_checked(active);
    let Some(tray) = app.tray_by_id("lmgw-tray") else {
        return;
    };
    let icon_bytes: &[u8] = if active {
        include_bytes!("../icons/tray-hold.png").as_slice()
    } else {
        include_bytes!("../icons/tray.png").as_slice()
    };
    match tauri::image::Image::from_bytes(icon_bytes) {
        Ok(img) => {
            let _ = tray.set_icon(Some(img));
        }
        Err(e) => tracing::error!("tray icon decode: {e}"),
    }
    refresh_tooltip(app, active);
}

/// The tray's tooltip from what it has to say now: the hold and the machine
/// check's sentence. Called when either changes.
fn refresh_tooltip(app: &tauri::AppHandle, hold: bool) {
    let Some(tray) = app.tray_by_id("lmgw-tray") else {
        return;
    };
    let state: tauri::State<SharedState> = app.state();
    let attention = app.try_state::<MachineTray>().and_then(|m| m.sentence());
    let tooltip = dev_guard::tray_tooltip(
        &state.data_dir,
        cfg!(debug_assertions),
        hold,
        attention.as_deref(),
    );
    let _ = tray.set_tooltip(Some(tooltip));
}

/// True when this host has NVIDIA's proprietary driver loaded.
///
/// The character device is the driver actually being *there*; the module
/// directory covers a driver loaded but with no device node created yet (no X
/// session has touched it). Neither costs more than a `stat`, and both are
/// absent on an AMD or Intel box — which is the whole point, see
/// [`render_workaround`].
fn nvidia_driver_present() -> bool {
    std::path::Path::new("/dev/nvidiactl").exists()
        || std::path::Path::new("/sys/module/nvidia").exists()
}

/// The environment variables that pick WebKitGTK's render path. Any explicit
/// value of one of them means the user decided, and lmgw leaves all of them alone.
const RENDER_VARS: [&str; 3] = [
    "WEBKIT_DISABLE_DMABUF_RENDERER",
    "WEBKIT_DMABUF_RENDERER_FORCE_SHM",
    "__NV_DISABLE_EXPLICIT_SYNC",
];

/// Which WebKitGTK workaround applies (§12). `None` means leave WebKit alone.
///
/// On NVIDIA + Wayland, WebKitGTK's DMABUF renderer dies at startup with
/// `Gdk-Message: Error 71 (Protocol error) dispatching to Wayland display`
/// unless the process opts out of the driver's explicit sync, so the app sets
/// `__NV_DISABLE_EXPLICIT_SYNC=1` before GTK initializes. That keeps the
/// zero-copy hardware renderer. The alternatives cost real frames (measured
/// 2026-09-27, a 24 GB NVIDIA GPU, WebKitGTK 2.52.5, Plasma Wayland):
/// `WEBKIT_DISABLE_DMABUF_RENDERER=1` drops to software compositing (21 fps at
/// 1600×1000, 4 fps at 5000×1400, against 60 at both), and
/// `WEBKIT_DMABUF_RENDERER_FORCE_SHM=1` reads the GPU back every frame (26 fps
/// at 5000×1400). `GDK_BACKEND=x11` is *not* a fix either: it routes through
/// XWayland and mis-renders on NVIDIA.
///
/// Set only where the bug is: AMD and Intel need nothing. An explicit value of
/// any of [`RENDER_VARS`] always wins, so `WEBKIT_DISABLE_DMABUF_RENDERER=1 lmgw`
/// stays the escape hatch for a host where the hardware path misbehaves.
fn render_workaround() -> Option<&'static str> {
    if RENDER_VARS.iter().any(|v| std::env::var_os(v).is_some()) {
        return None;
    }
    nvidia_driver_present().then_some("__NV_DISABLE_EXPLICIT_SYNC")
}

/// The shell's own commands (chat-voice §13.2), behind the origin check in
/// `main`'s invoke handler.
fn shell_commands() -> impl Fn(tauri::ipc::Invoke<tauri::Wry>) -> bool + Send + Sync + 'static {
    tauri::generate_handler![
        audio_out::audio_outputs,
        audio_out::audio_output_set,
        machine::machine_apply,
        window_chrome::window_chrome
    ]
}

fn main() {
    // `lmgw --machine-probe nvml` (machine-check design §1.1): the machine
    // check's NVML probe in a process of its own, answered before anything
    // of the app starts — the single-instance plugin would otherwise hand
    // it to the running window.
    if let Some(code) = lmgw_core::machine::probe::run_if_asked() {
        std::process::exit(code);
    }
    // Must happen before GTK/WebKit initializes, so before anything else —
    // including the logger, which is why the decision is only reported below.
    let workaround = render_workaround();
    if let Some(var) = workaround {
        std::env::set_var(var, "1");
    }
    // The Save As and Open dialogs as the desktop draws them: GTK 3 reads
    // GTK_USE_PORTAL once, at its first file dialog or its display's
    // settings, so before GTK starts too (`portal`).
    let portal = portal::apply();
    // Before WebKit spawns its processes too, which inherit it: the name
    // WirePlumber remembers lmgw's audio routing under (chat-voice §12.3).
    let identity = audio_out::apply_identity_env();

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "lmgw=info,lmgw_core=info".into()),
        )
        .init();

    if let Some(var) = workaround {
        tracing::info!("NVIDIA driver detected — {var}=1 set for the webview");
    } else {
        tracing::debug!(
            "no NVIDIA driver, or a WebKit render variable is already set — leaving the \
             render path alone; set WEBKIT_DISABLE_DMABUF_RENDERER=1 if the window fails to open"
        );
    }
    tracing::info!("file dialogs: {portal}");
    let set: Vec<&str> = identity.iter().map(|(k, _)| *k).collect();
    tracing::debug!("audio stream identity: set {set:?} (an explicit value is left alone)");

    let context = tauri::generate_context!();
    let debug_build = cfg!(debug_assertions);
    let mut single_instance =
        tauri_plugin_single_instance::Builder::new().callback(|app, _args, _cwd| {
            // Second launch: focus the existing instance.
            show_main_window(app);
        });
    // Empty reads as unset (review n7): an empty path would open the
    // databases in the working directory.
    let env_data_dir = lmgw_core::state::data_dir_from_env();
    if let Some(id) = dev_guard::single_instance_id(
        &context.config().identifier,
        debug_build,
        env_data_dir.as_deref(),
    ) {
        single_instance = single_instance.dbus_id(id);
    }
    let commands = shell_commands();

    window_chrome::demo::register(tauri::Builder::default())
        .plugin(tauri_plugin_dialog::init())
        .plugin(single_instance.build())
        .invoke_handler(move |invoke| {
            // The capability admits the gateway's origin by the webview's
            // active URI, which during a navigation is the provisional one;
            // the commands also need the running document to be the gateway's
            // (chat-voice §13.2, review M1). Tauri calls this on the GTK main
            // thread as the message arrives, where `media` tracks the commits.
            //
            // `window_chrome` is also open to the design sample of a debug
            // build's demo (`window_chrome::demo`), judged the same way.
            #[cfg(target_os = "linux")]
            if let Err(why) = media::command_allowed(invoke.message.command()) {
                tracing::info!("command {} refused: {why}", invoke.message.command());
                invoke.resolver.reject(format!("refused: {why}"));
                return true;
            }
            commands(invoke)
        })
        .setup(move |app| {
            let data_dir = dev_guard::data_dir(
                env_data_dir,
                &default_data_dir(),
                lmgw_core::state::home_default_data_dir().as_deref(),
                debug_build,
            )?;
            let dev = debug_build || lmgw_core::state::dev_from_env();
            let state = tauri::async_runtime::block_on(AppState::init_with(data_dir, dev))?;
            // Before the server starts: `server::serve` spawns every pass
            // that lists or removes containers by prefix (`init_with` touches
            // none), and `server::bind` refuses a dev instance on the default
            // prefix itself.
            dev_guard::check_prefix(
                &state.snapshot().settings.container_prefix,
                &lmgw_core::config::default_container_prefix(),
                debug_build,
            )?;
            let addr = bind_addr(&state);

            // The window is built only once this process holds the port
            // (review m3): a failed bind would otherwise show — and grant the
            // microphone to — whoever holds it. A debug build refuses to
            // start; a release build keeps its tray and says why.
            let gateway = Gateway::default();
            let bound = tauri::async_runtime::block_on(gateway.start(state.clone(), addr));
            let tray_label = dev_guard::tray_head(&state.data_dir, debug_build);
            let head = match &bound {
                Ok(bound) => format!("{tray_label} · {bound}"),
                Err(why) if debug_build => {
                    return Err(format!(
                        "the gateway could not serve on {addr}: {why}. A debug shell never \
                         builds its window on a port this process does not hold."
                    )
                    .into())
                }
                Err(why) => {
                    tracing::error!("the gateway could not serve on {addr}: {why}");
                    format!("{tray_label} · not serving")
                }
            };
            app.manage(state.clone());
            app.manage(gateway);
            // The demo's page may drive the window controls: a grant added
            // only while the demo is on, never a file in capabilities/.
            window_chrome::demo::grant(app.handle())?;
            // SIGTERM and Ctrl-C quit as Quit does, once the gateway is
            // managed (`gateway::on_signals`).
            gateway::on_signals(app.handle().clone());

            // --- tray menu (§12) ---
            let status_item = MenuItem::with_id(app, "status", head, false, None::<&str>)?;
            let runtime_item =
                MenuItem::with_id(app, "runtime-status", "Models: …", false, None::<&str>)?;
            let open = MenuItem::with_id(app, "open", "Open dashboard", true, None::<&str>)?;
            let browser = MenuItem::with_id(app, "browser", "Open in browser", true, None::<&str>)?;
            // Per-model containers (§3.6/§8): "start" is the group verb, which
            // starts the models flagged `warm_start` — never every configured
            // model, which could ask for more VRAM than the box has.
            let models_start = MenuItem::with_id(
                app,
                "models-start",
                "Start the models that start with lmgw",
                true,
                None::<&str>,
            )?;
            // GPU hold (gpu-hold design §6): a checkable item directly above
            // "Stop all models" — the tray's other GPU-affecting action.
            // Initial checked state comes from the persisted setting, so a
            // restart with hold already engaged shows it correctly before
            // the first 5 s tick.
            let hold_active = state.snapshot().settings.hold.active;
            let hold_item = CheckMenuItem::with_id(
                app,
                "hold",
                "GPU hold · pause local models",
                true,
                hold_active,
                None::<&str>,
            )?;
            // Not in the menu until the verdict leaves `ready`
            // (`machine_tray`, machine-check design §2.4): the tick below
            // adds it above "Open dashboard" and takes it out again.
            let machine_item = MenuItem::with_id(
                app,
                "machine-attention",
                machine_tray::ITEM_LABEL,
                true,
                None::<&str>,
            )?;
            app.manage(MachineTray {
                watch: Default::default(),
            });
            let models_stop =
                MenuItem::with_id(app, "models-stop", "Stop all models", true, None::<&str>)?;
            let restart = MenuItem::with_id(app, "restart", "Restart gateway", true, None::<&str>)?;
            let updates = dev_guard::runs_updater(debug_build);
            let check_updates = MenuItem::with_id(
                app,
                "check-updates",
                if updates {
                    updater::check_item(false).0
                } else {
                    "Updates: off in a debug build"
                },
                updates,
                None::<&str>,
            )?;
            let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            app.manage(StatusLine {
                item: status_item.clone(),
                head: tray_label.clone(),
            });
            // Says "Checking…" while a check it started runs.
            let check_item = check_updates.clone();
            // Said "Quitting…" while the quit runs (`quit_feedback`).
            app.manage(QuitItem(quit.clone()));
            let menu = Menu::with_items(
                app,
                &[
                    &status_item,
                    &runtime_item,
                    &PredefinedMenuItem::separator(app)?,
                    &open,
                    &browser,
                    &PredefinedMenuItem::separator(app)?,
                    &models_start,
                    &hold_item,
                    &models_stop,
                    &restart,
                    &PredefinedMenuItem::separator(app)?,
                    &check_updates,
                    &quit,
                ],
            )?;

            let hold_item_for_menu = hold_item.clone();
            let mut tray = TrayIconBuilder::with_id("lmgw-tray");
            // A debug build's icon files beside its data, never in the dir
            // the installed app's tray reads and deletes from (review m2).
            if let Some(dir) = dev_guard::tray_icon_dir(&state.data_dir, debug_build) {
                tray = tray.temp_dir_path(dir);
            }
            tray
                // Monochrome symbolic variant so it blends into the system tray;
                // the colored icon stays as the window/app icon.
                .icon(tauri::image::Image::from_bytes(include_bytes!(
                    "../icons/tray.png"
                ))?)
                .tooltip(dev_guard::tray_tooltip(
                    &state.data_dir,
                    debug_build,
                    hold_active,
                    None,
                ))
                .menu(&menu)
                .show_menu_on_left_click(true)
                .on_menu_event(move |app, event| {
                    let state: tauri::State<SharedState> = app.state();
                    match event.id.as_ref() {
                        "open" => show_main_window(app),
                        "machine-attention" => show_main_window_at(app, machine_tray::ITEM_ROUTE),
                        "browser" => match app.state::<Gateway>().status() {
                            // Minted here rather than at menu build time: a
                            // nonce lives 60 s and is single-use (§3.4), so a
                            // URL baked into the menu would be a dead
                            // credential by the first click and land the
                            // browser on the login card. The address this
                            // process holds, as for the window.
                            Ok(addr) => {
                                let url = login_url(&state, &addr);
                                // Not the URL: it carries a login nonce.
                                if let Err(e) = xdg_open(&url) {
                                    tracing::warn!("Open in browser: xdg-open: {e}");
                                }
                            }
                            Err(why) => gateway::not_serving(app, &why),
                        },
                        "models-start" | "models-stop" => {
                            let action = if event.id.as_ref() == "models-start" {
                                "start"
                            } else {
                                "stop"
                            };
                            let st = (*state).clone();
                            tauri::async_runtime::spawn(async move {
                                // The same op the dashboard and the tool plane
                                // drive (§8) — no second lifecycle path for the
                                // tray. `force`, because a tray click is the
                                // owner deciding.
                                let done = lmgw_core::ops::container(
                                    &st,
                                    Some("all"),
                                    None,
                                    action,
                                    true,
                                    None,
                                )
                                .await;
                                // The audit log's entry while accounts are
                                // on (headless server design §5.8).
                                let target = serde_json::Map::from_iter([
                                    ("model".to_string(), "all".into()),
                                    ("action".to_string(), action.into()),
                                ]);
                                let status = if done.is_ok() { 200 } else { 400 };
                                lmgw_core::audit::desktop(
                                    &st,
                                    lmgw_core::audit::Via::Tray,
                                    "container",
                                    target,
                                    status,
                                )
                                .await;
                                match done {
                                    Ok(v) => tracing::info!(
                                        "container {action}: {}",
                                        serde_json::to_string(&v).unwrap_or_default()
                                    ),
                                    Err(e) => tracing::error!("container {action}: {e}"),
                                }
                            });
                        }
                        "hold" => {
                            // Same op the dashboard's GPU pill and MCP
                            // drive (§6) — no second toggle path for the
                            // tray. Sync runs only on success so a failed
                            // toggle leaves the tray showing the state it
                            // actually is in; the next 5 s tick self-heals
                            // regardless (item 2).
                            let current = state.snapshot().settings.hold.active;
                            let next = !current;
                            let st = (*state).clone();
                            let app = app.clone();
                            let hold_item = hold_item_for_menu.clone();
                            tauri::async_runtime::spawn(async move {
                                let done = lmgw_core::ops::hold_set(&st, next).await;
                                let target = serde_json::Map::from_iter([(
                                    "active".to_string(),
                                    next.into(),
                                )]);
                                let status =
                                    done.as_ref().map_or_else(|r| r.status.as_u16(), |_| 200);
                                lmgw_core::audit::desktop(
                                    &st,
                                    lmgw_core::audit::Via::Tray,
                                    "hold_set",
                                    target,
                                    status,
                                )
                                .await;
                                match lmgw_core::ops::backends::to_json(done.map_err(|r| r.message))
                                {
                                    Ok(v) => {
                                        tracing::info!("hold_set: {v}");
                                        sync_hold(&app, &hold_item, next);
                                    }
                                    Err(e) => tracing::error!("hold_set: {e}"),
                                }
                            });
                        }
                        // Re-reads bind_addr (review m3: the window follows the
                        // new bind, or closes when there is none).
                        "restart" => gateway::restart(app, (*state).clone()),
                        "check-updates" if updates => {
                            updater::check_now(app.clone(), check_item.clone())
                        }
                        "quit" => app.exit(0),
                        _ => {}
                    }
                })
                .build(app)?;

            // Keep tray status lines fresh.
            let quit_for_status = quit.clone();
            let state_for_status = state.clone();
            let app_for_status = app.handle().clone();
            let menu_for_status = menu.clone();
            tauri::async_runtime::spawn(async move {
                let mut tick = tokio::time::interval(std::time::Duration::from_secs(5));
                // `None` so the first tick always syncs once — that is what
                // makes a hold persisted across a restart show correctly on
                // the tray before anything toggles it again (§6).
                let mut last_hold: Option<bool> = None;
                loop {
                    tick.tick().await;
                    let snap = state_for_status.snapshot();
                    let stats = state_for_status.telemetry.stats();
                    let runtime = state_for_status.runtime().list();
                    let gateway: tauri::State<Gateway> = app_for_status.state();
                    // A quit that runs keeps its line (`quit_feedback`).
                    if gateway.quitting() {
                        let _ = status_item.set_text(format!("{tray_label} · {QUITTING}"));
                        continue;
                    }
                    // The machine check (§2.4): "Graphics card needs
                    // attention…" joins the menu when the verdict leaves
                    // `ready` and goes when it is back. The icon stays: the
                    // hold owns its second state.
                    let machine: tauri::State<MachineTray> = app_for_status.state();
                    let change = machine
                        .watch
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .observe(state_for_status.machine.summary().as_ref());
                    match &change {
                        machine_tray::Change::Show(_) => {
                            // Below the status lines and their separator.
                            if let Err(e) = menu_for_status.insert(&machine_item, 3) {
                                tracing::warn!("the tray's graphics card item: {e}");
                            }
                        }
                        machine_tray::Change::Hide => {
                            if let Err(e) = menu_for_status.remove(&machine_item) {
                                tracing::warn!("the tray's graphics card item: {e}");
                            }
                        }
                        machine_tray::Change::Reword(_) | machine_tray::Change::None => {}
                    }
                    if change != machine_tray::Change::None {
                        refresh_tooltip(&app_for_status, snap.settings.hold.active);
                    }
                    // An update's download keeps its line.
                    if let Some(version) = updater::downloading() {
                        let _ = status_item.set_text(updater::download_line(&tray_label, &version));
                    } else {
                        let attention = machine.sentence();
                        let _ = status_item.set_text(machine_tray::status_line(
                            &match gateway.status() {
                                Ok(addr) => format!(
                                    "{tray_label} · {addr} · {} req/min · {} active",
                                    stats.req_last_minute, stats.active_requests
                                ),
                                Err(_) => format!("{tray_label} · not serving"),
                            },
                            attention.as_deref(),
                        ));
                    }
                    // One line for N containers (§3.2): the count, and how many
                    // of them are serving something right now.
                    let busy = runtime.iter().filter(|v| v.in_flight > 0).count();
                    let _ = runtime_item.set_text(tray_text::models_line(
                        runtime.len(),
                        busy,
                        snap.settings.hold.active,
                    ));
                    // Quit stops the models that run: it says how many. Up to
                    // one tick old, as the line above; a quit begun since the
                    // check at the top keeps its "Quitting…".
                    if !gateway.quitting() {
                        let _ = quit_for_status.set_text(tray_text::quit_label(runtime.len()));
                    }
                    // Sync the checkbox/icon/tooltip only on change (§6): a
                    // toggle from the dashboard or MCP reaches the tray
                    // within one tick without re-setting the icon every 5 s.
                    let active = snap.settings.hold.active;
                    if last_hold != Some(active) {
                        sync_hold(&app_for_status, &hold_item, active);
                        last_hold = Some(active);
                    }
                }
            });

            // Background update check (§12): polls the registry and prompts.
            if updates {
                updater::spawn(app.handle().clone());
            } else {
                tracing::info!(
                    "debug build: the updater is off — it would download to the installed \
                     app's path and install over the installed app"
                );
            }

            show_main_window(app.handle());
            Ok(())
        })
        .on_window_event(|window, event| {
            // Its size is written before a close hides it.
            window_size::on_event(window, event);
            // Closing the window hides it to the tray (or minimizes it with
            // no tray to come back from, `close_hint`); the gateway keeps
            // running.
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                if window.label() == "main" {
                    close_hint::on_close(window);
                } else {
                    let _ = window.hide();
                }
            }
        })
        .build(context)
        .expect("error while running lmgw")
        // `build` + `run(callback)` instead of `run(context)`: the exit
        // events are the only place the quit sequence and the per-model
        // container teardown can hang off (per-model-containers §3.4).
        //
        // "Restart gateway" stops and starts the server without them, and a
        // gateway restart must not dump every warm model off the GPU.
        // Quitting must — after the server has stopped and its sessions and
        // turns have ended; restarting must not; only this callback can tell
        // the two apart.
        .run(|app, event| match event {
            // Every exit — Quit, an update's restart, a signal — runs the quit
            // sequence first (`gateway::quit`, review F-1): the server stops
            // and is waited for, then the containers stop; the exit is asked
            // for again once that has run.
            tauri::RunEvent::ExitRequested { api, code, .. } => {
                // While the window still exists (a Quit from the tray with it
                // open: no close came first).
                window_size::on_exit(app);
                if gateway::exit_requested(app, code) {
                    api.prevent_exit();
                }
            }
            tauri::RunEvent::Exit => {
                let gateway: tauri::State<Gateway> = app.state();
                // An exit that went through while the quit runs (one whose
                // `prevent_exit` Tauri ignored, review P-2): it waits for
                // that quit, bounded, rather than stopping the containers a
                // second time beside it. Blocking on purpose: this is the
                // last thing the process does, and returning from it is what
                // lets the exit proceed.
                if gateway.quitting() {
                    tauri::async_runtime::block_on(gateway.wait_quit(gateway::EXIT_WAITS_WITHIN));
                }
                if gateway.quit_done() || gateway.quitting() {
                    return;
                }
                // An exit that did not ask first, or a quit that failed: the
                // containers still stop. Bounded inside `shutdown` (its own
                // timeout), so a wedged podman delays the quit by that much
                // and no longer.
                let state: tauri::State<SharedState> = app.state();
                let state = (*state).clone();
                tauri::async_runtime::block_on(lmgw_core::runtime::lifecycle::shutdown(&state));
            }
            _ => {}
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigation_is_the_gateways_own_origin_and_nothing_else() {
        let u = |s: &str| s.parse::<tauri::Url>().unwrap();
        let o = WindowOrigin::of(&u("http://127.0.0.1:8001/api/session/login?nonce=x"));
        let agent = |h: &str| h.strip_suffix(".localhost").is_some_and(|l| !l.is_empty());
        let ok = |s: &str| navigation_allowed(&u(s), &o, &agent);
        assert!(ok("http://127.0.0.1:8001/chat"));
        assert!(ok("http://127.0.0.1:8001/"));
        assert!(ok("http://board.localhost:8001/"), "an agent app frame");
        assert!(ok("about:blank"));
        assert!(ok("blob:http://127.0.0.1:8001/6f1b-uuid"));
        assert!(ok("about:srcdoc"), "the HTML preview frame");
        assert!(!ok("about:config"));
        assert!(!ok("http://127.0.0.1:9999/"), "another port");
        assert!(
            !ok("http://board.localhost:9999/"),
            "an agent host, other port"
        );
        assert!(!ok("http://evil.example:8001/"), "another host, same port");
        assert!(
            !ok("http://localhost:8001/"),
            "the bare suffix is not the gateway"
        );
        assert!(!ok("http://board.localhost.evil.example:8001/"));
        assert!(!ok("http://127.0.0.1:8001@evil.example/"), "userinfo trick");
        assert!(
            !ok("http://127.0.0.1:8001@127.0.0.1:8001/"),
            "userinfo at all"
        );
        assert!(!ok("http://evil.example@127.0.0.1:8001/"));
        assert!(!ok("http://[::1]:8001/"), "IPv6 loopback is another host");
        assert!(!ok("https://127.0.0.1:8001/"), "another scheme");
        assert!(!ok("file:///etc/passwd"));
        assert!(!ok("javascript:alert(1)"));
        assert!(!ok("data:text/html,<script>1</script>"));
        assert!(!ok("blob:http://evil.example:8001/x"));
        assert!(!ok("blob:data:text/html,x"));
        assert!(!ok("mailto:a@b.c"));
        assert!(!ok("lmgw-evil://x/y"));
        assert!(!ok("ms-msdt:/id"));
    }

    #[test]
    fn the_tray_moves_the_page_and_loads_it_only_when_no_page_took_it() {
        let url = "http://127.0.0.1:8001/settings/gpu#machine"
            .parse::<tauri::Url>()
            .unwrap();
        let js = move_js("/settings/gpu#machine", &url);
        assert!(js.contains(r#"var to="/settings/gpu#machine""#), "{js}");
        assert!(js.contains(r#"if(location.origin==="http://127.0.0.1:8001")"#));
        assert!(js.contains(r#"new CustomEvent("lmgw-navigate",{detail:{to:to},cancelable:true})"#));
        assert!(js.contains("if(!window.dispatchEvent(e))return;"));
        assert!(js.ends_with("location.assign(url);})();"));
        // A route is a JSON string in the script, whatever it holds.
        let odd = move_js("/x\"</script>", &url);
        assert!(odd.contains(r#"var to="/x\"</script>""#), "{odd}");
    }

    #[test]
    fn a_new_window_opens_only_web_and_mail() {
        let u = |s: &str| s.parse::<tauri::Url>().unwrap();
        assert!(new_window_may_open(&u("https://example.org/x")));
        assert!(new_window_may_open(&u("http://example.org/")));
        assert!(new_window_may_open(&u("mailto:a@b.c")));
        for bad in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,x",
            "smb://host/share",
            "lmgw-evil://x",
            "about:blank",
        ] {
            assert!(!new_window_may_open(&u(bad)), "{bad}");
        }
    }
}
