//! Export in the Chat UI (chat-complete §6): the entries that download a
//! thread (Markdown or lossless JSON), a folder or every chat as a `.zip`.
//!
//! Every entry is a download through the page's transport
//! ([`super::chat_bytes::Saver`]). On the dashboard that is the click on an
//! `<a download>` of the route, as before: the routes answer with
//! `Content-Disposition: attachment`, so a browser saves the file under the
//! server's name, and in the Tauri window the shell asks where to save it,
//! the server's name filled in, and tells the page (`lmgw-downloaded`,
//! toasted by `ToastHost`). A host that relays frames saves the bytes it
//! relayed under the name the answer gives.

use leptos::prelude::*;

use super::chat_bytes::Saver;
use lmgw_ui_kit::widgets::{Ico, MenuItem, Modal, ModalFooter, RowMenu, Select};

/// The route of one thread's export. `format` is `md` or `json`.
pub(super) fn thread_href(id: i64, format: &str) -> String {
    format!("/chat/api/threads/{id}/export?format={format}")
}

/// The route of a folder's zip; `archived` is `0`, `1` or `all`.
pub(super) fn folder_href(id: i64, format: &str, archived: &str) -> String {
    format!("/chat/api/folders/{id}/export?format={format}&archived={archived}")
}

/// The route of the zip of every stored chat.
pub(super) fn all_href(format: &str, archived: &str) -> String {
    format!("/chat/api/export?format={format}&archived={archived}")
}

fn ext(format: &str) -> &str {
    if format == "json" {
        "json"
    } else {
        "md"
    }
}

/// Download one thread. The name is a fallback: the server's
/// `Content-Disposition` names the file.
pub(super) fn download_thread(saver: Saver, id: i64, format: &str) {
    saver.save(
        thread_href(id, format),
        format!("lmgw-chat-{}.{}", id.abs(), ext(format)),
    );
}

/// The two menu entries that export thread `id`.
pub(super) fn thread_items(saver: Saver, id: i64) -> Vec<MenuItem> {
    vec![
        MenuItem::new("Export as Markdown", move || {
            download_thread(saver, id, "md")
        }),
        MenuItem::new("Export as JSON", move || download_thread(saver, id, "json")),
    ]
}

/// The two menu entries that export a folder's chats as a zip (active and
/// archived).
pub(super) fn folder_items(saver: Saver, id: i64) -> Vec<MenuItem> {
    ["md", "json"]
        .into_iter()
        .map(|f| {
            MenuItem::new(
                if f == "md" {
                    "Export folder (Markdown, zip)"
                } else {
                    "Export folder (JSON, zip)"
                },
                move || saver.save(folder_href(id, f, "all"), "lmgw-folder.zip".into()),
            )
        })
        .collect()
}

/// An "Export" menu for the open thread: in the chat head (`icon`: the
/// header bar's download button), and in the temporary chat's banner (its
/// only way out besides Keep, in words).
#[component]
pub(super) fn ExportMenu(
    #[prop(into)] thread: Signal<Option<i64>>,
    #[prop(optional)] icon: bool,
) -> impl IntoView {
    let saver = Saver::new();
    let items = Signal::derive(move || {
        thread
            .get()
            .map(|id| thread_items(saver, id))
            .unwrap_or_default()
    });
    view! {
        <span class="export-menu">
            {if icon {
                view! { <RowMenu items=items title="Download this conversation" icon=Ico::Download/> }
                    .into_any()
            } else {
                view! {
                    <RowMenu
                        items=items
                        title="Download this conversation"
                        label=Signal::derive(|| "Export".to_string())
                        chevron=true
                    />
                }
                    .into_any()
            }}
        </span>
    }
}

/// "Export all chats…", an entry of the thread list's menu: the choice of
/// format and which chats (active, archived, both), open while `open` is.
#[component]
pub(super) fn ExportAll(open: RwSignal<bool>) -> impl IntoView {
    let saver = Saver::new();
    let format = RwSignal::new("md".to_string());
    let archived = RwSignal::new("all".to_string());
    let go = move |_| {
        let f = format.get_untracked();
        saver.save(
            all_href(&f, &archived.get_untracked()),
            "lmgw-chats.zip".into(),
        );
        open.set(false);
    };
    view! {
        <Modal open=open title="Export all conversations">
            <div class="field">
                <label>"Format"</label>
                <Select
                    value=format
                    options=Signal::derive(|| {
                        vec![
                            ("md".to_string(), "Markdown — readable transcripts".to_string()),
                            ("json".to_string(), "JSON — lossless, with attachment bytes".to_string()),
                        ]
                    })
                />
            </div>
            <div class="field">
                <label>"Which conversations"</label>
                <Select
                    value=archived
                    options=Signal::derive(|| {
                        vec![
                            ("all".to_string(), "Active and archived".to_string()),
                            ("0".to_string(), "Active only".to_string()),
                            ("1".to_string(), "Archived only".to_string()),
                        ]
                    })
                />
            </div>
            <p class="muted">
                "One file per conversation in a .zip, folders as directories. Temporary conversations are not included: export one from its own banner."
            </p>
            <ModalFooter>
                <button class="btn ghost" on:click=move |_| open.set(false)>
                    "Cancel"
                </button>
                <button class="btn primary" on:click=go>
                    "Download"
                </button>
            </ModalFooter>
        </Modal>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hrefs_name_the_routes_the_server_serves() {
        assert_eq!(thread_href(7, "md"), "/chat/api/threads/7/export?format=md");
        assert_eq!(
            thread_href(-3, "json"),
            "/chat/api/threads/-3/export?format=json"
        );
        assert_eq!(
            folder_href(2, "json", "all"),
            "/chat/api/folders/2/export?format=json&archived=all"
        );
        assert_eq!(all_href("md", "1"), "/chat/api/export?format=md&archived=1");
    }
}
