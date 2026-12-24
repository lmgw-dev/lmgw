//! The shell's message dialogs (the updater's, the gateway's "not serving"):
//! opened over the dashboard window while it is shown, so they sit on it
//! rather than as windows of their own; with the window hidden or not built
//! they open on their own, which is how they are seen at all then.
//!
//! On Linux the dialog plugin's GTK backend (rfd 0.16) does not pass the
//! parent on yet, so there they still open as windows of their own; Windows
//! and macOS take it.

use tauri::{AppHandle, Manager, Wry};
use tauri_plugin_dialog::{DialogExt, MessageDialogBuilder};

/// A message dialog with `text`, over the main window when it is shown.
pub(crate) fn message(app: &AppHandle, text: impl Into<String>) -> MessageDialogBuilder<Wry> {
    let dialog = app.dialog().message(text);
    match app
        .get_webview_window("main")
        .filter(|w| w.is_visible().unwrap_or(false))
    {
        Some(window) => dialog.parent(&window),
        None => dialog,
    }
}
