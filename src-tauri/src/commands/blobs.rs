use proscenium_core::AppState;
use proscenium_core::api;
use proscenium_core::error::{AppError, CmdResult};
use std::collections::VecDeque;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tauri::ipc::Response;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_fs::{FilePath, FsExt, OpenOptions, SafeFilePath};

/// Number of dropped paths remembered. The oldest entry is removed when the list is full.
const MAX_DROPPED_PATHS: usize = 256;

/// File paths the operating system delivered through drag-and-drop onto a window.
///
/// `add_blob_from_path` reads only paths in this list, so the webview cannot name an
/// arbitrary file. Managed as Tauri state; filled by `record_dropped_paths`.
#[derive(Default)]
pub struct DroppedPaths(Mutex<VecDeque<PathBuf>>);

impl DroppedPaths {
    fn record(&self, paths: &[PathBuf]) {
        let Ok(mut list) = self.0.lock() else {
            return;
        };
        for path in paths {
            if list.contains(path) {
                continue;
            }
            if list.len() >= MAX_DROPPED_PATHS {
                list.pop_front();
            }
            list.push_back(path.clone());
        }
    }

    fn contains(&self, path: &Path) -> bool {
        self.0
            .lock()
            .is_ok_and(|list| list.iter().any(|p| p == path))
    }
}

/// Window event handler: stores the paths of a drag-and-drop `Drop` event in the managed
/// `DroppedPaths`. Tauri calls window event handlers in the same event-loop callback that
/// emits the event to the webview, so a path is recorded before the frontend can invoke
/// `add_blob_from_path` for it.
pub fn record_dropped_paths(window: &tauri::Window, event: &tauri::WindowEvent) {
    if let tauri::WindowEvent::DragDrop(tauri::DragDropEvent::Drop { paths, .. }) = event
        && let Some(dropped) = window.try_state::<DroppedPaths>()
    {
        dropped.record(paths);
    }
}

/// Add a blob from a file that the user dropped onto the window.
///
/// `path` must equal a path delivered by a native drag-and-drop event (see
/// `DroppedPaths`); any other path is rejected without touching the file system.
/// Returns `{ hash, ticket, filename, size, mime_type }`.
#[tauri::command]
pub async fn add_blob_from_path(
    state: State<'_, Arc<AppState>>,
    dropped: State<'_, DroppedPaths>,
    path: String,
) -> CmdResult<serde_json::Value> {
    let file_path = Path::new(&path);
    if !dropped.contains(file_path) {
        return Err("path was not delivered by a drag-and-drop event".into());
    }
    api::add_blob_from_file(&state, file_path).await
}

/// The bytes of the blob named by `ticket` (`api::fetch_blob_bytes`) as a raw IPC
/// response, an `ArrayBuffer` in the webview.
#[tauri::command]
pub async fn fetch_blob_bytes(
    state: State<'_, Arc<AppState>>,
    ticket: String,
    max_size: Option<u64>,
) -> CmdResult<Response> {
    Ok(Response::new(
        api::fetch_blob_bytes(&state, ticket, max_size).await?,
    ))
}

/// The bytes of the blob named by `ticket`, downloaded without the local store
/// (`api::refetch_blob_bytes`), as a raw IPC response.
#[tauri::command]
pub async fn refetch_blob_bytes(
    state: State<'_, Arc<AppState>>,
    ticket: String,
) -> CmdResult<Response> {
    Ok(Response::new(
        api::refetch_blob_bytes(&state, ticket).await?,
    ))
}

/// Write the blob named by `ticket` to `path`, which the save dialog returned: a file path
/// in the scope of the fs plugin (the dialog adds the chosen path to it) or, on Android, a
/// `content://` URI. The blob is obtained as `fetch_blob_bytes` does for a load the user
/// requested. The bytes pass from here to the file without an IPC call.
#[tauri::command]
pub async fn save_blob_to_file(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    ticket: String,
    path: String,
) -> CmdResult<()> {
    let target: FilePath = path
        .parse::<SafeFilePath>()
        .map_err(|e| AppError::Other(format!("invalid save location: {e}")))?
        .into();
    match &target {
        FilePath::Path(path) if app.fs_scope().is_allowed(path) => {}
        FilePath::Path(_) => {
            return Err("the save location was not chosen in the save dialog".into());
        }
        FilePath::Url(url) if cfg!(target_os = "android") && url.scheme() == "content" => {}
        FilePath::Url(_) => return Err("unsupported save location".into()),
    }
    let bytes = api::fetch_blob_bytes(&state, ticket, None).await?;
    tokio::task::spawn_blocking(move || {
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        // No `sync_all`: an Android content provider can hand out a pipe, on which it
        // fails after the bytes were written.
        app.fs().open(target, options)?.write_all(&bytes)
    })
    .await
    .map_err(|e| AppError::Other(format!("task join error: {e}")))?
    .map_err(|e| AppError::Other(format!("failed to write the file: {e}")))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropped_paths_holds_only_recorded_paths_up_to_the_cap() {
        let dropped = DroppedPaths::default();
        assert!(!dropped.contains(Path::new("/tmp/a")));

        dropped.record(&[PathBuf::from("/tmp/a"), PathBuf::from("/tmp/a")]);
        assert!(dropped.contains(Path::new("/tmp/a")));
        assert!(!dropped.contains(Path::new("/tmp/a/../b")));
        assert_eq!(dropped.0.lock().unwrap().len(), 1);

        let more: Vec<PathBuf> = (0..MAX_DROPPED_PATHS)
            .map(|i| PathBuf::from(format!("/tmp/file{i}")))
            .collect();
        dropped.record(&more);
        assert_eq!(dropped.0.lock().unwrap().len(), MAX_DROPPED_PATHS);
        // The oldest entry was removed to stay within the cap.
        assert!(!dropped.contains(Path::new("/tmp/a")));
        assert!(dropped.contains(Path::new("/tmp/file0")));
    }
}
