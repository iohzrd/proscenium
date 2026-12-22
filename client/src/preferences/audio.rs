//! The Audio section of the Preferences page: the microphone and the speaker, or on
//! Android where calls and stages play.

use super::PreferencesView;
use crate::audio_route::AudioRoute;
use crate::bridge::Node;
use crate::translate::tr;
use gpui_kit::component::button::Button;
use gpui_kit::component::searchable_list::{SearchableListDelegate, SearchableListItem};
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::{ActiveTheme, Sizable, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, FontWeight, IntoElement, ParentElement,
    SharedString, Styled, Subscription, TestSupportExt, Window, div, prelude::*,
};
use node::api;
use node::error::CmdResult;

/// An audio device: its name and whether it is the system default.
type Device = (String, bool);

/// An entry of an audio device dropdown: the name stored when it is chosen (empty for the
/// system default) and its label.
#[derive(Clone)]
struct DeviceChoice {
    name: String,
    label: SharedString,
}

impl SearchableListItem for DeviceChoice {
    type Value = String;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn value(&self) -> &String {
        &self.name
    }
}

/// The entries of a device dropdown: the system default, each of `devices`, and the
/// `stored` device when it is not among them.
fn device_choices(devices: &[Device], stored: Option<&String>) -> Vec<DeviceChoice> {
    let mut choices = vec![DeviceChoice {
        name: String::new(),
        label: tr!("System default"),
    }];
    choices.extend(devices.iter().map(|(name, default)| DeviceChoice {
        name: name.clone(),
        label: if *default {
            tr!("{name} (default)", name = name)
        } else {
            name.clone().into()
        },
    }));
    if let Some(saved) = stored.filter(|saved| !devices.iter().any(|(name, _)| name == *saved)) {
        choices.push(DeviceChoice {
            name: saved.clone(),
            label: tr!("{name} (not connected)", name = saved),
        });
    }
    choices
}

/// The dropdown of the microphones or of the speakers, and the subscription that stores
/// the device chosen in it.
struct DeviceSelect {
    state: Entity<SelectState<Vec<DeviceChoice>>>,
    _confirm: Subscription,
}

/// The dropdown of `select` under `label`, in the element `id`. A `disabled` dropdown does
/// not open; it is disabled until the stored devices are read, so it opens on them.
fn device_dropdown(
    id: &'static str,
    label: SharedString,
    select: &DeviceSelect,
    disabled: bool,
) -> AnyElement {
    v_flex()
        .id(id)
        .test_support()
        .gap_1()
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .child(label.clone()),
        )
        .child(
            Select::new(&select.state)
                .id(SharedString::from(format!("{id}-select")))
                .accessibility_label(label)
                .disabled(disabled)
                .small()
                .w_full(),
        )
        .into_any_element()
}

/// The stored audio devices and the dropdowns that choose them.
pub(super) struct Audio {
    input: Option<String>,
    output: Option<String>,
    /// Set once `input` and `output` were read from the node.
    loaded: bool,
    microphones: DeviceSelect,
    speakers: DeviceSelect,
    error: Option<SharedString>,
    /// On Android, the picker of where audio plays, once asked for.
    route: Option<Entity<AudioRoute>>,
}

impl Audio {
    /// The stored microphone (`input`) or speaker; `None` is the system default.
    fn stored(&self, input: bool) -> &Option<String> {
        if input { &self.input } else { &self.output }
    }

    fn stored_mut(&mut self, input: bool) -> &mut Option<String> {
        if input {
            &mut self.input
        } else {
            &mut self.output
        }
    }

    /// The microphone (`input`) or the speaker dropdown.
    fn select(&self, input: bool) -> &DeviceSelect {
        if input {
            &self.microphones
        } else {
            &self.speakers
        }
    }
}

/// The input and the output devices. Listing reads the platform's device list without
/// opening the devices (cpal 0.18) and takes milliseconds. Android chooses a route
/// (`AudioRoute`) instead.
fn list_devices() -> (Vec<Device>, Vec<Device>) {
    if cfg!(target_os = "android") {
        return (Vec::new(), Vec::new());
    }
    let named = |devices: Vec<api::AudioDevice>| -> Vec<Device> {
        devices
            .into_iter()
            .map(|device| (device.name, device.is_default))
            .collect()
    };
    (
        named(api::list_audio_input_devices()),
        named(api::list_audio_output_devices()),
    )
}

