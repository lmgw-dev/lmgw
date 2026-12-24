//! The layout the Audio, Image, Decision and Voices labs share (UX plan
//! Phase 5 task 3, restyled in the modern design's WP5).
//!
//! The header bar: the lab's name with its model as the picker under it
//! (libadwaita's subtitle with a dropdown), the lab's own controls after
//! them (a task menu, a model's facts), its actions at the end as flat icon
//! buttons and pills (the model's state, the presets menu, Reload). Under
//! it the form column beside the run history, with the lab's reference
//! panel folded to a rail on the right below a 1600px pane. The form
//! column is a preferences pane: boxed groups of rows on the page's tone,
//! the prompt a rounded field. It scrolls on its own and ends in a pinned
//! action bar: the run button and the line that says what it will call, or
//! why it cannot yet — so the button is on screen at any window height, and
//! a request override that does not parse says so there rather than inside
//! a folded preview. The results column, in the view's tone, is every run
//! of the session, newest first, as cards, under a head with the count and
//! a Clear; the run in flight leads it. Below a 760px body the two columns
//! become one, switched by a "Form | Results (N)" toggle.
//!
//! A lab on the lab store (labs-store design §2.1) passes `kept`: its results
//! are the kept history, the head says so with the runs and the size, Clear
//! deletes the lab's history on the server, and the empty text says runs are
//! kept until deleted. Its filter and Export menu come in as `results_tools`.

use leptos::html;
use leptos::prelude::*;
use lmgw_api_types::lab_store::LabUsage;

use super::lab_history::{clear_consequence, kept_note, kept_title};
use crate::widgets::{
    err_line, fig_or_dash, popover, ConfirmDelete, HeadBar, Ico, Icon, Popover, Side, SplitPane,
    StatusPage,
};

/// The main pane's floor beside the reference panel: a 1600px pane less the
/// panel's 360px ceiling. Below it the panel folds to its rail.
const SIDE_FOLDS_BELOW: u32 = 1240;

/// Whether the form can be sent, and if not, why — the action bar's line.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Check {
    /// Sendable; the line says what will be called.
    Ready(String),
    /// Something is still to be filled in or picked.
    Needs(String),
    /// Something that is filled in does not parse.
    Invalid(String),
}

/// Does a click on Stop stop? Not the second click of a double-click: Stop
/// takes the run button's place under the pointer, so a double-clicked run
/// button would stop its own run before it started. A click's `detail` is
/// its count in a quick series (0 from the keyboard), so no timing of our
/// own is needed.
pub(super) fn stop_counts(detail: i32) -> bool {
    detail < 2
}

/// A line a lab's own check writes lower case as a toast says it: a
/// sentence, its first letter upper case (the shared form checks write
/// sentences already: "Seed: 'x' is not a number").
pub(super) fn sentence(line: &str) -> String {
    let mut c = line.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// The audio.cpp families' display names ("ACE-Step" for `ace_step`), from
/// the gateway's cached spec catalog, read once (the read never goes to the
/// network). A family the catalog does not name has none: a lab shows no
/// family pill for it rather than the family's key.
pub(super) fn audio_family_names() -> RwSignal<std::collections::HashMap<String, String>> {
    let names = RwSignal::new(std::collections::HashMap::new());
    crate::scope::Scope::new().spawn(async move {
        if let Ok(c) = crate::api::get::<lmgw_api_types::AudioCatalog>("/api/audio/catalog").await {
            names.set(
                c.families
                    .into_iter()
                    .filter(|f| !f.display_name.trim().is_empty())
                    .map(|f| (f.family, f.display_name))
                    .collect(),
            );
        }
    });
    names
}

/// Run `read` each time lmgw answers again after an outage (never on the
/// first open): a lab's own reads that failed meanwhile come back by
/// themselves.
pub(super) fn on_reconnect(read: impl Fn() + 'static) {
    let reconnect = crate::live::use_reconnect();
    Effect::new(move |prev: Option<u64>| {
        let n = reconnect.get();
        if prev.is_some() {
            read();
        }
        n
    });
}

/// A dialog that asks before something of a lab is deleted, and where that
/// delete stands: what [`ConfirmDelete`] takes, kept by whoever deletes.
#[derive(Clone, Copy)]
pub(super) struct Asking {
    pub open: RwSignal<bool>,
    pub busy: RwSignal<bool>,
    pub error: RwSignal<Option<String>>,
}

impl Asking {
    pub fn new() -> Self {
        Self {
            open: RwSignal::new(false),
            busy: RwSignal::new(false),
            error: RwSignal::new(None),
        }
    }

    /// The delete starts: `false` while one is already out (a second press).
    pub fn start(self) -> bool {
        if self.busy.try_get_untracked().unwrap_or(true) {
            return false;
        }
        self.busy.set(true);
        self.error.set(None);
        true
    }

    /// Its answer: the dialog closes, or says why it did not go through
    /// ("Clearing the history failed: …").
    pub fn done(self, action: &str, res: Result<(), String>) {
        self.busy.try_set(false);
        match res {
            Ok(()) => {
                self.open.try_set(false);
            }
            Err(e) => {
                self.error.try_set(Some(err_line(action, e)));
            }
        }
    }
}

/// Which column a one-column (narrow) lab shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LabView {
    Form,
    Results,
}

