//! Protecting a secret on the screen: the recovery phrase.
//!
//! On Android, while a screen shows the phrase or the user types it, the window is kept
//! out of screenshots, screen recordings and the thumbnail of Recents, and the keyboard
//! is asked to neither suggest nor learn words, as keyboards keep, and may sync, what they
//! learn (gpui-mobile's `android::sensitive`). A desktop has no such protection to ask
//! for: other apps may read its screen and keyboards anyway, so this does nothing there.
//!
//! Each screen that can show a secret holds the protection while it does (`hold`), and
//! the window is protected while any of them holds it: the welcome page's steps and the
//! dialogs of Preferences can be shown one after another, and one letting go must not
//! leave the other's phrase unprotected.

use gpui_kit::{App, Global};
use std::collections::HashSet;

/// A screen that can show a secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Holder {
    /// The phrase, recovery and check steps of the welcome page.
    Welcome,
    /// The phrase and check dialogs of Preferences.
    Preferences,
}

/// The screens holding the protection.
#[derive(Default)]
struct Held(HashSet<Holder>);

impl Global for Held {}

/// Have `holder` hold the protection (`true`) or let go of it (`false`). The window is
/// protected from the first holder on and until the last one lets go.
pub fn hold(holder: Holder, on: bool, cx: &mut App) {
    let held = &mut cx.default_global::<Held>().0;
    let was = !held.is_empty();
    if on {
        held.insert(holder);
    } else {
        held.remove(&holder);
    }
    let now = !held.is_empty();
    if now != was {
        apply(now);
    }
}

/// Whether the window is protected.
#[cfg(test)]
pub fn protected(cx: &App) -> bool {
    cx.try_global::<Held>()
        .is_some_and(|held| !held.0.is_empty())
}

fn apply(on: bool) {
    #[cfg(target_os = "android")]
    if let Err(e) = gpui_mobile::android::sensitive::set(on) {
        log::warn!("protecting the screen ({on}): {e}");
    }
    #[cfg(not(target_os = "android"))]
    let _ = on;
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    fn the_window_is_protected_while_any_screen_holds_it(cx: &mut TestAppContext) {
        cx.update(|cx| {
            assert!(!protected(cx));
            hold(Holder::Welcome, true, cx);
            hold(Holder::Preferences, true, cx);
            hold(Holder::Preferences, false, cx);
            assert!(protected(cx));
            hold(Holder::Welcome, true, cx);
            hold(Holder::Welcome, false, cx);
            assert!(!protected(cx));
        });
    }
}
