//! Chat search (chat-complete §4), the sidebar half: after the filter box has
//! been idle for [`IDLE_MS`] with at least [`MIN_CHARS`] characters, a
//! **Messages** section under the thread list shows the server's hits with
//! snippets. A hit opens `?t=<id>&m=<message_id>`: the page scrolls that
//! message into view and flashes it ([`install_reveal`]).

use std::time::Duration;

use leptos::prelude::*;
use lmgw_api_types::chat_threads::{SearchHit, SearchPage};

use super::chat::Msg;
use super::chat_folders::FolderInfo;
use lmgw_ui_kit::fmt::count_of;
use lmgw_ui_kit::http::Error;
use lmgw_ui_kit::scope::{Latest, Scope};
use lmgw_ui_kit::widgets::{LoadError, Loading};

/// Idle time before the server is asked.
const IDLE_MS: u64 = 300;
/// The server refuses fewer characters (`SEARCH_MIN_CHARS`); asking would only
/// produce its 400.
const MIN_CHARS: usize = 2;
/// How long a revealed message stays flashed.
const FLASH_MS: u64 = 1500;
/// The server's match markers (private-use characters).
const OPEN: char = '\u{E000}';
const CLOSE: char = '\u{E001}';

/// Is `q` long enough to ask the server?
fn searchable(q: &str) -> bool {
    q.trim().chars().count() >= MIN_CHARS
}

fn search_url(q: &str, archived: bool, offset: i64) -> String {
    let q = js_sys::encode_uri_component(q.trim());
    let arch = if archived { "all" } else { "0" };
    format!("/chat/api/search?q={q}&archived={arch}&offset={offset}")
}

/// A snippet as HTML: the text escaped first, then the server's markers
/// turned into `<mark>` — so nothing in a message can inject markup.
pub(super) fn snippet_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            OPEN => out.push_str("<mark>"),
            CLOSE => out.push_str("</mark>"),
            c => out.push(c),
        }
    }
    out
}

/// "1 more match", "3 more matches": a conversation's hits beyond the ones
/// shown.
fn more_matches(extra: i64) -> String {
    count_of(usize::try_from(extra).unwrap_or(0), "matches").replacen(' ', " more ", 1)
}

fn who(h: &SearchHit) -> &'static str {
    match (h.kind.as_str(), h.role.as_deref()) {
        ("t", _) => "title",
        ("a", _) => "file",
        (_, Some("user")) => "you",
        (_, Some("assistant")) => "reply",
        _ => "message",
    }
}

/// What the list says of messages for the filter as it reads now:
/// `Some(Some(true))` with hits, `Some(Some(false))` with none (or a filter
/// too short to search), `Some(None)` for a search that failed (not
/// searched: the list's quiet line); `None` while the search for it has not
/// answered, so the list keeps what it said for the text before rather than
/// changing shape on every keystroke. `hits` is the answer: `None` none yet,
/// `Some(None)` a failure.
fn found_for(
    query: &str,
    answered: Option<&str>,
    hits: Option<Option<bool>>,
) -> Option<Option<bool>> {
    if !searchable(query) {
        return Some(Some(false));
    }
    if answered != Some(query.trim()) {
        return None;
    }
    hits
}

