//! Chat folders (chat-complete §5): the sidebar's Folders block, moving a
//! thread into one (drag and drop, or the row menu's "Move to…"), and the
//! dialogs — Folder settings, Delete, Move.
//!
//! One level. A thread is listed exactly once: in its folder when it has one
//! (pinned first, then by last activity), otherwise in Pinned or under its
//! date. A folder's *defaults* are what a new chat in it starts from — a copy;
//! the form for them is the thread settings' own fields
//! ([`super::chat_settings`]), so a setting added there arrives here too.
//!
//! Export of a folder is added by a later package: its menu item goes in
//! [`FolderHeader`]'s menu, beside Delete.
//!
//! A folder may be one ongoing conversation (client-apps §3.6, [`ongoing`]):
//! its current thread is marked in the list ([`is_current`]), and its menu's
//! "New conversation" asks the server for a new current thread. Where the
//! page's New chat goes and the head's way back to a current thread are
//! [`goes`] (chat-plane design §9.10).

mod goes;
mod ongoing;

use std::collections::HashSet;

use leptos::prelude::*;
use serde::Deserialize;
use serde_json::{json, Value};

use super::chat::{matches_query_in, post_thread, ChatThread, ListItem, Opener, SettingsDraft};
use super::chat_settings::{draft_patch, DraftErrors, SettingsFields};
use super::chat_sync::own_folder_delete;
pub(super) use goes::{back_to, new_chat_goes, new_chat_label, NewChatIn};
use lmgw_api_types::chat::{Ack, Thread};
use lmgw_api_types::chat_folders::{CurrentThread, FolderOngoing, FolderPatched};
use lmgw_ui_kit::scope::Scope;
use lmgw_ui_kit::widgets::err_line;
use lmgw_ui_kit::widgets::{
    use_toasts, Busy, ConfirmButton, Ico, Icon, MenuItem, Modal, ModalFooter, ModelPicker, RowMenu,
    Toasts,
};
use ongoing::{ApplyToCurrent, OngoingDraft, OngoingFields};

/// One folder as the thread list carries it.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub(super) struct FolderInfo {
    pub id: i64,
    pub name: String,
    pub sort: i64,
    /// The `ThreadDefaults` object, kept as JSON: the form reads it through
    /// [`thread_from_defaults`], so a field added on the server needs no
    /// mirror struct here.
    pub defaults: Value,
    pub threads_active: i64,
    pub threads_archived: i64,
    /// One ongoing conversation: its idle minutes and current thread.
    pub ongoing: Option<FolderOngoing>,
    /// The folder's own retention; `None` is the global setting.
    pub archive_days: Option<i64>,
    pub purge_days: Option<i64>,
    /// A device deleted it while it held chats that device could not see:
    /// it stays for them, hidden from every device (review F-7).
    pub devices_hidden: bool,
}

impl FolderInfo {
    fn current_thread(&self) -> Option<i64> {
        self.ongoing.as_ref().and_then(|o| o.current_thread_id)
    }
}

/// Makes `id` the current thread of ongoing folder `folder`, in the list
/// the page already holds (a roll-over's answer lands before the list is
/// read again). A folder that is not ongoing or not listed stays as it is.
pub(super) fn set_current(folders: &mut [FolderInfo], folder: i64, id: i64) {
    if let Some(o) = folders
        .iter_mut()
        .find(|f| f.id == folder)
        .and_then(|f| f.ongoing.as_mut())
    {
        o.current_thread_id = Some(id);
    }
}

/// Whether thread `id` is the current thread of an ongoing folder.
pub(super) fn is_current(folders: &[FolderInfo], id: i64) -> bool {
    folders.iter().any(|f| f.current_thread() == Some(id))
}

/// The ongoing folder whose current thread `id` is, by name.
pub(super) fn current_of(folders: &[FolderInfo], id: i64) -> Option<String> {
    folders
        .iter()
        .find(|f| f.current_thread() == Some(id))
        .map(|f| f.name.clone())
}

/// A folder's header line in the list.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct FolderRow {
    pub info: FolderInfo,
    /// Threads listed under it now (the matches, while filtering).
    pub shown: usize,
    pub collapsed: bool,
}

impl FolderRow {
    /// What makes it a different head: only its folder. Its name, count,
    /// fold, ongoing mark and hidden mark are read into the head as they
    /// change, so folding it, a rename, a conversation filed into it
    /// elsewhere or a Folder settings save leaves the head (its focus, its
    /// open menu) alone.
    pub(super) fn key(&self) -> String {
        format!("f:{}", self.info.id)
    }
}

/// The name of the folder `t` sits in, `None` when it has none — or one the
/// list does not know (it is then listed like an unfiled thread).
pub(super) fn folder_name<'a>(t: &ChatThread, folders: &'a [FolderInfo]) -> Option<&'a str> {
    let id = t.folder_id?;
    folders.iter().find(|f| f.id == id).map(|f| f.name.as_str())
}

/// The Folders block: every folder in the server's order, each followed by
/// its threads unless collapsed. While filtering, a folder shows when it or
/// one of its threads matches (its name counts as part of every thread's
/// text), and is kept open so the matches are visible. Empty folders are
/// listed too: they are somewhere to drop a thread.
pub(super) fn folder_block(
    threads: &[ChatThread],
    folders: &[FolderInfo],
    collapsed: &HashSet<i64>,
    words: &[String],
    row: &dyn Fn(&ChatThread) -> ListItem,
) -> Vec<ListItem> {
    let filtering = !words.is_empty();
    let mut out = Vec::new();
    for f in folders {
        let mut inside: Vec<&ChatThread> = threads
            .iter()
            .filter(|t| t.folder_id == Some(f.id))
            .collect();
        // Pinned first, then most recently active — stable, so the server's
        // own order decides ties.
        inside.sort_by(|a, b| {
            b.pinned
                .cmp(&a.pinned)
                .then_with(|| b.updated_at.cmp(&a.updated_at))
        });
        let matching: Vec<&ChatThread> = inside
            .into_iter()
            .filter(|t| matches_query_in(t, Some(&f.name), words))
            .collect();
        let name_hits = filtering && {
            let name = f.name.to_lowercase();
            words.iter().all(|w| name.contains(w.as_str()))
        };
        if filtering && matching.is_empty() && !name_hits {
            continue;
        }
        let closed = collapsed.contains(&f.id) && !filtering;
        out.push(ListItem::Folder(FolderRow {
            info: f.clone(),
            shown: matching.len(),
            collapsed: closed,
        }));
        if !closed {
            out.extend(matching.into_iter().map(|t| row(t).nested()));
        }
    }
    out
}

