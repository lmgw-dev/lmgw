//! A conversation's row in the list: a link named by its title, its marks,
//! its date and its model, with its menu beside it (not inside it).
//!
//! The row is keyed by what makes it a different row (its id, nested under
//! a folder or not, archived or not): a new title, model, date or pin is
//! read into the row as it stands, so a title written while the row's menu
//! is open, or while it is being renamed, leaves the menu and the rename box
//! alone.

use super::roving::{Roving, RowKey};
use super::*;
use crate::chat_live::unread::{Seen, Unread};

/// What a row shows; looked up by the row's key as the list changes.
#[derive(Clone, Default, PartialEq)]
pub(crate) struct RowData {
    pub(crate) thread: ChatThread,
    pub(crate) when: String,
    pub(crate) when_title: String,
    pub(crate) folder: Option<String>,
}

/// What every row shares with the list. `Copy`.
#[derive(Clone, Copy)]
pub(crate) struct RowEnv {
    pub(crate) current: Memo<Option<i64>>,
    pub(crate) renaming: RwSignal<Option<i64>>,
    pub(crate) on_open: Callback<i64>,
    pub(crate) on_rename: Callback<(i64, String)>,
    pub(crate) on_pin: Callback<(i64, bool)>,
    pub(crate) on_archive: Callback<(i64, bool)>,
    /// The row menu's Delete: asks first.
    pub(crate) ask_delete: Callback<i64>,
    /// A temporary conversation's ✕: no question.
    pub(crate) discard: Callback<i64>,
    pub(crate) folders: FolderEnv,
    pub(crate) saver: crate::chat_bytes::Saver,
    pub(crate) roving: Roving,
    pub(crate) unread: Option<Unread>,
    /// What is typed in the rename box, kept through a row built again.
    pub(crate) rename_draft: crate::chat_rename::RenameDraft,
}

/// The pin, as an icon like the app's others (`currentColor`).
fn pin_mark(id: String) -> impl IntoView {
    view! {
        <span class="pin-mark" id=id role="img" aria-label="Pinned" title="Pinned">
            <svg viewBox="0 0 16 16" aria-hidden="true">
                <path d="M8 1.6a3.4 3.4 0 0 0-3.4 3.4c0 2.6 3.4 8 3.4 8s3.4-5.4 3.4-8A3.4 3.4 0 0 0 8 1.6z"/>
                <circle cx="8" cy="5" r="1.3"/>
            </svg>
        </span>
    }
}

/// A reply not seen yet, as its dot says it: its class, its name and its
/// tooltip.
fn dot_words(how: Seen) -> (&'static str, &'static str, &'static str) {
    match how {
        Seen::Reply => (
            "thread-dot",
            "new reply",
            "A new reply you have not opened yet",
        ),
        Seen::Failed => (
            "thread-dot failed",
            "reply failed",
            "The reply failed or broke off: the conversation says why",
        ),
        Seen::Stopped => (
            "thread-dot stopped",
            "reply stopped",
            "The reply was stopped before it ended",
        ),
    }
}

