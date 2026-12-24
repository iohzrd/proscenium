//! The size of the interface. gpui-component sets the window's rem to the theme's font
//! size, so the scale sets the font sizes and every length given in rems follows them.

use crate::bridge::Node;
use gpui_kit::component::avatar::Avatar;
use gpui_kit::component::theme::Theme;
use gpui_kit::component::{Sizable, Size, h_flex, white};
use gpui_kit::{
    AnyElement, App, AppContext, Div, FontWeight, Global, Hsla, IntoElement, KeyBinding,
    ParentElement, SharedString, Styled, TestSupportExt, div, prelude::*, px, relative, rems,
};
use node::api;

/// The sizes offered, in percent of the default size.
pub const SCALES: [u32; 9] = [75, 80, 90, 100, 110, 125, 150, 175, 200];

pub const DEFAULT_SCALE: u32 = 100;

/// gpui-component's default font sizes, the size at 100 percent.
const FONT_SIZE: f32 = 16.;
const MONO_FONT_SIZE: f32 = 13.;

/// A count badge shows this number, followed by "+", for larger counts.
const BADGE_MAX: usize = 99;

/// The left edge of `count_badge`'s count, as a fraction of its child's width.
const COUNT_BADGE_LEFT: f32 = 0.55;

gpui_kit::actions!(scale, [Larger, Smaller, Reset]);

/// The scale in effect, in percent.
struct Scale(u32);

impl Global for Scale {}

/// The scale in effect, in percent.
pub fn current(cx: &App) -> u32 {
    cx.try_global::<Scale>()
        .map_or(DEFAULT_SCALE, |scale| scale.0)
}

/// The factor the scale in effect multiplies lengths by, for lengths that are not
/// given in rems.
pub fn factor(cx: &App) -> f32 {
    current(cx) as f32 / 100.
}

/// Size the interface at `percent`, kept within the sizes offered, and return the
/// percentage applied.
pub fn apply(percent: u32, cx: &mut App) -> u32 {
    let percent = percent.clamp(SCALES[0], SCALES[SCALES.len() - 1]);
    cx.set_global(Scale(percent));
    let factor = percent as f32 / 100.;
    Theme::update(cx, |theme| {
        theme.font_size = px(FONT_SIZE * factor);
        theme.mono_font_size = px(MONO_FONT_SIZE * factor);
    });
    percent
}

/// Size the interface at `percent` and store it; storing is best effort, as for the
/// accent color. Before the node runs (the outdated database screen) the size is only
/// applied.
pub fn choose(percent: u32, cx: &mut App) {
    let percent = apply(percent, cx);
    let Some(node) = cx.try_global::<Node>() else {
        return;
    };
    let store = node.call(move |state| async move { api::set_ui_scale(&state, percent).await });
    cx.background_spawn(async move {
        if let Err(e) = store.await {
            log::warn!("storing the interface scale: {e}");
        }
    })
    .detach();
}

/// The size offered after `percent`, larger or smaller, or `percent` at either end.
pub fn step(percent: u32, larger: bool) -> u32 {
    if larger {
        SCALES.into_iter().find(|scale| *scale > percent)
    } else {
        SCALES.into_iter().rev().find(|scale| *scale < percent)
    }
    .unwrap_or(percent)
}

/// Bind the keys that change the scale, as in browsers: Ctrl (Cmd on macOS) with `=` or
/// `+` for larger, `-` for smaller and `0` for the default.
pub fn init(cx: &mut App) {
    #[cfg(target_os = "macos")]
    let keys = ["cmd-=", "cmd-+", "cmd--", "cmd-0"];
    #[cfg(not(target_os = "macos"))]
    let keys = ["ctrl-=", "ctrl-+", "ctrl--", "ctrl-0"];
    cx.bind_keys([
        KeyBinding::new(keys[0], Larger, None),
        KeyBinding::new(keys[1], Larger, None),
        KeyBinding::new(keys[2], Smaller, None),
        KeyBinding::new(keys[3], Reset, None),
    ]);
    cx.on_action(|_: &Larger, cx| choose(step(current(cx), true), cx));
    cx.on_action(|_: &Smaller, cx| choose(step(current(cx), false), cx));
    cx.on_action(|_: &Reset, cx| choose(DEFAULT_SCALE, cx));
}

/// gpui-component gives avatars sizes in pixels, which do not follow the scale. The
/// avatar's style applies after that size, so a box in rems replaces it; the initials
/// keep the style of `size`.
pub trait ScaledAvatar {
    fn scaled(self, size: Size) -> Self;
}

impl ScaledAvatar for Avatar {
    fn scaled(self, size: Size) -> Self {
        let side = match size {
            Size::XSmall => rems(1.),
            Size::Small => rems(1.5),
            Size::Large => rems(5.),
            Size::Size(side) => rems(side / px(FONT_SIZE)),
            _ => rems(3.),
        };
        self.with_size(size).size(side)
    }
}

/// `count` as shown in a count, `99+` above `BADGE_MAX`.
fn count_label(count: usize) -> String {
    if count > BADGE_MAX {
        format!("{BADGE_MAX}+")
    } else {
        count.to_string()
    }
}

/// `label` in white, centered on a `color` pill.
fn count_pill(label: String, color: Hsla) -> Div {
    h_flex()
        .justify_center()
        .items_center()
        .rounded_full()
        .bg(color)
        .text_color(white())
        .line_height(relative(1.))
        .child(label)
}