/// A folder's defaults as a thread, so the shared settings form can be seeded
/// with them. `null` keys are unset, which a thread spells with its own
/// defaults.
pub(super) fn thread_from_defaults(defaults: &Value) -> ChatThread {
    let mut v = defaults.clone();
    if let Some(o) = v.as_object_mut() {
        o.retain(|_, x| !x.is_null());
    }
    serde_json::from_value(v).unwrap_or_default()
}

/// The `defaults` a folder-settings save sends: the settings form's patch,
/// with what the folder should leave to the global behaviour left `null` — a
/// blank prompt (rather than an empty one that would blank every new chat's
/// prompt), no tool servers and a voice that sets nothing.
pub(super) fn defaults_body(patch: Value, model: &str) -> Value {
    let mut d = patch;
    if let Some(o) = d.as_object_mut() {
        if o.get("system_prompt").and_then(Value::as_str) == Some("") {
            o.insert("system_prompt".into(), Value::Null);
        }
        if o.get("mcp_tools")
            .and_then(Value::as_array)
            .is_some_and(Vec::is_empty)
        {
            o.insert("mcp_tools".into(), Value::Null);
        }
        // A voice that sets nothing is no default (chat-voice §2.2), nor
        // are media defaults that set nothing.
        for k in ["voice", "media_defaults"] {
            if o.get(k)
                .and_then(Value::as_object)
                .is_some_and(serde_json::Map::is_empty)
            {
                o.insert(k.into(), Value::Null);
            }
        }
        o.insert(
            "model_alias".into(),
            if model.is_empty() {
                Value::Null
            } else {
                json!(model)
            },
        );
    }
    d
}

/// The defaults fields `now` changes from `seeded` (both built by
/// [`defaults_body`]), as a patch's `defaults_patch` names them (review
/// W6-10): a field that differs, with its new value; `voice` field by field,
/// a field it no longer sets as `null`. A save sends only these, so it never
/// writes back — nor applies to an ongoing folder's current thread — what
/// another client changed while the form was open.
pub(super) fn defaults_changes(seeded: &Value, now: &Value) -> serde_json::Map<String, Value> {
    let empty = serde_json::Map::new();
    let was = seeded.as_object().unwrap_or(&empty);
    let mut out = serde_json::Map::new();
    for (k, v) in now.as_object().unwrap_or(&empty) {
        let before = was.get(k).unwrap_or(&Value::Null);
        if before == v {
            continue;
        }
        if let (Some(vb), Some(vn), "voice") = (before.as_object(), v.as_object(), k.as_str()) {
            let mut voice = serde_json::Map::new();
            for (f, x) in vn {
                if vb.get(f) != Some(x) {
                    voice.insert(f.clone(), x.clone());
                }
            }
            for f in vb.keys().filter(|f| !vn.contains_key(*f)) {
                voice.insert(f.clone(), Value::Null);
            }
            out.insert(k.clone(), Value::Object(voice));
            continue;
        }
        out.insert(k.clone(), v.clone());
    }
    out
}

/// Whether `defaults` (a defaults body) attach the self-admin toolset.
fn attaches_self_admin(defaults: &Value) -> bool {
    defaults["mcp_tools"].as_array().is_some_and(|tools| {
        tools
            .iter()
            .any(|m| m["server_label"].as_str().map(str::trim) == Some(SELF_ADMIN_LABEL))
    })
}

/// The self-admin toolset's label (as the thread drawer names it).
const SELF_ADMIN_LABEL: &str = "lmgw";

fn collapsed_set(stored: &str) -> HashSet<i64> {
    stored
        .split(',')
        .filter_map(|s| s.trim().parse().ok())
        .collect()
}

/// What an ongoing folder's "New conversation" says when the server kept
/// the current thread, which had no message yet.
pub(super) const CONTINUING: &str = "The current conversation has no message yet: continuing it";

/// An ongoing folder's "New conversation", as the server answers it: the
/// thread to open, and whether it rolled over (a new current thread) or
/// kept the current one, which had no message yet.
pub(super) async fn start_conversation(
    http: lmgw_ui_kit::http::Http,
    folder: i64,
) -> Result<(i64, bool), lmgw_ui_kit::http::Error> {
    let current = http
        .post::<CurrentThread, _>(
            format!("/chat/api/folders/{folder}/current"),
            &json!({ "new": true }),
        )
        .await?;
    // A thread's id is never 0 (a stored one is positive, a temporary one
    // negative): 0 is what a thread read without its id holds.
    if current.thread.row.id == 0 {
        return Err(lmgw_ui_kit::http::Error::Client(
            "The folder's current conversation came back without an id".into(),
        ));
    }
    Ok((current.thread.row.id, current.rolled_over))
}

/// "New chat here": a chat in `folder`, on `alias` unless the folder's
/// defaults name a model (the server applies them).
pub(super) async fn start_chat_in(
    http: lmgw_ui_kit::http::Http,
    folder: i64,
    alias: &str,
) -> Result<ChatThread, lmgw_ui_kit::http::Error> {
    let body = json!({ "model_alias": alias, "kind": "chat", "folder_id": folder });
    post_thread(http, "/chat/api/threads", &body).await
}

/// Everything the folder UI shares with the page.
#[derive(Clone, Copy)]
pub(super) struct FolderEnv {
    pub folders: RwSignal<Vec<FolderInfo>>,
    /// Collapsed folder ids, kept across reloads (localStorage).
    collapsed_text: RwSignal<String>,
    /// The thread being dragged, if any: the drop zones show while it is.
    pub dragged: RwSignal<Option<i64>>,
    /// The folder whose name is being edited in place.
    renaming: RwSignal<Option<i64>>,
    settings_of: RwSignal<Option<i64>>,
    settings_open: RwSignal<bool>,
    /// Why the folder settings dialog's action failed, said in the dialog.
    settings_err: RwSignal<Option<String>>,
    delete_of: RwSignal<Option<i64>>,
    delete_open: RwSignal<bool>,
    /// The folder's delete is on its way, and why it failed: said in its
    /// dialog.
    delete_busy: RwSignal<bool>,
    delete_err: RwSignal<Option<String>>,
    move_of: RwSignal<Option<i64>>,
    move_open: RwSignal<bool>,
    scope: Scope,
    toasts: Toasts,
    model_sel: RwSignal<String>,
    current: RwSignal<Option<ChatThread>>,
    /// The page's opens: a New chat of the folder's opens what it made as
    /// the page's own does, leaving a rescued draft's new chat as it starts
    /// (`chat_sync::gone`).
    opener: Opener,
    refresh: Callback<()>,
    /// Delete a thread as the page does (falls through to another one when
    /// it was open).
    delete_thread: Callback<i64>,
    /// A delete of this thread is the page's own, under way: the follower
    /// leaves it to the page (`chat_sync`).
    deleting: StoredValue<Option<i64>>,
    /// The transport the host handed the page.
    pub http: lmgw_ui_kit::http::Http,
}

