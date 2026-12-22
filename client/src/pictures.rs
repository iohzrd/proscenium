//! Pictures decoded at the size they are drawn at. A view draws a picture with `source`;
//! the first draw decodes it from its blob in the background, at most `DECODING` at a
//! time. Once the decoded pixels pass the budget, the pictures not on screen that were
//! drawn longest ago are released; one drawn again is decoded again. GPUI removes the atlas
//! texture of a released picture once nothing holds its image. A picture downloaded again
//! (`replace`) is decoded from the downloaded bytes, which are kept. A picture is decoded
//! from the stored blob only: one removed from the device since it loaded (by the media
//! cleanup) is not downloaded again here, behind the user's settings, but reported
//! (`NotStored`).

use crate::bridge::Node;
use crate::scale;
use crate::util::fit;
use gpui_kit::{
    App, Context, EntityId, ImageCacheError, ImageSource, Pixels, RenderImage, SharedString, Size,
    Task, WeakEntity, Window, px, size,
};
use image::codecs::gif::GifDecoder;
use image::codecs::webp::WebPDecoder;
use image::imageops::FilterType;
use image::metadata::Orientation;
use image::{AnimationDecoder, DynamicImage, Frame, ImageDecoder, ImageReader, Rgba};
use node::api;
use std::collections::HashMap;
use std::io::Cursor;
use std::sync::Arc;

/// Bytes of decoded pixels kept.
const BUDGET: usize = 64 << 20;

/// The most bytes the frames of one animation may take; a longer animation keeps only
/// its first frame.
const ANIMATION_MAX: usize = BUDGET / 4;

/// The blob of a picture drawn is no longer stored on the device.
pub struct NotStored(pub SharedString);

impl gpui_kit::EventEmitter<NotStored> for Pictures {}

/// Pictures decoded at once. Each holds its full-size decode while it is resized.
const DECODING: usize = 2;

/// The largest box a picture in a post or a message is drawn in, before the scale.
const PREVIEW_MAX: Size<Pixels> = Size {
    width: px(480.),
    height: px(360.),
};

/// The side of the largest avatar, in rems.
const AVATAR_REMS: f32 = 5.;

/// Where a picture is drawn, which sets the size it is decoded at.
#[derive(Clone, Copy)]
pub enum Fit {
    /// In a post or a message, in the box `preview_box` gives.
    Preview,
    /// In an avatar, which it covers at the largest avatar size.
    Avatar,
    /// In the lightbox, at most the size of the display.
    Full,
}

/// The box a picture of `natural` pixels is drawn in, in a post or a message.
pub fn preview_box(natural: Size<u32>, cx: &App) -> Size<Pixels> {
    let factor = scale::factor(cx);
    fit(natural, PREVIEW_MAX).map(|length| length * factor)
}

/// The picture in the blob `ticket`, of `natural` pixels, decoded for `fit`.
pub fn source(
    pictures: WeakEntity<Pictures>,
    ticket: SharedString,
    natural: Size<u32>,
    fit: Fit,
) -> ImageSource {
    ImageSource::Custom(Arc::new(move |window, cx| {
        let key = Key {
            ticket: ticket.clone(),
            size: decoded_size(natural, fit, window, cx),
        };
        let view = window.current_view();
        pictures
            .update(cx, |pictures, cx| pictures.load(key, view, cx))
            .unwrap_or_else(|_| Some(Err(ImageCacheError::Asset("closed".into()))))
    }))
}

/// The size in device pixels a picture of `natural` pixels is decoded at for `fit`: the
/// size it is drawn at, and never larger than `natural`.
fn decoded_size(natural: Size<u32>, fit: Fit, window: &Window, cx: &App) -> Size<u32> {
    let device = window.scale_factor();
    let (width, height) = (natural.width as f32, natural.height as f32);
    let factor = match fit {
        Fit::Preview => preview_box(natural, cx).width.as_f32() * device / width,
        Fit::Avatar => AVATAR_REMS * window.rem_size().as_f32() * device / width.min(height),
        Fit::Full => {
            let room = window
                .display(cx)
                .map_or(window.viewport_size(), |display| display.bounds().size);
            (room.width.as_f32() * device / width).min(room.height.as_f32() * device / height)
        }
    }
    .min(1.);
    size(
        ((width * factor).round() as u32).max(1),
        ((height * factor).round() as u32).max(1),
    )
}

