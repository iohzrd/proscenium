// Added by Proscenium: see the README of the vendored gpui-mobile.

//! Media files played with Android's `MediaPlayer`, through `GpuiMediaPlayer`: the sound
//! goes out through Android, and a video's frames come to the function given to `open`,
//! for the app to draw. Each player runs on threads of its own; the methods here post to
//! it or read the state it keeps, so none of them waits for the player.
//!
//! The frames are YUV_420_888 as the decoder lays them out, with their strides and the
//! rectangle of valid pixels; they are not converted, rotated or cropped here.

use super::jni::{self as jni_helpers, JniExt};
use jni::objects::{JByteBuffer, JIntArray, JObject, JValue};
use jni::refs::Global;
use jni::signature::MethodSignature;
use jni::strings::JNIStr;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::LazyLock;
use std::time::Duration;

const HELPER_CLASS: &str = "dev.gpui.mobile.GpuiMediaPlayer";

/// One plane of a frame: its bytes, and the distance in bytes between rows and between
/// neighbouring samples of a row.
#[derive(Debug, Clone)]
pub struct Plane {
    /// Whole rows of `row_stride` bytes.
    pub data: Vec<u8>,
    pub row_stride: usize,
    pub pixel_stride: usize,
}

/// How a frame's chroma is laid out.
#[derive(Debug, Clone)]
pub enum Chroma {
    /// U (Cb) and V (Cr) in planes of their own, sharing their strides.
    Planar { u: Plane, v: Plane },
    /// U and V interleaved in one plane, U first (NV12).
    UFirst(Plane),
    /// U and V interleaved in one plane, V first (NV21).
    VFirst(Plane),
}

/// A decoded YUV 4:2:0 frame: Y at full size, U and V at half the width and height.
#[derive(Debug, Clone)]
pub struct Frame {
    /// The rectangle of valid pixels, in Y samples, before any rotation.
    pub left: u32,
    pub top: u32,
    pub width: u32,
    pub height: u32,
    pub y: Plane,
    pub chroma: Chroma,
}

/// The colour primaries and matrix a video names (`MediaFormat.COLOR_STANDARD_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorStandard {
    Bt709,
    Bt601,
    Bt2020,
    /// The file names none, or one not listed here.
    Unspecified,
}

/// What is known of a video once it is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoInfo {
    /// The size of its frames, before the rotation.
    pub width: u32,
    pub height: u32,
    /// The clockwise rotation, in degrees, it is to be shown with.
    pub rotation: u32,
    pub standard: ColorStandard,
    /// `Some(true)` for full range, `Some(false)` for limited, `None` when the file says
    /// neither.
    pub full_range: Option<bool>,
}

type Sink = Box<dyn FnMut(Frame) + Send>;

/// Where the frames of each open player go.
static SINKS: LazyLock<Mutex<HashMap<u64, Sink>>> = LazyLock::new(Default::default);
static NEXT: AtomicU64 = AtomicU64::new(0);

/// An open media file; dropping it stops it and frees the player.
pub struct MediaPlayer {
    id: u64,
    player: Global<JObject<'static>>,
}

impl std::fmt::Debug for MediaPlayer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MediaPlayer").field("id", &self.id).finish()
    }
}

/// Open the file at `path` and prepare it, as a video whose frames go to `frames` when
/// `video` is set, else as sound only. It does not play yet. This blocks until the file
/// is prepared, so it must not run on the thread of GPUI's event loop.
pub fn open(
    path: &Path,
    video: bool,
    frames: impl FnMut(Frame) + Send + 'static,
) -> Result<MediaPlayer, String> {
    let path = path
        .to_str()
        .ok_or_else(|| format!("{} is not UTF-8", path.display()))?;
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    SINKS.lock().insert(id, Box::new(frames));
    let player = jni_helpers::with_env(|env| {
        let activity = jni_helpers::activity(env)?;
        let class = jni_helpers::find_app_class(env, HELPER_CLASS)?;
        let path = env.new_string(path).e()?;
        let player = env
            .call_static_method(
                &class,
                jni::jni_str!("open"),
                jni::jni_sig!(
                    "(Landroid/app/Activity;JLjava/lang/String;Z)Ldev/gpui/mobile/GpuiMediaPlayer;"
                ),
                &[
                    JValue::Object(&activity),
                    JValue::Long(id as i64),
                    JValue::Object(&path),
                    JValue::Bool(video),
                ],
            )
            .and_then(|value| value.l())
            .map_err(|error| caught(env, error))?;
        env.new_global_ref(player).e()
    });
    match player {
        Ok(player) => Ok(MediaPlayer { id, player }),
        Err(error) => {
            SINKS.lock().remove(&id);
            Err(error)
        }
    }
}