#[component]
pub(crate) fn ThreadRow(
    id: i64,
    nested: bool,
    temp: bool,
    data: Memo<RowData>,
    env: RowEnv,
) -> impl IntoView {
    let RowEnv {
        current,
        renaming,
        on_open,
        on_rename,
        on_pin,
        on_archive,
        ask_delete,
        discard,
        folders,
        saver,
        roving,
        unread,
        rename_draft,
    } = env;
    let key = RowKey::Thread(id);
    let is_open = move || current.get() == Some(id);
    let title = Memo::new(move |_| data.with(|d| d.thread.title.clone()));
    let pinned = Memo::new(move |_| data.with(|d| d.thread.pinned));
    let archived = Memo::new(move |_| data.with(|d| d.thread.archived_at.is_some()));
    // An ongoing folder's current conversation: where its clients continue,
    // marked (chat-plane §9.10).
    let current_here = Memo::new(move |_| {
        folders
            .folders
            .with(|f| crate::chat_folders::is_current(f, id))
    });
    // The page's own reply streams into it, or ended while it was not open.
    let streams = move || unread.is_some_and(|u| u.streams(id));
    let unseen = move || {
        if streams() {
            None
        } else {
            unread.and_then(|u| u.has(id))
        }
    };
    let menu = Signal::derive(move || {
        let (pinned, archived) = (pinned.get(), archived.get());
        vec![
            MenuItem::new(if pinned { "Unpin" } else { "Pin" }, move || {
                on_pin.run((id, !pinned))
            }),
            MenuItem::new("Rename", move || renaming.set(Some(id))),
            MenuItem::new("Move to…", move || folders.open_move(id)),
            MenuItem::new(if archived { "Restore" } else { "Archive" }, move || {
                on_archive.run((id, !archived))
            }),
        ]
        .into_iter()
        .chain(crate::chat_export::thread_items(saver, id))
        .chain([MenuItem::new("Delete…", move || ask_delete.run(id)).destructive()])
        .collect()
    });
    // The row's name: what it shows, each part by its id (an absent part's
    // id names nothing).
    let part = |what: &str| format!("thr-{id}-{what}");
    let named_by = ["t", "p", "w", "k", "c", "m", "f", "x", "d"]
        .iter()
        .map(|w| part(w))
        .collect::<Vec<_>>()
        .join(" ");
    let (title_id, pin_id, when_id, kind_id, cur_id, model_id, folder_id, purge_id, dot_id) = (
        part("t"),
        part("p"),
        part("w"),
        part("k"),
        part("c"),
        part("m"),
        part("f"),
        part("x"),
        part("d"),
    );
    view! {
        <div class="thread-item">
            <div
                class=move || {
                    let mut c = String::from("thread-row");
                    if is_open() {
                        c.push_str(" open");
                    }
                    if nested {
                        c.push_str(" nested");
                    }
                    if current_here.get() {
                        c.push_str(" ongoing-current");
                    }
                    c
                }
                draggable=(!temp).then_some("true")
                on:dragstart=move |ev| {
                    if let Some(dt) = ev.data_transfer() {
                        let _ = dt.set_data("text/plain", &id.to_string());
                        dt.set_effect_allowed("move");
                    }
                    folders.dragged.set(Some(id));
                }
                on:dragend=move |_| folders.dragged.set(None)
                role="link"
                tabindex=move || roving.tabindex(key)
                aria-labelledby=named_by
                aria-current=move || is_open().then_some("true")
                data-dock-pick
                data-thread=id.to_string()
                title=move || title.get()
                on:click=move |_| on_open.run(id)
                on:keydown=move |ev| {
                    // Not a key meant for the rename box inside.
                    if ev.target() != ev.current_target() {
                        return;
                    }
                    if ev.key() == "Enter" {
                        on_open.run(id);
                    } else if ev.key() == "F2" && !temp {
                        ev.prevent_default();
                        renaming.set(Some(id));
                    }
                }
            >
                <span class="thread-title" id=title_id>
                    {move || {
                        let words = if streams() {
                            Some(("thread-dot live", "answering", "A reply is streaming"))
                        } else {
                            unseen().map(dot_words)
                        };
                        words
                            .map(|(class, label, title)| {
                                view! {
                                    <span
                                        class=class
                                        id=dot_id.clone()
                                        role="img"
                                        aria-label=label
                                        title=title
                                    ></span>
                                }
                            })
                    }}
                    {move || pinned.get().then(|| pin_mark(pin_id.clone()))}
                    {move || {
                        // The box takes the title as it was when the rename
                        // began; a title written meanwhile does not reset it.
                        if renaming.get() == Some(id) && !temp {
                            view! {
                                <crate::chat_rename::RenameBox
                                    id=id
                                    start=title.get_untracked()
                                    renaming=renaming
                                    on_rename=on_rename
                                    draft=rename_draft
                                />
                            }
                                .into_any()
                        } else {
                            view! { <span class="thread-title-text">{move || title.get()}</span> }
                                .into_any()
                        }
                    }}
                </span>
                <span class="thread-meta">
                    <span id=when_id title=move || data.with(|d| d.when_title.clone())>
                        {move || data.with(|d| d.when.clone())}
                    </span>
                    <Show when=move || data.with(|d| d.thread.kind == "admin")>
                        <span
                            class="thread-kind"
                            id=kind_id.clone()
                            title="Admin conversation — the lmgw self-admin tools are attached"
                        >
                            "Admin"
                        </span>
                    </Show>
                    <Show when=move || current_here.get()>
                        <span
                            class="thread-current"
                            id=cur_id.clone()
                            title="The current conversation of this ongoing chat: every client continues here"
                        >
                            "Current"
                        </span>
                    </Show>
                    // The name, not the upstream's prefix: the row is narrow,
                    // and the full id is in the tooltip.
                    <span
                        class="thread-model"
                        id=model_id
                        title=move || data.with(|d| d.thread.model_alias.clone())
                    >
                        {move || {
                            data.with(|d| {
                                match d.thread.model_alias.rsplit('/').next().unwrap_or_default() {
                                    "" => "no model".to_string(),
                                    n => n.to_string(),
                                }
                            })
                        }}
                    </span>
                    {move || {
                        data.with(|d| d.thread.agent_id.clone())
                            .map(|a| {
                                view! { <span title="Opened from this agent">{format!("· {a}")}</span> }
                            })
                    }}
                    {move || {
                        data.with(|d| d.folder.clone())
                            .map(|f| {
                                view! {
                                    <span class="thread-folder-name" id=folder_id.clone() title="Folder">
                                        {f}
                                    </span>
                                }
                            })
                    }}
                    {move || {
                        archived
                            .get()
                            .then(|| {
                                let txt = data
                                    .with(|d| d.thread.purge_at.clone())
                                    .as_deref()
                                    .map(purge_text)
                                    .unwrap_or_else(|| "kept".to_string());
                                view! {
                                    <span class="thread-purge" id=purge_id.clone()>
                                        {txt}
                                    </span>
                                }
                            })
                    }}
                </span>
            </div>
            <span class="thread-row-menu">
                {if temp {
                    view! {
                        <button
                            type="button"
                            class="thread-x"
                            tabindex="-1"
                            title="Discard this temporary conversation"
                            aria-label="Discard this temporary conversation"
                            on:click=move |_| discard.run(id)
                        >
                            <Icon ico=Ico::Close/>
                        </button>
                    }
                        .into_any()
                } else {
                    view! {
                        <RowMenu
                            items=menu
                            title="Conversation actions"
                            for_name=move || title.get()
                        />
                    }
                        .into_any()
                }}
            </span>
        </div>
    }
}
