//! Protecting a secret on the screen: the recovery phrase.
//!
//! On Android, while a screen shows the phrase or the user types it, the window is kept
//! out of screenshots, screen recordings and the thumbnail of Recents, and the keyboard
//! is asked to neither suggest nor learn words, as keyboards keep, and may sync, what they
//! learn (gpui-mobile's `android::sensitive`). A desktop has no such protection to ask
//! for: other apps may read its screen and keyboards anyway, so this does nothing there.
//!
//! The screen that shows a secret calls `set(true)` when it appears and `set(false)`
//! when it goes; the last call wins, so the screens do not nest.

use gpui_kit::App;

/// Protect what the screen shows from now on (`true`), or stop doing so (`false`).
pub fn set(on: bool, _cx: &mut App) {
    #[cfg(target_os = "android")]
    if let Err(e) = gpui_mobile::android::sensitive::set(on) {
        log::warn!("protecting the screen ({on}): {e}");
    }
    #[cfg(not(target_os = "android"))]
    let _ = on;
}