/// A picture decoded at a size.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    ticket: SharedString,
    size: Size<u32>,
}

enum State {
    /// Waiting for a decoding slot.
    Queued,
    Decoding {
        _task: Task<()>,
    },
    Ready(Arc<RenderImage>),
    Failed(SharedString),
}

struct Entry {
    state: State,
    /// The draw that drew it last.
    drawn: u64,
    /// Views that drew it before it was decoded, which redraw once it is.
    views: Vec<EntityId>,
}

/// The decoded pictures, for every window.
pub struct Pictures {
    entries: HashMap<Key, Entry>,
    /// The encoded pictures downloaded again, by ticket, decoded instead of the blobs.
    replaced: HashMap<SharedString, Arc<Vec<u8>>>,
    /// Bytes of the pixels of the decoded pictures.
    bytes: usize,
    budget: usize,
    /// Draws counted so far. A draw is every picture loaded between two turns of the
    /// event loop: one frame, or the frames of several windows drawn together.
    draw: u64,
    /// Ends the draw in progress on the next turn of the event loop.
    ending: Option<Task<()>>,
}

impl Pictures {
    pub fn new(_: &mut Context<Self>) -> Self {
        Self::with_budget(BUDGET)
    }

    fn with_budget(budget: usize) -> Self {
        Self {
            entries: HashMap::new(),
            replaced: HashMap::new(),
            bytes: 0,
            budget,
            draw: 0,
            ending: None,
        }
    }

    /// The picture `key` drawn by `view`: `None` while it is decoded.
    fn load(
        &mut self,
        key: Key,
        view: EntityId,
        cx: &mut Context<Self>,
    ) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
        if self.ending.is_none() {
            self.draw += 1;
            self.ending = Some(cx.spawn(async move |this, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.ending = None;
                    this.start(cx);
                    this.trim();
                });
            }));
        }
        let entry = self.entries.entry(key).or_insert_with(|| Entry {
            state: State::Queued,
            drawn: 0,
            views: Vec::new(),
        });
        entry.drawn = self.draw;
        match &entry.state {
            State::Ready(image) => Some(Ok(image.clone())),
            State::Failed(error) => Some(Err(ImageCacheError::Asset(error.clone()))),
            State::Queued | State::Decoding { .. } => {
                if !entry.views.contains(&view) {
                    entry.views.push(view);
                }
                None
            }
        }
    }

    /// Forget the queued pictures the last draw left out, and start decoding queued ones
    /// while fewer than `DECODING` are decoding.
    fn start(&mut self, cx: &mut Context<Self>) {
        let draw = self.draw;
        self.entries
            .retain(|_, entry| !matches!(entry.state, State::Queued) || entry.drawn == draw);
        let decoding = self
            .entries
            .values()
            .filter(|entry| matches!(entry.state, State::Decoding { .. }))
            .count();
        let queued: Vec<Key> = self
            .entries
            .iter()
            .filter(|(_, entry)| matches!(entry.state, State::Queued))
            .map(|(key, _)| key.clone())
            .take(DECODING.saturating_sub(decoding))
            .collect();
        for key in queued {
            let replaced = self.replaced.get(&key.ticket).cloned();
            let task = decode(key.clone(), replaced, cx);
            if let Some(entry) = self.entries.get_mut(&key) {
                entry.state = State::Decoding { _task: task };
            }
        }
    }

    fn decoded(
        &mut self,
        key: Key,
        result: Result<Arc<RenderImage>, SharedString>,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.entries.get_mut(&key) else {
            return;
        };
        entry.state = match result {
            Ok(image) => {
                self.bytes += pixel_bytes(&image);
                State::Ready(image)
            }
            Err(error) => {
                log::warn!("decoding a picture: {error}");
                State::Failed(error)
            }
        };
        for view in std::mem::take(&mut entry.views) {
            App::notify(cx, view);
        }
        self.start(cx);
        self.trim();
    }

    /// Release the decoded pictures the last draw left out, drawn longest ago first,
    /// while the pixels pass the budget. Runs between draws, so that no picture is
    /// released while a window draws it.
    fn trim(&mut self) {
        if self.bytes <= self.budget {
            return;
        }
        let mut released: Vec<(u64, Key)> = self
            .entries
            .iter()
            .filter(|(_, entry)| matches!(entry.state, State::Ready(_)) && entry.drawn < self.draw)
            .map(|(key, entry)| (entry.drawn, key.clone()))
            .collect();
        released.sort_unstable_by_key(|(drawn, _)| *drawn);
        for (_, key) in released {
            if self.bytes <= self.budget {
                break;
            }
            if let Some(Entry {
                state: State::Ready(image),
                ..
            }) = self.entries.remove(&key)
            {
                self.bytes -= pixel_bytes(&image);
            }
        }
    }

    /// Decode the picture in `ticket` from `encoded` from now on, as after it was downloaded
    /// again, and forget its decoded sizes, so that each is decoded again when drawn.
    /// Forget every decode of `ticket`, failed ones too, so that its next draw decodes
    /// its blob again: it was downloaded again after it failed.
    pub fn forget(&mut self, ticket: &str) {
        let bytes = &mut self.bytes;
        self.entries.retain(|key, entry| {
            if key.ticket != ticket {
                return true;
            }
            if let State::Ready(image) = &entry.state {
                *bytes -= pixel_bytes(image);
            }
            false
        });
    }

    pub fn replace(&mut self, ticket: &str, encoded: Vec<u8>) {
        let ticket = SharedString::from(ticket.to_string());
        let stale: Vec<Key> = self
            .entries
            .keys()
            .filter(|key| key.ticket == ticket)
            .cloned()
            .collect();
        for key in stale {
            if let Some(Entry {
                state: State::Ready(image),
                ..
            }) = self.entries.remove(&key)
            {
                self.bytes -= pixel_bytes(&image);
            }
        }
        self.replaced.insert(ticket, Arc::new(encoded));
    }

    /// Bytes of the pixels of the decoded pictures.
    #[cfg(test)]
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// The sizes the picture in `ticket` is decoded at.
    #[cfg(test)]
    fn decoded_sizes(&self, ticket: &str) -> Vec<Size<u32>> {
        self.entries
            .iter()
            .filter(|(key, entry)| key.ticket == ticket && matches!(entry.state, State::Ready(_)))
            .map(|(key, _)| key.size)
            .collect()
    }
}

