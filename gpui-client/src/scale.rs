//! The size of the interface. gpui-component sets the window's rem to the theme's font
//! size, so the scale sets the font sizes and every length given in rems follows them.

use crate::node::Node;
use gpui_kit::component::avatar::Avatar;
use gpui_kit::component::theme::Theme;
use gpui_kit::component::{Sizable, Size};
use gpui_kit::{App, AppContext, Global, KeyBinding, Styled, px, rems};
use proscenium_core::api;

/// The sizes offered, in percent of the default size.
pub const SCALES: [u32; 9] = [75, 80, 90, 100, 110, 125, 150, 175, 200];

pub const DEFAULT_SCALE: u32 = 100;

/// gpui-component's default font sizes, the size at 100 percent.
const FONT_SIZE: f32 = 16.;
const MONO_FONT_SIZE: f32 = 13.;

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
/// accent color.
pub fn choose(percent: u32, cx: &mut App) {
    let percent = apply(percent, cx);
    let store =
        Node::global(cx).call(move |state| async move { api::set_ui_scale(&state, percent).await });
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

#[cfg(test)]
mod tests {
    use super::*;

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