impl FolderEnv {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        folders: RwSignal<Vec<FolderInfo>>,
        scope: Scope,
        model_sel: RwSignal<String>,
        current: RwSignal<Option<ChatThread>>,
        opener: Opener,
        refresh: Callback<()>,
        delete_thread: Callback<i64>,
        deleting: StoredValue<Option<i64>>,
    ) -> Self {
        Self {
            folders,
            collapsed_text: lmgw_ui_kit::prefs::persisted_string("chat.folders.collapsed", ""),
            dragged: RwSignal::new(None),
            renaming: RwSignal::new(None),
            settings_of: RwSignal::new(None),
            settings_open: RwSignal::new(false),
            settings_err: RwSignal::new(None),
            delete_of: RwSignal::new(None),
            delete_open: RwSignal::new(false),
            delete_busy: RwSignal::new(false),
            delete_err: RwSignal::new(None),
            move_of: RwSignal::new(None),
            move_open: RwSignal::new(false),
            scope,
            toasts: use_toasts(),
            model_sel,
            current,
            opener,
            refresh,
            delete_thread,
            deleting,
            http: lmgw_ui_kit::http::use_http(),
        }
    }

    /// A folder's name is being edited in place (tracked).
    pub(super) fn renaming_any(&self) -> bool {
        self.renaming.with(Option::is_some)
    }

    /// The collapsed folders (tracked).
    pub(super) fn collapsed(&self) -> HashSet<i64> {
        collapsed_set(&self.collapsed_text.get())
    }

    /// Folder `id` open in the list, so a thread just made in it shows.
    pub(super) fn expand(&self, id: i64) {
        self.set_collapsed(id, false);
    }

    fn set_collapsed(&self, id: i64, collapsed: bool) {
        let mut set = collapsed_set(&self.collapsed_text.get_untracked());
        if collapsed {
            set.insert(id);
        } else {
            set.remove(&id);
        }
        let mut ids: Vec<i64> = set.into_iter().collect();
        ids.sort_unstable();
        self.collapsed_text
            .set(ids.iter().map(i64::to_string).collect::<Vec<_>>().join(","));
    }

    fn toggle(&self, id: i64) {
        let now = collapsed_set(&self.collapsed_text.get_untracked()).contains(&id);
        self.set_collapsed(id, !now);
    }

    /// Open folder `id`'s settings form, its folder expanded in the list:
    /// the menu's "Folder settings", and the deep link
    /// `/chat?folder=<id>&settings=1`.
    pub(super) fn open_settings(&self, id: i64) {
        self.set_collapsed(id, false);
        self.settings_of.set(Some(id));
        self.settings_open.set(true);
    }

    pub(super) fn folder(&self, id: i64) -> Option<FolderInfo> {
        self.folders
            .with_untracked(|f| f.iter().find(|f| f.id == id).cloned())
    }

    /// "New folder": made at once under a placeholder name and put straight
    /// into rename, rather than asking for the name in a dialog first.
    pub(super) fn create(&self) {
        let env = *self;
        self.scope.spawn(async move {
            match env
                .http
                .post::<FolderInfo, _>("/chat/api/folders", &json!({ "name": "New folder" }))
                .await
            {
                Ok(f) => {
                    env.refresh.run(());
                    env.renaming.set(Some(f.id));
                }
                Err(e) => env.toasts.err_for("Creating the folder", e),
            }
        });
    }

    /// An ongoing folder's "New conversation": the server starts a new
    /// current thread (or answers the current one while it is still empty),
    /// opened at once. The page's New chat from a thread of the folder too
    /// ([`NewChatIn::Ongoing`]).
    pub(super) fn new_conversation(&self, folder: i64) {
        let env = *self;
        let since = self.opener.starting();
        self.scope.spawn(async move {
            match start_conversation(env.http, folder).await {
                Ok((id, rolled_over)) => {
                    env.expand(folder);
                    // The Back-to button and the current mark point at the
                    // new thread now, and stay right if the refresh fails.
                    env.folders.update(|fs| set_current(fs, folder, id));
                    env.refresh.run(());
                    // Opened unless the owner did something meanwhile
                    // (review CF-4).
                    if env.opener.follow(since, id) && !rolled_over {
                        env.toasts.ok_for("Starting a new conversation", CONTINUING);
                    }
                }
                Err(e) => {
                    let back = env.opener.failed(since);
                    env.toasts
                        .err_for("Starting a new conversation", format!("{e}{back}"));
                }
            }
        });
    }

    /// A new chat that starts from the folder's defaults (the server applies
    /// them), opened at once: "New chat here", and the page's New chat from
    /// a thread of the folder ([`NewChatIn::Folder`]).
    pub(super) fn new_chat_in(&self, folder: i64) {
        let env = *self;
        let since = self.opener.starting();
        let alias = self.model_sel.get_untracked();
        self.scope.spawn(async move {
            match start_chat_in(env.http, folder, &alias).await {
                Ok(t) => {
                    env.expand(folder);
                    env.refresh.run(());
                    env.opener.follow(since, t.id);
                }
                Err(e) => {
                    let back = env.opener.failed(since);
                    env.toasts.err_for(
                        "Starting a conversation in the folder",
                        format!("{e}{back}"),
                    );
                }
            }
        });
    }

    fn rename(&self, id: i64, name: String) {
        let name = name.trim().to_string();
        let unchanged = self.folder(id).is_none_or(|f| f.name == name);
        self.renaming.set(None);
        if name.is_empty() || unchanged {
            return;
        }
        let env = *self;
        self.scope.spawn(async move {
            match env
                .http
                .post::<FolderPatched, _>(
                    format!("/chat/api/folders/{id}"),
                    &json!({ "name": name }),
                )
                .await
            {
                Ok(_) => {
                    // In place of a failure of an earlier try.
                    env.toasts.ok_for("Renaming the folder", "Folder renamed");
                    env.refresh.run(());
                }
                Err(e) => env.toasts.err_for("Renaming the folder", e),
            }
        });
    }

    /// File `thread` under `folder` (`None`: out of any folder).
    pub(super) fn move_thread(&self, thread: i64, folder: Option<i64>) {
        let env = *self;
        self.scope.spawn(async move {
            match env
                .http
                .post::<Thread, _>(
                    format!("/chat/api/threads/{thread}/move"),
                    &json!({ "folder_id": folder }),
                )
                .await
            {
                Ok(_) => {
                    env.current.try_update(|c| {
                        if let Some(t) = c.as_mut().filter(|t| t.id == thread) {
                            t.folder_id = folder;
                        }
                    });
                    env.refresh.run(());
                }
                Err(e) => env.toasts.err_for("Moving the conversation", e),
            }
        });
    }

    fn delete(&self, id: i64, delete_threads: bool) {
        let env = *self;
        if self.delete_busy.get_untracked() {
            return;
        }
        self.delete_busy.set(true);
        let open_here = self
            .current
            .with_untracked(|c| c.as_ref().is_some_and(|t| t.folder_id == Some(id)));
        let open_id = self.current.with_untracked(|c| c.as_ref().map(|t| t.id));
        // The open thread goes with the folder: the page's own delete, so
        // marked before the POST goes out. A read of it that answers 404
        // before the POST does is not taken for a delete elsewhere (review
        // CL-16).
        let own = self
            .current
            .with_untracked(|c| own_folder_delete(c.as_ref(), id, delete_threads));
        if own.is_some() {
            self.deleting.set_value(own);
        }
        self.scope.spawn(async move {
            let body = json!({ "threads": if delete_threads { "delete" } else { "keep" } });
            match env
                .http
                .post::<Ack, _>(format!("/chat/api/folders/{id}/delete"), &body)
                .await
            {
                Ok(_) => {
                    env.delete_busy.try_set(false);
                    env.delete_open.try_set(false);
                    env.toasts.ok_for("Deleting the folder", "Folder deleted");
                    // The open chat went with it, the page's own delete as
                    // marked above: it falls through to another one (the
                    // server already lost it). One the folder kept stays
                    // open, out of any folder.
                    match (own, open_id) {
                        (Some(t), _) => env.delete_thread.run(t),
                        (None, Some(t)) if open_here => {
                            env.current.try_update(|c| {
                                if let Some(c) = c.as_mut().filter(|c| c.id == t) {
                                    c.folder_id = None;
                                }
                            });
                            env.refresh.run(());
                        }
                        _ => env.refresh.run(()),
                    }
                }
                Err(e) => {
                    if own.is_some() {
                        env.deleting.try_set_value(None);
                    }
                    env.delete_busy.try_set(false);
                    env.delete_err
                        .try_set(Some(err_line("Deleting the folder", e)));
                }
            }
        });
    }

    pub(super) fn open_move(&self, thread: i64) {
        self.move_of.set(Some(thread));
        self.move_open.set(true);
    }
}

