//! The YCbCr range and matrix of decoded frames, and their conversion to BGRA.

use gstreamer_video as gst_video;
use yuv::{YuvBiPlanarImage, YuvConversionMode, YuvRange, YuvStandardMatrix, yuv_nv12_to_bgra};

/// The range and matrix that map a frame's YCbCr values to RGB.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct FrameColor {
    pub(crate) range: YuvRange,
    pub(crate) matrix: YuvStandardMatrix,
}

impl FrameColor {
    /// The range and matrix `colorimetry` names. An unknown range is limited, and an
    /// unknown matrix is BT.709 for frames of 720 lines or more and BT.601 below, the
    /// matrices of HD and SD video.
    pub(crate) fn from_colorimetry(colorimetry: gst_video::VideoColorimetry, height: i32) -> Self {
        let range = match colorimetry.range() {
            gst_video::VideoColorRange::Range0_255 => YuvRange::Full,
            _ => YuvRange::Limited,
        };
        let matrix = match colorimetry.matrix() {
            gst_video::VideoColorMatrix::Bt709 => YuvStandardMatrix::Bt709,
            gst_video::VideoColorMatrix::Bt601 => YuvStandardMatrix::Bt601,
            gst_video::VideoColorMatrix::Bt2020 => YuvStandardMatrix::Bt2020,
            gst_video::VideoColorMatrix::Smpte240m => YuvStandardMatrix::Smpte240,
            gst_video::VideoColorMatrix::Fcc => YuvStandardMatrix::Fcc,
            _ if height >= 720 => YuvStandardMatrix::Bt709,
            _ => YuvStandardMatrix::Bt601,
        };
        Self { range, matrix }
    }
}

