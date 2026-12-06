//! The QR code scanner, as the Svelte `QrScanner` with tauri-plugin-barcode-scanner,
//! which only the mobile apps have: the camera's picture over the whole window, dimmed
//! around a viewfinder, with a hint and Cancel. It reports the text of the first QR code
//! it reads anywhere in the picture, or why there is no scan. The camera runs while the
//! scanner is open.
//!
//! The camera is a `Camera` global, which the Android app sets (`Camera::android`) and the
//! tests set to frames of their own; without it there is no scanner. Frames are read with
//! `rxing` (ZXing's readers) and turned into the picture on background threads, the
//! latest frame each time.

use futures_lite::future::BoxedLocal;
use gpui_kit::component::ActiveTheme;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    App, AsyncApp, Context, EventEmitter, FocusHandle, Global, IntoElement, KeyDownEvent,
    ObjectFit, ParentElement, Render, RenderImage, SharedString, Styled, StyledImage, Task,
    TestSupportExt, WeakEntity, Window, div, img, prelude::*, px, rems, rgba,
};
use image::RgbaImage;
use std::any::Any;
use std::rc::Rc;
use std::sync::Arc;
use tokio::sync::watch;

/// One plane of a frame: its bytes, and the distance in bytes between rows and between
/// neighbouring samples of a row.
#[derive(Debug, Clone)]
pub struct Plane {
    pub data: Vec<u8>,
    pub row_stride: usize,
    pub pixel_stride: usize,
}

impl Plane {
    /// The sample at column `x` of row `y`; 0 past the end of the data.
    fn sample(&self, x: usize, y: usize) -> u8 {
        self.data
            .get(y * self.row_stride + x * self.pixel_stride)
            .copied()
            .unwrap_or(0)
    }
}

/// A camera frame in YCbCr 4:2:0: Y at full size, Cb (`u`) and Cr (`v`) at half the
/// width and height.
#[derive(Debug, Clone)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    /// The clockwise rotation, in degrees (a multiple of 90), that turns the frame
    /// upright.
    pub rotation: u32,
    /// The picture is mirrored (a front camera), after the rotation.
    pub mirrored: bool,
    pub y: Plane,
    pub u: Plane,
    pub v: Plane,
}

/// Why there is no scan.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(
    not(any(target_os = "android", test)),
    expect(dead_code, reason = "only the Android app has a camera")
)]
pub enum Unavailable {
    /// The camera permission was refused.
    Denied,
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanEvent {
    /// The text of the QR code read.
    Scanned(String),
    Unavailable(Unavailable),
    Cancel,
}

/// What a camera sends.
#[derive(Debug, Clone)]
#[cfg_attr(
    not(any(target_os = "android", test)),
    expect(dead_code, reason = "only the Android app has a camera")
)]
pub enum Feed {
    Frame(Arc<Frame>),
    /// The camera stopped; no frames follow.
    Error(String),
}

/// Where a camera sends its frames: only the latest is kept.
pub type FeedSender = watch::Sender<Option<Feed>>;

type Start = dyn Fn(FeedSender) -> BoxedLocal<Result<Box<dyn Any>, Unavailable>>;

/// Starts the camera, which sends to the given sender until the value it resolves to is
/// dropped.
#[derive(Clone)]
pub struct Camera(Rc<Start>);

impl Global for Camera {}

impl Camera {
    #[cfg_attr(
        not(any(target_os = "android", test)),
        expect(dead_code, reason = "only the Android app has a camera")
    )]
    pub fn new(
        start: impl Fn(FeedSender) -> BoxedLocal<Result<Box<dyn Any>, Unavailable>> + 'static,
    ) -> Self {
        Self(Rc::new(start))
    }

    /// The device's camera, through gpui-mobile, once the user allows it.
    #[cfg(target_os = "android")]
    pub fn android() -> Self {
        use gpui_mobile::android::camera::{self, CameraEvent};
        use gpui_mobile::android::permissions::PermissionStatus;
        let plane = |plane: camera::Plane| Plane {
            data: plane.data,
            row_stride: plane.row_stride,
            pixel_stride: plane.pixel_stride,
        };
        Self::new(move |sender| {
            Box::pin(async move {
                match camera::request_permission().await {
                    Ok(PermissionStatus::Granted) => {}
                    Ok(PermissionStatus::Denied | PermissionStatus::PermanentlyDenied) => {
                        return Err(Unavailable::Denied);
                    }
                    Err(e) => return Err(Unavailable::Error(e)),
                }
                let camera = camera::start(move |event| {
                    let feed = match event {
                        CameraEvent::Frame(frame) => Feed::Frame(Arc::new(Frame {
                            width: frame.width,
                            height: frame.height,
                            rotation: frame.rotation,
                            mirrored: frame.mirrored,
                            y: plane(frame.y),
                            u: plane(frame.u),
                            v: plane(frame.v),
                        })),
                        CameraEvent::Error(e) => Feed::Error(e),
                    };
                    sender.send_replace(Some(feed));
                })
                .map_err(Unavailable::Error)?;
                Ok(Box::new(camera) as Box<dyn Any>)
            })
        })
    }
}