/// A frame of the video at `path`, for its poster: the sync frame nearest `at`, or halfway
/// through a shorter video, turned as the video is to be shown and fitted to `max_width` by
/// `max_height`. Returns its width, its height and its pixels as RGBA, row by row. This
/// blocks while the frame is decoded, so it must not run on the thread of GPUI's event
/// loop.
pub fn poster_frame(
    path: &Path,
    at: Duration,
    max_width: u32,
    max_height: u32,
) -> Result<(u32, u32, Vec<u8>), String> {
    let path = path
        .to_str()
        .ok_or_else(|| format!("{} is not UTF-8", path.display()))?;
    let argb = jni_helpers::with_env(|env| {
        let class = jni_helpers::find_app_class(env, HELPER_CLASS)?;
        let path = env.new_string(path).e()?;
        let picture = env
            .call_static_method(
                &class,
                jni::jni_str!("posterFrame"),
                jni::jni_sig!("(Ljava/lang/String;JII)[I"),
                &[
                    JValue::Object(&path),
                    JValue::Long(i64::try_from(at.as_micros()).unwrap_or(i64::MAX)),
                    JValue::Int(i32::try_from(max_width).unwrap_or(i32::MAX)),
                    JValue::Int(i32::try_from(max_height).unwrap_or(i32::MAX)),
                ],
            )
            .and_then(|value| value.l())
            .map_err(|error| caught(env, error))?;
        let picture = env.cast_local::<JIntArray>(picture).e()?;
        let mut argb = vec![0; picture.len(env).e()?];
        picture.get_region(env, 0, &mut argb).e()?;
        Ok(argb)
    })?;
    let (width, height) = match argb[..] {
        [width, height, ..] => (width as u32, height as u32),
        _ => return Err("the frame came without its size".into()),
    };
    let pixels = &argb[2..];
    if pixels.len() as u64 != u64::from(width) * u64::from(height) {
        return Err("the frame's size does not match its pixels".into());
    }
    let rgba = pixels
        .iter()
        .flat_map(|&pixel| {
            let [a, r, g, b] = (pixel as u32).to_be_bytes();
            [r, g, b, a]
        })
        .collect();
    Ok((width, height, rgba))
}

/// The message of the Java exception behind `error`, else `error` itself.
fn caught(env: &jni::Env<'_>, error: jni::errors::Error) -> String {
    match env.exception_catch() {
        Err(jni::errors::Error::CaughtJavaException { name, msg, .. }) => {
            format!("{name}: {msg}")
        }
        _ => error.to_string(),
    }
}

impl MediaPlayer {
    /// Play, from the start if it had ended.
    pub fn play(&self) {
        self.command(jni::jni_str!("play"), jni::jni_sig!("()V"), &[]);
    }

    pub fn pause(&self) {
        self.command(jni::jni_str!("pause"), jni::jni_sig!("()V"), &[]);
    }

    /// Move to `to`, to the closest frame. A player that had ended stays paused there.
    pub fn seek(&self, to: Duration) {
        let ms = i32::try_from(to.as_millis()).unwrap_or(i32::MAX);
        self.command(
            jni::jni_str!("seekTo"),
            jni::jni_sig!("(I)V"),
            &[JValue::Int(ms)],
        );
    }

    /// Set the volume, from 0 (silent) to 1 (unchanged).
    pub fn set_volume(&self, volume: f32) {
        self.command(
            jni::jni_str!("setVolume"),
            jni::jni_sig!("(F)V"),
            &[JValue::Float(volume.clamp(0., 1.))],
        );
    }