/// Decode the picture of `key` in the background, from `replaced` if given, otherwise from
/// its blob.
fn decode(key: Key, replaced: Option<Arc<Vec<u8>>>, cx: &mut Context<Pictures>) -> Task<()> {
    let node = cx.try_global::<Node>().cloned();
    cx.spawn(async move |this, cx| {
        let result = match (replaced, node) {
            (Some(bytes), _) => {
                let size = key.size;
                cx.background_executor()
                    .spawn(async move { decode_bytes(&bytes, size) })
                    .await
                    .map(Arc::new)
                    .map_err(|e| SharedString::from(e.to_string()))
            }
            (None, Some(node)) => {
                let ticket = key.ticket.to_string();
                let read = node
                    .call(move |state| async move { api::read_stored_blob(&state, ticket).await });
                match read.await {
                    Ok(None) => {
                        let ticket = key.ticket.clone();
                        let _ = this.update(cx, |this, cx| {
                            this.decoded(key, Err("not stored".into()), cx);
                            cx.emit(NotStored(ticket));
                        });
                        return;
                    }
                    Ok(Some(bytes)) => {
                        let size = key.size;
                        cx.background_executor()
                            .spawn(async move { decode_bytes(&bytes, size) })
                            .await
                            .map(Arc::new)
                            .map_err(|e| SharedString::from(e.to_string()))
                    }
                    Err(e) => Err(e.to_string().into()),
                }
            }
            (None, None) => Err("no node".into()),
        };
        let _ = this.update(cx, |this, cx| this.decoded(key, result, cx));
    })
}

/// Decode an encoded picture into BGRA frames of `target` pixels, turned as its EXIF
/// orientation says. Animated GIF and WebP pictures keep their frames.
fn decode_bytes(bytes: &[u8], target: Size<u32>) -> image::ImageResult<RenderImage> {
    let reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let frames = match reader.format() {
        Some(image::ImageFormat::Gif) => animated(GifDecoder::new(Cursor::new(bytes))?, target)?,
        Some(image::ImageFormat::WebP) => {
            let mut decoder = WebPDecoder::new(Cursor::new(bytes))?;
            if decoder.has_animation() {
                decoder.set_background_color(Rgba([0, 0, 0, 0]))?;
                animated(decoder, target)?
            } else {
                vec![still(decoder, target)?]
            }
        }
        _ => vec![still(reader.into_decoder()?, target)?],
    };
    Ok(RenderImage::new(frames))
}