/// The **Messages** section. `on_pick(thread, message)` opens a hit;
/// `found` says whether messages match the filter as it reads now
/// ([`found_for`]), for the list above to word its own empty result by.
/// The search runs again when the list's count changes (`total`: a
/// conversation deleted or archived takes its hits along), and when lmgw
/// answers again after the host said it was not answering: a search that got
/// no answer then is the host's strip's to say, not the section's.
#[component]
pub(super) fn MessageHits(
    query: RwSignal<String>,
    folders: RwSignal<Vec<FolderInfo>>,
    on_pick: Callback<(i64, Option<i64>)>,
    found: RwSignal<Option<bool>>,
    #[prop(into)] total: Signal<usize>,
) -> impl IntoView {
    let http = lmgw_ui_kit::http::use_http();
    let scope = Scope::new();
    let latest = Latest::new();
    let idle = RwSignal::new(String::new());
    let include_archived = RwSignal::new(false);
    let resp = RwSignal::new(None::<Result<SearchPage, Error>>);
    let down = super::chat_sync::outage::HostDown::of_host();
    // A search that got no answer while the host says lmgw is not
    // answering: hidden, and asked again once it answers.
    let unsaid = RwSignal::new(false);
    // The filter text `resp` answers.
    let answered = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    Effect::new(move |_| {
        let hits = resp.with(|r| match r {
            Some(Ok(p)) => Some(Some(!p.threads.is_empty())),
            Some(Err(_)) => Some(None),
            None => None,
        });
        if let Some(now) = query.with(|q| answered.with(|a| found_for(q, a.as_deref(), hits))) {
            found.set(now);
        }
    });

    // The idle debounce: `idle` follows `query` a beat after it stops.
    let gen = StoredValue::new(0u64);
    Effect::new(move |_| {
        let q = query.get();
        gen.update_value(|g| *g += 1);
        let mine = gen.get_value();
        set_timeout(
            move || {
                if gen.try_get_value() == Some(mine) {
                    idle.set(q);
                }
            },
            Duration::from_millis(IDLE_MS),
        );
    });

    // One read per (idle text, archived) — a later one wins over an earlier
    // answer that lands late.
    // Retry's: the same search again.
    let again = RwSignal::new(0u64);
    let retry = Callback::new(move |()| again.update(|n| *n += 1));
    Effect::new(move |was: Option<bool>| {
        let now = down.get();
        if now {
            if resp.with_untracked(|r| matches!(r, Some(Err(Error::Transport(_))))) {
                unsaid.set(true);
            }
        } else if was == Some(true) && unsaid.get_untracked() {
            again.update(|n| *n += 1);
        }
        now
    });
    Effect::new(move |was: Option<usize>| {
        let n = total.get();
        if was.is_some_and(|w| w != n) {
            again.update(|a| *a += 1);
        }
        n
    });
    Effect::new(move |_| {
        let q = idle.get();
        let arch = include_archived.get();
        again.track();
        if !searchable(&q) {
            latest.next();
            busy.set(false);
            resp.set(None);
            answered.set(None);
            return;
        }
        let Some(ticket) = latest.next() else { return };
        busy.set(true);
        scope.spawn(async move {
            let r = http.get::<SearchPage>(search_url(&q, arch, 0)).await;
            if latest.is(ticket) {
                unsaid.set(
                    r.as_ref()
                        .is_err_and(|e| super::chat_sync::outage::said_by_host(e, down)),
                );
                answered.set(Some(q.trim().to_string()));
                resp.set(Some(r));
                busy.set(false);
            }
        });
    });

    let more = move || {
        let Some(Ok(cur)) = resp.get_untracked() else {
            return;
        };
        let Some(off) = cur.next_offset else { return };
        let q = idle.get_untracked();
        let arch = include_archived.get_untracked();
        let Some(ticket) = latest.next() else { return };
        busy.set(true);
        scope.spawn(async move {
            let r = http.get::<SearchPage>(search_url(&q, arch, off)).await;
            if !latest.is(ticket) {
                return;
            }
            busy.set(false);
            match r {
                Ok(next) => resp.update(|cur| {
                    if let Some(Ok(cur)) = cur {
                        cur.threads.extend(next.threads);
                        cur.total_threads = next.total_threads;
                        cur.next_offset = next.next_offset;
                    }
                }),
                Err(e) => {
                    unsaid.set(super::chat_sync::outage::said_by_host(&e, down));
                    resp.set(Some(Err(e)));
                }
            }
        });
    };

    let folder_name =
        move |id: i64| folders.with(|f| f.iter().find(|f| f.id == id).map(|f| f.name.clone()));

    view! {
        <Show when=move || searchable(&query.get())>
            <section class="msg-hits">
                <div class="thread-group">
                    "Messages"
                    <span class="count">
                        // "Messages in 4 conversations"; with none, the
                        // list's own line says so.
                        {move || match resp.get() {
                            Some(Ok(r)) if r.total_threads > 0 => format!(
                                "in {}",
                                count_of(usize::try_from(r.total_threads).unwrap_or(0), "conversations"),
                            ),
                            _ => String::new(),
                        }}
                    </span>
                </div>
                <label class="msg-hits-arch dim">
                    <input
                        type="checkbox"
                        prop:checked=move || include_archived.get()
                        on:change=move |ev| include_archived.set(event_target_checked(&ev))
                    />
                    " include archived"
                </label>
                {move || match resp.get() {
                    None if busy.get() => {
                        view! { <Loading what="the search" retry=retry/> }.into_any()
                    }
                    Some(Err(_)) if unsaid.get() => ().into_any(),
                    Some(Err(e)) => {
                        view! {
                            <LoadError
                                what="the search"
                                error=Signal::stored(Some(e.to_string()))
                                retry=retry
                            />
                        }
                            .into_any()
                    }
                    Some(Ok(r)) if r.threads.is_empty() => {
                        view! { <div class="empty">"No messages match."</div> }.into_any()
                    }
                    Some(Ok(r)) => {
                        let next = r.next_offset.is_some();
                        let total = r.total_threads;
                        let shown = r.threads.len();
                        view! {
                            <div class="msg-hit-list">
                                {r
                                    .threads
                                    .into_iter()
                                    .map(|t| {
                                        let tid = t.thread_id;
                                        let extra = t.match_count - t.hits.len() as i64;
                                        let folder = t.folder_id.and_then(folder_name);
                                        view! {
                                            <div class="msg-hit-thread">
                                                <button
                                                    type="button"
                                                    class="msg-hit-title"
                                                    on:click=move |_| on_pick.run((tid, None))
                                                >
                                                    {t.title.clone()}
                                                </button>
                                                <div class="msg-hit-meta dim">
                                                    {folder}
                                                    {t
                                                        .archived
                                                        .then(|| {
                                                            view! { <span class="badge">"archived"</span> }
                                                        })}
                                                </div>
                                                {t
                                                    .hits
                                                    .into_iter()
                                                    .map(|h| {
                                                        let mid = h.message_id;
                                                        view! {
                                                            <button
                                                                type="button"
                                                                class="msg-hit"
                                                                on:click=move |_| on_pick.run((tid, mid))
                                                            >
                                                                <span class="msg-hit-who dim">{who(&h)}</span>
                                                                <span
                                                                    class="msg-hit-text"
                                                                    inner_html=snippet_html(&h.snippet)
                                                                ></span>
                                                            </button>
                                                        }
                                                    })
                                                    .collect_view()}
                                                {(extra > 0)
                                                    .then(|| {
                                                        view! {
                                                            <div class="msg-hit-more dim">
                                                                {more_matches(extra)}
                                                            </div>
                                                        }
                                                    })}
                                            </div>
                                        }
                                    })
                                    .collect_view()}
                                {next
                                    .then(|| {
                                        view! {
                                            <button
                                                type="button"
                                                class="btn ghost sm"
                                                disabled=move || busy.get()
                                                on:click=move |_| more()
                                            >
                                                {format!("Show more ({shown} of {})", count_of(usize::try_from(total).unwrap_or(0), "conversations"))}
                                            </button>
                                        }
                                    })}
                            </div>
                        }
                            .into_any()
                    }
                    None => ().into_any(),
                }}
            </section>
        </Show>
    }
}

