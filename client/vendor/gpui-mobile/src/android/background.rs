// Added by Proscenium: see the README of the vendored gpui-mobile.

//! Keeping the process running while the app is not on screen, with the foreground
//! service `GpuiBackgroundService`.
//!
//! Android freezes the process of an app that left the screen within seconds and may
//! end it at any time; while a foreground service runs it does neither. The service does
//! no work: the threads of the process, the event loop among them, keep running. Android
//! shows an ongoing notification for it, and lets the CPU sleep while the screen is off,
//! which data arriving from the network ends.
//!
//! From Android 11 a process off screen records only silence, unless a foreground service
//! of the microphone type runs that entered the foreground while the app was on screen.
//! `start` with `microphone` adds that type for as long as the app records off screen (a
//! call), and `start` without it removes it again. Where Android refuses the type (from
//! Android 14 without the `RECORD_AUDIO` permission, or while the app is off screen) the
//! service runs without it.
//!
//! The app's manifest has to declare the service with a `foregroundServiceType` that
//! includes `microphone`, and hold the matching `FOREGROUND_SERVICE` permissions
//! (`FOREGROUND_SERVICE_MICROPHONE` among them).

use super::jni::{self as jni_helpers, JniExt};
use jni::objects::JValue;

const SERVICE_CLASS: &str = "dev.gpui.mobile.GpuiBackgroundService";

/// Start the service, or change the texts of its notification if it runs: `title` and
/// `text`, in the notification channel the system settings list as `channel`. With
/// `microphone` the service also keeps the microphone recording while the app is off
/// screen. Android allows the start, and adding the microphone, only while the app is on
/// screen; a running service changes off screen too, as far as Android allows.
pub fn start(channel: &str, title: &str, text: &str, microphone: bool) -> Result<(), String> {
    jni_helpers::with_env(|env| {
        let activity = jni_helpers::activity(env)?;
        let class = jni_helpers::find_app_class(env, SERVICE_CLASS)?;
        let channel = env.new_string(channel).e()?;
        let title = env.new_string(title).e()?;
        let text = env.new_string(text).e()?;
        env.call_static_method(
            &class,
            jni::jni_str!("start"),
            jni::jni_sig!(
                "(Landroid/app/Activity;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Z)V"
            ),
            &[
                JValue::Object(&activity),
                JValue::Object(&channel),
                JValue::Object(&title),
                JValue::Object(&text),
                JValue::Bool(microphone),
            ],
        )
        .map_err(|e| {
            env.exception_clear();
            e.to_string()
        })?;
        Ok(())
    })
}

/// Stop the service if it runs.
pub fn stop() -> Result<(), String> {
    jni_helpers::with_env(|env| {
        let activity = jni_helpers::activity(env)?;
        let class = jni_helpers::find_app_class(env, SERVICE_CLASS)?;
        env.call_static_method(
            &class,
            jni::jni_str!("stop"),
            jni::jni_sig!("(Landroid/app/Activity;)V"),
            &[JValue::Object(&activity)],
        )
        .map_err(|e| {
            env.exception_clear();
            e.to_string()
        })?;
        Ok(())
    })
}
