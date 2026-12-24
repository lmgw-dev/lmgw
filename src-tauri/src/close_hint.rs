//! What closing the main window does. On Linux: with a system tray on the
//! desktop the window hides to it, and the first close says so once, as a
//! desktop notification (remembered per data dir); with no tray to bring it
//! back from, the close minimizes it instead, and a tray that goes away while
//! the window is hidden brings the window back, minimized. Windows and macOS
//! hide it to the tray and say nothing yet.

/// The main window's close, which the caller has already kept from closing
/// it.
pub(crate) fn on_close(window: &tauri::Window) {
    #[cfg(target_os = "linux")]
    linux::on_close(window);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = window.hide();
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};

    use gtk::gio;
    use gtk::glib::{self, ToVariant};
    use lmgw_core::state::SharedState;
    use tauri::Manager;

    /// The marker beside `window.json`: the notification was shown for this
    /// data dir, so a dev copy says it once on its own.
    const MARKER: &str = "close-hint-shown";

    /// What the notification says.
    const BODY: &str = "lmgw keeps running in the system tray. Quit is in its menu.";

    /// The tray's registry on the session bus (the StatusNotifierItem spec):
    /// lmgw's icon registers with it, and the panel's tray (a host) shows the
    /// icons registered there.
    const WATCHER: &str = "org.kde.StatusNotifierWatcher";

    /// A notification is on its way or was shown in this run: a second close
    /// before the answer sends none. Cleared again when it failed.
    static SENT: AtomicBool = AtomicBool::new(false);

    /// The window was hidden to the tray by a close: while it stays hidden,
    /// a tray that goes away brings it back.
    static HIDDEN: AtomicBool = AtomicBool::new(false);

    /// The marker file in data dir `dir`.
    fn marker(dir: &Path) -> PathBuf {
        dir.join(MARKER)
    }

    pub(super) fn on_close(window: &tauri::Window) {
        if let Err(why) = tray_present() {
            tracing::info!(
                "window closed with no system tray to come back from ({why}): minimized"
            );
            let _ = window.minimize();
            return;
        }
        watch_tray(window.app_handle());
        HIDDEN.store(true, Ordering::SeqCst);
        let _ = window.hide();
        let Some(dir) = window
            .app_handle()
            .try_state::<SharedState>()
            .map(|s| s.data_dir.clone())
        else {
            return;
        };
        if marker(&dir).exists() || SENT.swap(true, Ordering::SeqCst) {
            return;
        }
        notify(dir);
    }

    /// Whether a system tray would show lmgw's icon: a StatusNotifierWatcher
    /// on the session bus that says a host is registered with it (a watcher
    /// alone shows nothing, as while the panel is down). The error says why
    /// not; a bus that cannot be asked counts as no tray.
    fn tray_present() -> Result<(), String> {
        let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)
            .map_err(|e| format!("no session bus: {e}"))?;
        let reply = bus
            .call_sync(
                Some(WATCHER),
                "/StatusNotifierWatcher",
                "org.freedesktop.DBus.Properties",
                "Get",
                Some(&(WATCHER, "IsStatusNotifierHostRegistered").to_variant()),
                Some(glib::VariantTy::new("(v)").expect("a valid type string")),
                // Asks the watcher that runs; one the bus would start first
                // has no host yet.
                gio::DBusCallFlags::NO_AUTO_START,
                -1,
                gio::Cancellable::NONE,
            )
            .map_err(|e| format!("no StatusNotifierWatcher: {e}"))?;
        let registered = reply
            .get::<(glib::Variant,)>()
            .and_then(|(v,)| v.get::<bool>())
            .ok_or_else(|| format!("the watcher's answer {reply} is no boolean"))?;
        if registered {
            Ok(())
        } else {
            Err("a StatusNotifierWatcher with no tray host registered".into())
        }
    }

    /// From the first hide on, the watcher going away or saying a host went
    /// is a moment to look again: if the window is still hidden and no tray
    /// is left to bring it back from, it is shown, minimized, as a close
    /// without a tray leaves it.
    fn watch_tray(app: &tauri::AppHandle) {
        static WATCHING: AtomicBool = AtomicBool::new(false);
        if WATCHING.swap(true, Ordering::SeqCst) {
            return;
        }
        let bus = match gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) {
            Ok(bus) => bus,
            Err(e) => {
                tracing::warn!("watching the system tray: no session bus: {e}");
                WATCHING.store(false, Ordering::SeqCst);
                return;
            }
        };
        let look = {
            let app = app.clone();
            move || {
                let Some(window) = app.get_webview_window("main") else {
                    return;
                };
                if !HIDDEN.load(Ordering::SeqCst) || window.is_visible().unwrap_or(true) {
                    HIDDEN.store(false, Ordering::SeqCst);
                    return;
                }
                if let Err(why) = tray_present() {
                    tracing::info!("the system tray went away while the window was hidden ({why}): shown, minimized");
                    HIDDEN.store(false, Ordering::SeqCst);
                    let _ = window.show();
                    let _ = window.minimize();
                }
            }
        };
        let on_owner = look.clone();
        bus.signal_subscribe(
            Some("org.freedesktop.DBus"),
            Some("org.freedesktop.DBus"),
            Some("NameOwnerChanged"),
            Some("/org/freedesktop/DBus"),
            Some(WATCHER),
            gio::DBusSignalFlags::NONE,
            move |_, _, _, _, _, _| on_owner(),
        );
        bus.signal_subscribe(
            None,
            Some(WATCHER),
            Some("StatusNotifierHostUnregistered"),
            None,
            None,
            gio::DBusSignalFlags::NONE,
            move |_, _, _, _, _, _| look(),
        );
    }

    /// One desktop notification; the marker is written once the server took
    /// it, and nothing when it did not (the next close tries again).
    fn notify(dir: PathBuf) {
        let bus = match gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) {
            Ok(bus) => bus,
            Err(e) => {
                tracing::warn!("the close notification: no session bus: {e}");
                SENT.store(false, Ordering::SeqCst);
                return;
            }
        };
        let hints = std::collections::HashMap::<String, glib::Variant>::new();
        let args = (
            "lmgw",
            0u32,
            "lmgw",
            "lmgw",
            BODY,
            Vec::<String>::new(),
            hints,
            -1i32,
        )
            .to_variant();
        bus.call(
            Some("org.freedesktop.Notifications"),
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
            "Notify",
            Some(&args),
            Some(glib::VariantTy::new("(u)").expect("a valid type string")),
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
            move |reply| match reply {
                Ok(_) => {
                    let path = marker(&dir);
                    if let Err(e) = std::fs::write(&path, b"") {
                        tracing::warn!("the close notification's marker {}: {e}", path.display());
                    }
                }
                Err(e) => {
                    tracing::warn!("the close notification was not shown: {e}");
                    SENT.store(false, Ordering::SeqCst);
                }
            },
        );
    }
}
