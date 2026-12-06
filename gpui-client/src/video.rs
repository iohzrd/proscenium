//! Video attachments played in place by the vendored GStreamer player. Desktop only: the
//! player needs GStreamer at run time.

use crate::node::Node;
use crate::util::fit;
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::{
    Context, EventEmitter, IntoElement, ParentElement, Render, SharedString, Styled, Task,
    TestSupportExt, Window, div, prelude::*, px, size,
};
use gpui_video_player::gst::prelude::ElementExt;
use gpui_video_player::{Url, Video, gst, video};
use proscenium_core::api;
use proscenium_core::error::AppError;
use proscenium_types::MediaAttachment;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How often the shown position and play state follow the video.
const CLOCK_INTERVAL: Duration = Duration::from_millis(250);

pub enum PlayerEvent {
    /// The video started or resumed playing.
    Playing,
    /// The user closed the player.
    Closed,
}

enum State {
    Loading,
    Ready(Video),
    Failed(SharedString),
}

/// What the controls show, to redraw only when it changes.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Shown {
    playing: bool,
    seconds: u64,
}

/// One video attachment: fetched into a file, opened with GStreamer and played, with
/// Play/Pause, the position and Close below it.
pub struct VideoPlayer {
    attachment: MediaAttachment,
    /// The file the video is written to.
    path: Option<PathBuf>,
    state: State,
    shown: Shown,
    _task: Task<()>,
}

impl EventEmitter<PlayerEvent> for VideoPlayer {}

impl VideoPlayer {
    /// Write the attachment's blob to `path` and play it, or show why that cannot be done.
    pub fn new(
        attachment: MediaAttachment,
        path: Result<PathBuf, String>,
        cx: &mut Context<Self>,
    ) -> Self {
        let shown = Shown {
            playing: false,
            seconds: 0,
        };
        let path = match path {
            Ok(path) => path,
            Err(error) => {
                return Self {
                    attachment,
                    path: None,
                    state: State::Failed(error.into()),
                    shown,
                    _task: Task::ready(()),
                };
            }
        };
        let ticket = attachment.ticket.clone();
        let target = path.clone();
        let fetch = Node::global(cx).call(move |state| async move {
            let path = target;
            let bytes = api::fetch_blob_bytes(&state, ticket, None).await?;
            tokio::fs::write(&path, bytes)
                .await
                .map_err(|e| AppError::Other(format!("writing {}: {e}", path.display())))?;
            Ok(path)
        });
        let task = cx.spawn(async move |this, cx| {
            let opened = match fetch.await {
                Ok(path) => cx.background_spawn(async move { open(&path) }).await,
                Err(e) => Err(e.to_string()),
            };
            let Ok(true) = this.update(cx, |this, cx| this.opened(opened, cx)) else {
                return;
            };
            loop {
                cx.background_executor().timer(CLOCK_INTERVAL).await;
                if this.update(cx, |this, cx| this.follow(cx)).is_err() {
                    return;
                }
            }
        });
        Self {
            attachment,
            path: Some(path),
            state: State::Loading,
            shown,
            _task: task,
        }
    }

    /// Take the opened video, or the reason it did not open. Whether it opened.
    fn opened(&mut self, opened: Result<Video, String>, cx: &mut Context<Self>) -> bool {
        let ready = match opened {
            Ok(video) => {
                self.state = State::Ready(video);
                cx.emit(PlayerEvent::Playing);
                true
            }
            Err(error) => {
                log::warn!("opening video {}: {error}", self.attachment.filename);
                self.state = State::Failed(format!("Cannot play this video: {error}").into());
                false
            }
        };
        self.follow(cx);
        cx.notify();
        ready
    }

