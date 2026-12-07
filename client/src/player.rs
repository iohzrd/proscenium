//! Video and audio attachments played in place: with GStreamer on the desktop
//! (`gstreamer.rs`) and with Android's `MediaPlayer` on Android (`android.rs`), whose
//! video frames are drawn as pictures (`frame.rs`).

use protocol::{BlobHash, MediaAttachment};
#[cfg(target_os = "android")]
mod android;
#[cfg(any(target_os = "android", test))]
mod frame;
#[cfg(not(target_os = "android"))]
mod gstreamer;

#[cfg(target_os = "android")]
use android::Clip;
#[cfg(not(target_os = "android"))]
use gstreamer::Clip;

use crate::bridge::Node;
use crate::scale;
use crate::util::fit;
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::{
    AnyElement, AppContext, Context, Entity, EventEmitter, IntoElement, ParentElement, Render,
    SharedString, Styled, Subscription, Task, TestSupportExt, Window, div, prelude::*, px, rems,
    size,
};
#[cfg(target_os = "android")]
use gpui_kit::{ObjectFit, RenderImage, StyledImage, img};
use node::api;
use node::error::AppError;
use std::path::{Path, PathBuf};
#[cfg(target_os = "android")]
use std::sync::Arc;
use std::time::Duration;

/// How often the shown position and play state follow the playback.
const CLOCK_INTERVAL: Duration = Duration::from_millis(250);

pub enum PlayerEvent {
    /// Playback started or resumed.
    Playing,
    /// The user closed the player.
    Closed,
}

/// An open clip with its seek bar, once its length is known, and its volume slider.
struct Ready {
    clip: Clip,
    seek: Option<(Entity<SliderState>, Subscription)>,
    volume: (Entity<SliderState>, Subscription),
    /// The seek bar is being dragged, so playback does not move it.
    scrubbing: bool,
}

enum State {
    Loading,
    Ready(Box<Ready>),
    Failed(SharedString),
}

/// What the controls show, to redraw only when it changes.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
struct Shown {
    playing: bool,
    /// The position in tenths of a second.
    tenths: u128,
    muted: bool,
}

/// One video or audio attachment: fetched into a file, opened and played, with
/// Play/Pause, a seek bar, the position, Mute, a volume slider and Close.
pub struct Player {
    attachment: MediaAttachment,
    /// The file the attachment is written to.
    path: Option<PathBuf>,
    state: State,
    shown: Shown,
    /// The latest frame of a video, drawn by GPUI.
    #[cfg(target_os = "android")]
    picture: Option<Arc<RenderImage>>,
    /// Turns the video's frames into `picture`.
    #[cfg(target_os = "android")]
    _frames: Task<()>,
    _task: Task<()>,
}

impl EventEmitter<PlayerEvent> for Player {}

impl Player {
    /// Write the attachment's blob to `path` and play it, or show why that cannot be done.
    /// With `redownload`, the blob is downloaded again from its provider, without the local
    /// copy.
    pub fn new(
        attachment: MediaAttachment,
        path: Result<PathBuf, String>,
        redownload: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let path = match path {
            Ok(path) => path,
            Err(error) => {
                return Self {
                    attachment,
                    path: None,
                    state: State::Failed(error.into()),
                    shown: Shown::default(),
                    #[cfg(target_os = "android")]
                    picture: None,
                    #[cfg(target_os = "android")]
                    _frames: Task::ready(()),
                    _task: Task::ready(()),
                };
            }
        };
        let ticket = attachment.ticket.clone();
        let target = path.clone();
        let fetch = Node::global(cx).call(move |state| async move {
            let path = target;
            let bytes = if redownload {
                api::refetch_blob_bytes(&state, ticket).await?
            } else {
                api::fetch_blob_bytes(&state, ticket, None).await?
            };
            tokio::fs::write(&path, bytes)
                .await
                .map_err(|e| AppError::Other(format!("writing {}: {e}", path.display())))?;
            Ok(path)
        });
        let is_video = attachment.mime_type.starts_with("video/");
        let task = cx.spawn_in(window, async move |this, cx| {
            let opened = match fetch.await {
                Ok(path) => {
                    cx.background_spawn(async move { Clip::open(&path, is_video) })
                        .await
                }
                Err(e) => Err(e.to_string()),
            };
            let Ok(true) = this.update_in(cx, |this, window, cx| this.opened(opened, window, cx))
            else {
                return;
            };
            loop {
                cx.background_executor().timer(CLOCK_INTERVAL).await;
                if this
                    .update_in(cx, |this, window, cx| this.follow(window, cx))
                    .is_err()
                {
                    return;
                }
            }
        });
        #[cfg(target_os = "android")]
        cx.on_release(|this, cx| {
            if let Some(picture) = this.picture.take() {
                cx.drop_image(picture, None);
            }
        })
        .detach();
        Self {
            attachment,
            path: Some(path),
            state: State::Loading,
            shown: Shown::default(),
            #[cfg(target_os = "android")]
            picture: None,
            #[cfg(target_os = "android")]
            _frames: Task::ready(()),
            _task: task,
        }
    }