/// One choice in the task menu.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct TaskOpt {
    pub id: String,
    pub label: String,
    /// The mono tag after the label: a task id, a route.
    pub tag: String,
    /// The selected model's own task (a green dot).
    pub native: bool,
    /// Why it cannot be picked. It stays listed, greyed, with the reason —
    /// hiding it would leave the question unanswered.
    pub off: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct TaskGroup {
    /// An eyebrow above the group; empty for none.
    pub label: &'static str,
    pub opts: Vec<TaskOpt>,
}

#[derive(Clone, Debug, PartialEq)]
enum MenuLine {
    Head(&'static str),
    Opt(TaskOpt),
}

/// A Select-shaped button over a grouped list of tasks, some of them greyed
/// with the reason they are not served.
#[component]
pub(super) fn TaskMenu(
    #[prop(into)] value: Signal<String>,
    #[prop(into)] groups: Signal<Vec<TaskGroup>>,
    on_pick: Callback<String>,
) -> impl IntoView {
    let open = RwSignal::new(false);
    let btn: NodeRef<html::Button> = NodeRef::new();
    let list: NodeRef<html::Div> = NodeRef::new();
    let active = RwSignal::new(None::<usize>);
    let was_open = StoredValue::new(false);
    let lines = Memo::new(move |_| {
        groups
            .get()
            .into_iter()
            .flat_map(|g| {
                let head = (!g.label.is_empty()).then_some(MenuLine::Head(g.label));
                head.into_iter()
                    .chain(g.opts.into_iter().map(MenuLine::Opt))
            })
            .collect::<Vec<_>>()
    });
    let pickable = move |i: usize| {
        lines.with_untracked(|v| matches!(v.get(i), Some(MenuLine::Opt(o)) if o.off.is_none()))
    };
    Effect::new(move |_| {
        if open.get() {
            let cur = value.get_untracked();
            active.set(lines.with_untracked(|v| {
                v.iter()
                    .position(|l| matches!(l, MenuLine::Opt(o) if o.id == cur))
            }));
        }
    });
    let step = move |from: Option<usize>, down: bool| {
        let n = lines.with_untracked(Vec::len);
        let mut i = from;
        for _ in 0..n {
            let next = match (i, down) {
                (None, true) => 0,
                (None, false) => n - 1,
                (Some(k), true) => (k + 1) % n,
                (Some(k), false) => (k + n - 1) % n,
            };
            if pickable(next) {
                return Some(next);
            }
            i = Some(next);
        }
        None
    };
    let focus_btn = move || {
        if let Some(b) = btn.get_untracked() {
            let _ = b.focus();
        }
    };
    let choose = move |i: usize| {
        let Some(MenuLine::Opt(o)) = lines.with_untracked(|v| v.get(i).cloned()) else {
            return;
        };
        if o.off.is_some() {
            return;
        }
        open.set(false);
        focus_btn();
        on_pick.run(o.id);
    };
    let set_active = move |i: Option<usize>| {
        active.set(i);
        if let (Some(i), Some(l)) = (i, list.get_untracked()) {
            popover::reveal_child(&l, i);
        }
    };
    let on_key = move |ev: web_sys::KeyboardEvent| {
        let cur = active.get_untracked();
        match ev.key().as_str() {
            "ArrowDown" => set_active(step(cur, true)),
            "ArrowUp" => set_active(step(cur, false)),
            "Home" => set_active(step(None, true)),
            "End" => set_active(step(None, false)),
            "Enter" | " " => {
                if let Some(i) = cur {
                    choose(i);
                }
            }
            "Escape" => {
                ev.stop_propagation();
                open.set(false);
                focus_btn();
            }
            "Tab" => {
                open.set(false);
                focus_btn();
                return;
            }
            _ => return,
        }
        ev.prevent_default();
    };
    let chosen = move || {
        let v = value.get();
        lines.with(|l| {
            l.iter().find_map(|x| match x {
                MenuLine::Opt(o) if o.id == v => Some(o.clone()),
                _ => None,
            })
        })
    };

    view! {
        <div class="select task-menu">
            <button
                type="button"
                class="input select-btn task-btn"
                node_ref=btn
                aria-haspopup="listbox"
                aria-expanded=move || open.get().to_string()
                on:pointerdown=move |_| was_open.set_value(open.get_untracked())
                on:click=move |_| {
                    let reopen = !was_open.get_value();
                    was_open.set_value(false);
                    open.set(reopen && !open.get_untracked());
                }
                on:keydown=move |ev| {
                    if !open.get_untracked() && matches!(ev.key().as_str(), "ArrowDown" | "ArrowUp") {
                        ev.prevent_default();
                        open.set(true);
                    }
                }
            >
                {move || match chosen() {
                    Some(o) => {
                        view! {
                            <span class="task-val">
                                <i class="task-dot" class:native=o.native></i>
                                {o.label}
                                <i class="tid">{o.tag}</i>
                            </span>
                        }
                            .into_any()
                    }
                    None => view! { <span class="task-val dim">{value.get()}</span> }.into_any(),
                }}
                <span class="select-arrow">"▾"</span>
            </button>
            <Popover open=open anchor=btn class="menu-pop task-pop">
                <div
                    class="pop-list menu-list task-list"
                    role="listbox"
                    tabindex="-1"
                    node_ref=list
                    data-autofocus
                    on:keydown=on_key
                >
                    {move || {
                        lines
                            .get()
                            .into_iter()
                            .enumerate()
                            .map(|(i, line)| match line {
                                MenuLine::Head(label) => {
                                    view! { <div class="task-head">{label}</div> }.into_any()
                                }
                                MenuLine::Opt(o) => {
                                    let off = o.off.is_some();
                                    let sel = move || value.get() == o.id;
                                    view! {
                                        <div
                                            class="menu-item task-opt"
                                            class:active=move || active.get() == Some(i)
                                            class:disabled=off
                                            role="option"
                                            aria-selected=move || sel().to_string()
                                            aria-disabled=off.then_some("true")
                                            on:pointermove=move |_| {
                                                if !off && active.get_untracked() != Some(i) {
                                                    active.set(Some(i));
                                                }
                                            }
                                            on:click=move |_| choose(i)
                                        >
                                            <span class="task-line">
                                                <i class="task-dot" class:native=o.native></i>
                                                <span class="task-label">{o.label.clone()}</span>
                                                <i class="tid">{o.tag.clone()}</i>
                                                {o
                                                    .native
                                                    .then(|| {
                                                        view! { <span class="task-note">"this model's task"</span> }
                                                    })}
                                            </span>
                                            {o
                                                .off
                                                .clone()
                                                .map(|why| view! { <span class="task-why">{why}</span> })}
                                        </div>
                                    }
                                        .into_any()
                                }
                            })
                            .collect_view()
                    }}
                </div>
            </Popover>
        </div>
    }
}

/// The header bar's Facts button: in a pane too narrow for a lab's pills
/// (its model's facts, its state) beside the title and the controls, the
/// pills fold (`.lab-fold`, the Decision lab's `.dl-facts-inline`; each
/// lab's width rule in app.css) and this button opens the same pills in a
/// popover, so the header keeps its one line. `btn_class` names the button
/// for that rule; `tone` ("warn", "err" or "") marks it for a pill that
/// warns.
#[component]
pub(super) fn FactsMenu(
    /// How many pills there are; no button without one.
    #[prop(into)]
    n: Signal<usize>,
    #[prop(into)] tone: Signal<&'static str>,
    btn_class: &'static str,
    #[prop(into)] title: TextProp,
    /// The pills, as the popover shows them.
    #[prop(into)]
    pills: ViewFn,
) -> impl IntoView {
    let open = RwSignal::new(false);
    let btn: NodeRef<html::Button> = NodeRef::new();
    // Named: a `>` inside a `view!` attribute closure ends the tag.
    let any = move || n.get() != 0;
    view! {
        <Show when=any>
            <button
                type="button"
                class=move || format!("btn flat sm {btn_class} {}", tone.get())
                node_ref=btn
                title=title.clone()
                aria-haspopup="dialog"
                aria-expanded=move || open.get().to_string()
                on:click=move |_| open.update(|o| *o = !*o)
            >
                <Icon ico=Ico::Info/>
                {move || format!("Facts {}", n.get())}
            </button>
        </Show>
        <Popover open=open anchor=btn class="dl-facts-pop">
            <div class="dl-facts">{pills.run()}</div>
        </Popover>
    }
}

/// What a lab that keeps its results by its own means says about them
/// (`LabFrame`'s `own_keep`).
#[derive(Clone, Copy)]
pub(super) struct OwnKeep {
    /// The results head's note ("kept until discarded · 2.1 MiB").
    pub note: Signal<String>,
    /// Its tooltip: where they are kept.
    pub title: &'static str,
    /// The empty column's text.
    pub empty: &'static str,
    /// What Clear's dialog says goes with them all.
    pub clear_consequence: Signal<String>,
    pub clear_title: &'static str,
}

/// The shared lab layout. Everything lab-specific comes in as a slot or a
/// signal; the columns, the action bar, the results head and the narrow seg
/// are the frame's.
#[component]
pub(super) fn LabFrame(
    /// The header bar's title: the lab's name.
    title: &'static str,
    /// `lmgw.ui.side.<persist>` for the reference panel.
    persist: &'static str,
    #[prop(into)] side_label: TextProp,
    /// The reference panel's pill ("2" clips); empty for none.
    #[prop(into)]
    side_badge: Signal<String>,
    /// The reference panel.
    #[prop(into)]
    side: ViewFn,
    /// The line under the title: the lab's model picker.
    #[prop(into)]
    model: ViewFn,
    /// The header bar's controls after the title (a task menu, facts).
    #[prop(optional, into)]
    head: Option<ViewFn>,
    /// The header bar's actions at its end (the model's state, the presets
    /// menu, Reload).
    #[prop(optional, into)]
    actions: Option<ViewFn>,
    /// The form column: notices, cards, the request preview.
    #[prop(into)]
    form: ViewFn,
    /// The run in flight and the history, newest first.
    #[prop(into)]
    results: ViewFn,
    /// Finished runs held (the Clear's count).
    #[prop(into)]
    results_n: Signal<usize>,
    /// The results' read answered. Before it, and after it failed, the
    /// count is "—" and the column says nothing about there being no runs:
    /// the lab's own results say why they are missing.
    #[prop(into)]
    results_read: Signal<bool>,
    #[prop(into)] check: Signal<Check>,
    #[prop(into)] run_label: Signal<String>,
    #[prop(into)] running: Signal<bool>,
    on_run: Callback<()>,
    on_stop: Callback<()>,
    on_clear: Callback<()>,
    /// Clear's dialog and its delete: the lab's `on_clear` answers it.
    clear: Asking,
    view: RwSignal<LabView>,
    /// The lab keeps its runs on the server (the lab store): its usage, `None`
    /// until it was read. `results_n` is then the kept groups, the run in
    /// flight among them.
    #[prop(optional, into)]
    kept: Option<Signal<Option<LabUsage>>>,
    /// The results head's own controls before Clear (a kept lab's filter and
    /// Export menu).
    #[prop(optional, into)]
    results_tools: Option<ViewFn>,
    /// A lab that keeps its results on the server by its own means (the
    /// Voices lab's rounds), not in the lab store: what its results head, its
    /// empty column and its Clear say.
    #[prop(optional)]
    own_keep: Option<OwnKeep>,
    /// The main pane's floor beside the open reference panel, when the lab
    /// needs its panel beside the results rather than over them (the
    /// Voices lab's library); [`SIDE_FOLDS_BELOW`] otherwise.
    #[prop(optional)]
    side_folds_below: Option<u32>,
    /// A card the results column draws besides the runs `results_n` counts
    /// (a round that failed, a run in flight before its group is kept, an
    /// answer whose group went while it came): while it shows, the column's
    /// empty page does not.
    #[prop(optional, into)]
    also_shown: Option<Signal<bool>>,
    /// The empty results column's glyph.
    glyph: Ico,
    /// The empty results column's sentence; a lab with `own_keep` says its
    /// own there instead.
    #[prop(optional)]
    empty: &'static str,
) -> impl IntoView {
    let is_kept = kept.is_some();
    let usage = move || kept.and_then(|k| k.get());
    let shown_n = move || results_n.get() + usize::from(running.get() && !is_kept);
    let count = move || fig_or_dash(results_read.get().then(shown_n));
    let note = move || match check.get() {
        Check::Ready(s) => ("action-note", s),
        Check::Needs(s) => ("action-note needs", s),
        Check::Invalid(s) => ("action-note bad", format!("⚠ {s}")),
    };
    let ready = move || matches!(check.get(), Check::Ready(_));
    let any_held = move || results_n.get() > 0;
    let clear_title = match own_keep {
        Some(own) => own.clear_title,
        // The server's copy goes.
        None if is_kept => "Delete this lab's whole kept history on the server",
        None => "Drop every finished result of this session",
    };
    let clear_consequence = Signal::derive(move || match own_keep {
        Some(own) => own.clear_consequence.get(),
        None if is_kept => clear_consequence(usage().as_ref(), results_n.get()),
        // The history is the only copy of a result that was not
        // downloaded: nothing on the server keeps it.
        None => format!(
            "Its {} {} dropped; nothing on the server keeps them.",
            results_n.get(),
            if results_n.get() == 1 {
                "result is"
            } else {
                "results are"
            }
        ),
    });

    view! {
        <div class="lab-shell density-dense">
            <HeadBar title=title sub_view=Some(model) head_extra=head actions=actions/>
            <SplitPane
                side=Side::Right
                persist=persist
                label=side_label
                badge=side_badge
                auto_collapse_below=side_folds_below.unwrap_or(SIDE_FOLDS_BELOW)
                side_view=side
            >
                <div class="lab-body">
                    <div
                        class="lab-cols"
                        data-view=move || match view.get() {
                            LabView::Form => "form",
                            LabView::Results => "results",
                        }
                    >
                        <div class="seg lab-seg" role="group" aria-label="Which column shows">
                            <button
                                type="button"
                                class="seg-btn"
                                class:active=move || view.get() == LabView::Form
                                aria-pressed=move || (view.get() == LabView::Form).to_string()
                                on:click=move |_| view.set(LabView::Form)
                            >
                                "Form"
                            </button>
                            <button
                                type="button"
                                class="seg-btn"
                                class:active=move || view.get() == LabView::Results
                                aria-pressed=move || (view.get() == LabView::Results).to_string()
                                on:click=move |_| view.set(LabView::Results)
                            >
                                "Results"
                                <span class="count">{count}</span>
                            </button>
                        </div>
                        <section class="lab-form">
                            <div class="lab-scroll">{form.run()}</div>
                            <div class="action-bar">
                                {move || {
                                    let (cls, text) = note();
                                    let title = text.clone();
                                    view! {
                                        <span class=cls title=title>
                                            {text}
                                        </span>
                                    }
                                }}
                                {move || {
                                    if running.get() {
                                        view! {
                                            <span class="chip info" data-state="running">
                                                <i class="dot"></i>
                                                "running…"
                                            </span>
                                            <button
                                                class="btn destructive danger"
                                                on:click=move |ev| {
                                                    if stop_counts(ev.detail()) {
                                                        on_stop.run(());
                                                    }
                                                }
                                            >
                                                "Stop"
                                            </button>
                                        }
                                            .into_any()
                                    } else {
                                        view! {
                                            <button
                                                class="btn suggested primary lab-run"
                                                disabled=move || !ready()
                                                on:click=move |_| on_run.run(())
                                            >
                                                <Icon ico=Ico::Play/>
                                                {move || run_label.get()}
                                            </button>
                                        }
                                            .into_any()
                                    }
                                }}
                            </div>
                        </section>
                        <section class="lab-results">
                            <div class="results-head">
                                <div class="results-text">
                                <span class="results-title">
                                    "Results"
                                    <span class="count">{count}</span>
                                </span>
                                {if let Some(own) = own_keep {
                                    view! {
                                        <span class="results-note dim" title=own.title>
                                            {move || own.note.get()}
                                        </span>
                                    }
                                        .into_any()
                                } else if is_kept {
                                    view! {
                                        <span
                                            class="results-note dim"
                                            title=move || kept_title(usage().as_ref())
                                        >
                                            {move || kept_note(usage().as_ref())}
                                        </span>
                                    }
                                        .into_any()
                                } else {
                                    view! {
                                        <span class="results-note dim">
                                            "newest first · this session only"
                                        </span>
                                    }
                                        .into_any()
                                }}
                                </div>
                                <span class="results-tools">
                                {results_tools.map(|t| t.run())}
                                <Show when=any_held>
                                    <button
                                        type="button"
                                        class="btn ghost"
                                        title=clear_title
                                        on:click=move |_| clear.open.set(true)
                                    >
                                        "Clear"
                                    </button>
                                </Show>
                                </span>
                            </div>
                            <div class="results-list" tabindex="-1">
                                <Show when=move || {
                                    results_read.get()
                                        && shown_n() == 0
                                        && !also_shown.is_some_and(|s| s.get())
                                }>
                                    <StatusPage
                                        icon=glyph
                                        title="No runs yet"
                                        text=own_keep.map_or(empty, |own| own.empty)
                                    />
                                </Show>
                                {results.run()}
                            </div>
                        </section>
                    </div>
                </div>
            </SplitPane>
            <ConfirmDelete
                open=clear.open
                kind="history"
                verb="Clear"
                name=Signal::derive(move || format!("{title} history"))
                consequence=clear_consequence
                busy=clear.busy
                error=clear.error
                on_confirm=on_clear
            />
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_form_line_toasts_as_a_sentence() {
        assert_eq!(sentence("pick an image to edit"), "Pick an image to edit");
        assert_eq!(sentence("Already one"), "Already one");
        assert_eq!(sentence(""), "");
    }

    #[test]
    fn stop_ignores_the_second_click_of_a_double_click() {
        assert!(stop_counts(0), "the keyboard");
        assert!(stop_counts(1));
        assert!(!stop_counts(2));
        assert!(!stop_counts(3));
    }
}
