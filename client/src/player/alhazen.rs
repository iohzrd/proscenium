//! Playback on macOS and Windows with alhazen-core, which decodes with the system's own
//! decoders (VideoToolbox, Media Foundation) and pure-Rust ones (AV1, VP9, VP8, Opus,
//! Vorbis, FLAC, AAC, MP3), plays the sound through cpal and keeps the video in step with
//! it. Nothing has to be installed. A video's frames come as BGRA pictures, which the
//! player draws (`Clip::frame`).

use alhazen_core::{PlayerConfig, PlayerEvent, PlayerState, Source, VideoFrame};
use image::RgbaImage;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// The largest picture decoded, in pixels; a larger video is scaled down to it. A post
/// shows a video at most a few hundred pixels wide.
const MAX_PICTURE: (u32, u32) = (1920, 1080);

/// A video or sound file being played.
pub struct Clip {
    player: alhazen_core::Player,
    /// The frame drawn last, to tell a new one from it.
    shown: Option<Arc<[u8]>>,
    /// Keeps the silent output of a test playing.
    #[cfg(test)]
    _output: test_output::Device,
}

impl Clip {
    /// Open the file at `path` and start playing it, as a video or as sound. This blocks
    /// until the decoders are ready.
    pub fn open(path: &Path, _is_video: bool) -> Result<Self, String> {
        #[cfg(test)]
        let (audio_output, output) = test_output::device();
        #[cfg(not(test))]
        let audio_output = alhazen_core::audio::AudioOutputConfig::Default;
        let config = PlayerConfig {
            autoplay: true,
            audio_output,
            max_output_size: Some(MAX_PICTURE),
            ..PlayerConfig::default()
        };
        let player = alhazen_core::Player::open(Source::File(path.to_path_buf()), config)
            .map_err(|e| e.to_string())?;
        Ok(Self {
            player,
            shown: None,
            #[cfg(test)]
            _output: output,
        })
    }

    /// The error reported since the last call, after which it plays no more. Warnings are
    /// logged.
    pub fn poll(&mut self) -> Option<String> {
        let mut error = None;
        for event in self.player.events().try_iter() {
            match event {
                PlayerEvent::Error(e) => error = Some(e.to_string()),
                PlayerEvent::Warning(warning) => log::warn!("playing: {warning}"),
                _ => {}
            }
        }
        error
    }

    /// Whether it plays or is about to, so a pause shows at once.
    pub fn playing(&self) -> bool {
        matches!(
            self.player.state(),
            PlayerState::Loading | PlayerState::Buffering | PlayerState::Playing
        )
    }

    pub fn eos(&self) -> bool {
        matches!(self.player.state(), PlayerState::Ended)
    }

    pub fn set_paused(&self, paused: bool) {
        if paused {
            self.player.pause();
        } else {
            self.player.play();
        }
    }

    /// Play again from the start.
    pub fn restart(&mut self) {
        self.player.seek(Duration::ZERO);
        self.player.play();
    }

    /// Jump to `to`. Playback continues if it ended.
    pub fn seek(&mut self, to: Duration) {
        let ended = self.eos();
        self.player.seek(to);
        if ended {
            self.player.play();
        }
    }

    pub fn position(&self) -> Duration {
        self.player.position()
    }

    /// The length, once it is known.
    pub fn duration(&self) -> Option<Duration> {
        self.player
            .duration()
            .filter(|duration| !duration.is_zero())
    }

    pub fn muted(&self) -> bool {
        self.player.is_muted()
    }

    pub fn set_muted(&mut self, muted: bool) {
        self.player.set_muted(muted);
    }

    /// The volume, from 0 (silent) to 1 (unchanged).
    pub fn volume(&self) -> f64 {
        f64::from(self.player.volume())
    }

    pub fn set_volume(&mut self, volume: f64) {
        self.player.set_volume(volume as f32);
    }

    /// The size of the picture; without one for sound.
    pub fn size(&self) -> Option<(u32, u32)> {
        if !self.player.has_video() {
            return None;
        }
        self.player.video_size()
    }

