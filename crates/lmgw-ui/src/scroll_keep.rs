//! Pages keep where they were scrolled, for as long as the app is loaded
//! (nothing is stored; a reload starts every page at its top).
//!
//! Each scroller's position is kept under its route as the user scrolls,
//! at most once a frame: a list (`.mlist`) under the page's first path
//! segment, the address's query (its search and filters, which make the
//! list what it is) and its name (`/models` + "Models", so every selection
//! of a page shares its list's position), a detail's scroller
//! (`.mdetail-scroll`, `.detail-scroll`) and a page body without a split
//! (`.page-body`) under the whole path.
//!
//! They are put back on every move that returns to a page: Back and Forward
//! (the mouse's side buttons too), and any link to another page (the
//! sidebar, its rail's flyouts, a page's own link). A place with no kept
//! position starts its detail or body at the top. A plain link within a
//! page (another record or tab) starts the detail at the top; a list or
//! body that link mounts anew (a narrow window's back button) gets its
//! position back.
//!
//! A position is put back as soon as the pane's own content is drawn: on
//! the first frame in which nothing under the content changed since the
//! frame before and every scroller on screen is tall enough to hold its
//! position, whatever reads are still out (a slow secondary read, Settings'
//! machine check, does not hold it). The restore then stays open until the
//! page has drawn what its reads answered: the first such quiet frame with
//! no request sent since the move still out ([`reads`]) once one of those
//! reads answered (or at once where nothing was asked); on each quiet frame
//! until then a position that a late block moved is put back, so it does
//! not creep down. A scroller that never grows tall enough gets the nearest
//! position once the reads settle. Until the restore ends no position of
//! that move is written, and the user's own scroll, key or press ends it
//! (theirs wins). While that move's list position is put back, the list
//! pane does not scroll to its selection ([`list_held`]). The keyboard focus
//! is never moved.

pub(crate) mod reads;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use leptos::prelude::*;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

use crate::dom_watch::{observe, Observer, Watch};

/// What scrolls on a page, and how its position is keyed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    List,
    Detail,
    Content,
}

const KINDS: [(Kind, &str); 3] = [
    (Kind::List, ".mlist"),
    (Kind::Detail, ".mdetail-scroll, .detail-scroll"),
    (Kind::Content, ".page-body"),
];

/// How a route change came about.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Move {
    /// Back or Forward.
    History,
    /// A link to another page.
    Page,
    /// A link within the page (another record, another tab).
    InPage,
}

/// What one scroller does on a route change.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Plan {
    /// Leave it where it is.
    Leave,
    /// Start it at its top.
    Top,
    /// Put this kept position back once the page is drawn; `fresh_only`
    /// when only a scroller mounted anew takes it (one the move kept is
    /// already there).
    Back { want: i32, fresh_only: bool },
}

/// The plan for one kind of scroller, from how the route changed and what
/// is kept for it.
fn plan(mv: Move, kind: Kind, kept: Option<i32>) -> Plan {
    match (mv, kind, kept) {
        (Move::History | Move::Page, _, Some(want)) => Plan::Back {
            want,
            fresh_only: false,
        },
        // A list keeps no "top" of its own: a list never scrolled on this
        // query starts where the list pane puts it (its selection).
        (Move::History | Move::Page, Kind::List, None) => Plan::Leave,
        (Move::History | Move::Page, _, None) => Plan::Top,
        // Another record: its detail from the top.
        (Move::InPage, Kind::Detail, _) => Plan::Top,
        (Move::InPage, _, Some(want)) => Plan::Back {
            want,
            fresh_only: true,
        },
        (Move::InPage, _, None) => Plan::Leave,
    }
}