/// A folder's header in the list: collapse toggle, name (or its rename box),
/// count, menu; also a drop target for a dragged thread.
#[component]
pub(super) fn FolderHeader(
    /// The head as the list has it now; its id does not change (it is its
    /// key, `FolderRow::key`).
    row: Memo<FolderRow>,
    env: FolderEnv,
    /// Its `tabindex`: the list is one Tab stop (`chat::list`).
    #[prop(into)]
    tabindex: Signal<&'static str>,
) -> impl IntoView {
    let saver = super::chat_bytes::Saver::new();
    let first = row.get_untracked();
    let id = first.info.id;
    let name = Memo::new(move |_| row.with(|r| r.info.name.clone()));
    let collapsed = Memo::new(move |_| row.with(|r| r.collapsed));
    let shown = Memo::new(move |_| row.with(|r| r.shown));
    let over = RwSignal::new(false);
    let renaming = Memo::new(move |_| env.renaming.get() == Some(id));
    let ongoing = Memo::new(move |_| row.with(|r| r.info.ongoing.is_some()));
    let devices_hidden = Memo::new(move |_| row.with(|r| r.info.devices_hidden));
    let menu = Signal::derive(move || {
        let mut items = vec![
            if ongoing.get() {
                MenuItem::new("New conversation", move || env.new_conversation(id))
            } else {
                MenuItem::new("New conversation here", move || env.new_chat_in(id))
            },
            MenuItem::new("Rename", move || env.renaming.set(Some(id))),
            MenuItem::new("Folder settings", move || env.open_settings(id)),
        ];
        if devices_hidden.get() {
            items.push(
                MenuItem::new("Show to devices again…", move || env.open_settings(id))
                    .title("in the folder settings, which say what devices will then see"),
            );
        }
        items.extend(super::chat_export::folder_items(saver, id));
        items.push(
            MenuItem::new("Delete…", move || {
                env.delete_of.set(Some(id));
                env.delete_open.set(true);
            })
            .destructive(),
        );
        items
    });
    let rename_box: NodeRef<leptos::html::Input> = NodeRef::new();
    Effect::new(move |_| {
        if renaming.get() {
            if let Some(el) = rename_box.get() {
                let _ = el.focus();
                el.select();
            }
        }
    });
    // Enter or blur commits, Esc cancels — and only one of them counts:
    // taking the box away fires a blur of its own.
    let finished = StoredValue::new(false);
    // The header folds the folder; its menu is a sibling, not inside it, so
    // the header's name is the folder's alone. A thread dropped on either
    // lands in the folder.
    view! {
        <div
            class="thread-item folder-item"
            on:dragover=move |ev| {
                if env.dragged.get_untracked().is_some() {
                    ev.prevent_default();
                    over.set(true);
                }
            }
            on:dragleave=move |_| over.set(false)
            on:drop=move |ev| {
                ev.prevent_default();
                over.set(false);
                if let Some(t) = env.dragged.get_untracked() {
                    env.dragged.set(None);
                    env.move_thread(t, Some(id));
                }
            }
        >
            <div
                class="thread-folder"
                class:ongoing=move || ongoing.get()
                class:drop-over=move || over.get()
                role="button"
                tabindex=move || tabindex.get()
                aria-expanded=move || (!collapsed.get()).to_string()
                data-folder-id=id
                title=move || if collapsed.get() { "Expand" } else { "Collapse" }
                on:click=move |_| {
                    if !renaming.get_untracked() {
                        env.toggle(id);
                    }
                }
                on:keydown=move |ev| {
                    if (ev.key() == "Enter" || ev.key() == " ") && ev.target() == ev.current_target() {
                        ev.prevent_default();
                        env.toggle(id);
                    }
                }
            >
                <span class="folder-chev" class:collapsed=move || collapsed.get() aria-hidden="true">
                    <Icon ico=Ico::Down/>
                </span>
                <Show
                    when=move || renaming.get()
                    fallback=move || view! { <span class="folder-name">{move || name.get()}</span> }
                >
                    {
                        finished.set_value(false);
                        let start = name.get_untracked();
                        view! {
                            <input
                                class="input sm folder-rename"
                                node_ref=rename_box
                                value=start
                                aria-label="Folder name"
                                on:click=|ev| ev.stop_propagation()
                                on:keydown=move |ev| {
                                    ev.stop_propagation();
                                    match ev.key().as_str() {
                                        "Enter" => {
                                            finished.set_value(true);
                                            env.rename(id, event_target_value(&ev));
                                        }
                                        "Escape" => {
                                            finished.set_value(true);
                                            env.renaming.set(None);
                                        }
                                        _ => {}
                                    }
                                }
                                on:blur=move |ev| {
                                    if !finished.get_value() {
                                        finished.set_value(true);
                                        env.rename(id, event_target_value(&ev));
                                    }
                                }
                            />
                        }
                    }
                </Show>
                <span class="count">{move || shown.get()}</span>
                {move || {
                    ongoing
                        .get()
                        .then(|| {
                        view! {
                            <span
                                class="folder-ongoing"
                                title="Ongoing chat: every client continues in its current conversation, marked below"
                            >
                                "Ongoing"
                            </span>
                        }
                    })
                }}
                {move || {
                    devices_hidden
                        .get()
                        .then(|| {
                        view! {
                            <span
                                class="folder-hidden"
                                title="Hidden from devices (a device deleted it): it stays here for the conversations that device could not see; Folder settings shows it to devices again"
                            >
                                "Hidden from devices"
                            </span>
                        }
                    })
                }}
            </div>
            <span class="thread-row-menu">
                <RowMenu items=menu title="Folder actions" for_name=move || name.get()/>
            </span>
        </div>
    }
}