impl Audio {
    /// Nothing stored and nothing listed yet.
    pub(super) fn new(window: &mut Window, cx: &mut Context<PreferencesView>) -> Self {
        Self {
            input: None,
            output: None,
            loaded: false,
            microphones: PreferencesView::device_select(true, window, cx),
            speakers: PreferencesView::device_select(false, window, cx),
            error: None,
            route: None,
        }
    }
}

impl PreferencesView {
    /// Read the stored devices and list the connected ones.
    pub(super) fn load_audio(&mut self, cx: &mut Context<Self>) {
        // Headsets come and go; the outputs are listed again when asked for.
        self.audio.route = None;
        let fetch = Node::global(cx).call(|state| async move {
            let input = api::get_audio_input_device(&state).await?;
            let output = api::get_audio_output_device(&state).await?;
            Ok((input, output))
        });
        // Listed on each visit, so a headset connected since the last one is offered.
        let devices = cx.background_spawn(async { list_devices() });
        let window = self.window;
        cx.spawn(async move |this, cx| {
            let result: CmdResult<_> = fetch.await;
            let (inputs, outputs) = devices.await;
            let _ = window.update(cx, |_, window, cx| {
                this.update(cx, |this, cx| {
                    match result {
                        Ok((input, output)) => {
                            let chosen =
                                |name: Option<String>| name.filter(|name| !name.is_empty());
                            this.audio.input = chosen(input);
                            this.audio.output = chosen(output);
                        }
                        Err(e) => log::warn!("loading the audio devices: {e}"),
                    }
                    this.audio.loaded = true;
                    this.show_devices(&inputs, &outputs, window, cx);
                    cx.notify();
                })
            });
        })
        .detach();
    }
}

impl PreferencesView {
    /// Offer `inputs` and `outputs` in the dropdowns, each with the stored device selected.
    fn show_devices(
        &self,
        inputs: &[Device],
        outputs: &[Device],
        window: &mut Window,
        cx: &mut App,
    ) {
        for (input, devices) in [(true, inputs), (false, outputs)] {
            let stored = self.audio.stored(input).clone();
            let choices = device_choices(devices, stored.as_ref());
            let stored = stored.unwrap_or_default();
            self.audio.select(input).state.update(cx, |state, cx| {
                state.set_items(choices, window, cx);
                state.set_selected_value(&stored, window, cx);
            });
        }
    }

    /// The dropdown of the input (`input`) or the output devices, offering the system
    /// default until the devices are listed; the device chosen in it is stored.
    fn device_select(input: bool, window: &mut Window, cx: &mut Context<Self>) -> DeviceSelect {
        let choices = device_choices(&[], None);
        let selected = choices.position(&String::new());
        let state = cx.new(|cx| SelectState::new(choices, selected, window, cx));
        let confirm = cx.subscribe_in(
            &state,
            window,
            move |this, _, event: &SelectEvent<Vec<DeviceChoice>>, window, cx| {
                if let SelectEvent::Confirm(Some(name)) = event {
                    this.choose_device(input, name.clone(), window, cx);
                }
            },
        );
        DeviceSelect {
            state,
            _confirm: confirm,
        }
    }

    /// Select the stored device in the input (`input`) or the output dropdown.
    fn select_stored(&self, input: bool, window: &mut Window, cx: &mut App) {
        let stored = self.audio.stored(input).clone().unwrap_or_default();
        self.audio.select(input).state.update(cx, |state, cx| {
            state.set_selected_value(&stored, window, cx)
        });
    }

