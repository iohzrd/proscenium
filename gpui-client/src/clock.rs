//! Ages that change as time passes, as the Svelte `Timeago` component. `time_ago` returns
//! a timestamp's age and records when that text changes next; one task redraws the
//! windows at the earliest recorded time, and the redraw renders every age again. A
//! redraw happens every second only while a drawn age is under a minute.
//! `date_time_tooltip` shows the full date and time, as `Timeago`'s title.

use crate::util::{age, date_time};
use gpui_kit::component::label::Label;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{AnyView, App, Global, Task, Window};
use jiff::tz::TimeZone;
use proscenium_types::now_millis;
use std::cell::{Cell, RefCell};
use std::time::Duration;

#[derive(Default)]
struct Clock {
    /// Unix ms of the scheduled redraw.
    redraw_at: Cell<Option<u64>>,
    /// The task that redraws at `redraw_at`; replacing it cancels it.
    redraw: RefCell<Option<Task<()>>>,
}

impl Global for Clock {}

pub fn init(cx: &mut App) {
    cx.set_global(Clock::default());
}

/// The age of `timestamp_ms` (Unix ms), as `util::age` gives it. Without `init`, the
/// window is not redrawn when the age changes.
pub fn time_ago(timestamp_ms: u64, cx: &App) -> String {
    let (text, changes_at) = age(timestamp_ms, now_millis());
    if let Some(clock) = cx.try_global::<Clock>() {
        clock.redraw_by(changes_at, cx);
    }
    text
}

/// A tooltip builder for an element showing the age of `timestamp_ms` (Unix ms): the
/// date and time in the system time zone, as `util::date_time` gives it.
pub fn date_time_tooltip(timestamp_ms: u64) -> impl Fn(&mut Window, &mut App) -> AnyView {
    move |window, cx| {
        let text = date_time(timestamp_ms, &TimeZone::system());
        Tooltip::element(move |_, _| Label::new(text.clone())).build(window, cx)
    }
}

impl Clock {
    /// Schedules a redraw of the windows at `at` (Unix ms) unless one is scheduled no
    /// later. A redraw scheduled later is cancelled.
    fn redraw_by(&self, at: u64, cx: &App) {
        if self
            .redraw_at
            .get()
            .is_some_and(|scheduled| scheduled <= at)
        {
            return;
        }
        self.redraw_at.set(Some(at));
        let delay = Duration::from_millis(at.saturating_sub(now_millis()));
        let task = cx.spawn(async move |cx| {
            cx.background_executor().timer(delay).await;
            cx.update(|cx| {
                if let Some(clock) = cx.try_global::<Clock>() {
                    clock.redraw_at.set(None);
                }
                cx.refresh_windows();
            });
        });
        self.redraw.replace(Some(task));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{
        AnyWindowHandle, AppContext, Bounds, Context, IntoElement, ParentElement, Point, Render,
        Styled, TestAppContext, TestSupportExt, WindowBounds, WindowOptions, div, prelude::*, px,
        size,
    };
    use std::rc::Rc;

    /// Ages of `timestamps`, counting its renders.
    struct Ages {
        timestamps: Vec<u64>,
        renders: Rc<Cell<usize>>,
    }

    impl Render for Ages {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.renders.set(self.renders.get() + 1);
            div().children(self.timestamps.iter().map(|&t| time_ago(t, cx)))
        }
    }

    /// An age two hours old is redrawn in an hour, not before; an age added 30 seconds
    /// old cancels that and is redrawn within a second.
    #[gpui_kit::test]
    fn ages_are_redrawn_when_their_text_changes(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            init(cx);
        });
        let renders = Rc::new(Cell::new(0));
        let view = cx.update(|cx| {
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(200.), px(100.)),
                })),
                ..Default::default()
            };
            let ages = Ages {
                timestamps: vec![now_millis() - 2 * 3_600_000],
                renders: renders.clone(),
            };
            gpui_kit::open_window(options, cx, |_, cx| cx.new(|_| ages))
                .expect("open test window")
                .1
        });
        cx.run_until_parked();
        let drawn = renders.get();
        assert!(drawn > 0);

        cx.executor().advance_clock(Duration::from_secs(60));
        cx.run_until_parked();
        assert_eq!(renders.get(), drawn);
        cx.executor().advance_clock(Duration::from_secs(3_600));
        cx.run_until_parked();
        assert_eq!(renders.get(), drawn + 1);

        view.update(cx, |view, cx| {
            view.timestamps.push(now_millis() - 30_000);
            cx.notify();
        });
        cx.run_until_parked();
        let drawn = renders.get();
        cx.executor().advance_clock(Duration::from_millis(1_100));
        cx.run_until_parked();
        assert_eq!(renders.get(), drawn + 1);
    }

    /// An age three days old with its date and time as a tooltip.
    struct Dated(u64);

    impl Render for Dated {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().p_4().child(
                div()
                    .id("age")
                    .test_support()
                    .tooltip(date_time_tooltip(self.0))
                    .child(time_ago(self.0, cx)),
            )
        }
    }

    fn painted_texts(window: AnyWindowHandle, cx: &mut TestAppContext) -> Vec<String> {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            gpui_kit::base::test_support::texts(window)
                .iter()
                .map(|text| text.text().to_string())
                .collect()
        })
        .expect("test window")
    }

    /// Hovering an age shows its date and time after the tooltip delay, not before.
    #[gpui_kit::test]
    fn hovered_ages_show_their_date_and_time(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            init(cx);
        });
        let timestamp = now_millis() - 3 * 86_400_000;
        let window = cx.update(|cx| {
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(400.), px(200.)),
                })),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |_, cx| cx.new(|_| Dated(timestamp)))
                .expect("open test window")
                .0
        });
        let shown = date_time(timestamp, &TimeZone::system());
        assert!(!painted_texts(window, cx).contains(&shown));

        cx.update_window(window, |_, window, cx| window.hover("age", cx))
            .expect("test window");
        cx.run_until_parked();
        assert!(!painted_texts(window, cx).contains(&shown));
        cx.executor().advance_clock(Duration::from_millis(600));
        cx.run_until_parked();
        let texts = painted_texts(window, cx);
        assert!(texts.contains(&shown), "{texts:?}, expected {shown}");
    }
}
