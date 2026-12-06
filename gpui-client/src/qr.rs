//! The profile QR code, as the Svelte profile's QR dialog: a `proscenium://` link to the
//! profile, encoded with error correction level H like `@svelte-put/qr`'s default.

use crate::scale;
use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme, Sizable, WindowExt, h_flex, v_flex};
use gpui_kit::{
    App, AppContext, Bounds, ClipboardItem, Context, IntoElement, ParentElement, Pixels, Render,
    SharedString, Styled, Task, TestSupportExt, Window, canvas, div, fill, point, prelude::*, px,
    rems, size,
};
use qrcode::{Color, EcLevel, QrCode};
use std::sync::Arc;
use std::time::Duration;

/// Light modules around the code, as the QR specification asks of readers' surroundings.
const QUIET_ZONE: usize = 4;

/// Largest side of the drawn code, quiet zone included, at the default interface scale.
const MAX_SIDE: f32 = 240.;

/// The link the Svelte profile encodes: the profile's public key and, when known, the
/// first of its devices' node IDs, each escaped as JavaScript's `encodeURIComponent`.
pub fn profile_link(pubkey: &str, node_id: Option<&str>) -> String {
    let link = format!("proscenium://profile/{}", encode_uri_component(pubkey));
    match node_id {
        Some(node_id) => format!("{link}?transport={}", encode_uri_component(node_id)),
        None => link,
    }
}

/// ECMA-262 §19.2.6.4 `encodeURIComponent`, through §19.2.6.5 Encode with an empty
/// _extraUnescaped_: the ASCII word characters and `-.!~*'()` stay, and every other code
/// point becomes its UTF-8 octets as `%XX` in uppercase hexadecimal. A `str` cannot hold
/// the unpaired surrogates that make Encode throw.
pub fn encode_uri_component(text: &str) -> String {
    let mut encoded = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_ascii_alphanumeric() || "_-.!~*'()".contains(c) {
            encoded.push(c);
        } else {
            let mut octets = [0; 4];
            for octet in c.encode_utf8(&mut octets).bytes() {
                encoded.push_str(&format!("%{octet:02X}"));
            }
        }
    }
    encoded
}

/// The modules of a QR code, row by row.
pub struct QrMatrix {
    width: usize,
    dark: Vec<bool>,
}

impl QrMatrix {
    /// The code of `data`, or `None` when it is too long for any QR code.
    pub fn new(data: &str) -> Option<Self> {
        let code = QrCode::with_error_correction_level(data, EcLevel::H).ok()?;
        Some(Self {
            width: code.width(),
            dark: code
                .to_colors()
                .into_iter()
                .map(|color| color == Color::Dark)
                .collect(),
        })
    }

    /// The runs of dark modules, as (row, first column, length), so that a row's
    /// neighbouring modules are drawn as one rectangle.
    fn runs(&self) -> Vec<(usize, usize, usize)> {
        let mut runs = Vec::new();
        for (row, modules) in self.dark.chunks(self.width).enumerate() {
            let mut column = 0;
            while column < self.width {
                if !modules[column] {
                    column += 1;
                    continue;
                }
                let start = column;
                while column < self.width && modules[column] {
                    column += 1;
                }
                runs.push((row, start, column - start));
            }
        }
        runs
    }

    /// Modules along a side, quiet zone included.
    pub fn side(&self) -> usize {
        self.width + 2 * QUIET_ZONE
    }

    /// Whether the module at `column` and `row`, counted from the quiet zone's corner, is
    /// dark.
    #[cfg(test)]
    pub fn is_dark_with_quiet_zone(&self, column: usize, row: usize) -> bool {
        let (Some(column), Some(row)) =
            (column.checked_sub(QUIET_ZONE), row.checked_sub(QUIET_ZONE))
        else {
            return false;
        };
        column < self.width && row < self.width && self.dark[row * self.width + column]
    }
}

/// The code drawn black on white, each module a whole number of pixels so that none
/// blur.
pub fn code_element(matrix: Arc<QrMatrix>, cx: &App) -> impl IntoElement {
    let max_side = MAX_SIDE * scale::factor(cx);
    let module = (max_side / matrix.side() as f32).floor().max(1.);
    let side = px(module * matrix.side() as f32);
    let module = px(module);
    div()
        .id("qr-code")
        .test_support()
        .size(side)
        .flex_none()
        .bg(gpui_kit::white())
        .child(
            canvas(
                |_, _, _| {},
                move |bounds: Bounds<Pixels>, _, window, _| {
                    for (row, column, length) in matrix.runs() {
                        let origin = bounds.origin
                            + point(
                                module * (column + QUIET_ZONE) as f32,
                                module * (row + QUIET_ZONE) as f32,
                            );
                        let run = Bounds::new(origin, size(module * length as f32, module));
                        window.paint_quad(fill(run, gpui_kit::black()));
                    }
                },
            )
            .size_full(),
        )
}

