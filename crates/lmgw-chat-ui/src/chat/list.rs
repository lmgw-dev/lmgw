//! The thread list: dated groups, the filter, folders and pins, and the
//! list's view.

mod after_delete;
mod hold;
mod roving;
mod row;

use super::*;
use lmgw_ui_kit::widgets::{err_line, fig_or_dash, ConfirmDelete, Ico, Icon, LoadError, Loading};
use roving::{Roving, RowKey};
use row::{RowData, RowEnv, ThreadRow};

// ---------------------------------------------------------------------------
// Thread list
// ---------------------------------------------------------------------------

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// Days since 1970-01-01 of a `YYYY-MM-DD` day (proleptic Gregorian — Howard
/// Hinnant's `days_from_civil`), so "yesterday" and "this week" are a
/// subtraction rather than a date library.
fn day_number(day: &str) -> Option<i64> {
    let y: i64 = day.get(0..4)?.parse().ok()?;
    let m: i64 = day.get(5..7)?.parse().ok()?;
    let d: i64 = day.get(8..10)?.parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let y = if m <= 2 { y - 1 } else { y };
    let era = (if y >= 0 { y } else { y - 399 }) / 400;
    let yoe = y - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

/// The heading a thread files under: its local day against today's.
fn day_group(day: &str, today: &str) -> String {
    let (Some(d), Some(t)) = (day_number(day), day_number(today)) else {
        return "Undated".to_string();
    };
    match t - d {
        // A clock a little ahead of the server's is still today.
        n if n <= 0 => "Today".to_string(),
        1 => "Yesterday".to_string(),
        n if n < 7 => "Previous 7 days".to_string(),
        _ => {
            let m: usize = day[5..7].parse().unwrap_or(1);
            format!("{} {}", MONTHS[(m - 1).min(11)], &day[0..4])
        }
    }
}

/// Today in the reader's own time, `YYYY-MM-DD`.
pub(crate) fn today_local() -> String {
    let d = js_sys::Date::new_0();
    format!(
        "{:04}-{:02}-{:02}",
        d.get_full_year(),
        d.get_month() + 1,
        d.get_date()
    )
}

/// A stored `YYYY-MM-DD HH:MM:SS` (SQLite `datetime('now')`, UTC) as seconds
/// since the epoch — the same parsing [`lmgw_ui_kit::fmt::log_time`] does, needed
/// here as a number rather than a rendered string so [`lmgw_ui_kit::fmt::rel_time_at`]
/// can turn a future `purge_at` into "in 12d".
pub(crate) fn parse_utc_ts(ts: &str) -> Option<f64> {
    let zoned = ts.ends_with('Z') || ts.get(10..).is_some_and(|t| t.contains('+'));
    let iso = if zoned {
        ts.replacen(' ', "T", 1)
    } else {
        format!("{}Z", ts.get(0..19).unwrap_or(ts).replacen(' ', "T", 1))
    };
    let d = js_sys::Date::new(&JsValue::from_str(&iso));
    let t = d.get_time();
    (!t.is_nan()).then_some(t / 1000.0)
}

/// What an archived row says about its fate: "deleted in 12d" from
/// `purge_at`, verbatim when it will not parse rather than nothing. A
/// `purge_at` already in the past means the hourly sweep just has not run
/// yet (review nit: this used to read the confusing "deleted 2h ago" for a
/// thread that has not actually been deleted).
pub(crate) fn purge_text(purge_at: &str) -> String {
    let Some(epoch) = parse_utc_ts(purge_at) else {
        return format!("deleted {purge_at}");
    };
    let now = js_sys::Date::now() / 1000.0;
    if epoch <= now {
        return "deleted at the next sweep".to_string();
    }
    format!("deleted {}", lmgw_ui_kit::fmt::rel_time_at(epoch, now))
}

/// One line of the thread list: a date heading with its count, or a thread.
#[derive(Clone, PartialEq)]
// Short-lived render rows; boxing `Row` would ripple through every match arm for no gain.
#[allow(clippy::large_enum_variant)]
pub(crate) enum ListItem {
    Head(String, usize),
    /// A folder's header (chat-complete §5); its threads follow as nested rows.
    Folder(FolderRow),
    Row {
        thread: ChatThread,
        /// Listed under its folder's header, so indented.
        nested: bool,
        /// The folder's name, shown in the flat archived view.
        folder: Option<String>,
        /// "14:32" under Today and Yesterday, "Thu 24 Sep" further back.
        when: String,
        /// The local date and time, and what was stored (UTC).
        when_title: String,
    },
}

impl ListItem {
    /// This row, listed under its folder.
    pub(crate) fn nested(mut self) -> Self {
        if let ListItem::Row { nested, .. } = &mut self {
            *nested = true;
        }
        self
    }

    /// This row, naming its folder.
    fn in_folder(mut self, name: Option<&str>) -> Self {
        if let ListItem::Row { folder, .. } = &mut self {
            *folder = name.map(str::to_string);
        }
        self
    }

    /// What makes it a different row: a conversation's title, model, date
    /// and pin are read into its row as they change (`row`), a head's count
    /// and a folder's name, count and fold into the head, so a row with its
    /// menu open or a rename under way stays the same element.
    fn key(&self) -> String {
        match self {
            ListItem::Head(label, _) => format!("h:{label}"),
            ListItem::Folder(f) => f.key(),
            ListItem::Row {
                thread: t, nested, ..
            } => {
                format!("t:{}:{}:{}", t.id, nested, t.archived_at.is_some())
            }
        }
    }

    /// Its place in the list's Tab order, for a conversation or a folder.
    fn row_key(&self) -> Option<RowKey> {
        match self {
            ListItem::Head(..) => None,
            ListItem::Folder(f) => Some(RowKey::Folder(f.info.id)),
            ListItem::Row { thread, .. } => Some(RowKey::Thread(thread.id)),
        }
    }

    fn row_data(&self) -> Option<RowData> {
        match self {
            ListItem::Row {
                thread,
                folder,
                when,
                when_title,
                ..
            } => Some(RowData {
                thread: thread.clone(),
                when: when.clone(),
                when_title: when_title.clone(),
                folder: folder.clone(),
            }),
            _ => None,
        }
    }
}

/// Every word of `query` in the title or the model — shared by the pinned,
/// dated and archived buckets below.
pub(crate) fn matches_query(t: &ChatThread, words: &[String]) -> bool {
    matches_query_in(t, None, words)
}

/// [`matches_query`], with the name of the thread's folder counting as part
/// of its text: filtering by a folder's name finds what is inside it.
pub(crate) fn matches_query_in(t: &ChatThread, folder: Option<&str>, words: &[String]) -> bool {
    let hay = format!(
        "{} {} {}",
        t.title,
        t.model_alias,
        folder.unwrap_or_default()
    )
    .to_lowercase();
    words.iter().all(|w| hay.contains(w.as_str()))
}

/// A thread as a row: "14:32" under Today and Yesterday, "Thu 24 Sep"
/// further back — its last-active time either way, pinned or not.
pub(crate) fn thread_row(t: &ChatThread, today: &str) -> ListItem {
    let lt = lmgw_ui_kit::fmt::log_time(&t.updated_at);
    let group = day_group(&lt.day, today);
    let recent = group == "Today" || group == "Yesterday";
    ListItem::Row {
        when: if recent {
            lt.time.get(0..5).unwrap_or(&lt.time).to_string()
        } else {
            lt.day_label.clone()
        },
        when_title: format!("{} {} · {}", lt.day, lt.time, lt.utc),
        thread: t.clone(),
        nested: false,
        folder: None,
    }
}

/// The threads that match `query` (every word, over title, model and folder
/// name).
///
/// The active view: the Folders block first (each folder with its threads,
/// collapsed ones as a header only — [`chat_folders::folder_block`]); then a
/// "Pinned" group of the pinned threads *without* a folder (pinning never
/// touches `updated_at`, so pinned rows keep the server's own order rather
/// than being re-bucketed by day); then the rest under date headings, newest
/// first, as the server lists them. A thread is listed exactly once: one in a
/// folder is not repeated under Pinned or a date.
///
/// The archived view (`archived`) is flat — no date headings, no folder
/// blocks, each row naming its folder. Archived rows are ordered by
/// `archived_at`, which does not correlate with `updated_at` (the day a row's
/// last message landed), so bucketing them by day would scatter the same day
/// across the list instead of grouping it.
pub(crate) fn thread_items(
    threads: &[ChatThread],
    folders: &[FolderInfo],
    collapsed: &std::collections::HashSet<i64>,
    query: &str,
    today: &str,
    archived: bool,
) -> Vec<ListItem> {
    group_threads(
        threads,
        folders,
        collapsed,
        query,
        archived,
        &|t| thread_row(t, today),
        &|t| day_group(&lmgw_ui_kit::fmt::log_time(&t.updated_at).day, today),
    )
}

/// [`thread_items`] with the two things that read the clock — a thread's row
/// and its date heading — passed in, so the grouping itself is plain logic.
pub(crate) fn group_threads(
    threads: &[ChatThread],
    folders: &[FolderInfo],
    collapsed: &std::collections::HashSet<i64>,
    query: &str,
    archived: bool,
    row: &dyn Fn(&ChatThread) -> ListItem,
    date_group: &dyn Fn(&ChatThread) -> String,
) -> Vec<ListItem> {
    let words = lmgw_ui_kit::widgets::filter_words(query);
    let mut out: Vec<ListItem> = Vec::new();
    let name_of = |t: &ChatThread| chat_folders::folder_name(t, folders);

    if archived {
        out.extend(
            threads
                .iter()
                .filter(|t| matches_query_in(t, name_of(t), &words))
                .map(|t| row(t).in_folder(name_of(t))),
        );
        return out;
    }

    out.extend(chat_folders::folder_block(
        threads, folders, collapsed, &words, row,
    ));
    // What the folder block did not list.
    let unfiled = |t: &&ChatThread| name_of(t).is_none();

    let pinned: Vec<&ChatThread> = threads
        .iter()
        .filter(|t| t.pinned && matches_query(t, &words))
        .filter(unfiled)
        .collect();
    if !pinned.is_empty() {
        out.push(ListItem::Head("Pinned".to_string(), pinned.len()));
        out.extend(pinned.into_iter().map(row));
    }

    let mut head_at: Option<usize> = None;
    for t in threads.iter().filter(|t| !t.pinned).filter(unfiled) {
        if !matches_query(t, &words) {
            continue;
        }
        let group = date_group(t);
        let open_new = match head_at.and_then(|i| out.get(i)) {
            Some(ListItem::Head(label, _)) => *label != group,
            _ => true,
        };
        if open_new {
            head_at = Some(out.len());
            out.push(ListItem::Head(group, 0));
        }
        if let Some(ListItem::Head(_, n)) = head_at.and_then(|i| out.get_mut(i)) {
            *n += 1;
        }
        out.push(row(t));
    }
    out
}

/// The conversations, filterable, under date headings, each with when it was
/// last active and the model it talks to.
#[component]
pub(crate) fn ThreadList(
    items: Memo<Vec<ListItem>>,
    /// The list's read: loading, failed (with why), or in.
    #[prop(into)]
    state: Signal<Option<Result<(), String>>>,
    retry: Callback<()>,
    #[prop(into)] total: Signal<usize>,
    query: RwSignal<String>,
    current: Memo<Option<i64>>,
    on_open: Callback<i64>,
    /// Deletes: the conversation, the one to open after it when it was
    /// the open one (`None`: none opens, the page says none is open), and
    /// the callback the answer comes back through.
    on_delete: super::DeleteThread,
    on_pin: Callback<(i64, bool)>,
    on_archive: Callback<(i64, bool)>,
    renaming: RwSignal<Option<i64>>,
    on_rename: Callback<(i64, String)>,
    view_archived: RwSignal<bool>,
    /// How many conversations each view holds: (active, archived).
    #[prop(into)]
    view_counts: Signal<(usize, usize)>,
    folders: FolderEnv,
    on_pick: Callback<(i64, Option<i64>)>,
) -> impl IntoView {
    let saver = crate::chat_bytes::Saver::new();
    let toasts = use_toasts();
    let filtering = move || !query.with(|q| q.trim().is_empty());
    // Whether messages match the filter (the Messages section's search):
    // with hits, or while it has not answered, a filter no title matches is
    // a quiet line over them, not the list's "none match".
    let messages_found = RwSignal::new(None::<bool>);
    // The counts are figures once a read of the list answered, "—" before:
    // a zero before the read would say there are none.
    let counted = RwSignal::new(matches!(state.get_untracked(), Some(Ok(()))));
    Effect::new(move |_| {
        if matches!(state.get(), Some(Ok(()))) {
            counted.set(true);
        }
    });
    let count = move |n: usize| fig_or_dash(counted.get().then_some(n));
    // The read's failure as the list shows it: not while the host says lmgw
    // is not answering (its strip says it once), and one raised then stays
    // hidden after the strip goes, until the next read of the list answers
    // (the resync read follows the reconnect).
    let down = crate::chat_sync::outage::HostDown::of_host();
    let shown_err = RwSignal::new(None::<String>);
    Effect::new(move |_| {
        let e = state.with(|s| s.clone().and_then(Result::err));
        shown_err.set(e.filter(|_| !down.now()));
    });
    Effect::new(move |_| {
        if down.get() {
            shown_err.set(None);
        }
    });
    let q_box: NodeRef<leptos::html::Input> = NodeRef::new();
    use_slash_focus(q_box);
    let clear = move || {
        query.set(String::new());
        lmgw_ui_kit::widgets::focus_later(q_box);
    };
    // The rows in the order on screen: the list's, held while a rename box
    // or a row's menu is open (`hold`).
    let menu_open = RwSignal::new(false);
    let holding =
        Memo::new(move |_| renaming.get().is_some() || folders.renaming_any() || menu_open.get());
    let display = Memo::new(move |before: Option<&Vec<ListItem>>| {
        let now = items.get();
        match before {
            Some(before) if holding.get() => {
                let before: Vec<String> = before.iter().map(ListItem::key).collect();
                let keyed: Vec<(String, ListItem)> =
                    now.into_iter().map(|i| (i.key(), i)).collect();
                hold::held(&before, &keyed)
            }
            _ => now,
        }
    });
    // The rows' Tab stop, and what each row shows by its key.
    let order =
        Memo::new(move |_| display.with(|v| v.iter().filter_map(ListItem::row_key).collect()));
    let roving = Roving::new(order, current);
    let shown = Memo::new(move |_| {
        items.with(|v| {
            v.iter()
                .filter_map(|i| i.row_data().map(|d| (i.key(), d)))
                .collect::<std::collections::HashMap<_, _>>()
        })
    });
    // A date heading's count and a folder's head, by key, as they change.
    let heads = Memo::new(move |_| {
        items.with(|v| {
            v.iter()
                .filter_map(|i| match i {
                    ListItem::Head(_, n) => Some((i.key(), Ok(*n))),
                    ListItem::Folder(f) => Some((i.key(), Err(f.clone()))),
                    ListItem::Row { .. } => None,
                })
                .collect::<std::collections::HashMap<String, Result<usize, FolderRow>>>()
        })
    });
    let list_el: NodeRef<leptos::html::Div> = NodeRef::new();
    roving::menus_out_of_tab(list_el, order);
    roving::keep_focus(list_el, order, roving);
    let unread = crate::chat_live::unread::use_unread();
    // A delete: asked once, the dialog busy until the answer, then the
    // conversation that takes its place (`after_delete`) takes the focus.
    let asking = RwSignal::new(false);
    let del_of = RwSignal::new(None::<(i64, String, Option<String>)>);
    let del_busy = RwSignal::new(false);
    let del_err = RwSignal::new(None::<String>);
    let delete_now = move |id: i64, after: Callback<Result<(), lmgw_ui_kit::http::Error>>| {
        let taker = display.with_untracked(|v| after_delete::after_delete(v, id));
        // With no conversation to take its place, the row beside it (a
        // folder's head).
        let next = taker
            .map(RowKey::Thread)
            .or_else(|| order.with_untracked(|o| roving::neighbour(o, RowKey::Thread(id))));
        let opens = current.get_untracked() == Some(id);
        // The conversation the page opens in place of the open one deleted
        // (`None`: none, the page says none is open): the shown row that
        // takes the focus, beside it in the list.
        let opens_next = opens.then_some(taker).flatten();
        on_delete.run((
            id,
            opens_next,
            Callback::new(move |r: Result<(), lmgw_ui_kit::http::Error>| {
                if r.is_ok() {
                    if let Some(u) = unread {
                        u.forget(id);
                    }
                    // That conversation, else the row beside it; with
                    // none left (a filter showed only it), the search. A
                    // narrow window's list drawer closes as the page opens
                    // another conversation in place of the deleted open
                    // one: that one's composer takes the keyboard.
                    let drawer = opens_next.is_some()
                        && matches!(
                            document().query_selector(".chat-shell > .dock.left.peek .thread-list"),
                            Ok(Some(_))
                        );
                    match next {
                        _ if drawer => super::open::composer_on_open(),
                        Some(n) => roving.focus_later(n),
                        None => search_after_delete(q_box),
                    }
                }
                after.run(r);
            }),
        ));
    };
    let ask_delete = Callback::new(move |id: i64| {
        let title = items.with_untracked(|v| {
            v.iter().find_map(|i| match i {
                ListItem::Row { thread, .. } if thread.id == id => Some(thread.title.clone()),
                _ => None,
            })
        });
        let ongoing = folders
            .folders
            .with_untracked(|f| crate::chat_folders::current_of(f, id));
        del_of.set(Some((id, title.unwrap_or_default(), ongoing)));
        asking.set(true);
    });
    let confirm_delete = Callback::new(move |()| {
        let Some((id, ..)) = del_of.get_untracked() else {
            return;
        };
        if del_busy.get_untracked() {
            return;
        }
        del_busy.set(true);
        delete_now(
            id,
            Callback::new(move |r: Result<(), lmgw_ui_kit::http::Error>| {
                del_busy.try_set(false);
                match r {
                    Ok(()) => {
                        asking.try_set(false);
                    }
                    Err(e) => {
                        del_err.try_set(Some(err_line("Deleting the conversation", e)));
                    }
                }
            }),
        );
    });
    // A temporary conversation's ✕: gone without a question.
    let discard = Callback::new(move |id: i64| {
        delete_now(
            id,
            Callback::new(move |r: Result<(), lmgw_ui_kit::http::Error>| {
                if let Err(e) = r {
                    toasts.err_for("Discarding the temporary conversation", e);
                }
            }),
        )
    });
    let row_env = RowEnv {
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
        rename_draft: crate::chat_rename::RenameDraft::new(),
    };
    view! {
        // A column: the search and the view sticky at the top, the rows the
        // one scroller under them (chat.css), so the date headings stick
        // under the search.
        <div class="thread-pane density-dense">
            // The search and which conversations show, sticky over the
            // rows; New conversation and the other ways to start are in the
            // panel's head (`list_head`).
            <div class="thread-tools">
                <label class="thread-search">
                    <Icon ico=Ico::Search/>
                    <input
                        class="thread-q"
                        type="search"
                        node_ref=q_box
                        data-slash
                        placeholder="Search conversations"
                        title="Filter by title or model · / focuses, Esc clears"
                        aria-label="Filter conversations by title or model"
                        autocomplete="off"
                        spellcheck="false"
                        prop:value=move || query.get()
                        on:input=move |ev| query.set(event_target_value(&ev))
                        on:keydown=move |ev| {
                            if ev.key() == "Escape" && filtering() {
                                ev.stop_propagation();
                                query.set(String::new());
                            }
                        }
                    />
                    <Show when=filtering>
                        <button
                            type="button"
                            class="thread-q-clear"
                            title="Clear the filter"
                            aria-label="Clear the filter"
                            on:click=move |_| clear()
                        >
                            <Icon ico=Ico::Close/>
                        </button>
                    </Show>
                </label>
                <div class="seg thread-view" role="group" aria-label="Which conversations show">
                    <button
                        type="button"
                        class="seg-btn"
                        class:active=move || !view_archived.get()
                        aria-pressed=move || (!view_archived.get()).to_string()
                        title="The conversations in use"
                        on:click=move |_| view_archived.set(false)
                    >
                        "Active"
                        <span class="count">{move || count(view_counts.get().0)}</span>
                    </button>
                    <button
                        type="button"
                        class="seg-btn thread-view-archived"
                        class:active=move || view_archived.get()
                        aria-pressed=move || view_archived.get().to_string()
                        title="Conversations the auto-archive sweep (or a manual Archive) filed away"
                        on:click=move |_| view_archived.set(true)
                    >
                        "Archived"
                        <span class="count">{move || count(view_counts.get().1)}</span>
                    </button>
                </div>
            </div>
            <div
                class="thread-list"
                node_ref=list_el
                on:keydown=move |ev| {
                    if !roving::on_list_key(&ev) {
                        super::list_keys::on_key(&ev);
                    }
                }
                on:focusin=move |ev| roving::on_list_focusin(&ev, roving)
                on:focusout=move |ev| roving::on_list_focusout(&ev, list_el, roving)
                on:toggle:capture=move |_| {
                    menu_open
                        .set(
                            list_el
                                .get_untracked()
                                .and_then(|l| l.query_selector(".thread-row-menu :popover-open").ok().flatten())
                                .is_some(),
                        )
                }
            >
                <Show when=move || filtering() && items.with(Vec::is_empty)>
                    {move || {
                        if messages_found.get() == Some(false) {
                            view! {
                                <div class="empty">
                                    {move || format!("None of {} conversations match.", total.get())}
                                    " "
                                    <button class="link-btn" on:click=move |_| clear()>
                                        "Clear"
                                    </button>
                                </div>
                            }
                                .into_any()
                        } else {
                            view! { <div class="thread-note">"No titles match"</div> }.into_any()
                        }
                    }}
                </Show>
                <Show when=move || state.with(Option::is_none)>
                    <Loading what="the conversation list" retry=retry/>
                </Show>
                <LoadError
                    what="the conversation list"
                    error=shown_err
                    retry=retry
                    class="thread-load-error"
                />
                <Show when=move || {
                    !filtering() && total.get() == 0 && matches!(state.get(), Some(Ok(())))
                }>
                    <div class="empty">"No conversations yet."</div>
                </Show>
                <For each=move || display.get() key=ListItem::key let:item>
                    {let key = item.key();
                    match item {
                        ListItem::Head(label, n) => {
                            let n = Memo::new(move |prev: Option<&usize>| {
                                heads
                                    .with(|m| match m.get(&key) {
                                        Some(Ok(n)) => Some(*n),
                                        _ => None,
                                    })
                                    .or(prev.copied())
                                    .unwrap_or(n)
                            });
                            view! {
                                <div class="thread-group">
                                    {label}
                                    <span class="count">{move || n.get()}</span>
                                </div>
                            }
                                .into_any()
                        }
                        ListItem::Folder(row) => {
                            let fid = row.info.id;
                            let row = Memo::new(move |prev: Option<&FolderRow>| {
                                heads
                                    .with(|m| match m.get(&key) {
                                        Some(Err(f)) => Some(f.clone()),
                                        _ => None,
                                    })
                                    .or_else(|| prev.cloned())
                                    .unwrap_or_else(|| row.clone())
                            });
                            view! {
                                <FolderHeader
                                    row=row
                                    env=folders
                                    tabindex=Signal::derive(move || {
                                        roving.tabindex(RowKey::Folder(fid))
                                    })
                                />
                            }
                                .into_any()
                        }
                        ListItem::Row { .. } => {
                            let first = item.row_data().unwrap_or_default();
                            let (id, temp) = (first.thread.id, first.thread.temporary);
                            let nested = matches!(item, ListItem::Row { nested: true, .. });
                            let data = Memo::new(move |prev: Option<&RowData>| {
                                shown
                                    .with(|m| m.get(&key).cloned())
                                    .or_else(|| prev.cloned())
                                    .unwrap_or_else(|| first.clone())
                            });
                            view! { <ThreadRow id=id nested=nested temp=temp data=data env=row_env/> }
                                .into_any()
                        }
                    }}
                </For>
                <NoFolderZone env=folders/>
                <MessageHits
                    query=query
                    folders=folders.folders
                    on_pick=on_pick
                    found=messages_found
                    total=total
                />
            </div>
            <ConfirmDelete
                open=asking
                kind="conversation"
                name=Signal::derive(move || {
                    del_of.with(|d| d.as_ref().map(|d| d.1.clone()).unwrap_or_default())
                })
                consequence=Signal::derive(move || {
                    let ongoing = del_of.with(|d| d.as_ref().and_then(|d| d.2.clone()));
                    match ongoing {
                        Some(f) => {
                            format!(
                                "Its messages and attachments go with it. It is the current conversation of the ongoing chat '{f}': the next client to continue that chat starts a new current conversation."
                            )
                        }
                        None => "Its messages and attachments go with it.".to_string(),
                    }
                })
                busy=del_busy
                error=del_err
                on_confirm=confirm_delete
            />
        </div>
    }
}

/// The search box takes the focus after a delete left the list empty. In
/// the first frame after the answer, once the dialog has closed and given
/// the focus back to its opener (the row's menu, which goes with the row):
/// before the dialog's hand-on of that opener, a frame after the row went,
/// can take it to what follows the list (the message hits' "include
/// archived"), and taking it from the opener ends that hand-on. Again a frame
/// later should it have been lost meanwhile (the list drawn anew around it).
fn search_after_delete(q_box: NodeRef<leptos::html::Input>) {
    let focus = move || {
        if let Some(el) = q_box.try_get_untracked().flatten() {
            lmgw_ui_kit::widgets::focus_el(&el);
        }
    };
    request_animation_frame(move || {
        focus();
        request_animation_frame(move || {
            if lmgw_ui_kit::widgets::focus_lost() {
                focus();
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn day_numbers_count_days_across_months_and_leap_years() {
        assert_eq!(day_number("1970-01-01"), Some(0));
        assert_eq!(day_number("2026-09-24"), Some(20_720));
        assert_eq!(
            day_number("2024-03-01").unwrap() - day_number("2024-02-28").unwrap(),
            2
        );
        assert_eq!(day_number("2026-13-01"), None);
        assert_eq!(day_number("garbage"), None);
    }

    #[test]
    fn threads_file_under_today_yesterday_the_week_then_their_month() {
        let today = "2026-09-24";
        assert_eq!(day_group("2026-09-24", today), "Today");
        assert_eq!(day_group("2026-09-25", today), "Today");
        assert_eq!(day_group("2026-09-23", today), "Yesterday");
        assert_eq!(day_group("2026-09-18", today), "Previous 7 days");
        assert_eq!(day_group("2026-09-17", today), "September 2026");
        assert_eq!(day_group("2026-08-31", today), "August 2026");
        assert_eq!(day_group("2025-12-31", "2026-01-02"), "Previous 7 days");
        assert_eq!(day_group("", today), "Undated");
    }
}