thread_local! {
    /// The kept positions, by [`key`].
    static KEPT: RefCell<HashMap<String, i32>> = RefCell::new(HashMap::new());
    /// A Back or Forward, until its route change is seen.
    static HISTORY: Cell<bool> = const { Cell::new(false) };
    /// Scrollers that moved since the last frame's write.
    static MOVED: RefCell<Vec<web_sys::Element>> = const { RefCell::new(Vec::new()) };
    static FRAME_ASKED: Cell<bool> = const { Cell::new(false) };
    /// The scroller of each kind whose position was written last: a list or
    /// body that is not it was mounted anew.
    static LAST: RefCell<[Option<web_sys::Element>; 3]> = const { RefCell::new([None, None, None]) };
    /// This move puts a list position back: the list pane leaves its
    /// selection's scroll alone until the next route change.
    static LIST_HELD: Cell<bool> = const { Cell::new(false) };
    static RESTORE: RefCell<Option<Restore>> = const { RefCell::new(None) };
    /// Something under the content changed since the last frame's look.
    static CHANGED: Cell<bool> = const { Cell::new(false) };
    /// The first request the current move's page may have sent: the number
    /// the next one had at the last press, key or Back, which is what moves
    /// the app.
    static MOVE_FROM: Cell<u64> = const { Cell::new(0) };
}

/// A restore that waits for its page to be drawn.
struct Restore {
    /// The kinds still to be put back; their scroll events are not written.
    left: Rc<RefCell<Vec<(Kind, Plan)>>>,
    _watch: Option<Observer>,
}

/// Whether a restore that waits may put its positions back this frame and
/// end: nothing under the content changed since the last frame and no
/// request is in flight, and either a read answered since the move or every
/// scroller on screen (one at least) can hold its position already (a page
/// drawn from what it holds, whose reads may not have started).
fn settled(changed: bool, in_flight: bool, answered_since: bool, all_fit: bool) -> bool {
    !changed && !in_flight && (answered_since || all_fit)
}

/// Whether a restore still waiting for reads puts its positions back this
/// frame without ending: the pane's own content is drawn (nothing changed
/// since the last frame, and every scroller on screen can hold its
/// position), whatever reads are out.
fn drawn(changed: bool, all_fit: bool) -> bool {
    !changed && all_fit
}

fn slot(kind: Kind) -> usize {
    match kind {
        Kind::List => 0,
        Kind::Detail => 1,
        Kind::Content => 2,
    }
}

/// Whether the list pane must leave its scroll to the selection out: the
/// current move puts the list's position back.
pub fn list_held() -> bool {
    LIST_HELD.with(Cell::get)
}

fn normal(path: &str) -> &str {
    match path.trim_end_matches('/') {
        "" => "/",
        p => p,
    }
}

/// A path's page: its first segment.
fn page_of(path: &str) -> &str {
    normal(path)
        .trim_start_matches('/')
        .split('/')
        .next()
        .unwrap_or("")
}

/// The key a scroller's position is kept under on `path` with the query
/// `search` (without its `?`); `name` is a list's own name.
fn key(kind: Kind, name: &str, path: &str, search: &str) -> String {
    let path = normal(path);
    match kind {
        Kind::List => format!("list /{} ?{search} {name}", page_of(path)),
        Kind::Detail => format!("detail {path}"),
        Kind::Content => format!("content {path}"),
    }
}

fn key_of(kind: Kind, el: &web_sys::Element, path: &str, search: &str) -> String {
    let name = match kind {
        Kind::List => el.get_attribute("aria-label").unwrap_or_default(),
        _ => String::new(),
    };
    key(kind, &name, path, search)
}

fn kind_of(el: &web_sys::Element) -> Option<Kind> {
    KINDS
        .iter()
        .find(|(_, sel)| el.matches(sel).unwrap_or(false))
        .map(|(k, _)| *k)
}

/// The scroller of `kind` on screen: a narrow window keeps the pane it
/// does not show in the page without a box.
fn find(kind: Kind) -> Option<web_sys::Element> {
    let sel = KINDS
        .iter()
        .find(|(k, _)| *k == kind)
        .map_or("", |(_, s)| *s);
    let all = document()
        .query_selector_all(&format!("main.content :is({sel})"))
        .ok()?;
    (0..all.length())
        .filter_map(|i| all.item(i))
        .filter_map(|n| n.dyn_into::<web_sys::Element>().ok())
        .find(|el| el.client_height() > 0)
}

/// Hear Back and Forward before the router does: its `popstate` listener
/// runs the route change at once, and the change must find the move
/// marked. Once, in `App`, before the router is built.
pub fn listen_history() {
    let on_pop = Closure::<dyn FnMut()>::new(|| {
        MOVE_FROM.with(|m| m.set(reads::next()));
        HISTORY.with(|h| h.set(true));
        // A Back within one path (a hash) makes no route change: nothing
        // stays marked for a later link.
        request_animation_frame(|| HISTORY.with(|h| h.set(false)));
    });
    let _ = window().add_event_listener_with_callback("popstate", on_pop.as_ref().unchecked_ref());
    // The app lives as long as the page.
    on_pop.forget();
}

