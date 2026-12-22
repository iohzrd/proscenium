//! Where call and stage audio plays on Android: the earpiece, the speaker, or a wired or
//! Bluetooth headset, from Android's communication devices. Choosing one routes the audio
//! there and restarts the streams of a call in progress. Android lists these devices from
//! API 31; below that the list is empty.

use crate::bridge::Node;
use crate::translate::tr;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Disableable, Sizable, h_flex, v_flex};
use gpui_kit::{
    AppContext, Context, FontWeight, IntoElement, ParentElement, Render, SharedString, Styled,
    Window, div, prelude::FluentBuilder,
};
use node::api;

/// A device audio can be routed to.
#[derive(Clone, Debug, PartialEq)]
pub struct Output {
    pub id: i32,
    pub label: String,
}

pub struct AudioRoute {
    /// `None` while the devices are listed.
    outputs: Option<Vec<Output>>,
    /// The device chosen here; Android does not report the one in use before that.
    chosen: Option<i32>,
    switching: bool,
    error: Option<SharedString>,
}

impl AudioRoute {
    /// List the devices.
    pub fn new(cx: &mut Context<Self>) -> Self {
        let list = cx.background_spawn(async { api::list_android_audio_devices() });
        cx.spawn(async move |this, cx| {
            let listed = list.await;
            let _ = this.update(cx, |this, cx| {
                match listed {
                    Ok(devices) => {
                        this.outputs = Some(
                            devices
                                .into_iter()
                                .map(|device| Output {
                                    id: device.id,
                                    label: device.label,
                                })
                                .collect(),
                        )
                    }
                    Err(e) => {
                        this.outputs = Some(Vec::new());
                        this.error = Some(tr!("Failed to load audio devices: {error}", error = e));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        Self {
            outputs: None,
            chosen: None,
            switching: false,
            error: None,
        }
    }

    /// A picker of `outputs`, already listed.
    #[cfg(test)]
    pub fn with_outputs(outputs: Vec<Output>) -> Self {
        Self {
            outputs: Some(outputs),
            chosen: None,
            switching: false,
            error: None,
        }
    }

    fn choose(&mut self, id: i32, cx: &mut Context<Self>) {
        if self.switching {
            return;
        }
        self.switching = true;
        self.error = None;
        let set = Node::global(cx)
            .call(move |state| async move { api::set_android_audio_device(&state, id).await });
        cx.spawn(async move |this, cx| {
            let result = set.await;
            let _ = this.update(cx, |this, cx| {
                this.switching = false;
                match result {
                    Ok(()) => this.chosen = Some(id),
                    Err(e) => {
                        this.error = Some(tr!("Failed to set audio device: {error}", error = e))
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

impl Render for AudioRoute {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, danger) = (theme.muted_foreground, theme.danger);
        let body = match &self.outputs {
            None => div()
                .text_sm()
                .text_color(muted)
                .child(tr!("Loading audio devices..."))
                .into_any_element(),
            Some(outputs) if outputs.is_empty() => div()
                .text_sm()
                .text_color(muted)
                .child(tr!("No audio outputs to choose from."))
                .into_any_element(),
            Some(outputs) => h_flex()
                .gap_1()
                .flex_wrap()
                .children(outputs.iter().map(|output| {
                    let id = output.id;
                    let button = Button::new(SharedString::from(format!("audio-route-{id}")))
                        .label(output.label.clone())
                        .small()
                        .disabled(self.switching);
                    let button = if self.chosen == Some(id) {
                        button.primary()
                    } else {
                        button.ghost()
                    };
                    button.on_click(cx.listener(move |this, _, _, cx| this.choose(id, cx)))
                }))
                .into_any_element(),
        };
        v_flex()
            .gap_2()
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(tr!("Audio output")),
            )
            .child(body)
            .when_some(self.error.clone(), |this, error| {
                this.child(div().text_sm().text_color(danger).child(error))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_node::{TestNode, wait_until};
    use gpui_kit::TestAppContext;
    use gpui_kit::test::TestWindowExt;

    #[gpui_kit::test]
    fn choosing_an_output_routes_the_audio_there(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let _node = TestNode::start(cx);
        let outputs = vec![
            Output {
                id: 3,
                label: "Phone earpiece".into(),
            },
            Output {
                id: 5,
                label: "Speaker".into(),
            },
        ];
        let opening = cx.update(|cx| {
            gpui_kit::open_window(Default::default(), cx, |_, cx| {
                cx.new(|_| AudioRoute::with_outputs(outputs))
            })
        });
        let (window, route) = crate::opened(opening, cx);
        cx.run_until_parked();
        assert_eq!(route.read_with(cx, |route, _| route.chosen), None);

        cx.update_window(window, |_, window, cx| window.click("audio-route-5", cx))
            .expect("test window");
        assert!(route.read_with(cx, |route, _| route.switching));
        wait_until(cx, |cx| {
            route.read_with(cx, |route, _| !route.switching && route.chosen == Some(5))
        });
        assert_eq!(route.read_with(cx, |route, _| route.error.clone()), None);
    }

    /// Off Android there is nothing to route to.
    #[gpui_kit::test]
    fn the_list_is_empty_off_android(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let _node = TestNode::start(cx);
        let route = cx.new(AudioRoute::new);
        wait_until(cx, |cx| {
            route.read_with(cx, |route, _| route.outputs == Some(Vec::new()))
        });
    }
}
