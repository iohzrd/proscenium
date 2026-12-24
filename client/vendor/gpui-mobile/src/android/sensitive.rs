// Added by Proscenium: see the README of the vendored gpui-mobile.

//! Protecting a secret on the screen, such as a recovery phrase.
//!
//! While the app shows one, `set(true)` makes the activity's window secure
//! (`FLAG_SECURE`): Android leaves it out of screenshots, screen recordings, casting and
//! the thumbnail of Recents, which shows it blank. It also asks the soft keyboard to
//! neither suggest words nor learn the ones typed (`IME_FLAG_NO_PERSONALIZED_LEARNING`,
//! `TYPE_TEXT_FLAG_NO_SUGGESTIONS`), as keyboards keep, and may sync, what they learn; a
//! keyboard that is shown starts over with that at once. `set(false)` undoes both. The
//! keyboard's flags are requests that a keyboard may ignore.
//!
//! `GpuiInputActivity.gpuiSetSensitive` makes the change on the UI thread.

use super::jni::{self as jni_helpers};
use jni::objects::JValue;

/// Protect what the screen shows from now on (`true`), or stop doing so (`false`).
pub fn set(on: bool) -> Result<(), String> {
    jni_helpers::with_env(|env| {
        let activity = jni_helpers::activity(env)?;
        let result = env.call_method(
            &activity,
            jni::jni_str!("gpuiSetSensitive"),
            jni::jni_sig!("(Z)V"),
            &[JValue::Bool(on)],
        );
        env.exception_clear();
        result.map_err(|e| e.to_string())?;
        Ok(())
    })
}
