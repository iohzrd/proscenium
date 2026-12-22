//! Playback on Android with `MediaPlayer`, through the fork's `android::media_player`:
//! Android plays the sound, and a video's frames come here to be drawn (`frame.rs`).

use super::frame::{Chroma, Colors, Frame, Plane};
use gpui_mobile::android::media_player::{self, ColorStandard, MediaPlayer, VideoInfo};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use yuv::YuvStandardMatrix;

/// The latest frame of a video, which the player draws when it gets to it.
pub type Frames = watch::Receiver<Option<Arc<Frame>>>;

/// A video or sound file being played.
pub struct Clip {
    media: MediaPlayer,
    video: Option<VideoInfo>,
    frames: Frames,
    /// The volume set, from 0 to 1, which mute does not change.
    volume: f64,
    muted: bool,
    /// An error was reported, after which it plays no more.
    failed: bool,
}

/// A frame of the video at `path` from `at`, fitted to the poster's box
/// (`super::POSTER_BOX`) by Android as it decodes it, for the poster.
pub fn poster_frame(path: &Path, at: Duration) -> Result<image::RgbaImage, String> {
    let (width, height) = super::POSTER_BOX;
    let (width, height, rgba) = media_player::poster_frame(path, at, width, height)?;
    image::RgbaImage::from_raw(width, height, rgba)
        .ok_or_else(|| "the frame's size does not match its pixels".to_string())
}

impl Clip {
    /// Open the file at `path` and start playing it, as a video or as sound. This blocks
    /// until the file is prepared.
    pub fn open(path: &Path, is_video: bool) -> Result<Self, String> {
        let (sender, frames) = watch::channel(None);
        let media = media_player::open(path, is_video, move |frame| {
            sender.send_replace(Some(Arc::new(frame_of(frame))));
        })?;
        media.play();
        Ok(Self {
            video: media.video(),
            media,
            frames,
            volume: 1.,
            muted: false,
            failed: false,
        })
    }

    /// The error Android reported since the last call, after which it plays no more.
    pub fn poll(&mut self) -> Option<String> {
        if self.failed {
            return None;
        }
        let error = self.media.error()?;
        self.failed = true;
        Some(error)
    }

    /// Whether it plays or is about to, so a pause shows at once.
    pub fn playing(&self) -> bool {
        self.media.is_playing()
    }

    pub fn eos(&self) -> bool {
        self.media.is_completed()
    }

    pub fn set_paused(&self, paused: bool) {
        if paused {
            self.media.pause();
        } else {
            self.media.play();
        }
    }

    /// Play again from the start.
    pub fn restart(&mut self) {
        self.media.play();
    }

    /// Jump to `to`, to the closest frame. Playback continues if it ended.
    pub fn seek(&mut self, to: Duration) {
        let ended = self.eos();
        self.media.seek(to);
        if ended {
            self.media.play();
        }
    }

    pub fn position(&self) -> Duration {
        self.media.position()
    }

    /// The length, once Android knows it.
    pub fn duration(&self) -> Option<Duration> {
        self.media.duration()
    }

    pub fn muted(&self) -> bool {
        self.muted
    }

    pub fn set_muted(&mut self, muted: bool) {
        self.muted = muted;
        self.apply_volume();
    }

    /// The volume, from 0 (silent) to 1 (unchanged).
    pub fn volume(&self) -> f64 {
        self.volume
    }

    pub fn set_volume(&mut self, volume: f64) {
        self.volume = volume;
        self.apply_volume();
    }

    fn apply_volume(&self) {
        let volume = if self.muted { 0. } else { self.volume };
        self.media.set_volume(volume as f32);
    }

    /// The size of the picture, turned upright; without one for sound.
    pub fn size(&self) -> Option<(u32, u32)> {
        let video = self.video?;
        Some(if video.rotation % 180 == 90 {
            (video.height, video.width)
        } else {
            (video.width, video.height)
        })
    }

    /// The video's frames, with how their samples become colours and the clockwise
    /// rotation that turns them upright; `None` for sound.
    pub fn frames(&self) -> Option<(Frames, Colors, u32)> {
        let video = self.video?;
        let matrix = match video.standard {
            ColorStandard::Bt709 => Some(YuvStandardMatrix::Bt709),
            ColorStandard::Bt601 => Some(YuvStandardMatrix::Bt601),
            ColorStandard::Bt2020 => Some(YuvStandardMatrix::Bt2020),
            ColorStandard::Unspecified => None,
        };
        let colors = Colors::of(matrix, video.full_range, video.width, video.height);
        Some((self.frames.clone(), colors, video.rotation))
    }
}

fn frame_of(frame: media_player::Frame) -> Frame {
    let plane = |plane: media_player::Plane| Plane {
        data: plane.data,
        row_stride: plane.row_stride,
        pixel_stride: plane.pixel_stride,
    };
    Frame {
        left: frame.left,
        top: frame.top,
        width: frame.width,
        height: frame.height,
        y: plane(frame.y),
        chroma: match frame.chroma {
            media_player::Chroma::Planar { u, v } => Chroma::Planar {
                u: plane(u),
                v: plane(v),
            },
            media_player::Chroma::UFirst(uv) => Chroma::UFirst(plane(uv)),
            media_player::Chroma::VFirst(vu) => Chroma::VFirst(plane(vu)),
        },
    }
}