/// `child` with `count` over its top right corner in `color`, or `child` alone when
/// `count` is 0, for icons. The count's left edge is at `COUNT_BADGE_LEFT` of `child`'s
/// width, so a longer count extends to the right and covers no more of `child`. Sized as
/// gpui-component's `Badge::count` (`Size::Medium`), but in rems, which follow the
/// scale; `Badge` sizes its count in pixels. The number has the id `{id}-count`.
pub fn count_badge(id: &str, count: usize, color: Hsla, child: impl IntoElement) -> AnyElement {
    div()
        .relative()
        .child(child)
        .when(count > 0, |this| {
            this.child(
                count_pill(count_label(count), color)
                    .id(SharedString::from(format!("{id}-count")))
                    .test_support()
                    .absolute()
                    .top(rems(-0.1875))
                    .left(relative(COUNT_BADGE_LEFT))
                    .min_w_3p5()
                    .px_0p5()
                    .py_0p5()
                    .text_size(rems(0.625)),
            )
        })
        .into_any_element()
}

/// `child` with `count` inside its right end, centered vertically, in `color`, or `child`
/// alone when `count` is 0, for full-width buttons whose label is centered: 18 px tall at
/// 16 px per rem. The number has the id `{id}-count` and no hitbox, so a click on it
/// reaches `child`.
pub fn count_at_end(id: &str, count: usize, color: Hsla, child: impl IntoElement) -> AnyElement {
    div()
        .relative()
        .child(child)
        .when(count > 0, |this| {
            this.child(
                h_flex()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right(rems(0.75))
                    .items_center()
                    .child(
                        count_pill(count_label(count), color)
                            .id(SharedString::from(format!("{id}-count")))
                            .test_support()
                            .min_w(rems(1.125))
                            .h(rems(1.125))
                            .px(rems(0.3125))
                            .text_xs()
                            .font_weight(FontWeight::BOLD),
                    ),
            )
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::component::button::Button;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{
        Bounds, Context, Pixels, Point, Render, TestAppContext, Window, WindowBounds,
        WindowOptions, size,
    };

    struct Badged(usize);

    impl Render for Badged {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().p_4().child(count_badge(
                "badge",
                self.0,
                gpui_kit::red(),
                div().size(rems(2.)),
            ))
        }
    }

    #[gpui_kit::test]
    fn count_badges_follow_the_scale(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let open = |count: usize, cx: &mut TestAppContext| {
            let opening = cx.update(|cx| {
                let options = WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: Point::default(),
                        size: size(px(200.), px(200.)),
                    })),
                    ..Default::default()
                };
                gpui_kit::open_window(options, cx, move |_, cx| cx.new(|_| Badged(count)))
            });
            crate::opened(opening, cx).0
        };
        let count_bounds = |window: gpui_kit::AnyWindowHandle, cx: &mut TestAppContext| {
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                window.try_find("badge-count").map(|count| count.bounds())
            })
            .expect("test window")
        };
        let at = |percent: u32, cx: &mut TestAppContext| -> Bounds<Pixels> {
            cx.update(|cx| apply(percent, cx));
            let window = open(7, cx);
            count_bounds(window, cx).expect("a count")
        };
        let normal = at(100, cx);
        let large = at(200, cx);
        let ratio = large.size.height / normal.size.height;
        assert!((ratio - 2.).abs() < 0.15, "{normal:?} {large:?}");
        let ratio = large.size.width / normal.size.width;
        assert!((ratio - 2.).abs() < 0.15, "{normal:?} {large:?}");

        let window = open(0, cx);
        assert_eq!(count_bounds(window, cx), None);

        // A longer count starts at the same place and extends to the right.
        let one = at(100, cx);
        cx.update(|cx| apply(100, cx));
        let window = open(120, cx);
        let three = count_bounds(window, cx).expect("a count");
        assert!(
            (one.left() - three.left()).abs() < px(0.5),
            "{one:?} {three:?}"
        );
        assert!(three.right() > one.right(), "{one:?} {three:?}");
    }

    struct AtEnd {
        clicks: usize,
    }

    impl Render for AtEnd {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().p_4().child(count_at_end(
                "end",
                3,
                gpui_kit::red(),
                Button::new("button")
                    .label("Activity")
                    .w_full()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.clicks += 1;
                        cx.notify();
                    })),
            ))
        }
    }

    /// The count sits inside the right half of the button at its vertical center, and a
    /// click on the count clicks the button.
    #[gpui_kit::test]
    fn counts_at_the_end_sit_inside_their_button(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let opening = cx.update(|cx| {
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(300.), px(120.)),
                })),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |_, cx| cx.new(|_| AtEnd { clicks: 0 }))
        });
        let (window, view) = crate::opened(opening, cx);
        let (button, count) = cx
            .update_window(window, |_, window, cx| {
                window.render_frame(cx);
                (
                    window.find("button").bounds(),
                    window.find("end-count").bounds(),
                )
            })
            .expect("test window");
        assert!(
            count.left() > button.center().x && count.right() < button.right(),
            "{button:?} {count:?}"
        );
        assert!(
            count.top() > button.top() && count.bottom() < button.bottom(),
            "{button:?} {count:?}"
        );
        assert!(
            (count.center().y - button.center().y).abs() < px(1.),
            "{button:?} {count:?}"
        );

        cx.update_window(window, |_, window, cx| window.click("end-count", cx))
            .expect("test window");
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |view, _| view.clicks), 1);
    }

    #[gpui_kit::test]
    fn a_size_chosen_before_the_node_runs_is_applied(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            choose(125, cx);
            assert_eq!(current(cx), 125);
        });
    }

    #[test]
    fn steps_go_through_the_sizes_offered() {
        assert_eq!(step(100, true), 110);
        assert_eq!(step(100, false), 90);
        assert_eq!(step(200, true), 200);
        assert_eq!(step(75, false), 75);
        // A stored size between two offered ones steps to the next offered one.
        assert_eq!(step(133, true), 150);
        assert_eq!(step(133, false), 125);
    }
}
