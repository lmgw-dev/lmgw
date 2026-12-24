//! The kebab row menu (UX plan §4): a row's secondary actions in a popover,
//! a destructive one asking in place. Shared by the dashboard's tables and
//! the Chat's thread rows (`lmgw-chat-ui`).

use leptos::html;
use leptos::prelude::*;

use super::confirm::is_second_press;
use super::popover::{self, Popover};

/// One entry of a [`RowMenu`].
#[derive(Clone)]
pub struct MenuItem {
    pub label: String,
    pub on_select: Callback<()>,
    /// Destructive: the first pick only arms it ("Delete? ✓"), the second
    /// runs it (UX plan §4: nothing destructive is one click).
    pub danger: bool,
    /// Red like `danger`, but the pick runs at once: for an item that opens
    /// its own confirmation.
    pub destructive: bool,
    pub disabled: bool,
    /// Why it is disabled, or what it does.
    pub title: Option<String>,
    /// A rule above it: it starts a group of its own.
    pub separated: bool,
}

impl MenuItem {
    pub fn new(label: impl Into<String>, on_select: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            label: label.into(),
            on_select: Callback::new(move |()| on_select()),
            danger: false,
            destructive: false,
            disabled: false,
            title: None,
            separated: false,
        }
    }

    /// A rule above it: it starts a group of its own. The first item of a
    /// menu has no rule above it.
    pub fn separated(mut self) -> Self {
        self.separated = true;
        self
    }

    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }

    /// Red like [`Self::danger`] but without arming: for items that open
    /// their own confirmation.
    pub fn destructive(mut self) -> Self {
        self.destructive = true;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }
}

/// The next enabled item from `from` (none: the first or last), wrapping.
fn next_enabled(enabled: &[bool], from: Option<usize>, down: bool) -> Option<usize> {
    let n = enabled.len();
    let mut i = from;
    for _ in 0..n {
        let next = match (i, down) {
            (None, true) => 0,
            (None, false) => n - 1,
            (Some(k), true) => (k + 1) % n,
            (Some(k), false) => (k + n - 1) % n,
        };
        if enabled[next] {
            return Some(next);
        }
        i = Some(next);
    }
    None
}

/// How long typed letters keep adding to one type-ahead search.
const TYPEAHEAD_MS: f64 = 700.0;

fn is_letter(ev: &web_sys::KeyboardEvent, key: &str) -> bool {
    !ev.ctrl_key() && !ev.meta_key() && !ev.alt_key() && key.chars().count() == 1 && key != " "
}

/// The enabled item a type-ahead buffer lands on: one letter (or the same one
/// again) steps to the next label starting with it after `cur`, wrapping; a
/// longer buffer narrows from `cur` itself.
fn typeahead(items: &[MenuItem], cur: Option<usize>, buf: &str) -> Option<usize> {
    let n = items.len();
    let first = buf.chars().next()?;
    let (prefix, from) = if buf.chars().all(|c| c == first) {
        (first.to_string(), cur.map_or(0, |c| c + 1))
    } else {
        (buf.to_string(), cur.unwrap_or(0))
    };
    (0..n)
        .map(|k| (from + k) % n)
        .find(|&i| !items[i].disabled && items[i].label.to_lowercase().starts_with(&prefix))
}

/// The index of item `i` among the list's children: a separator is a child
/// of its own in front of the item it rules off.
fn child_index(items: &[MenuItem], i: usize) -> usize {
    i + items
        .iter()
        .take(i + 1)
        .skip(1)
        .filter(|m| m.separated)
        .count()
}

