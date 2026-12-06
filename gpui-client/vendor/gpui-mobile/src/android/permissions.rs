// Modified by Proscenium: see the README of the vendored gpui-mobile.

//! Android runtime permissions, from upstream's `permission_handler` package (its
//! Android half), for one permission at a time named by its manifest string, such as
//! `android.permission.RECORD_AUDIO`.
//!
//! `NativeActivity` does not receive `onRequestPermissionsResult`, so
//! `GpuiPermissions.requestPermission` starts the translucent `GpuiPermissionActivity`,
//! which asks and hands the answer back, and blocks its caller until then. The caller
//! must not be the thread that runs the GPUI event loop: while that activity starts,
//! `android-activity` holds the Java UI thread in `onPause` until the event loop
//! acknowledges the pause, so blocking the event loop would deadlock. `request_permission`
//! therefore runs the request on a thread of its own.

use super::jni::{self as jni_helpers, JniExt};
use futures::channel::oneshot;
use jni::objects::JValue;
use jni::strings::JNIStr;
use std::future::Future;
use std::sync::Mutex;

const HELPER_CLASS: &str = "dev.gpui.mobile.GpuiPermissions";

/// The state of a runtime permission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionStatus {
    Granted,
    /// Not granted; asking again shows the system dialog.
    Denied,
    /// Not granted, and Android no longer shows the dialog ("Don't ask again", or
    /// denied twice); only the app's system settings can grant it.
    PermanentlyDenied,
}

/// The state of `permission` without asking the user.
pub fn check_permission(permission: &str) -> Result<PermissionStatus, String> {
    call_helper(jni::jni_str!("checkPermission"), permission)
}

/// Ask the user for `permission` unless it is granted already, and resolve to the
/// result once the user answered.
pub fn request_permission(
    permission: &str,
) -> impl Future<Output = Result<PermissionStatus, String>> + Send + 'static {
    // `GpuiPermissionActivity` handles one request at a time.
    static REQUEST: Mutex<()> = Mutex::new(());
    let permission = permission.to_owned();
    let (tx, rx) = oneshot::channel();
    let spawned = std::thread::Builder::new()
        .name("gpui-permission".into())
        .spawn(move || {
            let _one_at_a_time = REQUEST.lock().unwrap_or_else(|e| e.into_inner());
            let _ = tx.send(call_helper(jni::jni_str!("requestPermission"), &permission));
        });
    async move {
        spawned.map_err(|e| format!("starting the permission request: {e}"))?;
        rx.await
            .map_err(|_| "the permission request ended without an answer".to_string())?
    }
}

/// Call the static `GpuiPermissions.<method>(Activity, String) -> int`.
fn call_helper(method: &'static JNIStr, permission: &str) -> Result<PermissionStatus, String> {
    jni_helpers::with_env(|env| {
        let activity = jni_helpers::activity(env)?;
        let class = jni_helpers::find_app_class(env, HELPER_CLASS)?;
        let name = env.new_string(permission).e()?;
        let status = env
            .call_static_method(
                &class,
                method,
                jni::jni_sig!("(Landroid/app/Activity;Ljava/lang/String;)I"),
                &[JValue::Object(&activity), JValue::Object(&name)],
            )
            .and_then(|v| v.i())
            .map_err(|e| {
                env.exception_clear();
                e.to_string()
            })?;
        Ok(match status {
            0 => PermissionStatus::Granted,
            2 => PermissionStatus::PermanentlyDenied,
            _ => PermissionStatus::Denied,
        })
    })
}
