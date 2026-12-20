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
//! The app's manifest has to declare the service with a `foregroundServiceType` and hold
//! the matching `FOREGROUND_SERVICE` permissions.

use super::jni::{self as jni_helpers, JniExt};
use jni::objects::JValue;

const SERVICE_CLASS: &str = "dev.gpui.mobile.GpuiBackgroundService";

/// Start the service, or change the texts of its notification if it runs: `title` and
/// `text`, in the notification channel the system settings list as `channel`. Android
/// allows the start only while the app is on screen.
pub fn start(channel: &str, title: &str, text: &str) -> Result<(), String> {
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
                "(Landroid/app/Activity;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)V"
            ),
            &[
                JValue::Object(&activity),
                JValue::Object(&channel),
                JValue::Object(&title),
                JValue::Object(&text),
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