/// The "No folder" drop zone: takes a dragged thread out of its folder. Only
/// there while something is being dragged, and stuck to the list's bottom
/// edge so its appearing moves nothing above it.
#[component]
pub(super) fn NoFolderZone(env: FolderEnv) -> impl IntoView {
    let over = RwSignal::new(false);
    view! {
        <Show when=move || env.dragged.get().is_some()>
            <div
                class="thread-dropzone"
                class:drop-over=move || over.get()
                on:dragover=move |ev| {
                    ev.prevent_default();
                    over.set(true);
                }
                on:dragleave=move |_| over.set(false)
                on:drop=move |ev| {
                    ev.prevent_default();
                    over.set(false);
                    if let Some(t) = env.dragged.get_untracked() {
                        env.dragged.set(None);
                        env.move_thread(t, None);
                    }
                }
            >
                "No folder — drop here to take it out of its folder"
            </div>
        </Show>
    }
}

/// The three dialogs, mounted once by the page.
#[component]
pub(super) fn FolderDialogs(env: FolderEnv) -> impl IntoView {
    view! {
        <Modal open=env.settings_open title="Folder settings" guard=true error=env.settings_err>
            <Show when=move || env.settings_open.get()>
                {move || {
                    env.settings_of
                        .get_untracked()
                        .and_then(|id| env.folder(id))
                        .map(|f| view! { <FolderSettingsForm env=env folder=f/> })
                }}
            </Show>
        </Modal>
        <Modal open=env.delete_open title="Delete folder" error=env.delete_err>
            <Show when=move || env.delete_open.get()>
                {move || {
                    env.delete_of
                        .get_untracked()
                        .and_then(|id| env.folder(id))
                        .map(|f| view! { <FolderDeleteForm env=env folder=f/> })
                }}
            </Show>
        </Modal>
        <Modal open=env.move_open title="Move to folder">
            <Show when=move || env.move_open.get()>
                {move || {
                    env.move_of.get_untracked().map(|t| view! { <MovePicker env=env thread=t/> })
                }}
            </Show>
        </Modal>
    }
}

/// What the folder settings dialog's toasts and errors are about.
const SAVING: &str = "Saving the folder";
const SHOWING: &str = "Showing the folder to devices";