/// The kebab button that holds a row's secondary actions (UX plan §4: at most
/// one visible row button, the rest in here). The menu is a [`Popover`], so
/// it opens over the table card's edge instead of being cut off by it.
///
/// Keyboard: opened by Enter, Space or ↓ it starts on the first enabled
/// item, by ↑ on the last; ↑↓ Home End move, a letter jumps to the next item
/// starting with it, Enter/Space picks, Esc and Tab close. The item the
/// keyboard is on is the menu's `aria-activedescendant`. After a pick the
/// focus is back on the button, unless the item moved it (opened a dialog,
/// focused a field); when the item's work took the button away (the row
/// re-rendered), the page hands the focus on ([`super::focus_later`]).
/// `for_name` names the button after its row: "<title> for <name>", "More
/// actions for gemma4-12b" with the default title, so the name reads well
/// without a title of the caller's. A row's menu passes it: without it the
/// button is named by its tooltip alone, the same on every row.
///
/// ```ignore
/// <RowMenu items=items for_name=row.name.clone()/>
/// ```
///
/// A danger item asks in place: its first pick turns it into "<label>? ✓", the
/// second runs it, and while armed its `title` (what follows) shows under
/// it; closing the menu disarms it. The second press of a
/// double-click (or a held Enter) is not that second pick. Something that
/// deletes what a modal should explain first (a model, an upstream) is a
/// [`MenuItem::destructive`] item that opens that modal instead.
#[component]
pub fn RowMenu(
    #[prop(into)] items: Signal<Vec<MenuItem>>,
    /// The button's tooltip.
    #[prop(default = "More actions")]
    title: &'static str,
    /// Words instead of the kebab button, for a menu that is an action of its own ("+ add
    /// file role (9 more)") rather than a row's overflow.
    #[prop(optional, into)]
    label: Option<Signal<String>>,
    /// A symbolic icon on a header bar's round button instead of the kebab (the
    /// detail pane's more-menu, a list's add menu). Given with `label`, the
    /// icon leads the words on a text button.
    #[prop(optional)]
    icon: Option<super::icon::Ico>,
    /// A disclosure chevron after the words: a menu button that says it opens
    /// a list. For a button with a `label`.
    #[prop(optional)]
    chevron: bool,
    /// The row it belongs to, for the button's accessible name ("More
    /// actions for gemma4-12b"); its tooltip stays `title`.
    #[prop(optional, into)]
    for_name: Option<TextProp>,
) -> impl IntoView {
    let open = RwSignal::new(false);
    let list_id = StoredValue::new(super::field_ctx::unique_id("menu"));
    let item_id = move |i: usize| format!("{}-{i}", list_id.get_value());
    let typed = StoredValue::new((String::new(), 0.0_f64));
    let btn: NodeRef<html::Button> = NodeRef::new();
    let list: NodeRef<html::Div> = NodeRef::new();
    let active = RwSignal::new(None::<usize>);
    let armed = RwSignal::new(None::<usize>);
    let armed_at = StoredValue::new(0.0_f64);
    let was_open = StoredValue::new(false);

    Effect::new(move |_| {
        if !open.get() {
            armed.set(None);
            active.set(None);
        }
    });

    let step = move |from: Option<usize>, down: bool| {
        let flags: Vec<bool> = items.with_untracked(|v| v.iter().map(|m| !m.disabled).collect());
        next_enabled(&flags, from, down)
    };
    let focus_btn = move || {
        if let Some(b) = btn.get_untracked() {
            let _ = b.focus();
        }
    };
    // `detail`: the click count of a mouse pick, 0 from the keyboard.
    let choose = move |i: usize, detail: i32| {
        let Some(item) = items.with_untracked(|v| v.get(i).cloned()) else {
            return;
        };
        if item.disabled {
            return;
        }
        if item.danger {
            if armed.get_untracked() != Some(i) {
                armed_at.set_value(js_sys::Date::now());
                armed.set(Some(i));
                active.set(Some(i));
                return;
            }
            if is_second_press(detail, js_sys::Date::now() - armed_at.get_value()) {
                return;
            }
        }
        open.set(false);
        focus_btn();
        item.on_select.run(());
        // The item's work may re-render the menu's row a moment later; the
        // button that is still there then gets the focus the re-render
        // dropped. A focus the item moved elsewhere is left alone.
        request_animation_frame(move || {
            if super::focus::focus_lost() {
                if let Some(b) = btn.try_get_untracked().flatten() {
                    if b.is_connected() {
                        super::focus::focus_el(&b);
                    }
                }
            }
        });
    };
    let set_active = move |i: Option<usize>| {
        active.set(i);
        if let (Some(i), Some(l)) = (i, list.get_untracked()) {
            popover::reveal_child(&l, items.with_untracked(|v| child_index(v, i)));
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
                    if !ev.repeat() {
                        choose(i, 0);
                    }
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
            k if is_letter(&ev, k) => {
                let now = js_sys::Date::now();
                let (mut buf, at) = typed.get_value();
                if now - at > TYPEAHEAD_MS {
                    buf.clear();
                }
                buf.push_str(&k.to_lowercase());
                typed.set_value((buf.clone(), now));
                let hit = items.with_untracked(|v| typeahead(v, cur, &buf));
                if hit.is_some() {
                    set_active(hit);
                }
            }
            _ => return,
        }
        ev.prevent_default();
    };
    // Opened from the keyboard: on an item at once, so Enter picks it.
    let open_on = move |down: bool| {
        open.set(true);
        active.set(step(None, down));
    };

    view! {
        <span class="row-menu">
            <button
                type="button"
                class=if label.is_some() && chevron {
                    "btn ghost sm menu-btn"
                } else if label.is_some() {
                    "btn ghost sm"
                } else if icon.is_some() {
                    "icon-btn"
                } else {
                    "btn ghost sm row-menu-btn"
                }
                node_ref=btn
                title=title
                aria-label=for_name.map(|n| move || format!("{title} for {}", n.get()))
                aria-haspopup="menu"
                aria-expanded=move || open.get().to_string()
                aria-controls=move || open.get().then(|| list_id.get_value())
                on:pointerdown=move |_| was_open.set_value(open.get_untracked())
                on:click=move |ev| {
                    let reopen = !was_open.get_value();
                    was_open.set_value(false);
                    let now = reopen && !open.get_untracked();
                    // Enter or Space (a click with no pointer press) opens on
                    // the first item.
                    if now && ev.detail() == 0 {
                        open_on(true);
                    } else {
                        open.set(now);
                    }
                }
                on:keydown=move |ev| {
                    if !open.get_untracked() && matches!(ev.key().as_str(), "ArrowDown" | "ArrowUp") {
                        ev.prevent_default();
                        open_on(ev.key() == "ArrowDown");
                    }
                }
            >
                {match (icon, label) {
                    (icon, Some(l)) => {
                        view! {
                            {icon.map(|i| view! { <super::icon::Icon ico=i class="menu-btn-lead"/> })}
                            {move || l.get()}
                            {chevron
                                .then(|| {
                                    view! {
                                        <super::icon::Icon
                                            ico=super::icon::Ico::Down
                                            class="menu-btn-ico"
                                        />
                                    }
                                })}
                        }
                            .into_any()
                    }
                    (Some(ico), None) => view! { <super::icon::Icon ico=ico/> }.into_any(),
                    (None, None) => view! { <super::icon::Icon ico=super::icon::Ico::More/> }.into_any(),
                }}
            </button>
            <Popover open=open anchor=btn class="menu-pop">
                <div
                    class="pop-list menu-list"
                    role="menu"
                    id=move || list_id.get_value()
                    tabindex="-1"
                    node_ref=list
                    data-autofocus
                    aria-activedescendant=move || active.get().map(item_id)
                    on:keydown=on_key
                >
                    {move || {
                        items
                            .get()
                            .into_iter()
                            .enumerate()
                            .map(|(i, m)| {
                                let is_armed = move || armed.get() == Some(i);
                                let label = m.label.clone();
                                // An armed danger item says what follows in
                                // the menu itself, not only in its tooltip.
                                let note = m.danger.then(|| m.title.clone()).flatten();
                                view! {
                                    {(m.separated && i > 0)
                                        .then(|| view! { <div class="menu-sep" role="separator"></div> })}
                                    <div
                                        class="menu-item"
                                        id=item_id(i)
                                        class:danger=m.danger || m.destructive
                                        class:armed=is_armed
                                        class:active=move || active.get() == Some(i)
                                        class:disabled=m.disabled
                                        role="menuitem"
                                        aria-disabled=m.disabled.then_some("true")
                                        title=m.title.clone()
                                        on:pointermove=move |_| {
                                            if !m.disabled && active.get_untracked() != Some(i) {
                                                active.set(Some(i));
                                            }
                                        }
                                        on:click=move |ev| choose(i, ev.detail())
                                    >
                                        {move || {
                                            if is_armed() {
                                                format!("{label}? ✓")
                                            } else {
                                                label.clone()
                                            }
                                        }}
                                        {move || {
                                            note.clone()
                                                .filter(|_| is_armed())
                                                .map(|n| view! { <div class="menu-item-note">{n}</div> })
                                        }}
                                    </div>
                                }
                            })
                            .collect_view()
                    }}
                </div>
            </Popover>
        </span>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(separated: bool) -> MenuItem {
        let m = MenuItem::new("x", || {});
        if separated {
            m.separated()
        } else {
            m
        }
    }

    #[test]
    fn arrow_down_crosses_a_separator() {
        let enabled = [true, true, true];
        assert_eq!(next_enabled(&enabled, Some(0), true), Some(1));
        assert_eq!(next_enabled(&enabled, Some(2), true), Some(0));
        assert_eq!(next_enabled(&[true, false, true], Some(0), true), Some(2));
        assert_eq!(next_enabled(&enabled, None, false), Some(2));
        assert_eq!(next_enabled(&[false, false], None, true), None);
    }

    #[test]
    fn a_letter_jumps_to_the_next_enabled_item_starting_with_it() {
        let items = [
            MenuItem::new("Rename…", || {}),
            MenuItem::new("Duplicate", || {}),
            MenuItem::new("Delete…", || {}).disabled(true),
            MenuItem::new("Download", || {}),
        ];
        assert_eq!(typeahead(&items, None, "d"), Some(1));
        // The disabled one is skipped.
        assert_eq!(typeahead(&items, Some(1), "d"), Some(3));
        assert_eq!(typeahead(&items, Some(3), "d"), Some(1));
        assert_eq!(typeahead(&items, Some(1), "do"), Some(3));
        assert_eq!(typeahead(&items, None, "x"), None);
    }

    #[test]
    fn a_separator_shifts_the_child_index_of_later_items_only() {
        let items = [item(true), item(false), item(true), item(false)];
        // The first item's own flag draws no rule.
        assert_eq!(child_index(&items, 0), 0);
        assert_eq!(child_index(&items, 1), 1);
        assert_eq!(child_index(&items, 2), 3);
        assert_eq!(child_index(&items, 3), 4);
    }
}
