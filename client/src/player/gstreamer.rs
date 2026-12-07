//! Playback on the desktop with GStreamer: video through the vendored
//! gpui-video-player, sound through a `playbin` of its own. GStreamer is needed at run
//! time.

use gpui_video_player::gst::prelude::*;
use gpui_video_player::{Url, Video, VideoOptions, gst};
use std::path::Path;
use std::time::Duration;

/// How long opening a file may wait for GStreamer to start playing it.
const OPEN_TIMEOUT: gst::ClockTime = gst::ClockTime::from_seconds(5);

/// The `gst-launch` description of the audio sink, or `None` for the system's output.
/// Tests make no sound.
#[cfg(not(test))]
const AUDIO_SINK: Option<&str> = None;
#[cfg(test)]
const AUDIO_SINK: Option<&str> = Some("fakesink sync=true");

/// A sound file played by a `playbin`. A picture in it, such as cover art, is not shown.
pub struct Audio {
    playbin: gst::Element,
    eos: bool,
}

impl Audio {
    /// Open `uri` and start playing it. This blocks until it plays, for up to five seconds.
    fn open(uri: &Url) -> Result<Self, String> {
        gst::init().map_err(|e| e.to_string())?;
        let make = |factory: &str| {
            gst::ElementFactory::make(factory)
                .build()
                .map_err(|e| format!("{factory}: {e}"))
        };
        let playbin = make("playbin")?;
        playbin.set_property("uri", uri.as_str());
        playbin.set_property("video-sink", make("fakesink")?);
        if let Some(sink) = AUDIO_SINK {
            let sink = gst::parse::bin_from_description(sink, true).map_err(|e| e.to_string())?;
            playbin.set_property("audio-sink", sink);
        }
        let audio = Self {
            playbin,
            eos: false,
        };
        let started = audio
            .playbin
            .set_state(gst::State::Playing)
            .and_then(|_| audio.playbin.state(OPEN_TIMEOUT).0);
        if started.is_err() {
            return Err(audio
                .error()
                .unwrap_or_else(|| "GStreamer could not play it".into()));
        }
        Ok(audio)
    }

    /// The first error GStreamer reported and nobody read yet.
    fn error(&self) -> Option<String> {
        let message = self
            .playbin
            .bus()?
            .pop_filtered(&[gst::MessageType::Error])?;
        match message.view() {
            gst::MessageView::Error(e) => Some(e.error().to_string()),
            _ => None,
        }
    }

    /// Note the end of the stream, and log errors, reported since the last call.
    fn poll(&mut self) {
        let Some(bus) = self.playbin.bus() else {
            return;
        };
        while let Some(message) =
            bus.pop_filtered(&[gst::MessageType::Eos, gst::MessageType::Error])
        {
            match message.view() {
                gst::MessageView::Eos(_) => self.eos = true,
                gst::MessageView::Error(e) => log::warn!("playing sound: {}", e.error()),
                _ => {}
            }
        }
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        if let Err(e) = self.playbin.set_state(gst::State::Null) {
            log::warn!("stopping sound: {e}");
        }
    }
}

/// What a player plays. Both are a `playbin` underneath, which answers for the state,
/// position, duration, mute and volume.
pub enum Clip {
    Video(Video),
    Audio(Audio),
}

impl Clip {
    /// Open the file at `path` and start playing it, as a video or as sound. This blocks
    /// until it plays, for up to five seconds.
    pub fn open(path: &Path, is_video: bool) -> Result<Self, String> {
        let uri = Url::from_file_path(path)
            .map_err(|()| format!("{} is not an absolute path", path.display()))?;
        if is_video {
            let options = VideoOptions {
                audio_sink: AUDIO_SINK.map(String::from),
                ..VideoOptions::default()
            };
            Video::new_with_options(&uri, options)
                .map(Self::Video)
                .map_err(|e| e.to_string())
        } else {
            Audio::open(&uri).map(Self::Audio)
        }
    }

    /// Note what happened since the last call; GStreamer's errors are logged.
    pub fn poll(&mut self) -> Option<String> {
        if let Self::Audio(audio) = self {
            audio.poll();
        }
        None
    }

    /// The size of the picture, without one for sound.
    pub fn size(&self) -> Option<(u32, u32)> {
        match self {
            Self::Video(video) => {
                let (width, height) = video.size();
                Some((width.max(1) as u32, height.max(1) as u32))
            }
            Self::Audio(_) => None,
        }
    }

    /// The video, for its element to draw its frames.
    pub fn video(&self) -> Option<&Video> {
        match self {
            Self::Video(video) => Some(video),
            Self::Audio(_) => None,
        }
    }

    fn playbin(&self) -> gst::Element {
        match self {
            Self::Video(video) => video.pipeline().upcast(),
            Self::Audio(audio) => audio.playbin.clone(),
        }
    }

    pub fn eos(&self) -> bool {
        match self {
            Self::Video(video) => video.eos(),
            Self::Audio(audio) => audio.eos,
        }
    }

    /// Whether it plays or is about to: the state the pipeline is changing to counts, so a
    /// pause shows at once.
    pub fn playing(&self) -> bool {
        let (_, current, pending) = self.playbin().state(gst::ClockTime::ZERO);
        let target = if pending == gst::State::VoidPending {
            current
        } else {
            pending
        };
        target == gst::State::Playing && !self.eos()
    }

    pub fn set_paused(&self, paused: bool) {
        match self {
            Self::Video(video) => video.set_paused(paused),
            Self::Audio(audio) => {
                let state = if paused {
                    gst::State::Paused
                } else {
                    gst::State::Playing
                };
                if let Err(e) = audio.playbin.set_state(state) {
                    log::warn!("setting sound to {state:?}: {e}");
                }
            }
        }
    }

    /// Play again from the start.
    pub fn restart(&mut self) {
        match self {
            Self::Video(video) => {
                if let Err(e) = video.restart_stream() {
                    log::warn!("restarting video: {e}");
                }
            }
            Self::Audio(_) => {
                self.seek(Duration::ZERO);
                self.set_paused(false);
            }
        }
    }

    /// Jump to `to`, exactly rather than to a key frame. Playback continues if it ended.
    pub fn seek(&mut self, to: Duration) {
        let result = match self {
            Self::Video(video) => video.seek(to, true).map_err(|e| e.to_string()),
            Self::Audio(audio) => {
                audio.eos = false;
                audio
                    .playbin
                    .seek_simple(
                        gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE,
                        gst::ClockTime::from_nseconds(to.as_nanos() as u64),
                    )
                    .map_err(|e| e.to_string())
            }
        };
        if let Err(e) = result {
            log::warn!("seeking to {to:?}: {e}");
        }
    }

    pub fn position(&self) -> Duration {
        self.playbin()
            .query_position::<gst::ClockTime>()
            .map_or(Duration::ZERO, Duration::from)
    }

    /// The length, once GStreamer knows it.
    pub fn duration(&self) -> Option<Duration> {
        self.playbin()
            .query_duration::<gst::ClockTime>()
            .map(Duration::from)
            .filter(|duration| !duration.is_zero())
    }

    pub fn muted(&self) -> bool {
        self.playbin().property("mute")
    }

    pub fn set_muted(&self, muted: bool) {
        self.playbin().set_property("mute", muted);
    }

    /// The volume, from 0 (silent) to 1 (unchanged).
    pub fn volume(&self) -> f64 {
        self.playbin().property("volume")
    }

    pub fn set_volume(&self, volume: f64) {
        self.playbin().set_property("volume", volume);
    }
}