    /// Take the opened clip, or the reason it did not open. Whether it opened.
    fn opened(
        &mut self,
        opened: Result<Clip, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let clip = match opened {
            Ok(clip) => clip,
            Err(error) => {
                log::warn!("opening {}: {error}", self.attachment.filename);
                self.state = State::Failed(format!("Cannot play this file: {error}").into());
                cx.notify();
                return false;
            }
        };
        let volume = cx.new(|_| {
            SliderState::new()
                .min(0.)
                .max(100.)
                .step(1.)
                .default_value((clip.volume() * 100.) as f32)
        });
        let on_volume = cx.subscribe_in(&volume, window, |this, _, event, _, _| {
            let (SliderEvent::Change(value) | SliderEvent::Release(value)) = event;
            if let State::Ready(ready) = &mut this.state {
                ready.clip.set_volume(f64::from(value.end()) / 100.);
            }
        });
        #[cfg(target_os = "android")]
        if let Some((frames, colors, rotation)) = clip.frames() {
            self._frames = cx.spawn(async move |this, cx| {
                show_frames(frames, colors, rotation, this, cx).await;
            });
        }
        self.state = State::Ready(Box::new(Ready {
            clip,
            seek: None,
            volume: (volume, on_volume),
            scrubbing: false,
        }));
        cx.emit(PlayerEvent::Playing);
        self.follow(window, cx);
        cx.notify();
        true
    }

    /// Follow the playback: note its end, add the seek bar once the length is known, move
    /// the seek bar along unless it is being dragged, and redraw what changed.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let State::Ready(ready) = &mut self.state else {
            return;
        };
        if let Some(error) = ready.clip.poll() {
            log::warn!("playing {}: {error}", self.attachment.filename);
            self.state = State::Failed(format!("Cannot play this file: {error}").into());
            cx.notify();
            return;
        }
        if ready.seek.is_none()
            && let Some(duration) = ready.clip.duration()
        {
            let slider = cx.new(|_| {
                SliderState::new()
                    .min(0.)
                    .max(duration.as_secs_f32())
                    .step(0.1)
            });
            let on_seek = cx.subscribe_in(&slider, window, |this, _, event, window, cx| {
                this.seek_event(event, window, cx);
            });
            ready.seek = Some((slider, on_seek));
        }
        if let Some((slider, _)) = &ready.seek
            && !ready.scrubbing
        {
            let position = ready.clip.position().as_secs_f32();
            if slider.read(cx).value().end() != position {
                slider.update(cx, |slider, cx| slider.set_value(position, window, cx));
            }
        }
        self.refresh(cx);
    }

    fn seek_event(&mut self, event: &SliderEvent, window: &mut Window, cx: &mut Context<Self>) {
        let State::Ready(ready) = &mut self.state else {
            return;
        };
        match event {
            SliderEvent::Change(_) => ready.scrubbing = true,
            SliderEvent::Release(value) => {
                ready.scrubbing = false;
                ready
                    .clip
                    .seek(Duration::from_secs_f32(value.end().max(0.)));
                self.follow(window, cx);
            }
        }
    }

    /// Redraw when the play state, the tenths of the position or the mute changed.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let State::Ready(ready) = &self.state else {
            return;
        };
        let shown = Shown {
            playing: ready.clip.playing(),
            tenths: ready.clip.position().as_millis() / 100,
            muted: ready.clip.muted(),
        };
        if shown != self.shown {
            self.shown = shown;
            cx.notify();
        }
    }

    /// Pause what plays, play what is paused and start again what ended.
    fn toggle(&mut self, cx: &mut Context<Self>) {
        let State::Ready(ready) = &mut self.state else {
            return;
        };
        if ready.clip.playing() {
            ready.clip.set_paused(true);
        } else {
            if ready.clip.eos() {
                ready.clip.restart();
            } else {
                ready.clip.set_paused(false);
            }
            cx.emit(PlayerEvent::Playing);
        }
        self.refresh(cx);
    }

    fn toggle_mute(&mut self, cx: &mut Context<Self>) {
        if let State::Ready(ready) = &mut self.state {
            let muted = !ready.clip.muted();
            ready.clip.set_muted(muted);
        }
        self.refresh(cx);
    }

    pub fn pause(&mut self, cx: &mut Context<Self>) {
        if let State::Ready(ready) = &self.state
            && ready.clip.playing()
        {
            ready.clip.set_paused(true);
            self.refresh(cx);
        }
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    #[cfg(all(test, not(target_os = "android")))]
    fn clip(&self) -> Option<&Clip> {
        match &self.state {
            State::Ready(ready) => Some(&ready.clip),
            State::Loading | State::Failed(_) => None,
        }
    }

    /// Whether it is open and playing; `None` while it loads or after it failed.
    #[cfg(all(test, not(target_os = "android")))]
    pub fn is_playing(&self) -> Option<bool> {
        self.clip().map(Clip::playing)
    }

    #[cfg(all(test, not(target_os = "android")))]
    pub fn position(&self) -> Option<Duration> {
        self.clip().map(Clip::position)
    }

    #[cfg(all(test, not(target_os = "android")))]
    pub fn volume(&self) -> Option<(f64, bool)> {
        self.clip().map(|clip| (clip.volume(), clip.muted()))
    }
}

