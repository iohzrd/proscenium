//! The profile QR code: a `proscenium://` link to the profile, encoded with error
//! correction level H, and the dialog that shows it with the user's keys and a link to
//! copy.

use crate::bridge::Node;
use crate::scale;
use crate::translate::tr;
use gpui_kit::assets;
use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme, Icon, Sizable, WindowExt, h_flex, v_flex};
use gpui_kit::{
    App, AppContext, Bounds, ClipboardItem, Context, IntoElement, ParentElement, Pixels, Render,
    SharedString, Styled, Task, TestSupportExt, Window, canvas, div, fill, point, prelude::*, px,
    rems, size,
};
use node::api;
use protocol::Pubkey;
use qrcode::{Color, EcLevel, QrCode};
use std::sync::Arc;
use std::time::Duration;

/// Light modules around the code, as the QR specification asks of readers' surroundings.
const QUIET_ZONE: usize = 4;

/// Largest side of the drawn code, quiet zone included, at the default interface scale.
const MAX_SIDE: f32 = 240.;

/// The link a profile's QR code encodes: the profile's public key and, when known, the
/// first of its devices' node IDs.
pub use protocol::links::profile_link;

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

/// The code drawn black on white, filling the element it is drawn in: its modules a whole
/// number of device pixels, so that none blur, and centered in what that leaves over.
pub fn fitted_code(matrix: Arc<QrMatrix>) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds: Bounds<Pixels>, _, window, _| {
            window.paint_quad(fill(bounds, gpui_kit::white()));
            let device = window.scale_factor();
            let room = bounds.size.width.min(bounds.size.height).as_f32() * device;
            let side = matrix.side() as f32;
            let module = px((room / side).floor().max(1.) / device);
            let drawn = module * side;
            let origin = bounds.origin
                + point(
                    (bounds.size.width - drawn) / 2. + module * QUIET_ZONE as f32,
                    (bounds.size.height - drawn) / 2. + module * QUIET_ZONE as f32,
                );
            for (row, column, length) in matrix.runs() {
                let start = origin + point(module * column as f32, module * row as f32);
                let run = Bounds::new(start, size(module * length as f32, module));
                window.paint_quad(fill(run, gpui_kit::black()));
            }
        },
    )
    .size_full()
}

/// The dialog's content: the code, the user's keys, each row copying its key, and Copy
/// link.
pub struct ProfileQr {
    pubkey: Pubkey,
    node_ids: Vec<Pubkey>,
    matrix: Option<Arc<QrMatrix>>,
    /// What was copied last, for a while: a key's row (`pubkey`, `node-<index>`), `link`
    /// or `app-link`.
    copied: Option<String>,
    /// The link to copy is being looked up.
    linking: bool,
    _copied_reset: Option<Task<()>>,
}

impl ProfileQr {
    fn new(pubkey: Pubkey, node_ids: Vec<Pubkey>) -> Self {
        let link = profile_link(&pubkey, node_ids.first());
        Self {
            matrix: QrMatrix::new(&link).map(Arc::new),
            pubkey,
            node_ids,
            copied: None,
            linking: false,
            _copied_reset: None,
        }
    }

