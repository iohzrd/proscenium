//! The microphone permission. On Android the node captures audio itself and cannot ask
//! for the runtime permission, so the client asks before anything that starts capture:
//! creating a stage, raising a hand, and placing or answering a call.

/// Resolves once the app may record audio, asking the user on Android if needed; fails
/// if the permission is denied. Elsewhere it resolves at once.
pub async fn ensure_permission() -> Result<(), String> {
    #[cfg(target_os = "android")]
    {
        use crate::translate::tr;
        use gpui_mobile::android::permissions::{PermissionStatus, request_permission};
        match request_permission("android.permission.RECORD_AUDIO").await {
            Ok(PermissionStatus::Granted) => Ok(()),
            Ok(PermissionStatus::Denied) => {
                Err(tr!("Microphone permission is required").to_string())
            }
            Ok(PermissionStatus::PermanentlyDenied) => Err(tr!(
                "Microphone permission is required; allow it in Android's settings for \
                 Proscenium"
            )
            .to_string()),
            Err(e) => Err(tr!("Microphone permission is required: {error}", error = e).to_string()),
        }
    }
    #[cfg(not(target_os = "android"))]
    {
        Ok(())
    }
}
