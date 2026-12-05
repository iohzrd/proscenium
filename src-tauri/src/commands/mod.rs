//! The commands the webview invokes. Most call the function of the same name in
//! `proscenium_core::api`; `blobs` and `uploads` hold the commands that exist only for
//! the webview.

mod blobs;
mod calls;
mod devices;
mod dm;
mod follow_requests;
mod identity;
mod interactions;
mod moderation;
mod notifications;
mod posts;
mod preferences;
mod profile;
mod servers;
mod social;
mod stage;
mod sync;
mod uploads;

pub use blobs::*;
pub use calls::*;
pub use devices::*;
pub use dm::*;
pub use follow_requests::*;
pub use identity::*;
pub use interactions::*;
pub use moderation::*;
pub use notifications::*;
pub use posts::*;
pub use preferences::*;
pub use profile::*;
pub use servers::*;
pub use social::*;
pub use stage::*;
pub use sync::*;
pub use uploads::*;

/// End the application. `RunEvent::ExitRequested` stops the network first. Closing the
/// window only hides it, so this is the way to quit without a tray icon.
#[tauri::command]
pub fn quit_app(app: tauri::AppHandle) {
    app.exit(0);
}