fn still(mut decoder: impl ImageDecoder, target: Size<u32>) -> image::ImageResult<Frame> {
    let orientation = decoder.orientation()?;
    let mut picture = DynamicImage::from_decoder(decoder)?;
    // Resizing before turning turns fewer pixels; the target is the turned size.
    let (width, height) = match orientation {
        Orientation::Rotate90
        | Orientation::Rotate270
        | Orientation::Rotate90FlipH
        | Orientation::Rotate270FlipH => (target.height, target.width),
        _ => (target.width, target.height),
    };
    if (picture.width(), picture.height()) != (width, height) {
        picture = picture.resize_exact(width, height, FilterType::Triangle);
    }
    picture.apply_orientation(orientation);
    Ok(Frame::new(bgra(picture.into_rgba8())))
}

/// The frames of an animation at `target` pixels, or only its first frame once they
/// would take more than `ANIMATION_MAX` bytes.
fn animated<'a>(
    decoder: impl AnimationDecoder<'a>,
    target: Size<u32>,
) -> image::ImageResult<Vec<Frame>> {
    let frame_bytes = target.width as usize * target.height as usize * 4;
    let mut frames = Vec::new();
    for frame in decoder.into_frames() {
        if !frames.is_empty() && (frames.len() + 1) * frame_bytes > ANIMATION_MAX {
            frames.truncate(1);
            break;
        }
        let frame = frame?;
        let delay = frame.delay();
        let mut buffer = frame.into_buffer();
        if buffer.dimensions() != (target.width, target.height) {
            buffer =
                image::imageops::resize(&buffer, target.width, target.height, FilterType::Triangle);
        }
        frames.push(Frame::from_parts(bgra(buffer), 0, 0, delay));
    }
    Ok(frames)
}

/// GPUI draws BGRA pixels.
fn bgra(mut pixels: image::RgbaImage) -> image::RgbaImage {
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    pixels
}