    /// Store `name` (empty for the system default) as the input or the output device. If
    /// storing fails, the dropdown shows the stored device again.
    fn choose_device(
        &mut self,
        input: bool,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let chosen = Some(name.clone()).filter(|name| !name.is_empty());
        if *self.audio.stored(input) == chosen {
            return;
        }
        self.audio.error = None;
        let stored = name;
        let set = Node::global(cx).call(move |state| async move {
            if input {
                api::set_audio_input_device(&state, stored).await
            } else {
                api::set_audio_output_device(&state, stored).await
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = set.await;
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(()) => *this.audio.stored_mut(input) = chosen,
                    Err(e) => {
                        this.audio.error = Some(tr!("Error: {error}", error = e));
                        this.select_stored(input, window, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn audio(&self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        // On Android, audio goes to a communication device, such as the earpiece or a
        // headset, rather than to a chosen microphone and speaker.
        if cfg!(target_os = "android") {
            let section = Self::section(&tr!("Audio"), cx).child(
                div()
                    .text_sm()
                    .text_color(muted)
                    .child(tr!("Choose where calls and stages play.")),
            );
            return match &self.audio.route {
                Some(route) => section.child(route.clone()),
                None => section.child(
                    Button::new("list-outputs")
                        .label(tr!("Choose output"))
                        .small()
                        .outline()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.audio.route = Some(cx.new(AudioRoute::new));
                            cx.notify();
                        })),
                ),
            }
            .into_any_element();
        }
        let disabled = !self.audio.loaded;
        let section = Self::section(&tr!("Audio"), cx)
            .child(div().text_sm().text_color(muted).child(tr!(
                "Choose which microphone and speaker to use for calls and stages. Changes \
                 apply to the next call."
            )))
            .child(device_dropdown(
                "audio-input",
                tr!("Microphone"),
                &self.audio.microphones,
                disabled,
            ))
            .child(device_dropdown(
                "audio-output",
                tr!("Speaker"),
                &self.audio.speakers,
                disabled,
            ));
        section
            .when_some(self.audio.error.clone(), |section, error| {
                section.child(div().text_sm().text_color(cx.theme().danger).child(error))
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{click, open, reveal, shows};
    use crate::test_node::{TestNode, wait_until};
    use gpui_kit::TestAppContext;
    use gpui_kit::test::TestWindowExt;

    #[test]
    fn device_choices_add_the_default_and_a_stored_device_not_connected() {
        let devices = [("Mic A".to_string(), true), ("Mic B".to_string(), false)];
        let labels = |stored: Option<&str>| -> Vec<(String, String)> {
            device_choices(&devices, stored.map(str::to_string).as_ref())
                .into_iter()
                .map(|choice| (choice.name, choice.label.to_string()))
                .collect()
        };
        let listed = vec![
            (String::new(), "System default".to_string()),
            ("Mic A".to_string(), "Mic A (default)".to_string()),
            ("Mic B".to_string(), "Mic B".to_string()),
        ];
        assert_eq!(labels(None), listed);
        assert_eq!(labels(Some("Mic B")), listed);
        let mut unplugged = listed.clone();
        unplugged.push(("Headset".to_string(), "Headset (not connected)".to_string()));
        assert_eq!(labels(Some("Headset")), unplugged);
    }

    /// The devices are listed when the page opens and offered in dropdowns, which open on
    /// the stored devices; a device chosen in one is stored.
    #[gpui_kit::test]
    fn audio_devices_are_chosen_in_dropdowns(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        node.set_profile("Tess");
        node.run(
            |state| async move { api::set_audio_output_device(&state, "Speaker B".into()).await },
        );
        let (window, app) = open(cx, node.take_events());
        let view = app.read_with(cx, |app, _| app.preferences().clone());
        let selected = |input: bool, cx: &mut TestAppContext| {
            view.read_with(cx, |view, cx| {
                let select = &view.audio.select(input).state;
                select.read(cx).selected_value().cloned()
            })
        };
        click(window, "nav-preferences", cx);
        wait_until(cx, |cx| view.read_with(cx, |view, _| view.audio.loaded));
        assert!(shows(window, "audio-input-select", cx));
        // The machine's devices, whichever they are, do not include the stored speaker.
        assert_eq!(selected(true, cx), Some(String::new()));
        assert_eq!(selected(false, cx), Some("Speaker B".to_string()));

        // These stand in for the machine's devices.
        let inputs = [("Mic A".to_string(), true), ("Mic B".to_string(), false)];
        let outputs = [
            ("Speaker A".to_string(), true),
            ("Speaker B".to_string(), false),
        ];
        cx.update_window(window, |_, window, cx| {
            view.update(cx, |view, cx| {
                view.show_devices(&inputs, &outputs, window, cx);
                cx.notify();
            })
        })
        .unwrap();
        assert_eq!(selected(true, cx), Some(String::new()));
        assert_eq!(selected(false, cx), Some("Speaker B".to_string()));

        // Open the microphone dropdown and choose the entry after the system default.
        reveal(window, "preferences-page", "audio-input-select", cx);
        click(window, "audio-input-select", cx);
        for key in ["down", "enter"] {
            cx.update_window(window, |_, window, cx| window.press(key, cx))
                .unwrap();
            cx.run_until_parked();
        }
        assert_eq!(selected(true, cx), Some("Mic A".to_string()));
        wait_until(cx, |_| {
            node.run(|state| async move { api::get_audio_input_device(&state).await })
                == Some("Mic A".into())
        });
        assert_eq!(
            view.read_with(cx, |view, _| view.audio.input.clone()),
            Some("Mic A".to_string())
        );
    }
}