/// The dialog's content: the code, the link and a Copy button.
pub struct ProfileQr {
    link: SharedString,
    matrix: Option<Arc<QrMatrix>>,
    copied: bool,
    _copied_reset: Option<Task<()>>,
}

impl ProfileQr {
    fn new(link: String) -> Self {
        Self {
            matrix: QrMatrix::new(&link).map(Arc::new),
            link: link.into(),
            copied: false,
            _copied_reset: None,
        }
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(self.link.to_string()));
        self.copied = true;
        self._copied_reset = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            let _ = this.update(cx, |this, cx| {
                this.copied = false;
                cx.notify();
            });
        }));
        cx.notify();
    }
}

impl Render for ProfileQr {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let code = match &self.matrix {
            Some(matrix) => code_element(matrix.clone(), cx).into_any_element(),
            None => div()
                .text_sm()
                .text_color(theme.danger)
                .child("The link is too long for a QR code.")
                .into_any_element(),
        };
        v_flex()
            .gap_3()
            .items_center()
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("Scan to follow"),
            )
            .child(code)
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .id("qr-link")
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .font_family(theme.mono_font_family.clone())
                            .child(self.link.clone()),
                    )
                    .child(
                        div()
                            .id("copy-qr-link")
                            .test_support()
                            .flex_none()
                            .text_xs()
                            .cursor_pointer()
                            .text_color(theme.link)
                            .child(if self.copied { "Copied" } else { "Copy" })
                            .on_click(cx.listener(|this, _, _, cx| this.copy(cx))),
                    ),
            )
    }
}

/// Open the QR dialog of the profile `pubkey`, whose first device is `node_id`.
pub fn open_profile_qr(pubkey: &str, node_id: Option<&str>, window: &mut Window, cx: &mut App) {
    let content = cx.new(|_| ProfileQr::new(profile_link(pubkey, node_id)));
    window.open_dialog(cx, move |dialog, window, _| {
        dialog
            .title("Profile QR code")
            .w(rems(21.25).to_pixels(window.rem_size()))
            .child(content.clone())
            .footer(
                Button::new("qr-close")
                    .label("Close")
                    .small()
                    .outline()
                    .on_click(|_, window, cx| window.close_dialog(cx)),
            )
    });
}

#[cfg(test)]
pub mod tests {
    use super::*;

    #[test]
    fn components_are_escaped_as_encode_uri_component() {
        let kept = "ABCXYZabcxyz0189_-.!~*'()";
        assert_eq!(encode_uri_component(kept), kept);
        assert_eq!(
            encode_uri_component(";/?:@&=+$,# %"),
            "%3B%2F%3F%3A%40%26%3D%2B%24%2C%23%20%25"
        );
        assert_eq!(encode_uri_component("\u{e9}"), "%C3%A9");
        assert_eq!(encode_uri_component("\u{20ac}"), "%E2%82%AC");
        assert_eq!(encode_uri_component("\u{1f600}"), "%F0%9F%98%80");
    }

    #[test]
    fn the_profile_link_names_the_first_device_when_known() {
        let pubkey = "ab".repeat(32);
        assert_eq!(
            profile_link(&pubkey, None),
            format!("proscenium://profile/{pubkey}")
        );
        assert_eq!(
            profile_link(&pubkey, Some("n0de")),
            format!("proscenium://profile/{pubkey}?transport=n0de")
        );
    }

    /// Draw `matrix` as `runs` paints it, four pixels a module, and read it back.
    pub fn decode(matrix: &QrMatrix) -> String {
        let scale = 4;
        let side = matrix.side() * scale;
        let mut pixels = vec![255u8; side * side];
        for (row, column, length) in matrix.runs() {
            for y in 0..scale {
                let y = (row + QUIET_ZONE) * scale + y;
                let x = (column + QUIET_ZONE) * scale;
                pixels[y * side + x..y * side + x + length * scale].fill(0);
            }
        }
        crate::scanner::decode_luma(pixels, side as u32, side as u32).expect("a readable code")
    }

    #[test]
    fn the_drawn_code_reads_back_as_the_link() {
        let link = profile_link(&"ab".repeat(32), Some(&"cd".repeat(32)));
        let matrix = QrMatrix::new(&link).expect("a code");
        assert_eq!(decode(&matrix), link);
        assert!(QrMatrix::new(&"x".repeat(4000)).is_none());
    }
}
