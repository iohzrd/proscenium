//! Haptic feedback on Android, with the waveforms of Tauri's haptics plugin, which the
//! Svelte client uses. Elsewhere these do nothing.

use gpui_kit::App;

/// A medium impact, as when a pull refreshes the feed.
pub fn impact(cx: &App) {
    vibrate(&[0, 43], &[0, 50], cx);
}

/// Two short pulses for a success, as when a scanned QR code is accepted.
pub fn success(cx: &App) {
    vibrate(&[0, 40, 100, 40], &[0, 50, 0, 60], cx);
}

#[cfg(target_os = "android")]
fn vibrate(timings: &'static [i64], amplitudes: &'static [i32], cx: &App) {
    use gpui_kit::AppContext;
    cx.background_spawn(async move {
        if let Err(e) = gpui_mobile::android::jni::vibrate(timings, amplitudes) {
            log::warn!("vibrating: {e}");
        }
    })
    .detach();
}

#[cfg(not(target_os = "android"))]
fn vibrate(_timings: &'static [i64], _amplitudes: &'static [i32], _cx: &App) {}