/// Name + the thread settings' fields. What is set here is what a new chat
/// in the folder starts with; chats already in it are not touched.
#[component]
fn FolderSettingsForm(env: FolderEnv, folder: FolderInfo) -> impl IntoView {
    let id = folder.id;
    let name = RwSignal::new(folder.name.clone());
    let seeded = thread_from_defaults(&folder.defaults);
    let model = RwSignal::new(seeded.model_alias.clone());
    let draft = SettingsDraft::new();
    draft.seed(&seeded);
    // The defaults as the form opened with them, through the same
    // pipeline a save runs: what a save compares against (review W6-10).
    let seeded_body = StoredValue::new(
        draft_patch(&draft)
            .map(|p| defaults_body(p, &seeded.model_alias))
            .unwrap_or(Value::Null),
    );
    let seeded_name = StoredValue::new(folder.name.clone());
    let errors = DraftErrors::of(draft);
    let ongoing = OngoingDraft::of(&folder);
    let has_current = folder.current_thread().is_some();
    let busy = RwSignal::new(false);
    let saving = Busy::new(busy);
    let toasts = env.toasts;
    let name_id = lmgw_ui_kit::widgets::field_ctx::unique_id("folder-name");
    let name_for = name_id.clone();
    // Review W6-11: the self-admin toolset gained in a folder's defaults
    // takes the folder out of a paired device's reach — any folder, not
    // only an ongoing one (review F-17) — said before Save, as the thread
    // drawer says it.
    let gains_self_admin = move || {
        draft
            .picked
            .with(|p| p.iter().any(|m| m.server_label.trim() == SELF_ADMIN_LABEL))
            && !seeded_body.with_value(attaches_self_admin)
    };
    let failed = move |line: String| env.settings_err.set(Some(line));
    let save = move |_| {
        let patch = match draft_patch(&draft) {
            Ok(p) => p,
            Err(e) => return failed(err_line(SAVING, e)),
        };
        let n = name.get_untracked().trim().to_string();
        if n.is_empty() {
            return failed("A folder needs a name".to_string());
        }
        if ongoing.on.get_untracked() && model.get_untracked().trim().is_empty() {
            return failed("An ongoing chat needs a model: pick one".to_string());
        }
        // Only what the form changed (reviews W5-17, W6-10).
        let mut body = json!({});
        if !seeded_name.with_value(|was| *was == n) {
            body["name"] = json!(n);
        }
        let now = defaults_body(patch, &model.get_untracked());
        let changes = seeded_body.with_value(|was| defaults_changes(was, &now));
        if !changes.is_empty() {
            body["defaults_patch"] = Value::Object(changes);
        }
        match ongoing.body() {
            Ok(m) => body.as_object_mut().expect("an object").extend(m),
            Err(e) => return failed(err_line(SAVING, e)),
        }
        busy.set(true);
        env.scope.spawn(async move {
            match env
                .http
                .post::<FolderPatched, _>(format!("/chat/api/folders/{id}"), &body)
                .await
            {
                Ok(v) => {
                    env.settings_open.set(false);
                    match v.applied {
                        Some(a) => toasts.ok_for(
                            SAVING,
                            format!(
                                "Folder settings saved, and applied to the current conversation ({})",
                                a.fields.join(", ")
                            ),
                        ),
                        None => toasts.ok_for(SAVING, "Folder settings saved"),
                    }
                    env.refresh.run(());
                }
                Err(e) => {
                    env.settings_err.try_set(Some(err_line(SAVING, e)));
                }
            }
            busy.try_set(false);
        });
    };
    // Review F-7: a folder a device's delete hid from devices, and the way
    // back, saying what devices will then see. Shown again, the notice goes
    // and the dialog stays open on its form (the name field takes the focus,
    // as it does at the open): what is typed in it is not saved yet.
    let hidden = RwSignal::new(folder.devices_hidden);
    let hidden_notice = folder.devices_hidden.then(|| {
        let total = folder.threads_active + folder.threads_archived;
        let fname = folder.name.clone();
        let show = move |()| {
            busy.set(true);
            env.scope.spawn(async move {
                let body = json!({ "devices_hidden": false });
                match env
                    .http
                    .post::<FolderPatched, _>(format!("/chat/api/folders/{id}"), &body)
                    .await
                {
                    Ok(_) => {
                        hidden.try_set(false);
                        toasts.ok_for(SHOWING, "The folder is shown to devices again");
                        env.refresh.run(());
                    }
                    Err(e) => {
                        env.settings_err.try_set(Some(err_line(SHOWING, e)));
                    }
                }
                busy.try_set(false);
            });
        };
        view! {
            <Show when=move || hidden.get()>
                <div class="notice warn folder-devices-hidden">
                    <p>
                        <b>"Hidden from devices (a device deleted it)."</b>
                        " A device deleted this folder while it held conversations that device could not see, \
                         so it stays here for them. Paired devices do not see the folder. A device \
                         allowed lmgw's admin tools still sees the conversations in it that use those tools, \
                         in no folder; admin conversations stay hidden from every device."
                    </p>
                    <p>
                        {format!(
                            "Shown to devices again, '{fname}' comes back to every paired device as a \
                             new folder, with the conversations in it each device may see ({total} in all \
                             here): never an admin conversation, and the conversations with the self-admin tools only \
                             for a device allowed lmgw's admin tools.",
                        )}
                    </p>
                    <ConfirmButton
                        label="Show to devices again"
                        confirm="Show it to devices?"
                        class="btn"
                        disabled=Signal::derive(move || busy.get())
                        on_confirm=Callback::new(show)
                    />
                </div>
            </Show>
        }
    });
    view! {
        <div class="chat-settings density-dense folder-settings">
            {hidden_notice}
            <div class="field" data-field="name">
                <label for=name_for>"Name"</label>
                // The form's first field, also below the hidden-from-devices
                // notice, whose button comes first.
                <input
                    id=name_id
                    class="input"
                    data-autofocus
                    prop:value=move || name.get()
                    on:input=move |ev| name.set(event_target_value(&ev))
                />
            </div>
            <OngoingFields draft=ongoing/>
            <p class="dim">
                {move || {
                    if ongoing.on.get() {
                        "New conversations in this folder start with these settings. The current conversation takes what you change here unless you untick it below; the folder's other conversations keep theirs."
                    } else {
                        "New conversations in this folder start with these settings. Conversations already in it keep theirs."
                    }
                }}
            </p>
            <div class="field">
                <label>
                    {move || {
                        if ongoing.on.get() {
                            "Model — required for an ongoing chat"
                        } else {
                            "Model"
                        }
                    }}
                </label>
                <ModelPicker
                    value=model
                    tasks=&["chat"]
                    recent_key="chat"
                    empty_label="the model picked when starting a conversation".to_string()
                />
            </div>
            <SettingsFields
                draft=draft
                errors=errors
                model=model
                media_query=format!("?folder={id}")
                prompt_label="System prompt — blank keeps the default prompt"
            />
            <Show when=gains_self_admin>
                <div class="notice warn">
                    "With the self-admin tools in its defaults, paired devices can no longer \
                     reach this folder: it leaves their lists, and new conversations here start with \
                     the self-admin tools. "
                    <Show when=move || ongoing.on.get()>
                        "A client asking for this chat's current conversation is told there \
                         is no such folder, and with the change applied to the current \
                         conversation, that conversation leaves their reach too. "
                    </Show>
                    "A device allowed lmgw's admin tools (Usage → Keys → Devices) keeps it."
                </div>
            </Show>
        </div>
        <ModalFooter>
            <ApplyToCurrent draft=ongoing has_current=has_current/>
            <button class="btn ghost" on:click=move |_| env.settings_open.set(false)>
                "Cancel"
            </button>
            <button
                class="btn primary"
                disabled=move || errors.any()
                aria-disabled=saving.aria_disabled()
                aria-busy=saving.aria_busy()
                on:click=saving.press(save)
            >
                "Save"
            </button>
        </ModalFooter>
    }
}

