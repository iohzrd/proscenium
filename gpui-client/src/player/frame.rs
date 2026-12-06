//! A video frame as Android's decoder hands it over (YUV 4:2:0 in one of the layouts of
//! `YUV_420_888`, with the rectangle of valid pixels), turned into a picture GPUI draws:
//! cropped, converted to BGRA with the `yuv` crate and turned upright.

use image::RgbaImage;
use std::borrow::Cow;
use yuv::{
    YuvBiPlanarImage, YuvConversionMode, YuvPlanarImage, YuvRange, YuvStandardMatrix,
    yuv_nv12_to_bgra, yuv_nv21_to_bgra, yuv420_to_bgra,
};

/// One plane of a frame: its bytes, and the distance in bytes between rows and between
/// neighbouring samples of a row.
#[derive(Debug, Clone)]
pub struct Plane {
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

/// A YUV 4:2:0 frame: Y at full size, U and V at half the width and height.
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

/// How a video's samples become colours.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Colors {
    pub matrix: YuvStandardMatrix,
    pub range: YuvRange,
}

impl Colors {
    /// The colours of a video that names its matrix and range, or not. Without a range it
    /// is limited, which `MediaFormat.COLOR_RANGE_LIMITED` documents as the default for
    /// video. Without a matrix, a frame of 720 lines or more on its smaller side is taken
    /// as HD video (BT.709) and a smaller one as SD video (BT.601).
    pub fn of(
        matrix: Option<YuvStandardMatrix>,
        full_range: Option<bool>,
        width: u32,
        height: u32,
    ) -> Self {
        let matrix = matrix.unwrap_or(if width.min(height) >= 720 {
            YuvStandardMatrix::Bt709
        } else {
            YuvStandardMatrix::Bt601
        });
        let range = if full_range == Some(true) {
            YuvRange::Full
        } else {
            YuvRange::Limited
        };
        Self { matrix, range }
    }
}

/// `frame`'s valid pixels in GPUI's `RenderImage` byte order (BGRA), turned clockwise by
/// `rotation` degrees (0, 90, 180 or 270).
pub fn picture<'a>(frame: &'a Frame, colors: Colors, rotation: u32) -> Result<RgbaImage, String> {
    let (width, height) = (frame.width, frame.height);
    if width == 0 || height == 0 {
        return Err("the frame is empty".into());
    }
    if frame.y.pixel_stride != 1 {
        return Err(format!("a luma pixel stride of {}", frame.y.pixel_stride));
    }
    let (left, top) = (frame.left as usize, frame.top as usize);
    let y_plane = rows(
        &frame.y,
        top * frame.y.row_stride + left,
        height as usize,
        width as usize,
    )
    .ok_or("the crop lies outside the luma plane")?;
    let y_stride = stride(frame.y.row_stride)?;
    let chroma_width = width.div_ceil(2) as usize;
    // A chroma sample covers two by two luma samples; an interleaved one is read with
    // the other chroma sample after it.
    let chroma = |plane: &'a Plane, sample_bytes: usize| {
        let start = top / 2 * plane.row_stride + left / 2 * plane.pixel_stride;
        let row_bytes = (chroma_width - 1) * plane.pixel_stride + sample_bytes;
        let data = rows(plane, start, height.div_ceil(2) as usize, row_bytes)
            .ok_or("the crop lies outside a chroma plane")?;
        Ok::<_, String>((data, stride(plane.row_stride)?))
    };
    let mut bgra = vec![0; width as usize * height as usize * 4];
    let bgra_stride = width * 4;
    let Colors { matrix, range } = colors;
    let converted = match &frame.chroma {
        Chroma::Planar { u, v } if u.pixel_stride == 1 && v.pixel_stride == 1 => {
            let ((u_plane, u_stride), (v_plane, v_stride)) = (chroma(u, 1)?, chroma(v, 1)?);
            let image = YuvPlanarImage {
                y_plane: &y_plane,
                y_stride,
                u_plane: &u_plane,
                u_stride,
                v_plane: &v_plane,
                v_stride,
                width,
                height,
            };
            yuv420_to_bgra(&image, &mut bgra, bgra_stride, range, matrix)
        }
        Chroma::Planar { u, v } => {
            let (u_plane, v_plane) = (packed(u, frame)?, packed(v, frame)?);
            let chroma_width = stride(chroma_width)?;
            let image = YuvPlanarImage {
                y_plane: &y_plane,
                y_stride,
                u_plane: &u_plane,
                u_stride: chroma_width,
                v_plane: &v_plane,
                v_stride: chroma_width,
                width,
                height,
            };
            yuv420_to_bgra(&image, &mut bgra, bgra_stride, range, matrix)
        }
        Chroma::UFirst(uv) | Chroma::VFirst(uv) => {
            let (uv_plane, uv_stride) = chroma(uv, 2)?;
            let image = YuvBiPlanarImage {
                y_plane: &y_plane,
                y_stride,
                uv_plane: &uv_plane,
                uv_stride,
                width,
                height,
            };
            let convert = if matches!(frame.chroma, Chroma::UFirst(_)) {
                yuv_nv12_to_bgra
            } else {
                yuv_nv21_to_bgra
            };
            convert(
                &image,
                &mut bgra,
                bgra_stride,
                range,
                matrix,
                YuvConversionMode::Balanced,
            )
        }
    };
    converted.map_err(|e| e.to_string())?;
    let picture = RgbaImage::from_raw(width, height, bgra).ok_or("a picture of the wrong size")?;
    Ok(match rotation {
        90 => image::imageops::rotate90(&picture),
        180 => image::imageops::rotate180(&picture),
        270 => image::imageops::rotate270(&picture),
        _ => picture,
    })
}