/// Convert a tightly packed NV12 frame of `width` x `height` to BGRA with `color`. A frame
/// shorter than that, or one the conversion rejects, becomes all zeros.
pub(crate) fn nv12_to_bgra(nv12: &[u8], width: u32, height: u32, color: FrameColor) -> Vec<u8> {
    let y_size = width as usize * height as usize;
    let uv_size = y_size / 2;
    let mut bgra = vec![0; y_size * 4];
    if nv12.len() < y_size + uv_size {
        return bgra;
    }
    let image = YuvBiPlanarImage {
        y_plane: &nv12[..y_size],
        y_stride: width,
        uv_plane: &nv12[y_size..y_size + uv_size],
        uv_stride: width,
        width,
        height,
    };
    if let Err(e) = yuv_nv12_to_bgra(
        &image,
        &mut bgra,
        width * 4,
        color.range,
        color.matrix,
        YuvConversionMode::Balanced,
    ) {
        log::debug!("converting a video frame failed: {e}");
        bgra.fill(0);
    }
    bgra
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Video, VideoOptions};
    use YuvRange::{Full, Limited};
    use YuvStandardMatrix::{Bt601, Bt709, Bt2020, Smpte240};
    use gstreamer as gst;
    use gstreamer::prelude::*;
    use gstreamer_app as gst_app;
    use std::path::Path;
    use std::time::{Duration, Instant};

    const WIDTH: u32 = 64;
    const HEIGHT: u32 = 48;
    const RED: [u8; 3] = [255, 0, 0];

    fn color(range: YuvRange, matrix: YuvStandardMatrix) -> FrameColor {
        FrameColor { range, matrix }
    }

    /// The first pixel of a BGRA frame as RGB.
    fn first_rgb(bgra: &[u8]) -> [u8; 3] {
        [bgra[2], bgra[1], bgra[0]]
    }

    /// Fail unless each channel of `actual` is within 6 of `expected`, the error that
    /// rounding in the conversion and VP8 encoding of a flat picture stays below.
    fn assert_near(actual: [u8; 3], expected: [u8; 3]) {
        assert!(
            actual.iter().zip(expected).all(|(a, e)| a.abs_diff(e) <= 6),
            "{actual:?} is not {expected:?}"
        );
    }

    /// An NV12 frame of one YCbCr color.
    fn flat_nv12(y: u8, cb: u8, cr: u8) -> Vec<u8> {
        let y_size = (WIDTH * HEIGHT) as usize;
        let mut nv12 = vec![y; y_size];
        nv12.extend([cb, cr].repeat(y_size / 4));
        nv12
    }

    /// Play `video` until it has a frame, then convert that frame with the color its caps
    /// named.
    fn first_frame(video: &Video) -> (FrameColor, Vec<u8>) {
        let started = Instant::now();
        loop {
            if let Some((nv12, width, height)) = video.current_frame_data() {
                let color = video.frame_color();
                return (color, nv12_to_bgra(&nv12, width, height, color));
            }
            assert!(started.elapsed() < Duration::from_secs(10), "no frame");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn the_colorimetry_names_the_range_and_matrix() {
        gst::init().unwrap();
        let named = |colorimetry: &str, height: i32| {
            FrameColor::from_colorimetry(colorimetry.parse().unwrap(), height)
        };
        assert_eq!(named("bt709", 480), color(Limited, Bt709));
        assert_eq!(named("bt601", 1080), color(Limited, Bt601));
        assert_eq!(named("bt2020", 2160), color(Limited, Bt2020));
        assert_eq!(named("smpte240m", 1080), color(Limited, Smpte240));
        // Full range BT.601, as JPEG.
        assert_eq!(named("1:4:0:0", 480), color(Full, Bt601));
        // Range and matrix unknown.
        assert_eq!(named("0:0:0:0", 480), color(Limited, Bt601));
        assert_eq!(named("0:0:0:0", 720), color(Limited, Bt709));
    }

    #[test]
    fn frames_convert_with_their_range_and_matrix() {
        let convert = |nv12: Vec<u8>, color| first_rgb(&nv12_to_bgra(&nv12, WIDTH, HEIGHT, color));
        let limited_709 = color(Limited, Bt709);
        let limited_601 = color(Limited, Bt601);
        let full_601 = color(Full, Bt601);
        // Red as GStreamer encodes it in each.
        assert_near(convert(flat_nv12(63, 102, 240), limited_709), RED);
        assert_near(convert(flat_nv12(81, 90, 240), limited_601), RED);
        assert_near(convert(flat_nv12(76, 85, 255), full_601), RED);
        // Limited range white and black reach the ends of the RGB range.
        assert_near(convert(flat_nv12(235, 128, 128), limited_709), [255; 3]);
        assert_near(convert(flat_nv12(16, 128, 128), limited_709), [0; 3]);
        // Taken as full range, limited red is short of red by more than rounding.
        let [r, g, b] = convert(flat_nv12(63, 102, 240), color(Full, Bt709));
        assert!(r < 245 && g > 10 && b > 10, "{:?}", [r, g, b]);
    }

    #[test]
    fn a_frame_shorter_than_its_size_is_all_zeros() {
        let bgra = nv12_to_bgra(&[128; 10], WIDTH, HEIGHT, color(Limited, Bt709));
        assert_eq!(bgra.len(), (WIDTH * HEIGHT * 4) as usize);
        assert!(bgra.iter().all(|&b| b == 0));
    }

    #[test]
    fn a_pipeline_tagged_bt709_plays_in_bt709() {
        gst::init().unwrap();
        let pipeline = gst::parse::launch(&format!(
            "videotestsrc pattern=red num-buffers=30 \
             ! video/x-raw,format=I420,width={WIDTH},height={HEIGHT},colorimetry=bt709 \
             ! videoconvert ! appsink name=sink caps=video/x-raw,format=NV12,pixel-aspect-ratio=1/1"
        ))
        .unwrap()
        .downcast::<gst::Pipeline>()
        .unwrap();
        let sink = pipeline
            .by_name("sink")
            .unwrap()
            .downcast::<gst_app::AppSink>()
            .unwrap();
        let video = Video::from_gst_pipeline(pipeline, sink, None).unwrap();
        let (frame_color, bgra) = first_frame(&video);
        assert_eq!(frame_color, color(Limited, Bt709));
        assert_near(first_rgb(&bgra), RED);
    }

    /// Write a red VP8 clip of `frames` frames at 10 per second to `path`.
    fn red_webm(path: &Path, frames: u32) {
        let pipeline = gst::parse::launch(&format!(
            "videotestsrc pattern=red num-buffers={frames} \
             ! video/x-raw,width={WIDTH},height={HEIGHT},framerate=10/1 \
             ! vp8enc ! webmmux ! filesink location=\"{}\"",
            path.display()
        ))
        .unwrap();
        pipeline.set_state(gst::State::Playing).unwrap();
        let bus = pipeline.bus().unwrap();
        let message = bus
            .timed_pop_filtered(
                gst::ClockTime::from_seconds(10),
                &[gst::MessageType::Eos, gst::MessageType::Error],
            )
            .expect("encoding finished");
        assert!(matches!(message.view(), gst::MessageView::Eos(_)));
        pipeline.set_state(gst::State::Null).unwrap();
    }

    /// Rank the hardware video decoders (klass "Hardware", such as `nvvp8dec`) below
    /// autoplugging, so `playbin` decodes in software whatever the machine's GPU.
    fn software_decoders_only() {
        let decoders = gst::ElementFactory::factories_with_type(
            gst::ElementFactoryType::DECODER | gst::ElementFactoryType::MEDIA_VIDEO,
            gst::Rank::NONE,
        );
        for decoder in decoders.iter().filter(|d| d.klass().contains("Hardware")) {
            decoder.set_rank(gst::Rank::NONE);
        }
    }

    #[test]
    fn a_vp8_clip_plays_in_its_colors() {
        gst::init().unwrap();
        software_decoders_only();
        let dir =
            std::env::temp_dir().join(format!("gpui-video-player-color-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("red.webm");
        red_webm(&path, 20);
        let options = VideoOptions {
            audio_sink: Some("fakesink sync=true".into()),
            ..VideoOptions::default()
        };
        let video =
            Video::new_with_options(&url::Url::from_file_path(&path).unwrap(), options).unwrap();
        let (frame_color, bgra) = first_frame(&video);
        // libvpx's VP8 decoder reports BT.601 limited range.
        assert_eq!(frame_color, color(Limited, Bt601));
        assert_near(first_rgb(&bgra), RED);
        drop(video);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