/// Install the keeper. Once, in the shell, inside the router (after
/// [`listen_history`]).
pub fn install() {
    let location = leptos_router::hooks::use_location();
    let (pathname, search) = (location.pathname, location.search);

    // Writes: every scroller's `scroll` (which does not bubble: caught on
    // its way down), noted, and written once a frame; not a scroller whose
    // position is being put back.
    let on_scroll = Closure::<dyn FnMut(web_sys::Event)>::new(move |ev: web_sys::Event| {
        let Some(el) = ev
            .target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
        else {
            return;
        };
        if kind_of(&el).is_none() {
            return;
        }
        MOVED.with(|m| {
            let mut m = m.borrow_mut();
            if !m.iter().any(|x| x == &el) {
                m.push(el);
            }
        });
        if !FRAME_ASKED.with(|f| f.replace(true)) {
            request_animation_frame(move || {
                FRAME_ASKED.with(|f| f.set(false));
                let (Some(path), Some(search)) =
                    (pathname.try_get_untracked(), search.try_get_untracked())
                else {
                    return;
                };
                let moved = MOVED.with(|m| std::mem::take(&mut *m.borrow_mut()));
                let pending = pending_kinds();
                for el in moved.iter().filter(|el| el.is_connected()) {
                    let Some(kind) = kind_of(el) else { continue };
                    if pending.contains(&kind) {
                        continue;
                    }
                    KEPT.with(|k| {
                        k.borrow_mut()
                            .insert(key_of(kind, el, &path, &search), el.scroll_top())
                    });
                    LAST.with(|l| l.borrow_mut()[slot(kind)] = Some(el.clone()));
                }
            });
        }
    });
    let opts = web_sys::AddEventListenerOptions::new();
    opts.set_capture(true);
    opts.set_passive(true);
    let _ = document().add_event_listener_with_callback_and_add_event_listener_options(
        "scroll",
        on_scroll.as_ref().unchecked_ref(),
        &opts,
    );
    // The user's own move ends a wait: what they do wins over a position
    // still to be put back.
    // It is also what starts a move: the requests sent before it are the
    // page's that is left.
    let on_input = Closure::<dyn FnMut()>::new(|| {
        MOVE_FROM.with(|m| m.set(reads::next()));
        if RESTORE.with(|r| r.borrow_mut().take()).is_some() {
            LIST_HELD.with(|h| h.set(false));
        }
    });
    for ev in ["wheel", "keydown", "pointerdown", "touchstart"] {
        let _ = document().add_event_listener_with_callback_and_add_event_listener_options(
            ev,
            on_input.as_ref().unchecked_ref(),
            &opts,
        );
    }
    // The shell lives as long as the page.
    on_scroll.forget();
    on_input.forget();

    Effect::new(move |prev: Option<String>| {
        let path = pathname.get();
        if let Some(prev) = prev {
            RESTORE.with(|r| r.borrow_mut().take());
            LIST_HELD.with(|h| h.set(false));
            let mv = if HISTORY.with(|h| h.replace(false)) {
                Move::History
            } else if page_of(&prev) != page_of(&path) {
                Move::Page
            } else {
                Move::InPage
            };
            restore(mv, &path, &search.get_untracked());
        }
        path
    });
}

/// The kinds a running restore still has to put back.
fn pending_kinds() -> Vec<Kind> {
    RESTORE.with(|r| {
        r.borrow()
            .as_ref()
            .map(|r| r.left.borrow().iter().map(|(k, _)| *k).collect())
            .unwrap_or_default()
    })
}

