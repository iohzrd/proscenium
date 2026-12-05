use futures_lite::future::Boxed;
use proscenium_core::host::{AppEvent, ConfirmRequest, Frontend};
use tauri::{AppHandle, Emitter};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

/// Runs the node for the webview: events become Tauri events of the same name, and
/// confirmations are native dialogs.
pub struct TauriFrontend(pub AppHandle);

impl Frontend for TauriFrontend {
    fn emit(&self, event: AppEvent) {
        let _ = self.0.emit(event.name(), &event);
    }

    /// Show a native OK/Cancel dialog. The operating system draws it outside the webview,
    /// so script running in the webview cannot answer it.
    fn confirm(&self, request: ConfirmRequest) -> Boxed<bool> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.0
            .dialog()
            .message(request.message)
            .title(request.title)
            .kind(MessageDialogKind::Warning)
            .buttons(MessageDialogButtons::OkCancelCustom(
                request.confirm_label,
                "Cancel".to_string(),
            ))
            .show(move |confirmed| {
                let _ = tx.send(confirmed);
            });
        Box::pin(async move { rx.await.unwrap_or(false) })
    }

    fn request_restart(&self) {
        self.0.request_restart();
    }
}