/// Whether there is a camera to scan with.
pub fn available(cx: &App) -> bool {
    cx.has_global::<Camera>()
}

/// The text of a QR code in `frame`, if one reads.
pub fn decode(frame: &Frame) -> Option<String> {
    let (width, height) = (frame.width as usize, frame.height as usize);
    let y = &frame.y;
    let mut luma = Vec::with_capacity(width * height);
    for row in 0..height {
        let start = row * y.row_stride;
        match y.data.get(start..start + width) {
            Some(samples) if y.pixel_stride == 1 => luma.extend_from_slice(samples),
            _ => luma.extend((0..width).map(|x| y.sample(x, row))),
        }
    }
    decode_luma(luma, frame.width, frame.height)
}

/// The text of a QR code in the 8-bit greyscale picture `luma`, row by row.
pub fn decode_luma(luma: Vec<u8>, width: u32, height: u32) -> Option<String> {
    rxing::helpers::detect_in_luma(luma, width, height, Some(rxing::BarcodeFormat::QR_CODE))
        .ok()
        .map(|result| result.getText().to_string())
}

/// `frame` turned upright, in GPUI's `RenderImage` byte order (BGRA). The colours are
/// converted as Rec. ITU-T T.871 (05/2011) §7 does from full-range YCbCr, with its
/// four-decimal coefficients.
pub fn picture(frame: &Frame) -> RgbaImage {
    let (width, height) = (frame.width as usize, frame.height as usize);
    let quarter = frame.rotation % 180 == 90;
    let (out_width, out_height) = if quarter {
        (height, width)
    } else {
        (width, height)
    };
    let source = |x: usize, y: usize| match frame.rotation % 360 {
        90 => (y, height - 1 - x),
        180 => (width - 1 - x, height - 1 - y),
        270 => (width - 1 - y, x),
        _ => (x, y),
    };
    // The coefficients in 16.16 fixed point.
    const RV: i32 = 91_881; // 1.402
    const GU: i32 = 22_551; // 0.3441
    const GV: i32 = 46_799; // 0.7141
    const BU: i32 = 116_130; // 1.772
    let clamp = |value: i32| ((value + (1 << 15)) >> 16).clamp(0, 255) as u8;
    let mut pixels = Vec::with_capacity(out_width * out_height * 4);
    for out_y in 0..out_height {
        for out_x in 0..out_width {
            let x = if frame.mirrored {
                out_width - 1 - out_x
            } else {
                out_x
            };
            let (x, y) = source(x, out_y);
            let luma = i32::from(frame.y.sample(x, y)) << 16;
            let cb = i32::from(frame.u.sample(x / 2, y / 2)) - 128;
            let cr = i32::from(frame.v.sample(x / 2, y / 2)) - 128;
            pixels.extend_from_slice(&[
                clamp(luma + BU * cb),
                clamp(luma - GU * cb - GV * cr),
                clamp(luma + RV * cr),
                255,
            ]);
        }
    }
    RgbaImage::from_raw(out_width as u32, out_height as u32, pixels)
        .expect("the buffer holds every pixel")
}

pub struct Scanner {
    hint: SharedString,
    focus: FocusHandle,
    /// The latest frame read.
    picture: Option<Arc<RenderImage>>,
    _scan: Task<()>,
}

impl EventEmitter<ScanEvent> for Scanner {}

impl Scanner {
    /// Start the camera and read its frames, showing `hint` below the viewfinder.
    pub fn new(hint: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        let camera = cx.try_global::<Camera>().cloned();
        let scan = cx.spawn(async move |this, cx| {
            if let Some(event) = scan(camera, &this, cx).await {
                let _ = this.update(cx, |_, cx| cx.emit(event));
            }
        });
        cx.on_release(|this, cx| {
            if let Some(picture) = this.picture.take() {
                cx.drop_image(picture, None);
            }
        })
        .detach();
        Self {
            hint: hint.into(),
            focus: cx.focus_handle(),
            picture: None,
            _scan: scan,
        }
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }
}