/// The position kept for `kind` on this route: a list's under any of the
/// page's lists on this query (the one shown is read when it is put back).
fn kept_for(kind: Kind, path: &str, search: &str) -> Option<i32> {
    KEPT.with(|k| {
        let k = k.borrow();
        match kind {
            Kind::List => {
                let name = find(Kind::List)
                    .and_then(|l| l.get_attribute("aria-label"))
                    .unwrap_or_default();
                k.get(&key(kind, &name, path, search)).copied().or_else(|| {
                    // Not drawn yet: any list of the page on this query.
                    let prefix = key(kind, "", path, search);
                    k.iter()
                        .find(|(key, _)| key.starts_with(&prefix))
                        .map(|(_, v)| *v)
                })
            }
            _ => k.get(&key(kind, "", path, search)).copied(),
        }
    })
}

/// Put the positions kept for `path` back as the move has it.
fn restore(mv: Move, path: &str, search: &str) {
    let plans: Vec<(Kind, Plan)> = KINDS
        .iter()
        .map(|(kind, _)| (*kind, plan(mv, *kind, kept_for(*kind, path, search))))
        .collect();
    // To the top at once: a scroller the view reuses would keep the last
    // record's position, a new one is there already.
    let tops: Vec<Kind> = plans
        .iter()
        .filter(|(_, p)| *p == Plan::Top)
        .map(|(k, _)| *k)
        .collect();
    if !tops.is_empty() {
        request_animation_frame(move || {
            for kind in &tops {
                if let Some(el) = find(*kind) {
                    if el.scroll_top() > 0 {
                        el.set_scroll_top(0);
                    }
                }
            }
        });
    }
    let left: Vec<(Kind, Plan)> = plans
        .into_iter()
        .filter(|(_, p)| matches!(p, Plan::Back { .. }))
        .collect();
    if left.is_empty() {
        return;
    }
    // The list pane's scroll to its selection stays out when this move
    // puts the list back: always on Back or a return, and on a link within
    // the page only when the list was mounted anew.
    if let Some((_, Plan::Back { fresh_only, .. })) = left.iter().find(|(k, _)| *k == Kind::List) {
        if !fresh_only || is_fresh(Kind::List) {
            LIST_HELD.with(|h| h.set(true));
        }
    }
    let left = Rc::new(RefCell::new(left));
    let since = MOVE_FROM.with(Cell::get);
    CHANGED.with(|c| c.set(true));
    let watch = document()
        .query_selector("main.content")
        .ok()
        .flatten()
        .map(|content| observe(&content, Watch::Subtree, || CHANGED.with(|c| c.set(true))));
    RESTORE.with(|r| {
        *r.borrow_mut() = Some(Restore {
            left: left.clone(),
            _watch: watch,
        })
    });
    frame(left, since, Rc::new((path.to_string(), search.to_string())));
}

/// A scroller that is not the one of its kind written last: mounted anew.
fn is_fresh(kind: Kind) -> bool {
    let now = find(kind);
    LAST.with(|l| now.is_some() && l.borrow()[slot(kind)] != now)
}

