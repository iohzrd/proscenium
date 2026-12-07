//! A ghost button shows no box until it is hovered, so at the start or end of a column
//! its label, not its box, is placed on the column's edge: the button is moved out of the
//! column by its padding, and its hover background extends past the column by as much.

use gpui_kit::component::button::Button;
use gpui_kit::component::{Sizable, Size};
use gpui_kit::{AbsoluteLength, Styled, rems};

/// The horizontal padding gpui-component's `Button` gives a labeled button of `size`:
/// `px_1`, `px_2`, `px_2p5` and `px_3` from XSmall to Large, a fifth of a custom size.
fn label_padding(size: Size) -> AbsoluteLength {
    match size {
        Size::XSmall => rems(0.25).into(),
        Size::Small => rems(0.5).into(),
        Size::Medium => rems(0.625).into(),
        Size::Large => rems(0.75).into(),
        Size::Size(side) => (side * 0.2).into(),
    }
}

/// Sizes a labeled button and moves it out of its column by its padding.
pub trait AlignLabel: Sizable + Styled + Sized {
    /// Size `size`, with the label's left edge on the column's left edge.
    fn label_at_start(self, size: Size) -> Self {
        self.with_size(size).ml(-label_padding(size))
    }

    /// Size `size`, with the label's right edge on the column's right edge.
    fn label_at_end(self, size: Size) -> Self {
        self.with_size(size).mr(-label_padding(size))
    }
}

impl AlignLabel for Button {}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::component::button::ButtonVariants;
    use gpui_kit::component::{h_flex, v_flex};
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{
        AnyWindowHandle, AppContext, Bounds, Context, IntoElement, ParentElement, Pixels, Point,
        Render, TestAppContext, TestSupportExt, Window, WindowBounds, WindowOptions, div,
        prelude::*, px, size,
    };

    const SIZES: [Size; 5] = [
        Size::XSmall,
        Size::Small,
        Size::Medium,
        Size::Large,
        Size::Size(px(40.)),
    ];

    /// For each size: a ghost and a text button with the same label, then a column with
    /// a ghost button aligned at its start and one aligned at its end.
    struct Buttons;

    impl Render for Buttons {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            v_flex()
                .p_8()
                .gap_2()
                .children(SIZES.iter().enumerate().map(|(ix, &size)| {
                    v_flex()
                        .gap_1()
                        .child(
                            h_flex()
                                .gap_4()
                                .child(
                                    Button::new(("ghost", ix))
                                        .label("Back")
                                        .ghost()
                                        .with_size(size),
                                )
                                .child(
                                    Button::new(("text", ix))
                                        .label("Back")
                                        .text()
                                        .with_size(size),
                                ),
                        )
                        .child(
                            v_flex()
                                .id(("column", ix))
                                .test_support()
                                .w(px(240.))
                                .items_start()
                                .child(
                                    Button::new(("start", ix))
                                        .label("Back")
                                        .ghost()
                                        .label_at_start(size),
                                )
                                .child(
                                    div().w_full().flex().justify_end().child(
                                        Button::new(("end", ix))
                                            .label("Refresh")
                                            .ghost()
                                            .label_at_end(size),
                                    ),
                                ),
                        )
                }))
        }
    }

    fn bounds(
        window: AnyWindowHandle,
        id: (&'static str, usize),
        cx: &mut TestAppContext,
    ) -> Bounds<Pixels> {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.find(id).bounds()
        })
        .expect("test window")
    }

    /// `label_padding` is the padding gpui-component gives each size: a ghost button is
    /// wider than a text button, which has none, by twice the padding. An aligned button
    /// extends past its column by the padding, so its label is on the column's edge.
    #[gpui_kit::test]
    fn labels_are_placed_on_the_column_edges(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let window = cx.update(|cx| {
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(500.), px(900.)),
                })),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |_, cx| cx.new(|_| Buttons))
                .expect("open test window")
                .0
        });
        let rem = cx
            .update_window(window, |_, window, _| window.rem_size())
            .expect("test window");
        for (ix, &size) in SIZES.iter().enumerate() {
            let padding = label_padding(size).to_pixels(rem);
            let ghost = bounds(window, ("ghost", ix), cx);
            let text = bounds(window, ("text", ix), cx);
            let measured = (ghost.size.width - text.size.width) / 2.;
            assert!(
                (measured - padding).abs() < px(0.5),
                "{size:?}: padding {measured:?}, expected {padding:?}"
            );

            let column = bounds(window, ("column", ix), cx);
            let start = bounds(window, ("start", ix), cx);
            let end = bounds(window, ("end", ix), cx);
            assert!(
                (start.left() + padding - column.left()).abs() < px(0.5),
                "{size:?}: {start:?} in {column:?}"
            );
            assert!(
                (end.right() - padding - column.right()).abs() < px(0.5),
                "{size:?}: {end:?} in {column:?}"
            );
        }
    }
}