/// Read the camera's frames until one has a QR code. `None` once the scanner is gone.
async fn scan(
    camera: Option<Camera>,
    this: &WeakEntity<Scanner>,
    cx: &mut AsyncApp,
) -> Option<ScanEvent> {
    let unavailable = |reason: &str| ScanEvent::Unavailable(Unavailable::Error(reason.into()));
    let Some(Camera(start)) = camera else {
        return Some(unavailable("there is no camera"));
    };
    let (sender, mut feed) = watch::channel(None);
    let _camera = match start(sender).await {
        Ok(camera) => camera,
        Err(reason) => return Some(ScanEvent::Unavailable(reason)),
    };
    loop {
        if feed.changed().await.is_err() {
            return Some(unavailable("the camera stopped"));
        }
        let frame = match feed.borrow_and_update().clone() {
            Some(Feed::Frame(frame)) => frame,
            Some(Feed::Error(e)) => return Some(unavailable(&e)),
            None => continue,
        };
        // Both at once: the picture is shown unless the frame has a code.
        let shown = frame.clone();
        let (text, picture) = futures_lite::future::zip(
            cx.background_spawn(async move { decode(&frame) }),
            cx.background_spawn(async move { picture(&shown) }),
        )
        .await;
        match text {
            Some(text) => return Some(ScanEvent::Scanned(text)),
            None => {
                let picture = Arc::new(RenderImage::new([image::Frame::new(picture)]));
                this.update(cx, |this, cx| {
                    if let Some(old) = this.picture.replace(picture) {
                        cx.drop_image(old, None);
                    }
                    cx.notify();
                })
                .ok()?;
            }
        }
    }
}