/// One frame of a restore's wait: once the page is drawn, put the positions
/// back; otherwise look again next frame. A restore that was ended (a new
/// route, the user's own move) stops here.
fn frame(left: Rc<RefCell<Vec<(Kind, Plan)>>>, since: u64, at: Rc<(String, String)>) {
    request_animation_frame(move || {
        let current = RESTORE.with(|r| {
            r.borrow()
                .as_ref()
                .is_some_and(|r| Rc::ptr_eq(&r.left, &left))
        });
        if !current {
            return;
        }
        let changed = CHANGED.with(|c| c.replace(false));
        // The scrollers to set: one a link within the page did not mount
        // anew keeps where it is.
        let todo: Vec<(Kind, i32)> = left
            .borrow()
            .iter()
            .filter_map(|(kind, p)| match *p {
                Plan::Back { want, fresh_only } if !fresh_only || is_fresh(*kind) => {
                    Some((*kind, want))
                }
                _ => None,
            })
            .filter_map(|(kind, want)| match kind {
                // The list shown now is the one whose position counts (a
                // page has several lists under its first segment); not
                // drawn yet, the page's.
                Kind::List => match find(kind) {
                    Some(el) => {
                        let key = key_of(kind, &el, &at.0, &at.1);
                        KEPT.with(|k| k.borrow().get(&key).copied())
                            .map(|w| (kind, w))
                    }
                    None => Some((kind, want)),
                },
                _ => Some((kind, want)),
            })
            .collect();
        // The scrollers on screen (a narrow window shows the list or the
        // detail) all hold their positions already.
        let shown: Vec<(web_sys::Element, i32)> = todo
            .iter()
            .filter_map(|(kind, want)| find(*kind).map(|el| (el, *want)))
            .collect();
        let all_fit = !shown.is_empty()
            && shown
                .iter()
                .all(|(el, want)| el.scroll_height() - el.client_height() >= *want);
        // `done`: the restore ends, and these are the scrollers written last
        // (until then a fresh one stays fresh for the next look).
        let put = |todo: &[(Kind, i32)], done: bool| {
            for (kind, want) in todo {
                if let Some(el) = find(*kind) {
                    let room = (el.scroll_height() - el.client_height()).max(0);
                    let to = (*want).min(room);
                    if el.scroll_top() != to {
                        el.set_scroll_top(to);
                    }
                    if done {
                        LAST.with(|l| l.borrow_mut()[slot(*kind)] = Some(el));
                    }
                }
            }
        };
        if !settled(
            changed,
            reads::in_flight_from(since),
            reads::answered_from(since),
            all_fit,
        ) {
            // Drawn already while a read is still out: in place now, and
            // put back again if a late block moves it.
            if drawn(changed, all_fit) {
                put(&todo, false);
            }
            frame(left, since, at);
            return;
        }
        put(&todo, true);
        left.borrow_mut().clear();
        RESTORE.with(|r| r.borrow_mut().take());
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn back_and_a_return_put_back_what_is_kept() {
        for mv in [Move::History, Move::Page] {
            for kind in [Kind::List, Kind::Detail, Kind::Content] {
                assert_eq!(
                    plan(mv, kind, Some(40)),
                    Plan::Back {
                        want: 40,
                        fresh_only: false
                    }
                );
            }
        }
    }

    #[test]
    fn back_to_a_place_never_scrolled_starts_at_its_top() {
        for mv in [Move::History, Move::Page] {
            assert_eq!(plan(mv, Kind::Detail, None), Plan::Top);
            assert_eq!(plan(mv, Kind::Content, None), Plan::Top);
            assert_eq!(plan(mv, Kind::List, None), Plan::Leave);
        }
    }

    #[test]
    fn a_link_within_the_page_starts_the_detail_at_its_top() {
        assert_eq!(plan(Move::InPage, Kind::Detail, Some(40)), Plan::Top);
        assert_eq!(plan(Move::InPage, Kind::Detail, None), Plan::Top);
        assert_eq!(
            plan(Move::InPage, Kind::List, Some(40)),
            Plan::Back {
                want: 40,
                fresh_only: true
            }
        );
        assert_eq!(plan(Move::InPage, Kind::Content, None), Plan::Leave);
    }

    #[test]
    fn a_position_waits_for_the_page_to_be_drawn() {
        // Something changed this frame, or a read is still out: wait.
        assert!(!settled(true, false, true, true));
        assert!(!settled(false, true, true, true));
        // Quiet after a read answered: put back, the nearest if need be.
        assert!(settled(false, false, true, false));
        // Quiet with no read answered yet: only where every scroller holds
        // its position already (its reads may start after a timer).
        assert!(settled(false, false, false, true));
        assert!(!settled(false, false, false, false));
    }

    #[test]
    fn a_drawn_pane_gets_its_position_while_a_read_is_still_out() {
        // A slow read out, the pane drawn tall enough and quiet: put back
        // now, the restore still open.
        assert!(!settled(false, true, true, true));
        assert!(drawn(false, true));
        // Still drawing, or too short yet: wait.
        assert!(!drawn(true, true));
        assert!(!drawn(false, false));
    }

    #[test]
    fn a_list_is_kept_under_its_query() {
        let a = key(Kind::List, "Requests", "/traffic/12", "alias_q=anthropic");
        let b = key(Kind::List, "Requests", "/traffic", "");
        assert_ne!(a, b);
        assert_eq!(
            a,
            key(Kind::List, "Requests", "/traffic", "alias_q=anthropic")
        );
        assert_eq!(
            key(Kind::Detail, "", "/models/local/11/", ""),
            "detail /models/local/11"
        );
        assert_eq!(page_of("/"), "");
        assert_eq!(page_of("/models/local/11"), "models");
    }
}
