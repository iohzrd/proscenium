// Modified by Proscenium: see the README of the vendored gpui-mobile.

//! Android Storage Access Framework bridge returning readable local files, and new
//! documents open for writing.
//!
//! Android grants access to a picked document only while it is being picked, so each one
//! is copied into a directory of its own in the app's cache directory, and GPUI's
//! `prompt_for_paths` returns the copies. The app removes each with [`remove_copy`] once
//! it is done with it. The first prompt of a process removes the copies that earlier
//! processes left, as Android stops the app without letting it remove them.

use super::jni::{self as jni_helpers, JniExt};
use anyhow::{anyhow, Result};
use futures::channel::oneshot;
use gpui::PathPromptOptions;
use jni::objects::{JObject, JObjectArray, JValue};
use std::fs::File;
use std::os::fd::{FromRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub(super) fn prompt(
    options: PathPromptOptions,
) -> oneshot::Receiver<Result<Option<Vec<PathBuf>>>> {
    let (sender, receiver) = oneshot::channel();
    // Waiting for an Activity result on GPUI's native event thread deadlocks
    // Android's pause/resume handshakes. The Java helper waits only on this worker.
    std::thread::spawn(move || {
        let result = if !options.files || options.directories {
            Err(anyhow!(
                "Android file prompts support files only; directory URIs are not filesystem paths"
            ))
        } else {
            pick_files(options.multiple).map_err(|error| anyhow!(error))
        };
        let _ = sender.send(result);
    });
    receiver
}

/// The most bytes a picked document may have (`set_max_file_size`).
static MAX_FILE_SIZE: AtomicU64 = AtomicU64::new(u64::MAX);

/// Have file prompts refuse a document of more than `bytes`, before or while copying it,
/// rather than copy what the app will refuse.
pub fn set_max_file_size(bytes: u64) {
    MAX_FILE_SIZE.store(bytes, Ordering::Relaxed);
}

fn pick_files(multiple: bool) -> std::result::Result<Option<Vec<PathBuf>>, String> {
    let max_size = i64::try_from(MAX_FILE_SIZE.load(Ordering::Relaxed)).unwrap_or(i64::MAX);
    jni_helpers::with_env(|env| {
        let activity = jni_helpers::activity(env)?;
        let class = jni_helpers::find_app_class(env, "dev.gpui.mobile.GpuiPathPicker")?;
        let result = env
            .call_static_method(
                &class,
                jni::jni_str!("openFiles"),
                jni::jni_sig!("(Landroid/app/Activity;ZJ)[Ljava/lang/String;"),
                &[
                    JValue::Object(&activity),
                    JValue::Bool(multiple),
                    JValue::Long(max_size),
                ],
            )
            .and_then(|value| value.l())
            .map_err(|error| {
                env.exception_clear();
                error.to_string()
            })?;
        if result.is_null() {
            return Ok(None);
        }
        let array = unsafe { JObjectArray::<JObject>::from_raw(env, result.as_raw()) };
        let mut paths = Vec::with_capacity(array.len(env).e()?);
        for index in 0..array.len(env).e()? {
            let path: JObject = array.get_element(env, index).e()?;
            paths.push(PathBuf::from(jni_helpers::get_string(env, &path)));
        }
        Ok((!paths.is_empty()).then_some(paths))
    })
}

/// Remove the copy of a picked document at `path`, which `prompt_for_paths` returned, with
/// its directory. Returns whether it was removed; a path that is not such a copy is left
/// alone.
pub fn remove_copy(path: &Path) -> Result<bool> {
    let path = path
        .to_str()
        .ok_or_else(|| anyhow!("{} is not UTF-8", path.display()))?;
    jni_helpers::with_env(|env| {
        let activity = jni_helpers::activity(env)?;
        let class = jni_helpers::find_app_class(env, "dev.gpui.mobile.GpuiPathPicker")?;
        let path = env.new_string(path).e()?;
        env.call_static_method(
            &class,
            jni::jni_str!("removeCopy"),
            jni::jni_sig!("(Landroid/app/Activity;Ljava/lang/String;)Z"),
            &[JValue::Object(&activity), JValue::Object(&path)],
        )
        .and_then(|value| value.z())
        .map_err(|error| {
            env.exception_clear();
            error.to_string()
        })
    })
    .map_err(|error| anyhow!(error))
}

/// Ask the user where to save a new document through Android's save dialog
/// (`ACTION_CREATE_DOCUMENT`), suggesting `name`, and resolve to the document open for
/// writing, or `None` when the user cancels. `mime_type` must be a concrete type such
/// as `image/png`, or `application/octet-stream` when none is known: the provider keeps
/// it, and may append its extension to a name that lacks it.
///
/// The document is complete once the `File` is closed. A provider can hand out a pipe,
/// on which `sync_all` may fail after the bytes were written.
pub fn create_document(name: &str, mime_type: &str) -> oneshot::Receiver<Result<Option<File>>> {
    let (sender, receiver) = oneshot::channel();
    let (name, mime_type) = (name.to_owned(), mime_type.to_owned());
    // As in `prompt`: the Java helper waits for the Activity result on this worker.
    std::thread::spawn(move || {
        let result = create(&name, &mime_type).map_err(|error| anyhow!(error));
        let _ = sender.send(result);
    });
    receiver
}

fn create(name: &str, mime_type: &str) -> std::result::Result<Option<File>, String> {
    let fd = jni_helpers::with_env(|env| {
        let activity = jni_helpers::activity(env)?;
        let class = jni_helpers::find_app_class(env, "dev.gpui.mobile.GpuiPathPicker")?;
        let name = env.new_string(name).e()?;
        let mime_type = env.new_string(mime_type).e()?;
        env.call_static_method(
            &class,
            jni::jni_str!("createDocument"),
            jni::jni_sig!("(Landroid/app/Activity;Ljava/lang/String;Ljava/lang/String;)I"),
            &[
                JValue::Object(&activity),
                JValue::Object(&name),
                JValue::Object(&mime_type),
            ],
        )
        .and_then(|value| value.i())
        .map_err(|error| match env.exception_catch() {
            Err(jni::errors::Error::CaughtJavaException { name, msg, .. }) => {
                format!("{name}: {msg}")
            }
            _ => error.to_string(),
        })
    })?;
    if fd < 0 {
        return Ok(None);
    }
    // SAFETY: `createDocument` detached the descriptor from its ParcelFileDescriptor,
    // which leaves it open and owned by the caller alone.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    Ok(Some(File::from(fd)))
}