impl Player {
    /// The element that draws the video's frames.
    #[cfg(not(target_os = "android"))]
    fn frame(&self, clip: &Clip, hash: &BlobHash) -> Option<AnyElement> {
        let video = clip.video()?.clone();
        Some(
            gpui_video_player::video(video)
                .id(format!("frame-{hash}"))
                .fill()
                .into_any_element(),
        )
    }

    /// The latest frame of the video, once one was drawn.
    #[cfg(target_os = "android")]
    fn frame(&self, _clip: &Clip, hash: &BlobHash) -> Option<AnyElement> {
        let picture = self.picture.clone()?;
        Some(
            img(picture)
                .id(SharedString::from(format!("frame-{hash}")))
                .size_full()
                .object_fit(ObjectFit::Fill)
                .into_any_element(),
        )
    }
}

/// Turn each frame of `frames` into the player's picture, on a background thread, always
/// from the latest frame. Frames that come while one is turned are skipped.
#[cfg(target_os = "android")]
async fn show_frames(
    mut frames: android::Frames,
    colors: frame::Colors,
    rotation: u32,
    this: gpui_kit::WeakEntity<Player>,
    cx: &mut gpui_kit::AsyncApp,
) {
    while frames.changed().await.is_ok() {
        let Some(frame) = frames.borrow_and_update().clone() else {
            continue;
        };
        let picture = cx
            .background_spawn(async move { frame::picture(&frame, colors, rotation) })
            .await;
        let picture = match picture {
            Ok(picture) => Arc::new(RenderImage::new([image::Frame::new(picture)])),
            Err(e) => {
                log::warn!("drawing a video frame: {e}");
                continue;
            }
        };
        let shown = this.update(cx, |this, cx| {
            if let Some(old) = this.picture.replace(picture) {
                cx.drop_image(old, None);
            }
            cx.notify();
        });
        if shown.is_err() {
            return;
        }
    }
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

impl Render for Player {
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
        let close = control(format!("player-close-{hash}"), "Close")
            .on_click(cx.listener(|_, _, _, cx| cx.emit(PlayerEvent::Closed)));
        let ready = match &self.state {
            State::Loading => {
                return div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Loading...")
                    .into_any_element();
            }
            State::Failed(error) => {
                return h_flex()
                    .gap_3()
                    .text_xs()
                    .child(
                        div()
                            .id(SharedString::from(format!("player-error-{hash}")))
                            .test_support()
                            .min_w_0()
                            .text_color(theme.danger)
                            .child(error.clone()),
                    )
                    .child(close)
                    .into_any_element();
            }
            State::Ready(ready) => ready,
        };
        let picture = ready.clip.size().map(|(width, height)| {
            let factor = scale::factor(cx);
            let shown =
                fit(size(width, height), size(px(480.), px(360.))).map(|length| length * factor);
            // In this wrapper a shrink-to-fit parent takes the box's height at its final
            // width rather than at `shown.width`, as with an image attachment.
            h_flex().min_w_0().max_w_full().child(
                div()
                    .id(SharedString::from(format!("video-{hash}")))
                    .test_support()
                    .w(shown.width)
                    .max_w_full()
                    .aspect_ratio(width as f32 / height as f32)
                    .bg(gpui_kit::black())
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| this.toggle(cx)))
                    .children(self.frame(&ready.clip, &hash)),
            )
        });
        let duration = ready.clip.duration();
        let position = ready.clip.position();
        let time = match duration {
            Some(duration) => format!("{} / {}", clock(position), clock(duration)),
            None => clock(position),
        };
        v_flex()
            .min_w_0()
            .max_w_full()
            .gap_1()
            .children(picture)
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .text_xs()
                    .child(
                        control(
                            format!("player-toggle-{hash}"),
                            if self.shown.playing { "Pause" } else { "Play" },
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.toggle(cx))),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("seek-{hash}")))
                            .test_support()
                            .flex_1()
                            .min_w(rems(3.))
                            .children(ready.seek.as_ref().map(|(slider, _)| {
                                Slider::new(slider).accessibility_label("Position")
                            })),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_color(theme.muted_foreground)
                            .child(time),
                    )
                    .child(
                        control(
                            format!("player-mute-{hash}"),
                            if self.shown.muted { "Unmute" } else { "Mute" },
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_mute(cx))),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("volume-{hash}")))
                            .test_support()
                            .flex_shrink_0()
                            .w(rems(3.5))
                            .child(Slider::new(&ready.volume.0).accessibility_label("Volume")),
                    )
                    .child(close),
            )
            .into_any_element()
    }
}