fn pixel_bytes(image: &RenderImage) -> usize {
    (0..image.frame_count())
        .filter_map(|frame| image.as_bytes(frame))
        .map(<[u8]>::len)
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_node::{TestNode, wait_until};
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{
        AppContext, Entity, IntoElement, ParentElement, Render, Styled, TestAppContext,
        WindowHandle, div, img,
    };

    const NATURAL: Size<u32> = Size {
        width: 1000,
        height: 500,
    };

    /// One of the pictures, as a feed shows one picture after another while it scrolls.
    struct Shown {
        pictures: Entity<Pictures>,
        tickets: Vec<SharedString>,
        shown: usize,
    }

    impl Render for Shown {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let ticket = self.tickets[self.shown].clone();
            let picture = source(self.pictures.downgrade(), ticket, NATURAL, Fit::Preview);
            div().child(img(picture).w(px(100.)).h(px(50.)))
        }
    }

    fn draw(window: WindowHandle<Shown>, cx: &mut TestAppContext) {
        cx.update_window(window.into(), |_, window, cx| window.render_frame(cx))
            .unwrap();
        cx.run_until_parked();
    }

    fn show(window: WindowHandle<Shown>, shown: usize, cx: &mut TestAppContext) {
        window
            .update(cx, |view, _, cx| {
                view.shown = shown;
                cx.notify();
            })
            .unwrap();
    }

    #[gpui_kit::test]
    fn pictures_are_decoded_at_their_size_and_released_past_the_budget(cx: &mut TestAppContext) {
        let node = TestNode::start(cx);
        let dir = tempfile::tempdir().unwrap();
        let tickets: Vec<SharedString> = (0..5u8)
            .map(|i| {
                let path = dir.path().join(format!("{i}.png"));
                image::RgbImage::from_pixel(NATURAL.width, NATURAL.height, image::Rgb([i, 0, 0]))
                    .save(&path)
                    .unwrap();
                let blob = node
                    .run(move |state| async move { api::add_blob_from_file(&state, &path).await });
                blob.ticket.into()
            })
            .collect();
        let window = cx.add_window(|_, cx| Shown {
            pictures: cx.new(|_| Pictures::with_budget(0)),
            tickets: tickets.clone(),
            shown: 0,
        });
        let (pictures, device) = window
            .update(cx, |view, window, _| {
                (view.pictures.clone(), window.scale_factor())
            })
            .unwrap();
        // The preview box of a 1000x500 picture is 480x240 at the default scale.
        let decoded = size(
            (480. * device).round() as u32,
            (240. * device).round() as u32,
        );
        let one = decoded.width as usize * decoded.height as usize * 4;
        let budget = one * 5 / 2;
        pictures.update(cx, |pictures, _| pictures.budget = budget);

        for (shown, ticket) in tickets.iter().enumerate() {
            show(window, shown, cx);
            wait_until(cx, |cx| {
                draw(window, cx);
                pictures.read_with(cx, |p, _| p.decoded_sizes(ticket) == [decoded])
            });
            let bytes = pictures.read_with(cx, |p, _| p.bytes());
            assert!(
                bytes <= budget,
                "{bytes} bytes kept past a budget of {budget}"
            );
            assert_eq!(bytes, one * (shown + 1).min(2));
        }

        // The first picture was released; drawn again, it is decoded again.
        assert!(pictures.read_with(cx, |p, _| p.decoded_sizes(&tickets[0]).is_empty()));
        show(window, 0, cx);
        wait_until(cx, |cx| {
            draw(window, cx);
            pictures.read_with(cx, |p, _| p.decoded_sizes(&tickets[0]) == [decoded])
        });
    }

    #[gpui_kit::test]
    fn a_replaced_picture_is_decoded_from_its_new_bytes(cx: &mut TestAppContext) {
        let _node = TestNode::start(cx);
        let ticket = SharedString::from("no blob");
        let window = cx.add_window(|_, cx| Shown {
            pictures: cx.new(Pictures::new),
            tickets: vec![ticket.clone()],
            shown: 0,
        });
        let pictures = window
            .update(cx, |view, _, _| view.pictures.clone())
            .unwrap();
        let failed = |cx: &mut TestAppContext| {
            pictures.read_with(cx, |p, _| {
                p.entries
                    .values()
                    .any(|entry| matches!(entry.state, State::Failed(_)))
            })
        };
        wait_until(cx, |cx| {
            draw(window, cx);
            failed(cx)
        });

        let mut png = Vec::new();
        image::RgbImage::from_pixel(NATURAL.width, NATURAL.height, image::Rgb([0, 200, 0]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        pictures.update(cx, |pictures, _| pictures.replace(&ticket, png));
        assert!(!failed(cx));
        wait_until(cx, |cx| {
            draw(window, cx);
            pictures.read_with(cx, |p, _| p.decoded_sizes(&ticket).len() == 1)
        });
    }

    #[test]
    fn an_animation_too_large_to_keep_keeps_its_first_frame() {
        let gif = |count: usize| {
            let mut bytes = Vec::new();
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut bytes);
            for _ in 0..count {
                let pixels = image::RgbaImage::from_pixel(10, 10, Rgba([255, 0, 0, 255]));
                encoder.encode_frame(Frame::new(pixels)).unwrap();
            }
            drop(encoder);
            bytes
        };
        // 4 MB a frame at 1,000 pixels square: three fit in `ANIMATION_MAX`, five do not.
        let target = size(1000, 1000);
        assert_eq!(decode_bytes(&gif(3), target).unwrap().frame_count(), 3);
        assert_eq!(decode_bytes(&gif(5), target).unwrap().frame_count(), 1);
    }

    #[test]
    fn a_turned_picture_is_resized_to_the_turned_size() {
        use image::ImageEncoder;
        let picture = image::RgbImage::from_pixel(40, 20, image::Rgb([255, 0, 0]));
        // A TIFF block holding the EXIF orientation 6, which turns the picture by 90
        // degrees clockwise.
        let exif = vec![
            b'M', b'M', 0, 42, 0, 0, 0, 8, 0, 1, 0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, 6, 0, 0, 0, 0, 0,
            0,
        ];
        let mut jpeg = Vec::new();
        let mut encoder = image::codecs::jpeg::JpegEncoder::new(&mut jpeg);
        encoder.set_exif_metadata(exif).unwrap();
        encoder
            .write_image(picture.as_raw(), 40, 20, image::ExtendedColorType::Rgb8)
            .unwrap();
        let decoded = decode_bytes(&jpeg, size(5, 10)).unwrap();
        let frame = decoded.size(0);
        assert_eq!((frame.width.0, frame.height.0), (5, 10));
        // BGRA: red is the third byte.
        let pixel = &decoded.as_bytes(0).unwrap()[..4];
        assert!(pixel[2] > 200 && pixel[0] < 60, "{pixel:?}");
    }
}