/// Scroll message `mid` to the middle of the transcript and flash it. `false`
/// when it is not in the DOM (yet).
fn reveal(mid: i64) -> bool {
    let Some(el) = document()
        .query_selector(&format!("[data-mid=\"{mid}\"]"))
        .ok()
        .flatten()
    else {
        return false;
    };
    // Taken to the hit: what grows afterwards leaves the reader there.
    super::chat::unpin();
    let opts = web_sys::ScrollIntoViewOptions::new();
    opts.set_block(web_sys::ScrollLogicalPosition::Center);
    el.scroll_into_view_with_scroll_into_view_options(&opts);
    let _ = el.class_list().add_1("msg-flash");
    set_timeout(
        move || {
            let _ = el.class_list().remove_1("msg-flash");
        },
        Duration::from_millis(FLASH_MS),
    );
    true
}

/// Reveal the message named in `focus` once the transcript holds it, then
/// clear `focus`. A message the thread no longer has is dropped, not waited
/// for. `loaded` says whether the transcript is the target thread's.
pub(super) fn install_reveal(focus: RwSignal<Option<i64>>, msgs: RwSignal<Vec<Msg>>) {
    Effect::new(move |_| {
        let Some(mid) = focus.get() else { return };
        let has = msgs.with(|v| v.iter().any(|m| m.db_id.get_untracked() == Some(mid)));
        if !has {
            return;
        }
        request_animation_frame(move || {
            // Once the For has rendered the rows; a second frame covers the
            // first paint of a freshly opened thread.
            request_animation_frame(move || {
                reveal(mid);
                focus.set(None);
            });
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snippets_are_escaped_before_the_markers_become_marks() {
        let s = format!("a <b>{OPEN}x&y{CLOSE}</b> \"q\"…");
        assert_eq!(
            snippet_html(&s),
            "a &lt;b&gt;<mark>x&amp;y</mark>&lt;/b&gt; &quot;q&quot;…"
        );
        // A literal "<mark>" in a message stays text.
        assert_eq!(snippet_html("<mark>"), "&lt;mark&gt;");
    }

    #[test]
    fn the_list_knows_whether_messages_match_the_filter_on_screen() {
        assert_eq!(
            found_for("a", None, None),
            Some(Some(false)),
            "too short to search"
        );
        assert_eq!(found_for("ordinary", None, None), None, "not answered yet");
        assert_eq!(
            found_for("ordinary", Some("ordin"), Some(Some(true))),
            None,
            "an older answer"
        );
        assert_eq!(
            found_for(" ordinary ", Some("ordinary"), Some(Some(true))),
            Some(Some(true))
        );
        assert_eq!(
            found_for("ordinary", Some("ordinary"), Some(Some(false))),
            Some(Some(false))
        );
        assert_eq!(
            found_for("ordinary", Some("ordinary"), Some(None)),
            Some(None),
            "a failed search searched nothing"
        );
    }

    #[test]
    fn the_counts_agree_with_their_nouns() {
        assert_eq!(more_matches(1), "1 more match");
        assert_eq!(more_matches(3), "3 more matches");
        assert_eq!(count_of(1, "conversations"), "1 conversation");
    }

    #[test]
    fn a_search_needs_two_characters() {
        assert!(!searchable(""));
        assert!(!searchable(" a "));
        assert!(searchable("ab"));
        assert!(!searchable("ü "), "one char plus space is still one char");
    }
}