    /// Whether it plays or is about to.
    pub fn is_playing(&self) -> bool {
        self.boolean(jni::jni_str!("isPlaying"))
    }

    /// Whether it played to the end and was not started or moved since.
    pub fn is_completed(&self) -> bool {
        self.boolean(jni::jni_str!("isCompleted"))
    }

    pub fn position(&self) -> Duration {
        Duration::from_millis(u64::try_from(self.int(jni::jni_str!("position"))).unwrap_or(0))
    }

    /// The length, when it is known.
    pub fn duration(&self) -> Option<Duration> {
        u64::try_from(self.int(jni::jni_str!("duration")))
            .ok()
            .filter(|&ms| ms > 0)
            .map(Duration::from_millis)
    }

    /// What went wrong while it played; it plays no more after an error.
    pub fn error(&self) -> Option<String> {
        jni_helpers::with_env(|env| {
            let error = env
                .call_method(
                    &self.player,
                    jni::jni_str!("error"),
                    jni::jni_sig!("()Ljava/lang/String;"),
                    &[],
                )
                .and_then(|value| value.l())
                .map_err(|error| caught(env, error))?;
            Ok((!error.is_null()).then(|| jni_helpers::get_string(env, &error)))
        })
        .unwrap_or_else(Some)
    }

    /// The video's size, rotation and colours; `None` for a file played as sound or one
    /// without a picture.
    pub fn video(&self) -> Option<VideoInfo> {
        let width = u32::try_from(self.int(jni::jni_str!("width"))).ok()?;
        let height = u32::try_from(self.int(jni::jni_str!("height"))).ok()?;
        if width == 0 || height == 0 {
            return None;
        }
        // MediaFormat.COLOR_STANDARD_BT709, _BT601_PAL, _BT601_NTSC and _BT2020.
        let standard = match self.int(jni::jni_str!("colorStandard")) {
            1 => ColorStandard::Bt709,
            2 | 4 => ColorStandard::Bt601,
            6 => ColorStandard::Bt2020,
            _ => ColorStandard::Unspecified,
        };
        // MediaFormat.COLOR_RANGE_FULL and _LIMITED.
        let full_range = match self.int(jni::jni_str!("colorRange")) {
            1 => Some(true),
            2 => Some(false),
            _ => None,
        };
        Some(VideoInfo {
            width,
            height,
            rotation: u32::try_from(self.int(jni::jni_str!("rotation")).rem_euclid(360))
                .unwrap_or(0),
            standard,
            full_range,
        })
    }

    fn command(&self, name: &JNIStr, sig: MethodSignature<'_, '_>, args: &[JValue]) {
        let result = jni_helpers::with_env(|env| {
            env.call_method(&self.player, name, sig, args)
                .map(|_| ())
                .map_err(|error| caught(env, error))
        });
        if let Err(e) = result {
            log::warn!("media player {}: {e}", self.id);
        }
    }

    fn boolean(&self, name: &JNIStr) -> bool {
        jni_helpers::with_env(|env| {
            env.call_method(&self.player, name, jni::jni_sig!("()Z"), &[])
                .and_then(|value| value.z())
                .map_err(|error| caught(env, error))
        })
        .unwrap_or(false)
    }

    fn int(&self, name: &JNIStr) -> i32 {
        jni_helpers::with_env(|env| {
            env.call_method(&self.player, name, jni::jni_sig!("()I"), &[])
                .and_then(|value| value.i())
                .map_err(|error| caught(env, error))
        })
        .unwrap_or(-1)
    }
}

impl Drop for MediaPlayer {
    fn drop(&mut self) {
        // No frame reaches the sink once it is gone; `GpuiMediaPlayer` may still be
        // sending one, which finds no sink.
        SINKS.lock().remove(&self.id);
        self.command(jni::jni_str!("release"), jni::jni_sig!("()V"), &[]);
    }
}