/// Keep the conversations (they lose their folder) or delete them with it:
/// one question, its safe answer first and focused.
#[component]
fn FolderDeleteForm(env: FolderEnv, folder: FolderInfo) -> impl IntoView {
    let id = folder.id;
    let total = usize::try_from(folder.threads_active + folder.threads_archived).unwrap_or(0);
    let held = lmgw_ui_kit::fmt::count_of(total, "conversations");
    let what = match (total, folder.threads_archived) {
        (0, _) => "It holds no conversations.".to_string(),
        (_, 0) => format!("It holds {held}."),
        (_, a) => format!("It holds {held} ({a} archived)."),
    };
    let busy = Busy::new(env.delete_busy);
    let press = move |threads: bool| {
        busy.press(move |ev: leptos::ev::MouseEvent| {
            // The second press of a double-click is not a decision.
            if ev.detail() <= 1 {
                env.delete(id, threads);
            }
        })
    };
    view! {
        <p class="confirm-q">
            "Delete '"
            <bdi>{folder.name.clone()}</bdi>
            "'? "
            {what}
        </p>
        <ModalFooter>
            <button
                type="button"
                class="btn"
                data-autofocus
                on:click=move |_| env.delete_open.set(false)
            >
                "Keep it"
            </button>
            {(total > 0)
                .then(|| {
                    view! {
                        <button
                            type="button"
                            class="btn"
                            title="The conversations stay, without a folder"
                            aria-disabled=busy.aria_disabled()
                            aria-busy=busy.aria_busy()
                            on:click=press(false)
                        >
                            "Delete folder, keep the conversations"
                        </button>
                    }
                })}
            <button
                type="button"
                class="btn danger"
                aria-disabled=busy.aria_disabled()
                aria-busy=busy.aria_busy()
                on:click=press(total > 0)
            >
                {if total == 0 {
                    "Delete folder".to_string()
                } else {
                    format!("Delete folder and its {held}")
                }}
            </button>
        </ModalFooter>
    }
}