#[cfg(all(test, not(target_os = "android")))]
mod tests {
    use super::CLOCK_INTERVAL;
    use crate::app::AppView;
    use crate::app::tests::{click, open, shows};
    use crate::test_node::{TestNode, wait_until};
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{AnyWindowHandle, AppContext, Entity, SharedString, TestAppContext, point};
    use gpui_video_player::gst;
    use gpui_video_player::gst::prelude::*;
    use node::api;
    use protocol::MediaAttachment;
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

    /// Encode `seconds` of a test tone into an Ogg Vorbis file.
    fn ogg_file(dir: &Path, name: &str, seconds: u32) -> PathBuf {
        gst::init().expect("GStreamer");
        let path = dir.join(name);
        let pipeline = gst::parse::launch(&format!(
            "audiotestsrc num-buffers={} samplesperbuffer=4410 ! audio/x-raw,rate=44100 \
             ! audioconvert ! vorbisenc ! oggmux ! filesink location=\"{}\"",
            seconds * 10,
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

    /// Store `files` in the node and post them, returning their attachments.
    fn post_files(node: &mut TestNode, files: Vec<PathBuf>) -> Vec<MediaAttachment> {
        let attachments: Vec<_> = files
            .into_iter()
            .map(|path| {
                node.run(move |state| async move { api::add_blob_from_file(&state, &path).await })
            })
            .collect();
        let post = attachments.clone();
        node.run(move |state| async move {
            api::create_post(
                &state,
                api::NewPost {
                    content: "Clips".into(),
                    media: post,
                    ..Default::default()
                },
            )
            .await
        });
        attachments
    }

    /// What the player of `attachment` answers, if it is open.
    fn player<T>(
        app: &Entity<AppView>,
        attachment: &MediaAttachment,
        cx: &mut TestAppContext,
        read: impl FnOnce(&super::Player) -> Option<T>,
    ) -> Option<T> {
        app.read_with(cx, |app, cx| {
            read(app.cache().read(cx).player(&attachment.ticket)?.read(cx))
        })
    }

    /// Click the element `id` at `fraction` of its width, halfway down.
    fn click_across(window: AnyWindowHandle, id: &str, fraction: f32, cx: &mut TestAppContext) {
        let id = SharedString::from(id.to_string());
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let size = window.find(id.clone()).bounds().size;
            window.click_at(id, point(size.width * fraction, size.height / 2.), cx);
        })
        .expect("app window");
        cx.run_until_parked();
    }

    /// One attachment, as a post shows it.
    struct Attached {
        attachment: MediaAttachment,
        cache: Entity<crate::cache::Cache>,
    }

    impl gpui_kit::Render for Attached {
        fn render(
            &mut self,
            _: &mut gpui_kit::Window,
            cx: &mut gpui_kit::Context<Self>,
        ) -> impl gpui_kit::IntoElement {
            crate::post::attachment_view(&self.attachment, &self.cache, cx)
        }
    }

    /// Re-download fetches a played clip again from the node in its ticket and plays it in
    /// a new player, removing the old player's file.
    #[gpui_kit::test]
    fn a_played_clip_is_downloaded_again_from_its_provider(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let node = TestNode::start(cx);
        let peer = TestNode::start_peer();
        node.introduce(&peer);
        let dir = tempfile::tempdir().unwrap();
        let path = webm_file(dir.path(), "clip.webm", 30);
        let attachment =
            peer.run(move |state| async move { api::add_blob_from_file(&state, &path).await });
        let (hash, ticket) = (attachment.hash.clone(), attachment.ticket.clone());
        let cache = cx.new(crate::cache::Cache::new);
        let window: AnyWindowHandle = cx.update(|cx| {
            let cache = cache.clone();
            gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, |_, cx| {
                cx.new(|_| Attached { attachment, cache })
            })
            .expect("open test window")
            .0
        });
        cx.run_until_parked();
        let open_player = |cx: &mut TestAppContext| {
            cache.read_with(cx, |cache, _| cache.player(&ticket).cloned())
        };
        let playing = |player: &Entity<super::Player>, cx: &mut TestAppContext| {
            player.read_with(cx, |player, _| player.is_playing() == Some(true))
        };

        assert!(!shows(window, &format!("redownload-{hash}"), cx));
        click(window, &format!("play-{hash}"), cx);
        wait_until(cx, |cx| open_player(cx).is_some_and(|p| playing(&p, cx)));
        let first = open_player(cx).expect("a player");
        let first_file = first
            .read_with(cx, |player, _| player.path().map(Path::to_path_buf))
            .expect("a file");
        assert!(first_file.exists());

        click(window, &format!("redownload-{hash}"), cx);
        wait_until(cx, |cx| {
            open_player(cx).is_some_and(|p| p != first && playing(&p, cx))
        });
        assert!(!first_file.exists());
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
        let attachments = post_files(
            &mut node,
            vec![
                webm_file(dir.path(), "first.webm", 100),
                webm_file(dir.path(), "second.webm", 101),
                broken,
            ],
        );
        assert!(attachments.iter().all(|a| a.mime_type == "video/webm"));
        let hash = |n: usize| attachments[n].hash.clone();
        let (window, app) = open(cx, node.take_events());
        let playing = |n: usize, cx: &mut TestAppContext| {
            player(&app, &attachments[n], cx, |player| player.is_playing())
        };
        wait_until(cx, |cx| shows(window, &format!("play-{}", hash(0)), cx));

        // Play opens the video in place, playing.
        click(window, &format!("play-{}", hash(0)), cx);
        wait_until(cx, |cx| playing(0, cx) == Some(true));
        assert!(shows(window, &format!("video-{}", hash(0)), cx));
        assert!(!shows(window, &format!("play-{}", hash(0)), cx));

        // The toggle pauses and resumes it, as does a click on the picture.
        click(window, &format!("player-toggle-{}", hash(0)), cx);
        cx.run_until_parked();
        assert_eq!(playing(0, cx), Some(false));
        click(window, &format!("video-{}", hash(0)), cx);
        cx.run_until_parked();
        assert_eq!(playing(0, cx), Some(true));

        // A click halfway along the seek bar jumps to the middle of the ten seconds.
        click(window, &format!("player-toggle-{}", hash(0)), cx);
        click_across(window, &format!("seek-{}", hash(0)), 0.5, cx);
        wait_until(cx, |cx| {
            let position = player(&app, &attachments[0], cx, |player| player.position());
            position.is_some_and(|p| p > Duration::from_secs(3) && p < Duration::from_secs(7))
        });
        assert_eq!(playing(0, cx), Some(false));

        // Mute and the volume slider.
        let volume = |cx: &mut TestAppContext| player(&app, &attachments[0], cx, |p| p.volume());
        assert_eq!(volume(cx), Some((1.0, false)));
        click(window, &format!("player-mute-{}", hash(0)), cx);
        cx.run_until_parked();
        assert_eq!(volume(cx), Some((1.0, true)));
        click(window, &format!("player-mute-{}", hash(0)), cx);
        cx.run_until_parked();
        assert_eq!(volume(cx), Some((1.0, false)));
        click_across(window, &format!("volume-{}", hash(0)), 0.25, cx);
        let (level, _) = volume(cx).unwrap();
        assert!(level > 0.1 && level < 0.4, "{level}");

        // Starting another video pauses the first.
        click(window, &format!("player-toggle-{}", hash(0)), cx);
        cx.run_until_parked();
        assert_eq!(playing(0, cx), Some(true));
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
        click(window, &format!("player-close-{}", hash(0)), cx);
        cx.run_until_parked();
        assert_eq!(playing(0, cx), None);
        assert!(shows(window, &format!("play-{}", hash(0)), cx));
        assert!(shows(window, &format!("video-{}", hash(1)), cx));

        // What GStreamer cannot read shows why, until closed.
        click(window, &format!("play-{}", hash(2)), cx);
        wait_until(cx, |cx| {
            shows(window, &format!("player-error-{}", hash(2)), cx)
        });
        click(window, &format!("player-close-{}", hash(2)), cx);
        cx.run_until_parked();
        assert!(!shows(window, &format!("player-error-{}", hash(2)), cx));
        assert!(shows(window, &format!("play-{}", hash(2)), cx));
    }

