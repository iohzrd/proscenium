//! The microphone permission, as the Svelte client's `ensureMicrophonePermission`
//! (`src/lib/microphone.ts`). On Android the core captures audio itself and cannot ask
//! for the runtime permission, so the client asks before anything that starts capture:
//! creating a stage, raising a hand, and placing or answering a call.

/// Resolves once the app may record audio, asking the user on Android if needed; fails
/// if the permission is denied. Elsewhere it resolves at once.
pub async fn ensure_permission() -> Result<(), String> {
    #[cfg(target_os = "android")]
    {
        use gpui_mobile::android::permissions::{PermissionStatus, request_permission};
        match request_permission("android.permission.RECORD_AUDIO").await {
            Ok(PermissionStatus::Granted) => Ok(()),
            Ok(PermissionStatus::Denied) => Err("Microphone permission is required".into()),
            Ok(PermissionStatus::PermanentlyDenied) => Err(
                "Microphone permission is required; allow it in Android's settings for \
                 Proscenium"
                    .into(),
            ),
            Err(e) => Err(format!("Microphone permission is required: {e}")),
        }
    }
    #[cfg(not(target_os = "android"))]
    {
        Ok(())
    }
}