/// `count` rows of `plane` from byte `start` on, the last of which needs `row_bytes`, each
/// a whole `row_stride` long, as the `yuv` crate reads them: it leaves out a last row that
/// is shorter. `None` if the bytes needed are not in the plane.
fn rows(plane: &Plane, start: usize, count: usize, row_bytes: usize) -> Option<Cow<'_, [u8]>> {
    let rows = plane.data.get(start..)?;
    if rows.len() < plane.row_stride * (count - 1) + row_bytes {
        return None;
    }
    let length = plane.row_stride * count;
    Some(match rows.get(..length) {
        Some(rows) => Cow::Borrowed(rows),
        None => {
            let mut padded = rows.to_vec();
            padded.resize(length, 0);
            Cow::Owned(padded)
        }
    })
}

fn stride(bytes: usize) -> Result<u32, String> {
    u32::try_from(bytes).map_err(|e| e.to_string())
}

/// The crop's samples of a chroma plane whose samples are not side by side, packed into
/// rows of their own.
fn packed(plane: &Plane, frame: &Frame) -> Result<Vec<u8>, String> {
    let (columns, rows) = (
        frame.width.div_ceil(2) as usize,
        frame.height.div_ceil(2) as usize,
    );
    let (left, top) = (frame.left as usize / 2, frame.top as usize / 2);
    let mut packed = Vec::with_capacity(columns * rows);
    for row in top..top + rows {
        for column in left..left + columns {
            let sample = plane
                .data
                .get(row * plane.row_stride + column * plane.pixel_stride)
                .ok_or("the crop lies outside a chroma plane")?;
            packed.push(*sample);
        }
    }
    Ok(packed)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The limited-range samples of the gamma-corrected colour `rgb` (0 to 1), as Rec.
    /// ITU-R BT.601-7 §2.5.1 to §2.5.3 construct E'Y, E'CB and E'CR and quantize them to
    /// 8 bits.
    fn bt601(rgb: [f32; 3]) -> [u8; 3] {
        let [r, g, b] = rgb;
        let y = 0.299 * r + 0.587 * g + 0.114 * b;
        let cb = (b - y) / 1.772;
        let cr = (r - y) / 1.402;
        [
            (219. * y + 16.).round() as u8,
            (224. * cb + 128.).round() as u8,
            (224. * cr + 128.).round() as u8,
        ]
    }

    /// A 4 by 2 frame, padded to `row_stride` except after its last pixels as Android's
    /// buffers may be, whose left half is red and right half blue, with its chroma laid out
    /// by `layout`, cropped to the 2 by 2 block at `left`, or whole with `left` 0 and
    /// `width` 4.
    fn frame(layout: &str, left: u32, width: u32) -> Frame {
        let row_stride = 8;
        let [red, blue] = [bt601([1., 0., 0.]), bt601([0., 0., 1.])];
        let colour = |column: usize| if column < 2 { red } else { blue };
        let mut y = vec![0; row_stride + 4];
        for row in 0..2 {
            for column in 0..4 {
                y[row * row_stride + column] = colour(column)[0];
            }
        }
        // One chroma row of two samples: red's, then blue's.
        let (u, v) = ([red[1], blue[1]], [red[2], blue[2]]);
        let plane = |data, pixel_stride| Plane {
            data,
            row_stride,
            pixel_stride,
        };
        let chroma = match layout {
            "planar" => Chroma::Planar {
                u: plane(u.to_vec(), 1),
                v: plane(v.to_vec(), 1),
            },
            "spaced" => Chroma::Planar {
                u: plane(vec![u[0], 0, 0, u[1]], 3),
                v: plane(vec![v[0], 0, 0, v[1]], 3),
            },
            "nv12" => Chroma::UFirst(plane(vec![u[0], v[0], u[1], v[1]], 2)),
            "nv21" => Chroma::VFirst(plane(vec![v[0], u[0], v[1], u[1]], 2)),
            _ => unreachable!(),
        };
        Frame {
            left,
            top: 0,
            width,
            height: 2,
            y: plane(y, 1),
            chroma,
        }
    }

    const LIMITED_601: Colors = Colors {
        matrix: YuvStandardMatrix::Bt601,
        range: YuvRange::Limited,
    };

    /// The BGRA pixel at `x`, `y` of `picture`, as RGB.
    fn rgb(picture: &RgbaImage, x: u32, y: u32) -> [u8; 3] {
        let [b, g, r, a] = picture.get_pixel(x, y).0;
        assert_eq!(a, 255);
        [r, g, b]
    }

    fn near(actual: [u8; 3], expected: [u8; 3]) -> bool {
        actual
            .iter()
            .zip(expected)
            .all(|(&a, e)| a.abs_diff(e) <= 3)
    }

    #[test]
    fn every_chroma_layout_converts_to_the_same_colours() {
        for layout in ["planar", "spaced", "nv12", "nv21"] {
            let picture = picture(&frame(layout, 0, 4), LIMITED_601, 0).unwrap();
            assert_eq!(picture.dimensions(), (4, 2), "{layout}");
            for y in 0..2 {
                assert!(near(rgb(&picture, 0, y), [255, 0, 0]), "{layout}");
                assert!(near(rgb(&picture, 3, y), [0, 0, 255]), "{layout}");
            }
        }
    }

    #[test]
    fn the_crop_is_kept_and_the_picture_turned_upright() {
        for layout in ["planar", "spaced", "nv12", "nv21"] {
            let picture = picture(&frame(layout, 2, 2), LIMITED_601, 0).unwrap();
            assert_eq!(picture.dimensions(), (2, 2), "{layout}");
            assert!(near(rgb(&picture, 0, 0), [0, 0, 255]), "{layout}");
        }
        // Turned a quarter clockwise, the red left half is on top.
        let turned = picture(&frame("nv12", 0, 4), LIMITED_601, 90).unwrap();
        assert_eq!(turned.dimensions(), (2, 4));
        assert!(near(rgb(&turned, 0, 0), [255, 0, 0]));
        assert!(near(rgb(&turned, 0, 3), [0, 0, 255]));
        let upside_down = picture(&frame("nv12", 0, 4), LIMITED_601, 180).unwrap();
        assert!(near(rgb(&upside_down, 0, 0), [0, 0, 255]));
        let turned_back = picture(&frame("nv12", 0, 4), LIMITED_601, 270).unwrap();
        assert!(near(rgb(&turned_back, 0, 0), [0, 0, 255]));
    }

    #[test]
    fn a_crop_outside_the_planes_is_refused() {
        let mut outside = frame("nv12", 0, 4);
        outside.top = 4;
        assert!(picture(&outside, LIMITED_601, 0).is_err());
        let mut spaced = frame("spaced", 0, 4);
        spaced.left = 6;
        spaced.width = 2;
        assert!(picture(&spaced, LIMITED_601, 0).is_err());
    }

    #[test]
    fn colours_follow_the_video_or_its_size() {
        let colors = |matrix, full, width, height| Colors::of(matrix, full, width, height);
        assert_eq!(colors(None, None, 640, 480), LIMITED_601);
        assert_eq!(
            colors(None, None, 720, 1280),
            Colors {
                matrix: YuvStandardMatrix::Bt709,
                range: YuvRange::Limited,
            }
        );
        assert_eq!(
            colors(Some(YuvStandardMatrix::Bt2020), Some(true), 640, 480),
            Colors {
                matrix: YuvStandardMatrix::Bt2020,
                range: YuvRange::Full,
            }
        );
        assert_eq!(colors(None, Some(false), 640, 480), LIMITED_601);
    }
}