    fn copy(&mut self, key: String, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.copied = Some(key);
        self._copied_reset = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            let _ = this.update(cx, |this, cx| {
                this.copied = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Copy a link to the profile: the address of its page on a discovery server that
    /// shows it (`api::web_link_to_profile`), which anyone can open, or else the link of
    /// the code, which the app opens.
    fn copy_link(&mut self, cx: &mut Context<Self>) {
        if self.linking {
            return;
        }
        self.linking = true;
        let app_link = profile_link(&self.pubkey, self.node_ids.first());
        let pubkey = self.pubkey.clone();
        let lookup = Node::global(cx)
            .call(move |state| async move { api::web_link_to_profile(&state, pubkey).await });
        cx.spawn(async move |this, cx| {
            let web = lookup.await.unwrap_or_else(|e| {
                log::warn!("looking for a profile's page: {e}");
                None
            });
            let _ = this.update(cx, |this, cx| {
                this.linking = false;
                let key = if web.is_some() { "link" } else { "app-link" };
                this.copy(key.to_string(), web.unwrap_or(app_link), cx);
            });
        })
        .detach();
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
                .child(tr!("The link is too long for a QR code."))
                .into_any_element(),
        };
        let mut keys = vec![(
            "pubkey".to_string(),
            tr!("Public key"),
            self.pubkey.to_string(),
        )];
        for (ix, id) in self.node_ids.iter().enumerate() {
            let label = if self.node_ids.len() > 1 {
                tr!("Node ID {number}", number = ix + 1)
            } else {
                tr!("Node ID")
            };
            keys.push((format!("node-{ix}"), label, id.to_string()));
        }
        // A key's whole row copies it, so it is easy to tap on a phone; the icon at its
        // end says so, and says when it was copied.
        let keys = v_flex()
            .w_full()
            .children(keys.into_iter().map(|(key, label, id)| {
                let copied = self.copied.as_deref() == Some(key.as_str());
                h_flex()
                    .id(SharedString::from(format!("copy-{key}")))
                    .test_support()
                    .min_h(rems(2.25))
                    .px_2()
                    .gap_2()
                    .items_center()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|row| row.bg(theme.secondary_hover))
                    .text_xs()
                    .child(
                        div()
                            .w(rems(5.))
                            .flex_none()
                            .text_color(theme.muted_foreground)
                            .child(label),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("key-{key}")))
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(theme.mono_font_family.clone())
                            .child(id.clone()),
                    )
                    .child(if copied {
                        div()
                            .flex_none()
                            .text_color(theme.success)
                            .child(tr!("Copied"))
                            .into_any_element()
                    } else {
                        Icon::new(assets::IconName::Copy)
                            .small()
                            .flex_none()
                            .text_color(theme.muted_foreground)
                            .into_any_element()
                    })
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.copy(key.clone(), id.clone(), cx)),
                    )
            }));
        v_flex()
            .gap_3()
            .items_center()
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(tr!("Scan to follow")),
            )
            .child(code)
            .child(keys)
            .child(
                Button::new("copy-link")
                    .icon(Icon::new(assets::IconName::Link))
                    .label(match self.copied.as_deref() {
                        _ if self.linking => tr!("Copying..."),
                        Some("link") => tr!("Link copied"),
                        Some("app-link") => tr!("App link copied"),
                        _ => tr!("Copy link"),
                    })
                    .outline()
                    .small()
                    .w_full()
                    .on_click(cx.listener(|this, _, _, cx| this.copy_link(cx))),
            )
    }
}

/// Open the QR dialog of the profile `pubkey`, whose devices are `node_ids`.
pub fn open_profile_qr(pubkey: &Pubkey, node_ids: &[Pubkey], window: &mut Window, cx: &mut App) {
    let content = cx.new(|_| ProfileQr::new(pubkey.clone(), node_ids.to_vec()));
    window.open_dialog(cx, move |dialog, window, _| {
        dialog
            .title(tr!("Profile QR code"))
            .w(rems(21.25).to_pixels(window.rem_size()))
            .child(content.clone())
            .footer(
                Button::new("qr-close")
                    .label(tr!("Close"))
                    .small()
                    .outline()
                    .on_click(|_, window, cx| window.close_dialog(cx)),
            )
    });
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use protocol::test_util::*;

    #[test]
    fn the_profile_link_names_the_first_device_when_known() {
        let (pubkey, node_id) = (pk("user"), pk("device"));
        assert_eq!(
            profile_link(&pubkey, None),
            format!("proscenium://profile/{pubkey}")
        );
        assert_eq!(
            profile_link(&pubkey, Some(&node_id)),
            format!("proscenium://profile/{pubkey}?transport={node_id}")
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
        let link = profile_link(&pk("user"), Some(&pk("device")));
        let matrix = QrMatrix::new(&link).expect("a code");
        assert_eq!(decode(&matrix), link);
        assert!(QrMatrix::new(&"x".repeat(4000)).is_none());
    }
}
