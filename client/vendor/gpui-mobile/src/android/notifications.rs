// Modified by Proscenium: see the README of the vendored gpui-mobile.

//! System notifications, from upstream's `notifications` package (its Android half), as
//! GPUI's `show_system_notification` and `dismiss_system_notification`.
//!
//! A notification's GPUI tag is its Android notification tag, so one posted with the tag
//! of a shown one replaces it. A tap reopens the app and is reported to
//! `on_system_notification_response` with the tag; action buttons are not shown.

use super::jni::{self as jni_helpers, JniExt};
use super::permissions::{self, PermissionStatus};
use jni::objects::JValue;
use std::future::Future;

const HELPER_CLASS: &str = "dev.gpui.mobile.GpuiNotifications";

/// The runtime permission to post notifications, from Android 13 (API 33).
const POST_NOTIFICATIONS: &str = "android.permission.POST_NOTIFICATIONS";
const POST_NOTIFICATIONS_API: i32 = 33;

/// Ask the user for the permission to post notifications unless it is granted already.
/// Before Android 13 the permission is granted at install, so this resolves to
/// `Granted` without asking.
pub fn request_permission(
) -> impl Future<Output = Result<PermissionStatus, String>> + Send + 'static {
    let request = (android_activity::AndroidApp::sdk_version() >= POST_NOTIFICATIONS_API)
        .then(|| permissions::request_permission(POST_NOTIFICATIONS));
    async move {
        match request {
            Some(request) => request.await,
            None => Ok(PermissionStatus::Granted),
        }
    }
}

/// Post a notification under `tag`, replacing a shown one with the same tag.
pub fn show(tag: &str, title: &str, body: &str) -> Result<(), String> {
    jni_helpers::with_env(|env| {
        let activity = jni_helpers::activity(env)?;
        let class = jni_helpers::find_app_class(env, HELPER_CLASS)?;
        let tag = env.new_string(tag).e()?;
        let title = env.new_string(title).e()?;
        let body = env.new_string(body).e()?;
        env.call_static_method(
            &class,
            jni::jni_str!("show"),
            jni::jni_sig!(
                "(Landroid/app/Activity;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)V"
            ),
            &[
                JValue::Object(&activity),
                JValue::Object(&tag),
                JValue::Object(&title),
                JValue::Object(&body),
            ],
        )
        .map_err(|e| {
            env.exception_clear();
            e.to_string()
        })?;
        Ok(())
    })
}

/// Remove the notification posted under `tag`, if it is still shown.
pub fn cancel(tag: &str) -> Result<(), String> {
    jni_helpers::with_env(|env| {
        let activity = jni_helpers::activity(env)?;
        let class = jni_helpers::find_app_class(env, HELPER_CLASS)?;
        let tag = env.new_string(tag).e()?;
        env.call_static_method(
            &class,
            jni::jni_str!("cancel"),
            jni::jni_sig!("(Landroid/app/Activity;Ljava/lang/String;)V"),
            &[JValue::Object(&activity), JValue::Object(&tag)],
        )
        .map_err(|e| {
            env.exception_clear();
            e.to_string()
        })?;
        Ok(())
    })
}
