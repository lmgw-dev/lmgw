//! A pressed button that keeps the focus while its action runs: [`Busy`].

use leptos::prelude::*;

/// A button's state while the action it started runs. A `disabled` button
/// drops the focus to `<body>`, so a keyboard user loses their place and the
/// answer (a refusal above all) has nobody to tell; while `busy` the button
/// is `aria-disabled` and `aria-busy` instead (drawn as a disabled one,
/// [`super::ConfirmDelete`]'s rule), and a press does nothing. Keep
/// `disabled` for what is not about the running action (nothing to save,
/// not ready yet).
///
/// ```ignore
/// let b = Busy::new(starting);
/// <button class="btn" disabled=move || !ready()
///         aria-disabled=b.aria_disabled() aria-busy=b.aria_busy()
///         on:click=b.press(move |_| start())>
/// ```
#[derive(Clone, Copy)]
pub struct Busy(Signal<bool>);

impl Busy {
    pub fn new(busy: impl Into<Signal<bool>>) -> Self {
        Self(busy.into())
    }

    /// Whether the action runs now (untracked; `false` once its owner went).
    pub fn is_busy(self) -> bool {
        self.0.try_get_untracked().unwrap_or(false)
    }

    /// For `aria-disabled`: `"true"` while busy (and nothing once the
    /// signal's owner went: a dialog's foot button outlives the form in its
    /// body, whose signal it reads).
    pub fn aria_disabled(self) -> impl Fn() -> Option<&'static str> + Copy + Send + Sync + 'static {
        move || self.0.try_get().unwrap_or(false).then_some("true")
    }

    /// For `aria-busy`: `"true"` while busy.
    pub fn aria_busy(self) -> impl Fn() -> Option<&'static str> + Copy + Send + Sync + 'static {
        self.aria_disabled()
    }

    /// The button's handler: `f`, except while busy.
    pub fn press<E>(self, mut f: impl FnMut(E) + 'static) -> impl FnMut(E) + 'static {
        move |ev| {
            if !self.is_busy() {
                f(ev);
            }
        }
    }
}