impl Render for Scanner {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The Svelte scanner's --overlay-medium, --overlay-light and --overlay-white-faint.
        let dim = rgba(0x0c0a08b3);
        let button = rgba(0x0c0a0899);
        let button_border = rgba(0xffffff4d);
        let accent = cx.theme().primary;
        let side = || div().flex_1().bg(dim);
        div()
            .id("scanner")
            .test_support()
            .track_focus(&self.focus)
            .absolute()
            .inset_0()
            .occlude()
            .bg(gpui_kit::black())
            .on_key_down(cx.listener(|_, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    cx.emit(ScanEvent::Cancel);
                }
            }))
            .children(self.picture.clone().map(|picture| {
                div()
                    .id("scanner-picture")
                    .test_support()
                    .absolute()
                    .inset_0()
                    .child(img(picture).size_full().object_fit(ObjectFit::Cover))
            }))
            .child(
                v_flex()
                    .absolute()
                    .inset_0()
                    .child(side())
                    .child(
                        // Not h_flex, which centres its children: the sides take the
                        // viewfinder's height.
                        div()
                            .flex()
                            .child(side())
                            .child(
                                div()
                                    .size(rems(15.625))
                                    .flex_none()
                                    .border(px(3.))
                                    .border_color(accent)
                                    .rounded(rems(0.5)),
                            )
                            .child(side()),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .bg(dim)
                            .items_center()
                            .pt_4()
                            .gap_6()
                            .child(div().text_color(gpui_kit::white()).child(self.hint.clone()))
                            .child(
                                h_flex()
                                    .id("scanner-cancel")
                                    .test_support()
                                    .px_8()
                                    .py_2()
                                    .rounded(rems(0.25))
                                    .bg(button)
                                    .border_1()
                                    .border_color(button_border)
                                    .text_color(gpui_kit::white())
                                    .cursor_pointer()
                                    .hover(move |style| style.bg(dim))
                                    .on_click(cx.listener(|_, _, _, cx| cx.emit(ScanEvent::Cancel)))
                                    .child("Cancel"),
                            ),
                    ),
            )
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::qr::QrMatrix;
    use std::cell::RefCell;

    /// A frame of `width` x `height` whose Y plane is `luma(x, y)`, its rows `padding`
    /// bytes longer than the picture, and whose chroma planes interleave Cb and Cr in
    /// one buffer, as Android's semiplanar layouts do, all at `cb` and `cr`.
    pub fn frame(
        width: usize,
        height: usize,
        padding: usize,
        luma: impl Fn(usize, usize) -> u8,
        (cb, cr): (u8, u8),
    ) -> Frame {
        let row_stride = width + padding;
        let mut y = vec![0; row_stride * height];
        for row in 0..height {
            for column in 0..width {
                y[row * row_stride + column] = luma(column, row);
            }
        }
        let chroma_rows = height.div_ceil(2);
        let mut interleaved = vec![0; row_stride * chroma_rows];
        for pair in interleaved.chunks_mut(2) {
            pair[0] = cb;
            if let Some(second) = pair.get_mut(1) {
                *second = cr;
            }
        }
        let plane = |data: Vec<u8>, pixel_stride| Plane {
            data,
            row_stride,
            pixel_stride,
        };
        Frame {
            width: width as u32,
            height: height as u32,
            rotation: 0,
            mirrored: false,
            y: plane(y, 1),
            // Cr follows Cb by one byte; its buffer ends one byte short of Cb's.
            u: plane(interleaved[..interleaved.len() - 1].to_vec(), 2),
            v: plane(interleaved[1..].to_vec(), 2),
        }
    }

    /// A camera frame of 1280 x 720 showing `text` as a QR code, `module` pixels a
    /// module, its quiet zone included, at (`left`, `top`).
    pub fn code_frame(text: &str, module: usize, (left, top): (usize, usize)) -> Frame {
        let matrix = QrMatrix::new(text).expect("a code");
        let side = matrix.side();
        frame(
            1280,
            720,
            64,
            |x, y| {
                let (Some(x), Some(y)) = (x.checked_sub(left), y.checked_sub(top)) else {
                    return 128;
                };
                let (column, row) = (x / module, y / module);
                if column >= side || row >= side {
                    128
                } else if matrix.is_dark_with_quiet_zone(column, row) {
                    20
                } else {
                    235
                }
            },
            (128, 128),
        )
    }

    /// A camera that hands its frame sender to the test, or refuses with `refusal`.
    pub fn test_camera(refusal: Option<Unavailable>) -> (Camera, Rc<RefCell<Option<FeedSender>>>) {
        let slot = Rc::new(RefCell::new(None));
        let senders = slot.clone();
        let camera = Camera::new(move |sender| {
            let result = match refusal.clone() {
                Some(refusal) => Err(refusal),
                None => {
                    *senders.borrow_mut() = Some(sender);
                    Ok(Box::new(()) as Box<dyn Any>)
                }
            };
            Box::pin(async move { result })
        });
        (camera, slot)
    }

    #[test]
    fn a_code_reads_from_the_luma_of_a_padded_frame() {
        let link = crate::qr::profile_link(&"ab".repeat(32), Some(&"cd".repeat(32)));
        assert_eq!(decode(&code_frame(&link, 4, (500, 150))), Some(link));
        assert_eq!(decode(&frame(1280, 720, 64, |_, _| 128, (128, 128))), None);
    }

    #[test]
    fn the_picture_is_turned_upright_and_converted_to_bgra() {
        // Three columns by two rows of luma 0, 10, 20 / 30, 40, 50; no colour.
        let mut grey = frame(3, 2, 5, |x, y| (y * 3 + x) as u8 * 10, (128, 128));
        let luma = |grey: &Frame| {
            let picture = picture(grey);
            (0..picture.height())
                .map(|y| {
                    (0..picture.width())
                        .map(|x| {
                            let [b, g, r, a] = picture.get_pixel(x, y).0;
                            assert_eq!((b, g, a), (r, r, 255));
                            r
                        })
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(luma(&grey), [[0, 10, 20], [30, 40, 50]]);
        grey.rotation = 90;
        assert_eq!(luma(&grey), [[30, 0], [40, 10], [50, 20]]);
        grey.rotation = 180;
        assert_eq!(luma(&grey), [[50, 40, 30], [20, 10, 0]]);
        grey.rotation = 270;
        assert_eq!(luma(&grey), [[20, 50], [10, 40], [0, 30]]);
        grey.mirrored = true;
        assert_eq!(luma(&grey), [[50, 20], [40, 10], [30, 0]]);

        // T.871 §7: Y 128, Cb 128, Cr 255 is R 128 + 1.402 * 127, G 128 - 0.7141 * 127,
        // B 128; Cb 0, Cr 128 is B 128 - 1.772 * 128 and G 128 + 0.3441 * 128.
        let red = picture(&frame(2, 2, 0, |_, _| 128, (128, 255)));
        assert_eq!(red.get_pixel(1, 1).0, [128, 37, 255, 255]);
        let yellow = picture(&frame(2, 2, 0, |_, _| 128, (0, 128)));
        assert_eq!(yellow.get_pixel(0, 0).0, [0, 172, 128, 255]);
    }
}
