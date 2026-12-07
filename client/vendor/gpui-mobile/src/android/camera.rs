// Added by Proscenium: see the README of the vendored gpui-mobile.

//! The camera's frames, such as for an app to read QR codes from: `GpuiCamera` opens
//! the back camera (or else the first one) with Camera2 and hands each YUV_420_888 frame
//! to the function given to `start`, until the returned `Camera` is dropped. The camera
//! is closed while the activity is paused and opened again when it resumes.
//!
//! The frame's planes are copied as Android lays them out, with their strides; they are
//! not converted here.

use super::jni::{self as jni_helpers, JniExt};
use super::permissions::{self, PermissionStatus};
use jni::objects::{JByteBuffer, JObject, JValue};
use parking_lot::Mutex;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};

const HELPER_CLASS: &str = "dev.gpui.mobile.GpuiCamera";
const CAMERA: &str = "android.permission.CAMERA";

/// One plane of a frame: the bytes of its buffer, and the distance in bytes between
/// rows and between neighbouring samples of a row.
#[derive(Debug, Clone)]
pub struct Plane {
    pub data: Vec<u8>,
    pub row_stride: usize,
    pub pixel_stride: usize,
}

/// A YUV_420_888 frame: Y at full size, U (Cb) and V (Cr) at half the width and height.
#[derive(Debug, Clone)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    /// The clockwise rotation, in degrees, that turns the frame upright on the screen.
    pub rotation: u32,
    /// The frame is to be shown mirrored (a front camera), after the rotation.
    pub mirrored: bool,
    pub y: Plane,
    pub u: Plane,
    pub v: Plane,
}

/// What the camera sends.
#[derive(Debug, Clone)]
pub enum CameraEvent {
    Frame(Frame),
    /// The camera failed or was taken by another app; no frames follow.
    Error(String),
}

type Sink = Box<dyn FnMut(CameraEvent) + Send>;

/// The running camera's number and where its events go.
static SINK: Mutex<Option<(u64, Sink)>> = Mutex::new(None);
static NEXT: AtomicU64 = AtomicU64::new(0);

/// Ask the user for the camera permission unless it is granted already.
pub fn request_permission(
) -> impl Future<Output = Result<PermissionStatus, String>> + Send + 'static {
    permissions::request_permission(CAMERA)
}

/// The running camera; dropping it closes the camera.
#[derive(Debug)]
pub struct Camera {
    id: u64,
}

/// Open the camera and send its events to `sink`, on a thread of the camera's, until the
/// returned `Camera` is dropped. A camera started before stops. The camera permission
/// must be granted.
pub fn start(sink: impl FnMut(CameraEvent) + Send + 'static) -> Result<Camera, String> {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    *SINK.lock() = Some((id, Box::new(sink)));
    let camera = Camera { id };
    let error = jni_helpers::with_env(|env| {
        let activity = jni_helpers::activity(env)?;
        let class = jni_helpers::find_app_class(env, HELPER_CLASS)?;
        let error = env
            .call_static_method(
                &class,
                jni::jni_str!("start"),
                jni::jni_sig!("(Landroid/app/Activity;)Ljava/lang/String;"),
                &[JValue::Object(&activity)],
            )
            .and_then(|v| v.l())
            .map_err(|e| {
                env.exception_clear();
                e.to_string()
            })?;
        let error = jni_helpers::get_string(env, &error);
        Ok((!error.is_empty()).then_some(error))
    })
    .and_then(|error| error.map_or(Ok(()), Err));
    // On failure `camera` is dropped, which clears the sink.
    error.map(|()| camera)
}

impl Drop for Camera {
    fn drop(&mut self) {
        {
            let mut sink = SINK.lock();
            if !matches!(*sink, Some((id, _)) if id == self.id) {
                return;
            }
            *sink = None;
        }
        // Not under the lock: `GpuiCamera` holds its own while it sends a frame here.
        let stopped = jni_helpers::with_env(|env| {
            let class = jni_helpers::find_app_class(env, HELPER_CLASS)?;
            env.call_static_method(&class, jni::jni_str!("stop"), jni::jni_sig!("()V"), &[])
                .e()
                .inspect_err(|_| env.exception_clear())?;
            Ok(())
        });
        if let Err(e) = stopped {
            log::warn!("stopping the camera failed: {e}");
        }
    }
}

fn send(event: CameraEvent) {
    if let Some((_, sink)) = SINK.lock().as_mut() {
        sink(event);
    }
}

/// A copy of the bytes of the direct buffer `buffer`.
fn copy_buffer(env: &jni::Env<'_>, buffer: jni::sys::jobject) -> Result<Vec<u8>, String> {
    let buffer = unsafe { JByteBuffer::from_raw(env, buffer) };
    let address = env.get_direct_buffer_address(&buffer).e()?;
    let capacity = env.get_direct_buffer_capacity(&buffer).e()?;
    // Safety: the buffer of an `Image.Plane` is direct, and stays valid until the image
    // is closed, which `GpuiCamera` does after this call returns.
    Ok(unsafe { std::slice::from_raw_parts(address, capacity) }.to_vec())
}

/// JNI bridge: a frame from `GpuiCamera`, on its camera thread.
///
/// # Safety
/// Must only be called from the JVM with the direct buffers of an open image's planes.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn Java_dev_gpui_mobile_GpuiCamera_nativeOnFrame(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    width: jni::sys::jint,
    height: jni::sys::jint,
    rotation: jni::sys::jint,
    mirrored: jni::sys::jboolean,
    y: jni::sys::jobject,
    y_row_stride: jni::sys::jint,
    y_pixel_stride: jni::sys::jint,
    u: jni::sys::jobject,
    v: jni::sys::jobject,
    uv_row_stride: jni::sys::jint,
    uv_pixel_stride: jni::sys::jint,
) {
    if SINK.lock().is_none() {
        return;
    }
    let plane = |env: &jni::Env<'_>, buffer, row_stride: i32, pixel_stride: i32| {
        Ok::<_, String>(Plane {
            data: copy_buffer(env, buffer)?,
            row_stride: usize::try_from(row_stride).map_err(|e| e.to_string())?,
            pixel_stride: usize::try_from(pixel_stride).map_err(|e| e.to_string())?,
        })
    };
    let frame = jni_helpers::with_env(|env| {
        Ok(Frame {
            width: u32::try_from(width).map_err(|e| e.to_string())?,
            height: u32::try_from(height).map_err(|e| e.to_string())?,
            rotation: u32::try_from(rotation).map_err(|e| e.to_string())?,
            mirrored,
            y: plane(env, y, y_row_stride, y_pixel_stride)?,
            u: plane(env, u, uv_row_stride, uv_pixel_stride)?,
            v: plane(env, v, uv_row_stride, uv_pixel_stride)?,
        })
    });
    match frame {
        Ok(frame) => send(CameraEvent::Frame(frame)),
        Err(e) => log::warn!("reading a camera frame failed: {e}"),
    }
}

/// JNI bridge: `GpuiCamera` failed, on any thread; it sends no more frames.
///
/// # Safety
/// Must only be called from the JVM with a valid `message` string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_dev_gpui_mobile_GpuiCamera_nativeOnError(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    message: jni::sys::jobject,
) {
    let message = jni_helpers::with_env(|env| {
        let message = unsafe { JObject::from_raw(env, message) };
        Ok(jni_helpers::get_string(env, &message))
    })
    .unwrap_or_else(|e| e);
    send(CameraEvent::Error(message));
}