/// The address and length of the direct buffer `buffer`.
fn buffer(env: &jni::Env<'_>, buffer: jni::sys::jobject) -> Result<(*mut u8, usize), String> {
    let buffer = unsafe { JByteBuffer::from_raw(env, buffer) };
    let address = env.get_direct_buffer_address(&buffer).e()?;
    let capacity = env.get_direct_buffer_capacity(&buffer).e()?;
    Ok((address, capacity))
}

/// A copy of `length` bytes from `address`, with zeros after them to the end of the row of
/// `row_stride` bytes they end in: a plane's buffer may end with its last pixel.
///
/// # Safety
/// The bytes must lie within the direct buffers of an open image's planes.
unsafe fn copy(address: *const u8, length: usize, row_stride: usize) -> Vec<u8> {
    let whole_rows = length.next_multiple_of(row_stride.max(1));
    let mut data = Vec::with_capacity(whole_rows);
    data.extend_from_slice(unsafe { std::slice::from_raw_parts(address, length) });
    data.resize(whole_rows, 0);
    data
}

/// JNI bridge: a frame of the player `id`, on its frame thread.
///
/// # Safety
/// Must only be called from the JVM with the direct buffers of an open image's planes,
/// which stay valid until it returns.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn Java_dev_gpui_mobile_GpuiMediaPlayer_nativeOnFrame(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    id: jni::sys::jlong,
    left: jni::sys::jint,
    top: jni::sys::jint,
    width: jni::sys::jint,
    height: jni::sys::jint,
    y: jni::sys::jobject,
    y_row_stride: jni::sys::jint,
    y_pixel_stride: jni::sys::jint,
    u: jni::sys::jobject,
    v: jni::sys::jobject,
    uv_row_stride: jni::sys::jint,
    uv_pixel_stride: jni::sys::jint,
) {
    let Ok(id) = u64::try_from(id) else {
        return;
    };
    if !SINKS.lock().contains_key(&id) {
        return;
    }
    let size = |value: i32| usize::try_from(value).map_err(|e| e.to_string());
    let frame = jni_helpers::with_env(|env| {
        let (y_address, y_length) = buffer(env, y)?;
        let (u_address, u_length) = buffer(env, u)?;
        let (v_address, v_length) = buffer(env, v)?;
        let (row_stride, pixel_stride) = (size(uv_row_stride)?, size(uv_pixel_stride)?);
        let plane = |data| Plane {
            data,
            row_stride,
            pixel_stride,
        };
        let (u_start, v_start) = (u_address as usize, v_address as usize);
        // Safety, for each copy: the range lies within the planes' buffers. Interleaved
        // planes share their bytes, one sample apart, so the range from the first's start
        // to the other's end covers both buffers and nothing else.
        let chroma = if pixel_stride == 2 && v_start == u_start + 1 {
            Chroma::UFirst(plane(unsafe {
                copy(u_address, u_length.max(v_length + 1), row_stride)
            }))
        } else if pixel_stride == 2 && u_start == v_start + 1 {
            Chroma::VFirst(plane(unsafe {
                copy(v_address, v_length.max(u_length + 1), row_stride)
            }))
        } else {
            Chroma::Planar {
                u: plane(unsafe { copy(u_address, u_length, row_stride) }),
                v: plane(unsafe { copy(v_address, v_length, row_stride) }),
            }
        };
        let y_row_stride = size(y_row_stride)?;
        Ok(Frame {
            left: u32::try_from(left).map_err(|e| e.to_string())?,
            top: u32::try_from(top).map_err(|e| e.to_string())?,
            width: u32::try_from(width).map_err(|e| e.to_string())?,
            height: u32::try_from(height).map_err(|e| e.to_string())?,
            y: Plane {
                data: unsafe { copy(y_address, y_length, y_row_stride) },
                row_stride: y_row_stride,
                pixel_stride: size(y_pixel_stride)?,
            },
            chroma,
        })
    });
    match frame {
        Ok(frame) => {
            if let Some(sink) = SINKS.lock().get_mut(&id) {
                sink(frame);
            }
        }
        Err(e) => log::warn!("reading a video frame failed: {e}"),
    }
}