    #[gpui_kit::test]
    fn sound_plays_seeks_and_starts_again_after_the_end(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        node.set_profile("Tess");
        let dir = tempfile::tempdir().unwrap();
        let attachments = post_files(
            &mut node,
            vec![
                ogg_file(dir.path(), "long.ogg", 20),
                ogg_file(dir.path(), "short.ogg", 1),
            ],
        );
        assert!(attachments.iter().all(|a| a.mime_type == "audio/ogg"));
        let hash = |n: usize| attachments[n].hash.clone();
        let (window, app) = open(cx, node.take_events());
        let playing = |n: usize, cx: &mut TestAppContext| {
            player(&app, &attachments[n], cx, |player| player.is_playing())
        };
        let position = |n: usize, cx: &mut TestAppContext| {
            player(&app, &attachments[n], cx, |player| player.position())
        };
        wait_until(cx, |cx| shows(window, &format!("play-{}", hash(0)), cx));

        // It plays, with no picture, and pauses.
        click(window, &format!("play-{}", hash(0)), cx);
        wait_until(cx, |cx| playing(0, cx) == Some(true));
        assert!(!shows(window, &format!("video-{}", hash(0)), cx));
        wait_until(cx, |cx| position(0, cx) > Some(Duration::from_millis(100)));
        click(window, &format!("player-toggle-{}", hash(0)), cx);
        cx.run_until_parked();
        assert_eq!(playing(0, cx), Some(false));

        // Seeking three quarters along lands near 15 of the 20 seconds, still paused.
        click_across(window, &format!("seek-{}", hash(0)), 0.75, cx);
        wait_until(cx, |cx| {
            position(0, cx)
                .is_some_and(|p| p > Duration::from_secs(12) && p < Duration::from_secs(18))
        });
        assert_eq!(playing(0, cx), Some(false));

        // A one-second sound ends; Play then starts it again from the start.
        click(window, &format!("play-{}", hash(1)), cx);
        wait_until(cx, |cx| {
            cx.executor().advance_clock(CLOCK_INTERVAL);
            playing(1, cx) == Some(false)
        });
        click(window, &format!("player-toggle-{}", hash(1)), cx);
        cx.run_until_parked();
        assert_eq!(playing(1, cx), Some(true));
        assert!(position(1, cx) < Some(Duration::from_millis(900)));

        click(window, &format!("player-close-{}", hash(1)), cx);
        cx.run_until_parked();
        assert_eq!(playing(1, cx), None);
    }
}