    /// Redraw when the play state or the whole seconds of the position changed.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let State::Ready(video) = &self.state else {
            return;
        };
        let shown = Shown {
            playing: playing(video),
            seconds: video.position().as_secs(),
        };
        if shown != self.shown {
            self.shown = shown;
            cx.notify();
        }
    }

    /// Pause a playing video, play a paused one and start an ended one again.
    fn toggle(&mut self, cx: &mut Context<Self>) {
        let State::Ready(video) = &self.state else {
            return;
        };
        if playing(video) {
            video.set_paused(true);
        } else {
            if video.eos() {
                if let Err(e) = video.restart_stream() {
                    log::warn!("restarting video {}: {e}", self.attachment.filename);
                }
            } else {
                video.set_paused(false);
            }
            cx.emit(PlayerEvent::Playing);
        }
        self.follow(cx);
    }

    pub fn pause(&mut self, cx: &mut Context<Self>) {
        if let State::Ready(video) = &self.state
            && playing(video)
        {
            video.set_paused(true);
            self.follow(cx);
        }
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Whether the video is open and playing; `None` while it loads or after it failed.
    #[cfg(test)]
    pub fn is_playing(&self) -> Option<bool> {
        match &self.state {
            State::Ready(video) => Some(playing(video)),
            State::Loading | State::Failed(_) => None,
        }
    }
}

/// Whether `video` plays or is about to: the pipeline state it is changing to counts, so
/// a pause shows at once.
fn playing(video: &Video) -> bool {
    let (_, current, pending) = video.pipeline().state(gst::ClockTime::ZERO);
    let target = if pending == gst::State::VoidPending {
        current
    } else {
        pending
    };
    target == gst::State::Playing && !video.eos()
}

/// Open the video file at `path` and start playing it. This blocks until GStreamer knows
/// the video's size, for up to five seconds.
fn open(path: &Path) -> Result<Video, String> {
    let uri = Url::from_file_path(path)
        .map_err(|()| format!("{} is not an absolute path", path.display()))?;
    Video::new(&uri).map_err(|e| e.to_string())
}