/// "Move to…": No folder, or any folder.
#[component]
fn MovePicker(env: FolderEnv, thread: i64) -> impl IntoView {
    let here = env.current.with_untracked(|c| {
        c.as_ref()
            .filter(|t| t.id == thread)
            .and_then(|t| t.folder_id)
    });
    let choose = move |folder: Option<i64>| {
        env.move_open.set(false);
        env.move_thread(thread, folder);
    };
    let folders = env.folders.get_untracked();
    view! {
        <div class="move-list">
            <button class="btn ghost" on:click=move |_| choose(None)>
                "No folder"
            </button>
            {folders
                .into_iter()
                .map(|f| {
                    let id = f.id;
                    view! {
                        <button
                            class="btn ghost"
                            disabled=here == Some(id)
                            on:click=move |_| choose(Some(id))
                        >
                            {f.name}
                        </button>
                    }
                })
                .collect_view()}
            {env
                .folders
                .with_untracked(Vec::is_empty)
                .then(|| view! { <p class="dim">"No folders yet — make one with New folder."</p> })}
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::super::chat::group_threads;
    use super::*;

    /// Review W6-10: a save sends the defaults fields it changed, and the
    /// voice field by field — what it does not touch, another client may
    /// have changed meanwhile.
    #[test]
    fn a_save_names_only_the_defaults_it_changed() {
        let seeded = json!({
            "model_alias": "gemma", "system_prompt": null, "temperature": 0.3,
            "mcp_tools": null,
            "voice": {"tts_alias": "supertonic", "voice": "F2", "language": "de"}
        });
        let mut now = seeded.clone();
        assert!(
            defaults_changes(&seeded, &now).is_empty(),
            "nothing changed"
        );
        now["temperature"] = json!(0.5);
        now["mcp_tools"] = json!([{"server_label": "lmgw", "allowed_tools": null}]);
        now["voice"] = json!({"tts_alias": "supertonic", "voice": "M1"});
        let changes = defaults_changes(&seeded, &now);
        assert_eq!(
            Value::Object(changes),
            json!({
                "temperature": 0.5,
                "mcp_tools": [{"server_label": "lmgw", "allowed_tools": null}],
                "voice": {"voice": "M1", "language": null}
            })
        );
        assert!(attaches_self_admin(&now) && !attaches_self_admin(&seeded));
        // A voice set from none, or cleared whole.
        let none = json!({"voice": null});
        let some = json!({"voice": {"voice": "F2"}});
        assert_eq!(
            Value::Object(defaults_changes(&none, &some)),
            json!({"voice": {"voice": "F2"}})
        );
        assert_eq!(
            Value::Object(defaults_changes(&some, &none)),
            json!({"voice": null})
        );
    }

    /// `thread_items` with the clock left out: a row is the thread alone, and
    /// a date heading is the day it was last active.
    fn thread_items(
        threads: &[ChatThread],
        folders: &[FolderInfo],
        collapsed: &HashSet<i64>,
        query: &str,
        _today: &str,
        archived: bool,
    ) -> Vec<ListItem> {
        group_threads(
            threads,
            folders,
            collapsed,
            query,
            archived,
            &|t| ListItem::Row {
                thread: t.clone(),
                when: String::new(),
                when_title: String::new(),
                nested: false,
                folder: None,
            },
            &|t| t.updated_at[..10].to_string(),
        )
    }

    fn folder(id: i64, name: &str) -> FolderInfo {
        FolderInfo {
            id,
            name: name.into(),
            ..Default::default()
        }
    }

    fn thread(id: i64, title: &str, folder: Option<i64>, pinned: bool, at: &str) -> ChatThread {
        ChatThread {
            id,
            title: title.into(),
            model_alias: "m".into(),
            folder_id: folder,
            pinned,
            updated_at: format!("2026-09-{at} 10:00:00"),
            ..Default::default()
        }
    }

    fn ids(items: &[ListItem]) -> Vec<i64> {
        items
            .iter()
            .filter_map(|i| match i {
                ListItem::Row { thread, .. } => Some(thread.id),
                _ => None,
            })
            .collect()
    }

    fn heads(items: &[ListItem]) -> Vec<String> {
        items
            .iter()
            .filter_map(|i| match i {
                ListItem::Head(l, _) => Some(l.clone()),
                ListItem::Folder(f) => Some(format!("folder:{}", f.info.name)),
                _ => None,
            })
            .collect()
    }

    fn sample() -> Vec<ChatThread> {
        vec![
            thread(1, "loose pinned", None, true, "29"),
            thread(2, "in work, old", Some(10), false, "20"),
            thread(3, "in work, pinned", Some(10), true, "10"),
            thread(4, "in work, new", Some(10), false, "28"),
            thread(5, "loose", None, false, "27"),
            thread(6, "in home", Some(11), false, "26"),
        ]
    }

    #[test]
    fn a_thread_appears_exactly_once() {
        let folders = [folder(10, "Work"), folder(11, "Home"), folder(12, "Empty")];
        let items = thread_items(
            &sample(),
            &folders,
            &HashSet::new(),
            "",
            "2026-09-30",
            false,
        );
        let mut listed = ids(&items);
        listed.sort_unstable();
        assert_eq!(listed, [1, 2, 3, 4, 5, 6]);
        // Folders lead (empty ones too), then Pinned, then dates.
        assert_eq!(
            heads(&items)[..4],
            ["folder:Work", "folder:Home", "folder:Empty", "Pinned"]
        );
    }

    #[test]
    fn pinned_in_a_folder_stays_in_its_folder_on_top() {
        let folders = [folder(10, "Work")];
        let items = thread_items(
            &sample(),
            &folders,
            &HashSet::new(),
            "",
            "2026-09-30",
            false,
        );
        assert_eq!(ids(&items)[..3], [3, 4, 2], "pinned, then newest first");
        // The Pinned group holds only the unfiled pinned thread.
        let pinned_at = items
            .iter()
            .position(|i| matches!(i, ListItem::Head(l, _) if l == "Pinned"))
            .unwrap();
        assert!(matches!(&items[pinned_at + 1], ListItem::Row { thread, .. } if thread.id == 1));
        assert!(matches!(&items[pinned_at + 2], ListItem::Head(l, _) if l != "Pinned"));
        // Its pin mark survives in the folder.
        assert!(matches!(&items[1], ListItem::Row { thread, nested: true, .. } if thread.pinned));
    }

    #[test]
    fn a_collapsed_folder_hides_its_threads_but_keeps_its_count() {
        let folders = [folder(10, "Work")];
        let collapsed: HashSet<i64> = [10].into();
        let items = thread_items(&sample(), &folders, &collapsed, "", "2026-09-30", false);
        assert_eq!(ids(&items), [1, 5, 6]);
        assert!(matches!(&items[0], ListItem::Folder(f) if f.collapsed && f.shown == 3));
    }

    #[test]
    fn the_filter_matches_folder_names_and_opens_folders() {
        let folders = [folder(10, "Work"), folder(11, "Home")];
        let collapsed: HashSet<i64> = [10, 11].into();
        // A folder's name matches every thread in it, collapsed or not.
        let items = thread_items(&sample(), &folders, &collapsed, "work", "2026-09-30", false);
        assert_eq!(heads(&items)[0], "folder:Work");
        assert_eq!(ids(&items), [3, 4, 2]);
        assert!(!heads(&items).contains(&"folder:Home".to_string()));
        // A title inside one folder shows just that thread, inside it.
        let items = thread_items(
            &sample(),
            &folders,
            &collapsed,
            "in home",
            "2026-09-30",
            false,
        );
        assert_eq!(ids(&items), [6]);
        assert!(matches!(&items[0], ListItem::Folder(f) if f.info.name == "Home" && f.shown == 1));
        // An empty folder is found by its name.
        let empty = [folder(12, "Empty")];
        let items = thread_items(&[], &empty, &HashSet::new(), "emp", "2026-09-30", false);
        assert_eq!(heads(&items), ["folder:Empty"]);
    }

    #[test]
    fn the_archived_view_is_flat_and_names_the_folder() {
        let folders = [folder(10, "Work")];
        let mut ts = sample();
        for t in &mut ts {
            t.archived_at = Some("2026-09-29 09:00:00".into());
        }
        let items = thread_items(&ts, &folders, &HashSet::new(), "", "2026-09-30", true);
        assert_eq!(items.len(), 6, "no headings");
        let named: Vec<Option<String>> = items
            .iter()
            .map(|i| match i {
                ListItem::Row { folder, .. } => folder.clone(),
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(named[1].as_deref(), Some("Work"));
        assert_eq!(named[0], None);
    }

    #[test]
    fn a_thread_in_an_unknown_folder_is_listed_like_an_unfiled_one() {
        let items = thread_items(
            &[thread(1, "orphan", Some(99), false, "27")],
            &[],
            &HashSet::new(),
            "",
            "2026-09-30",
            false,
        );
        assert_eq!(ids(&items), [1]);
        assert!(matches!(&items[0], ListItem::Head(_, 1)));
    }

    #[test]
    fn defaults_seed_a_thread_and_a_blank_form_sends_nulls() {
        let t = thread_from_defaults(&json!({
            "model_alias": "m", "top_k": 40, "temperature": null, "stop": null,
            "mcp_tools": [{"server_label": "s", "allowed_tools": null}]
        }));
        assert_eq!(
            (t.model_alias.as_str(), t.top_k, t.temperature),
            ("m", Some(40), None)
        );
        assert_eq!(t.mcp_tools.len(), 1);
        let body = defaults_body(
            json!({"system_prompt": "", "mcp_tools": [], "top_k": 5}),
            "",
        );
        assert_eq!(body["system_prompt"], Value::Null);
        assert_eq!(body["mcp_tools"], Value::Null);
        assert_eq!(body["model_alias"], Value::Null);
        assert_eq!(body["top_k"], 5);
    }

    #[test]
    fn the_folder_json_reads_ongoing_and_marks_its_current_thread() {
        let f: FolderInfo = serde_json::from_value(json!({
            "id": 3, "name": "Assistant", "sort": 1, "defaults": {"model_alias": "m"},
            "threads_active": 2, "threads_archived": 0,
            "ongoing": {"idle_minutes": 30, "current_thread_id": 12},
            "archive_days": null, "purge_days": 365,
        }))
        .unwrap();
        assert_eq!(f.ongoing.as_ref().map(|o| o.idle_minutes), Some(30));
        assert_eq!((f.archive_days, f.purge_days), (None, Some(365)));
        let folders = [folder(1, "Plain"), f];
        assert!(is_current(&folders, 12));
        assert!(!is_current(&folders, 11));
    }
}