    /// The frame due now, if it is not the one drawn last. Cheap: the picture is copied
    /// by `picture`, off the main thread.
    pub fn frame(&mut self) -> Option<Bgra> {
        let VideoFrame::Bgra {
            width,
            height,
            bgra,
            ..
        } = self.player.current_frame()?
        else {
            // Only BGRA is asked for (`PlayerConfig::frame_formats`).
            return None;
        };
        if self
            .shown
            .as_ref()
            .is_some_and(|shown| Arc::ptr_eq(shown, &bgra))
        {
            return None;
        }
        self.shown = Some(bgra.clone());
        Some(Bgra {
            width,
            height,
            bgra,
        })
    }
}

/// How long a poster's frame may take to decode.
const POSTER_TIMEOUT: Duration = Duration::from_secs(10);

/// A frame of the video at `path`, at `at` or halfway through a shorter video. This
/// blocks while it is decoded.
pub fn poster_frame(path: &Path, at: Duration) -> Result<RgbaImage, String> {
    let config = PlayerConfig {
        autoplay: false,
        audio_output: alhazen_core::audio::AudioOutputConfig::Disabled,
        max_output_size: Some(MAX_PICTURE),
        ..PlayerConfig::default()
    };
    let player = alhazen_core::Player::open(Source::File(path.to_path_buf()), config)
        .map_err(|e| e.to_string())?;
    if !player.has_video() {
        return Err("the video has no picture".into());
    }
    // Without seeking, the first frame.
    let at = match player.duration() {
        Some(duration) if player.is_seekable() => at.min(duration / 2),
        _ => Duration::ZERO,
    };
    if !at.is_zero() {
        player.seek(at);
    }
    first_frame(&player, at)
}

/// The first frame from `at` on that `player` decodes.
fn first_frame(player: &alhazen_core::Player, at: Duration) -> Result<RgbaImage, String> {
    // A frame's time may fall short of the position sought by a little rounding.
    let earliest = at.saturating_sub(Duration::from_millis(50));
    let deadline = std::time::Instant::now() + POSTER_TIMEOUT;
    while std::time::Instant::now() < deadline {
        for event in player.events().try_iter() {
            if let PlayerEvent::Error(e) = event {
                return Err(e.to_string());
            }
        }
        if let Some(VideoFrame::Bgra {
            width,
            height,
            bgra,
            pts,
        }) = player.current_frame()
            && pts >= earliest
        {
            let mut rgba = bgra.to_vec();
            for pixel in rgba.chunks_exact_mut(4) {
                pixel.swap(0, 2);
            }
            return RgbaImage::from_raw(width, height, rgba)
                .ok_or_else(|| "the frame is smaller than its size".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Err("decoding the frame took too long".into())
}

/// A decoded frame: tightly packed BGRA rows.
pub struct Bgra {
    width: u32,
    height: u32,
    bgra: Arc<[u8]>,
}

impl Bgra {
    /// The frame as a picture GPUI draws, whose images hold BGRA.
    pub fn picture(&self) -> Option<RgbaImage> {
        RgbaImage::from_raw(self.width, self.height, self.bgra.to_vec())
    }
}

/// Tests make no sound: the player plays into a `NullOutput`, which a thread pulls from as
/// a sound card would.
#[cfg(test)]
mod test_output {
    use alhazen_core::audio::{AudioOutputConfig, NullOutput};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    const RATE: u32 = 48_000;
    const PERIOD: Duration = Duration::from_millis(10);

    /// Stops pulling when dropped.
    pub struct Device(Arc<AtomicBool>);

    impl Drop for Device {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }

    pub fn device() -> (AudioOutputConfig, Device) {
        let output = NullOutput::new(RATE, 2);
        let stop = Arc::new(AtomicBool::new(false));
        let pulled = output.clone();
        let stopped = stop.clone();
        std::thread::spawn(move || {
            let frames = (RATE as u128 * PERIOD.as_millis() / 1000) as usize;
            while !stopped.load(Ordering::Relaxed) {
                pulled.render_realtime(frames, PERIOD);
                std::thread::sleep(PERIOD);
            }
        });
        (AudioOutputConfig::Null(output), Device(stop))
    }
}