/// `m:ss`, or `h:mm:ss` from an hour on.
fn clock(time: Duration) -> String {
    let seconds = time.as_secs();
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

impl Render for VideoPlayer {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let hash = self.attachment.hash.clone();
        let control = |id: String, label: &'static str| {
            div()
                .id(SharedString::from(id))
                .test_support()
                .flex_shrink_0()
                .text_color(theme.link)
                .cursor_pointer()
                .child(label)
        };
        let close = control(format!("video-close-{hash}"), "Close")
            .on_click(cx.listener(|_, _, _, cx| cx.emit(PlayerEvent::Closed)));
        let clip = match &self.state {
            State::Loading => {
                return div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Loading video...")
                    .into_any_element();
            }
            State::Failed(error) => {
                return h_flex()
                    .gap_3()
                    .text_xs()
                    .child(
                        div()
                            .id(SharedString::from(format!("video-error-{hash}")))
                            .test_support()
                            .min_w_0()
                            .text_color(theme.danger)
                            .child(error.clone()),
                    )
                    .child(close)
                    .into_any_element();
            }
            State::Ready(video) => video.clone(),
        };
        let (width, height) = clip.size();
        let (width, height) = (width.max(1) as u32, height.max(1) as u32);
        let shown = fit(size(width, height), size(px(480.), px(360.)));
        v_flex()
            .min_w_0()
            .max_w_full()
            .gap_1()
            .child(
                div()
                    .id(SharedString::from(format!("video-{hash}")))
                    .test_support()
                    .w(shown.width)
                    .max_w_full()
                    .aspect_ratio(width as f32 / height as f32)
                    .bg(gpui_kit::black())
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| this.toggle(cx)))
                    .child(video(clip.clone()).id(format!("frame-{hash}")).fill()),
            )
            .child(
                h_flex()
                    .gap_3()
                    .text_xs()
                    .child(
                        control(
                            format!("video-toggle-{hash}"),
                            if self.shown.playing { "Pause" } else { "Play" },
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.toggle(cx))),
                    )
                    .child(div().text_color(theme.muted_foreground).child(format!(
                        "{} / {}",
                        clock(clip.position()),
                        clock(clip.duration())
                    )))
                    .child(close),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use crate::app::tests::{click, open, shows};
    use crate::test_node::{TestNode, wait_until};
    use gpui_kit::TestAppContext;
    use gpui_video_player::gst;
    use gpui_video_player::gst::prelude::*;
    use proscenium_core::api;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    /// Encode `frames` frames of a 64x48 test pattern at 10 per second into a WebM file.
    fn webm_file(dir: &Path, name: &str, frames: u32) -> PathBuf {
        gst::init().expect("GStreamer");
        let path = dir.join(name);
        let pipeline = gst::parse::launch(&format!(
            "videotestsrc num-buffers={frames} ! video/x-raw,width=64,height=48,framerate=10/1 \
             ! vp8enc ! webmmux ! filesink location=\"{}\"",
            path.display()
        ))
        .expect("encoding pipeline");
        pipeline.set_state(gst::State::Playing).expect("encode");
        let bus = pipeline.bus().expect("bus");
        for message in bus.iter_timed(gst::ClockTime::from_seconds(30)) {
            match message.view() {
                gst::MessageView::Eos(_) => break,
                gst::MessageView::Error(e) => panic!("encoding failed: {}", e.error()),
                _ => {}
            }
        }
        pipeline.set_state(gst::State::Null).expect("stop encoding");
        path
    }

    #[test]
    fn the_clock_shows_minutes_and_hours_from_an_hour_on() {
        let clock = |seconds| super::clock(Duration::from_secs(seconds));
        assert_eq!(clock(0), "0:00");
        assert_eq!(clock(65), "1:05");
        assert_eq!(clock(3599), "59:59");
        assert_eq!(clock(3600 + 62), "1:01:02");
    }

    #[gpui_kit::test]
    fn videos_play_in_place_one_at_a_time(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        node.set_profile("Tess");
        let dir = tempfile::tempdir().unwrap();
        let broken = dir.path().join("broken.webm");
        std::fs::write(&broken, b"not a video").unwrap();
        let files = [
            webm_file(dir.path(), "first.webm", 100),
            webm_file(dir.path(), "second.webm", 101),
            broken,
        ];
        let attachments: Vec<_> = files
            .into_iter()
            .map(|path| {
                node.run(move |state| async move { api::add_blob_from_file(&state, &path).await })
            })
            .collect();
        assert!(attachments.iter().all(|a| a.mime_type == "video/webm"));
        let hash = |n: usize| attachments[n].hash.clone();
        let ticket = |n: usize| attachments[n].ticket.clone();
        let post = attachments.clone();
        node.run(move |state| async move {
            api::create_post(&state, "Clips".into(), Some(post), None, None, None, None).await
        });
        let (window, app) = open(cx, node.take_events());
        let playing = |n: usize, cx: &mut TestAppContext| {
            app.read_with(cx, |app, cx| {
                let player = app.cache().read(cx).video(&ticket(n))?;
                player.read(cx).is_playing()
            })
        };
        wait_until(cx, |cx| shows(window, &format!("play-{}", hash(0)), cx));

        // Play opens the video in place, playing.
        click(window, &format!("play-{}", hash(0)), cx);
        wait_until(cx, |cx| playing(0, cx) == Some(true));
        assert!(shows(window, &format!("video-{}", hash(0)), cx));
        assert!(!shows(window, &format!("play-{}", hash(0)), cx));

        // The toggle pauses and resumes it, as does a click on the picture.
        click(window, &format!("video-toggle-{}", hash(0)), cx);
        cx.run_until_parked();
        assert_eq!(playing(0, cx), Some(false));
        click(window, &format!("video-{}", hash(0)), cx);
        cx.run_until_parked();
        assert_eq!(playing(0, cx), Some(true));

        // Starting another video pauses the first.
        click(window, &format!("play-{}", hash(1)), cx);
        wait_until(cx, |cx| playing(1, cx) == Some(true));
        assert_eq!(playing(0, cx), Some(false));

        // Leaving the page pauses it.
        app.update(cx, |app, cx| {
            app.show_messages(cx);
        });
        cx.run_until_parked();
        assert_eq!(playing(1, cx), Some(false));
        click(window, "nav-feed", cx);
        cx.run_until_parked();

        // Close takes the player away and offers Play again.
        click(window, &format!("video-close-{}", hash(0)), cx);
        cx.run_until_parked();
        assert_eq!(playing(0, cx), None);
        assert!(shows(window, &format!("play-{}", hash(0)), cx));
        assert!(shows(window, &format!("video-{}", hash(1)), cx));

        // What GStreamer cannot read shows why, until closed.
        click(window, &format!("play-{}", hash(2)), cx);
        wait_until(cx, |cx| {
            shows(window, &format!("video-error-{}", hash(2)), cx)
        });
        click(window, &format!("video-close-{}", hash(2)), cx);
        cx.run_until_parked();
        assert!(!shows(window, &format!("video-error-{}", hash(2)), cx));
        assert!(shows(window, &format!("play-{}", hash(2)), cx));
    }
}
