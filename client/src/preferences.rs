//! The Preferences page: the identity, the discovery servers, the audio devices, the
//! accent color, the interface size, the privacy settings, how long downloaded media is
//! kept, the recovery phrase, running in the background where that is a choice (Android),
//! quitting and deleting all data.

use crate::accent::{self, ACCENTS};
use crate::accounts::{self, Account, Accounts};
use crate::align::AlignLabel;
use crate::app::{open_devices, open_servers};
use crate::audio_route::AudioRoute;
use crate::background;
use crate::bridge::Node;
use crate::legal::{Document, open_document};
use crate::recovery::{Verification, VerificationEvent, word_grid};
use crate::scale::{self, SCALES};
use crate::util::format_size;
use gpui_kit::component::WindowExt;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::searchable_list::{SearchableListDelegate, SearchableListItem};
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme, Disableable, Sizable, Size, h_flex, v_flex};
use gpui_kit::{
    AnyElement, AnyWindowHandle, App, AppContext, ClipboardItem, Context, Entity, FontWeight,
    IntoElement, ParentElement, PromptLevel, Render, SharedString, Styled, Subscription, Task,
    TestSupportExt, Window, div, prelude::*, rems,
};
use node::api;
use node::error::CmdResult;
use node::types::ServerEntry;
use protocol::Pubkey;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

/// A privacy setting stored by the node.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Privacy {
    Mdns,
    Dht,
    ShareFollows,
    ShareFollowers,
    StageRelay,
    KeepDeletedPosts,
}

impl Privacy {
    const ALL: [Privacy; 6] = [
        Privacy::Mdns,
        Privacy::Dht,
        Privacy::ShareFollows,
        Privacy::ShareFollowers,
        Privacy::StageRelay,
        Privacy::KeepDeletedPosts,
    ];

    fn key(self) -> &'static str {
        match self {
            Privacy::Mdns => "mdns",
            Privacy::Dht => "dht",
            Privacy::ShareFollows => "share-follows",
            Privacy::ShareFollowers => "share-followers",
            Privacy::StageRelay => "stage-relay",
            Privacy::KeepDeletedPosts => "keep-deleted-posts",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Privacy::Mdns => "Local network discovery (mDNS)",
            Privacy::Dht => "Global discovery (DHT)",
            Privacy::ShareFollows => "Share follow list",
            Privacy::ShareFollowers => "Share followers list",
            Privacy::StageRelay => "Relay stages you speak in",
            Privacy::KeepDeletedPosts => "Keep posts their authors delete",
        }
    }

    fn description(self) -> &'static str {
        match self {
            Privacy::Mdns => {
                "Announce on your local network so nearby peers can discover and connect \
                 directly. Only exposes your IP to devices on the same LAN."
            }
            Privacy::Dht => {
                "Publish your IP address to the Mainline DHT so any peer who knows your \
                 public key can connect directly without a relay. Exposes your IP globally."
            }
            Privacy::ShareFollows => {
                "Allow others to see who you follow when they visit your profile."
            }
            Privacy::ShareFollowers => {
                "Allow others to see who follows you when they visit your profile."
            }
            Privacy::StageRelay => {
                "When a stage you speak in has more listeners than its host can serve, pass \
                 the stage audio on to up to 64 of them. Uses up to 4 Mbit/s of upload, and \
                 those listeners connect to your device directly."
            }
            Privacy::KeepDeletedPosts => {
                "When someone deletes a post that this device has, keep it here, marked as \
                 deleted. A kept post is not passed on to others. Turning this off removes \
                 the posts kept so far."
            }
        }
    }

    /// The value shown until the stored one is read.
    fn initial(self) -> bool {
        match self {
            Privacy::ShareFollows | Privacy::ShareFollowers => true,
            Privacy::StageRelay => !cfg!(target_os = "android"),
            Privacy::Mdns | Privacy::Dht | Privacy::KeepDeletedPosts => false,
        }
    }
}

/// The choices of how long downloaded media is kept, in days (`None`: forever), the node
/// accepting a week or more.
const RETENTIONS: [(Option<u32>, &str); 5] = [
    (Some(7), "1 week"),
    (Some(30), "1 month"),
    (Some(90), "3 months"),
    (Some(365), "1 year"),
    (None, "Forever"),
];

/// The choices of whose pictures load without a click, with their labels.
const AUTO_LOADS: [(api::MediaAutoLoad, &str); 3] = [
    (api::MediaAutoLoad::Always, "Always"),
    (api::MediaAutoLoad::Follows, "From people I follow"),
    (api::MediaAutoLoad::Never, "Never"),
];

/// The element id of the retention choice `days`.
fn retention_id(days: Option<u32>) -> SharedString {
    match days {
        Some(days) => format!("retention-{days}").into(),
        None => "retention-forever".into(),
    }
}

/// How long downloaded media is kept, the media stored, and the cleanup.
#[derive(Default)]
struct MediaStorage {
    /// The stored retention, once read.
    retention: Option<Option<u32>>,
    /// Whose pictures load without a click, once read.
    auto_load: Option<api::MediaAutoLoad>,
    saving: bool,
    usage: Option<api::MediaUsage>,
    cleaning: bool,
    /// What the last cleanup removed, or why it failed.
    status: Option<SharedString>,
    error: Option<SharedString>,
}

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
        label: "System default".into(),
    }];
    choices.extend(devices.iter().map(|(name, default)| DeviceChoice {
        name: name.clone(),
        label: if *default {
            format!("{name} (default)").into()
        } else {
            name.clone().into()
        },
    }));
    if let Some(saved) = stored.filter(|saved| !devices.iter().any(|(name, _)| name == *saved)) {
        choices.push(DeviceChoice {
            name: saved.clone(),
            label: format!("{saved} (not connected)").into(),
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
    label: &'static str,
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
                .child(label),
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
struct Audio {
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

/// Whether the app keeps running off screen (`background`).
#[derive(Default)]
struct KeptRunning {
    /// The stored choice, once read.
    stored: Option<bool>,
    saving: bool,
    error: Option<SharedString>,
}

pub struct PreferencesView {
    node_id: Option<Pubkey>,
    servers: Vec<ServerEntry>,
    privacy: HashMap<Privacy, bool>,
    privacy_loaded: bool,
    saving: HashSet<Privacy>,
    privacy_error: Option<SharedString>,
    accent: &'static str,
    audio: Audio,
    /// The window of the page, whose dropdowns change after an asynchronous listing.
    window: AnyWindowHandle,
    /// Whether the recovery phrase was verified; `None` until read.
    backed_up: Option<bool>,
    loading_phrase: bool,
    phrase_error: Option<SharedString>,
    /// The check of the phrase shown in a dialog.
    verification: Option<(Entity<Verification>, Subscription)>,
    wipe_status: Option<SharedString>,
    wiping: bool,
    /// Why adding, switching to or removing an account failed.
    account_error: Option<SharedString>,
    /// An account's data is being deleted.
    removing_account: bool,
    media: MediaStorage,
    background: KeptRunning,
    /// The value last copied, shown as "Copied" for a moment.
    copied: Option<&'static str>,
    _copied_reset: Option<Task<()>>,
}

impl PreferencesView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let audio = Audio {
            input: None,
            output: None,
            loaded: false,
            microphones: Self::device_select(true, window, cx),
            speakers: Self::device_select(false, window, cx),
            error: None,
            route: None,
        };
        Self {
            node_id: None,
            servers: Vec::new(),
            privacy: Privacy::ALL.iter().map(|p| (*p, p.initial())).collect(),
            privacy_loaded: false,
            saving: HashSet::new(),
            privacy_error: None,
            accent: accent::DEFAULT_ACCENT,
            audio,
            window: window.window_handle(),
            backed_up: None,
            loading_phrase: false,
            phrase_error: None,
            verification: None,
            wipe_status: None,
            wiping: false,
            account_error: None,
            removing_account: false,
            media: MediaStorage::default(),
            background: KeptRunning::default(),
            copied: None,
            _copied_reset: None,
        }
    }

    /// Read every setting again, each time the page opens.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        // Headsets come and go; the outputs are listed again when asked for.
        self.audio.route = None;
        let fetch = Node::global(cx).call(|state| async move {
            let node_id = api::get_node_id(&state).await?;
            let servers = api::list_servers(&state).await?;
            let accent = api::get_accent_color(&state).await?;
            let input = api::get_audio_input_device(&state).await?;
            let output = api::get_audio_output_device(&state).await?;
            Ok((node_id, servers, accent, input, output))
        });
        // Listed on each visit, so a headset connected since the last one is offered.
        let devices = cx.background_spawn(async { list_devices() });
        let window = self.window;
        cx.spawn(async move |this, cx| {
            let result = fetch.await;
            let (inputs, outputs) = devices.await;
            let _ = window.update(cx, |_, window, cx| {
                this.update(cx, |this, cx| {
                    match result {
                        Ok((node_id, servers, accent, input, output)) => {
                            this.node_id = Some(node_id);
                            this.servers = servers;
                            this.accent = accent::accent(accent.as_deref().unwrap_or("")).name;
                            this.audio.input = input.filter(|name| !name.is_empty());
                            this.audio.output = output.filter(|name| !name.is_empty());
                        }
                        Err(e) => log::warn!("loading preferences: {e}"),
                    }
                    this.audio.loaded = true;
                    this.show_devices(&inputs, &outputs, window, cx);
                    cx.notify();
                })
            });
        })
        .detach();
        let backed_up = Node::global(cx)
            .call(|state| async move { api::is_seed_phrase_backed_up(&state).await });
        cx.spawn(async move |this, cx| {
            let result = backed_up.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(backed_up) => this.backed_up = Some(backed_up),
                    Err(e) => log::warn!("reading the recovery phrase backup state: {e}"),
                }
                cx.notify();
            });
        })
        .detach();
        self.load_media(cx);
        self.load_background(cx);
        let fetch = Node::global(cx).call(|state| async move {
            let mut values = Vec::new();
            for privacy in Privacy::ALL {
                let value = match privacy {
                    Privacy::Mdns => api::get_mdns_discovery(&state).await?,
                    Privacy::Dht => api::get_dht_discovery(&state).await?,
                    Privacy::ShareFollows => api::get_share_follows(&state).await?,
                    Privacy::ShareFollowers => api::get_share_followers(&state).await?,
                    Privacy::StageRelay => api::get_stage_relay(&state).await?,
                    Privacy::KeepDeletedPosts => api::get_keep_deleted_posts(&state).await?,
                };
                values.push((privacy, value));
            }
            Ok(values)
        });
        cx.spawn(async move |this, cx| {
            let result: CmdResult<Vec<(Privacy, bool)>> = fetch.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(values) => {
                        this.privacy.extend(values);
                        this.privacy_loaded = true;
                    }
                    Err(e) => {
                        this.privacy_error =
                            Some(format!("Failed to load privacy settings: {e}").into())
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Read whether the app keeps running off screen, where that is a choice.
    fn load_background(&mut self, cx: &mut Context<Self>) {
        if !background::supported(cx) {
            return;
        }
        let fetch =
            Node::global(cx).call(|state| async move { api::get_run_in_background(&state).await });
        cx.spawn(async move |this, cx| {
            let result = fetch.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(stored) => this.background.stored = Some(stored),
                    Err(e) => this.background.error = Some(format!("Error: {e}").into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Store the other choice of whether the app keeps running off screen, then start or
    /// stop doing so.
    fn flip_background(&mut self, cx: &mut Context<Self>) {
        let Some(stored) = self.background.stored else {
            return;
        };
        if self.background.saving {
            return;
        }
        let next = !stored;
        self.background.saving = true;
        self.background.error = None;
        let set = Node::global(cx)
            .call(move |state| async move { api::set_run_in_background(&state, next).await });
        cx.spawn(async move |this, cx| {
            let result = set.await;
            let _ = this.update(cx, |this, cx| {
                this.background.saving = false;
                let kept = result.map_err(|e| e.to_string()).and_then(|()| {
                    this.background.stored = Some(next);
                    background::keep(next, cx)
                });
                if let Err(e) = kept {
                    this.background.error = Some(format!("Error: {e}").into());
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn flip(&mut self, privacy: Privacy, cx: &mut Context<Self>) {
        if !self.privacy_loaded || !self.saving.insert(privacy) {
            return;
        }
        let next = !self.privacy[&privacy];
        self.privacy_error = None;
        let set = Node::global(cx).call(move |state| async move {
            match privacy {
                Privacy::Mdns => api::set_mdns_discovery(&state, next).await,
                Privacy::Dht => api::set_dht_discovery(&state, next).await,
                Privacy::ShareFollows => api::set_share_follows(&state, next).await,
                Privacy::ShareFollowers => api::set_share_followers(&state, next).await,
                Privacy::StageRelay => api::set_stage_relay(&state, next).await,
                Privacy::KeepDeletedPosts => api::set_keep_deleted_posts(&state, next).await,
            }
        });
        cx.spawn(async move |this, cx| {
            let result = set.await;
            let _ = this.update(cx, |this, cx| {
                this.saving.remove(&privacy);
                match result {
                    Ok(()) => {
                        this.privacy.insert(privacy, next);
                    }
                    Err(e) => {
                        this.privacy_error =
                            Some(format!("Failed to change \"{}\": {e}", privacy.label()).into())
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Apply the accent `name` and store it; storing is best effort.
    fn pick_accent(&mut self, name: &'static str, cx: &mut Context<Self>) {
        self.accent = name;
        accent::apply(name, cx);
        let store = Node::global(cx).call(move |state| async move {
            api::set_accent_color(&state, name.to_string()).await
        });
        cx.background_spawn(async move {
            if let Err(e) = store.await {
                log::warn!("storing the accent color: {e}");
            }
        })
        .detach();
        cx.notify();
    }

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
                        this.audio.error = Some(format!("Error: {e}").into());
                        this.select_stored(input, window, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Show the recovery phrase once the user confirms the node's question.
    fn show_phrase(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.loading_phrase {
            return;
        }
        self.loading_phrase = true;
        self.phrase_error = None;
        let phrase =
            Node::global(cx).call(|state| async move { api::get_seed_phrase(&state).await });
        cx.spawn_in(window, async move |this, cx| {
            let result = phrase.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.loading_phrase = false;
                match result {
                    Ok(phrase) => {
                        let words = phrase.split(' ').map(str::to_string).collect();
                        this.open_phrase(words, window, cx);
                    }
                    Err(e) if e.to_string() == "cancelled" => {}
                    Err(e) => this.phrase_error = Some(format!("Error: {e}").into()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The dialog showing `words`, held only while it is open; it offers to verify the
    /// backup if that was not done.
    fn open_phrase(&mut self, words: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        let words = Rc::new(words);
        let offer_verification = self.backed_up == Some(false);
        let view = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, window, cx| {
            let view = view.clone();
            dialog
                .title("Recovery phrase")
                .w(rems(28.75).to_pixels(window.rem_size()))
                .child(
                    v_flex()
                        .gap_3()
                        .child(div().text_sm().child(
                            "Write these 24 words down in order. Do not copy them to the \
                             clipboard, a screenshot or a file.",
                        ))
                        .child(word_grid(&words, cx)),
                )
                .footer(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("phrase-close")
                                .label("Close")
                                .outline()
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .when(offer_verification, |footer| {
                            footer.child(
                                Button::new("verify-backup")
                                    .label("Verify backup")
                                    .primary()
                                    .on_click(move |_, window, cx| {
                                        let _ = view.update(cx, |this, cx| {
                                            this.start_verification(window, cx)
                                        });
                                    }),
                            )
                        }),
                )
        });
    }

    /// Replace the phrase's dialog with the check of three of its words.
    fn start_verification(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.close_dialog(cx);
        let verification = cx.new(|cx| Verification::new(window, cx));
        let subscription = cx.subscribe_in(
            &verification,
            window,
            |this, _, event: &VerificationEvent, window, cx| {
                if let VerificationEvent::Verified = event {
                    this.backed_up = Some(true);
                }
                this.verification = None;
                window.close_dialog(cx);
                cx.notify();
            },
        );
        self.verification = Some((verification.clone(), subscription));
        let view = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, window, _| {
            let view = view.clone();
            dialog
                .title("Verify recovery phrase")
                .w(rems(28.75).to_pixels(window.rem_size()))
                .child(verification.clone())
                .on_close(move |_, _, cx| {
                    let _ = view.update(cx, |this, _| this.verification = None);
                })
        });
    }

    /// Read the retention of downloaded media and the media stored.
    fn load_media(&mut self, cx: &mut Context<Self>) {
        let fetch = Node::global(cx).call(|state| async move {
            let retention = api::get_media_retention_days(&state).await?;
            let auto_load = api::get_media_auto_load(&state).await?;
            let usage = api::get_media_usage(&state).await?;
            Ok((retention, auto_load, usage))
        });
        cx.spawn(async move |this, cx| {
            let result = fetch.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok((retention, auto_load, usage)) => {
                        this.media.retention = Some(retention);
                        this.media.auto_load = Some(auto_load);
                        this.media.usage = Some(usage);
                    }
                    Err(e) => {
                        this.media.error = Some(format!("Failed to load storage: {e}").into())
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Keep downloaded media for `days` (`None`: forever).
    fn choose_retention(&mut self, days: Option<u32>, cx: &mut Context<Self>) {
        if self.media.saving || self.media.retention.is_none_or(|stored| stored == days) {
            return;
        }
        self.media.saving = true;
        self.media.error = None;
        let set = Node::global(cx)
            .call(move |state| async move { api::set_media_retention_days(&state, days).await });
        cx.spawn(async move |this, cx| {
            let result = set.await;
            let _ = this.update(cx, |this, cx| {
                this.media.saving = false;
                match result {
                    Ok(()) => this.media.retention = Some(days),
                    Err(e) => this.media.error = Some(format!("Error: {e}").into()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Choose whose pictures load without a click. The pictures held so far are asked for
    /// again, so that a wider choice shows them.
    fn choose_auto_load(&mut self, choice: api::MediaAutoLoad, cx: &mut Context<Self>) {
        if self.media.saving || self.media.auto_load.is_none_or(|stored| stored == choice) {
            return;
        }
        self.media.saving = true;
        self.media.error = None;
        let set = Node::global(cx)
            .call(move |state| async move { api::set_media_auto_load(&state, choice).await });
        cx.spawn(async move |this, cx| {
            let result = set.await;
            let _ = this.update(cx, |this, cx| {
                this.media.saving = false;
                match result {
                    Ok(()) => {
                        this.media.auto_load = Some(choice);
                        crate::app::load_held_pictures(cx);
                    }
                    Err(e) => this.media.error = Some(format!("Error: {e}").into()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Remove the downloaded media older than the retention now.
    fn clean_up_media(&mut self, cx: &mut Context<Self>) {
        if self.media.cleaning {
            return;
        }
        self.media.cleaning = true;
        self.media.status = None;
        let clean = Node::global(cx).call(|state| async move {
            let report = api::clean_up_media(&state).await?;
            Ok(report)
        });
        cx.spawn(async move |this, cx| {
            let result = clean.await;
            let _ = this.update(cx, |this, cx| {
                this.media.cleaning = false;
                this.media.status = Some(match result {
                    Ok(report) if report.removed == 0 => "Nothing to remove.".into(),
                    Ok(report) => format!(
                        "Removed {} {} ({}).",
                        report.removed,
                        if report.removed == 1 { "file" } else { "files" },
                        format_size(report.bytes)
                    )
                    .into(),
                    Err(e) => format!("Error: {e}").into(),
                });
                this.load_media(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Delete all data on this device once the user confirms the node's question; the
    /// node then restarts the app.
    fn wipe(&mut self, cx: &mut Context<Self>) {
        if self.wiping {
            return;
        }
        self.wiping = true;
        self.wipe_status = None;
        let wipe = Node::global(cx).call(|state| async move { api::wipe_all_data(&state).await });
        cx.spawn(async move |this, cx| {
            let result = wipe.await;
            let _ = this.update(cx, |this, cx| {
                this.wiping = false;
                this.wipe_status = match result {
                    Ok(()) => Some("All data deleted. The app is restarting.".into()),
                    Err(e) if e.to_string() == "cancelled" => None,
                    Err(e) => Some(format!("Error: {e}").into()),
                };
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Open another account, or a new one when `id` is `None`: the app restarts.
    fn open_account(&mut self, id: Option<&str>, cx: &mut Context<Self>) {
        let opened = match id {
            Some(id) => accounts::switch_to(id, cx),
            None => accounts::add_and_open(cx),
        };
        self.account_error = opened
            .err()
            .map(|e| format!("The account could not be opened: {e}").into());
        cx.notify();
    }

    /// Remove `account`, which is not the one in use, once the user confirms: it leaves
    /// the list and its data is deleted from this device.
    fn remove_account(&mut self, account: &Account, window: &mut Window, cx: &mut Context<Self>) {
        if self.removing_account {
            return;
        }
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Remove the account {}?", account.label()),
            Some(
                "Its identity keys and everything it stores on this device are deleted.                  Without its recovery phrase or another device linked to it, the identity                  cannot be used again.",
            ),
            &["Remove account", "Cancel"],
            cx,
        );
        let id = account.id.clone();
        cx.spawn(async move |this, cx| {
            if answer.await != Ok(0) {
                return;
            }
            let Ok(removed) = this.update(cx, |this, cx| {
                let removed = cx.global_mut::<Accounts>().remove(&id);
                this.removing_account = removed.is_ok();
                cx.notify();
                removed
            }) else {
                return;
            };
            let deleted = match removed {
                Ok(paths) => {
                    cx.background_spawn(async move { accounts::delete_data(&paths) })
                        .await
                }
                Err(e) => Err(e),
            };
            let _ = this.update(cx, |this, cx| {
                this.removing_account = false;
                this.account_error = deleted
                    .err()
                    .map(|e| format!("The account could not be removed: {e}").into());
                cx.notify();
            });
        })
        .detach();
    }

    fn copy(&mut self, key: &'static str, text: String, cx: &mut Context<Self>) {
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

    fn section(title: &str, cx: &App) -> gpui_kit::Div {
        let theme = cx.theme();
        v_flex()
            .gap_2()
            .p_4()
            .rounded_lg()
            .border_1()
            .border_color(theme.border)
            .bg(theme.secondary)
            .child(
                div()
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title.to_string()),
            )
    }

    fn identity(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, mono) = (theme.muted_foreground, theme.mono_font_family.clone());
        let row =
            |key: &'static str,
             label: &'static str,
             value: Option<String>,
             cx: &mut Context<Self>| {
                let copied = self.copied == Some(key);
                // A value with too little room beside the label goes on a line of its own.
                h_flex()
                    .flex_wrap()
                    .gap_x_3()
                    .gap_y_1()
                    .items_center()
                    .child(
                        div()
                            .flex_none()
                            .w(rems(5.625))
                            .text_color(muted)
                            .child(label),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("pref-{key}")))
                            .test_support()
                            .flex_1()
                            .min_w(rems(10.))
                            .text_sm()
                            .font_family(mono.clone())
                            .child(value.clone().unwrap_or_else(|| "...".into())),
                    )
                    .when_some(value, |row, value| {
                        row.child(
                            Button::new(SharedString::from(format!("copy-{key}")))
                                .label(if copied { "Copied" } else { "Copy" })
                                .ghost()
                                .label_at_end(Size::Small)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.copy(key, value.clone(), cx)
                                })),
                        )
                    })
            };
        let pubkey = Node::global(cx).pubkey().to_string();
        let node_id = self.node_id.as_ref().map(ToString::to_string);
        Self::section("Identity", cx)
            .child(row("node-id", "Node ID", node_id, cx))
            .child(row("pubkey", "Public Key", Some(pubkey), cx))
            .child(div().text_xs().text_color(muted).child(
                "Node ID is your transport address (share to connect). Public Key is your \
                 permanent identity.",
            ))
            .into_any_element()
    }

    /// The accounts on this device, where the app keeps a list of them.
    fn accounts(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let accounts = cx.try_global::<Accounts>()?.clone();
        let theme = cx.theme();
        let (muted, danger, mono) = (
            theme.muted_foreground,
            theme.danger,
            theme.mono_font_family.clone(),
        );
        let rows: Vec<AnyElement> = accounts
            .list()
            .iter()
            .map(|account| {
                let id = account.id.clone();
                let in_use = id == accounts.active();
                let key = account.pubkey.as_deref().map(protocol::short_id);
                h_flex()
                    .id(SharedString::from(format!("account-{id}")))
                    .test_support()
                    .flex_wrap()
                    .gap_x_3()
                    .gap_y_1()
                    .items_center()
                    .child(div().child(account.label()))
                    .children(key.map(|key| {
                        div()
                            .text_xs()
                            .text_color(muted)
                            .font_family(mono.clone())
                            .child(key)
                    }))
                    .child(div().flex_1())
                    .when(in_use, |row| {
                        row.child(div().text_xs().text_color(muted).child("In use"))
                    })
                    .when(!in_use, |row| {
                        let (switch_to, removed) = (id.clone(), account.clone());
                        row.child(
                            Button::new(SharedString::from(format!("account-switch-{id}")))
                                .label("Switch")
                                .small()
                                .outline()
                                .disabled(self.removing_account)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.open_account(Some(&switch_to), cx)
                                })),
                        )
                        .child(
                            Button::new(SharedString::from(format!("account-remove-{id}")))
                                .label("Remove")
                                .small()
                                .ghost()
                                .disabled(self.removing_account)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.remove_account(&removed, window, cx)
                                })),
                        )
                    })
                    .into_any_element()
            })
            .collect();
        Some(
            Self::section("Accounts", cx)
                .child(div().text_sm().text_color(muted).child(
                    "Each account is an identity of its own with its own data on this                      device. One account runs at a time: switching restarts the app, and                      the other accounts receive nothing until they are opened again.",
                ))
                .children(rows)
                .when_some(self.account_error.clone(), |section, error| {
                    section.child(
                        div()
                            .id("account-error")
                            .test_support()
                            .text_sm()
                            .text_color(danger)
                            .child(error),
                    )
                })
                .child(
                    Button::new("account-add")
                        .label("Add account")
                        .small()
                        .outline()
                        .disabled(self.removing_account)
                        .on_click(cx.listener(|this, _, _, cx| this.open_account(None, cx))),
                )
                .into_any_element(),
        )
    }

    fn servers(&self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let list: Vec<AnyElement> = if self.servers.is_empty() {
            vec![
                div()
                    .text_sm()
                    .text_color(muted)
                    .child("No servers added.")
                    .into_any_element(),
            ]
        } else {
            self.servers
                .iter()
                .map(|server| {
                    let name = if server.name.is_empty() {
                        server.url.clone()
                    } else {
                        server.name.clone()
                    };
                    h_flex()
                        .gap_2()
                        .text_sm()
                        .child(div().child(name))
                        .when(server.registered_at.is_some(), |row| {
                            row.child(div().text_xs().text_color(muted).child("Registered"))
                        })
                        .into_any_element()
                })
                .collect()
        };
        Self::section("Discovery Servers", cx)
            .children(list)
            .child(
                Button::new("manage-servers")
                    .label("Manage servers")
                    .small()
                    .outline()
                    .on_click(|_, _, cx| open_servers(cx)),
            )
            .into_any_element()
    }

    fn audio(&self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        // On Android, audio goes to a communication device, such as the earpiece or a
        // headset, rather than to a chosen microphone and speaker.
        if cfg!(target_os = "android") {
            let section = Self::section("Audio", cx).child(
                div()
                    .text_sm()
                    .text_color(muted)
                    .child("Choose where calls and stages play."),
            );
            return match &self.audio.route {
                Some(route) => section.child(route.clone()),
                None => section.child(
                    Button::new("list-outputs")
                        .label("Choose output")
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
        let section = Self::section("Audio", cx)
            .child(div().text_sm().text_color(muted).child(
                "Choose which microphone and speaker to use for calls and stages. Changes \
                 apply to the next call.",
            ))
            .child(device_dropdown(
                "audio-input",
                "Microphone",
                &self.audio.microphones,
                disabled,
            ))
            .child(device_dropdown(
                "audio-output",
                "Speaker",
                &self.audio.speakers,
                disabled,
            ));
        section
            .when_some(self.audio.error.clone(), |section, error| {
                section.child(div().text_sm().text_color(cx.theme().danger).child(error))
            })
            .into_any_element()
    }

    fn accents(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (ring, border) = (theme.foreground, theme.border);
        let swatches = ACCENTS.iter().map(|accent| {
            let (name, label) = (accent.name, accent.label);
            div()
                .id(SharedString::from(format!("accent-{name}")))
                .test_support()
                .size(rems(1.75))
                .flex_none()
                .rounded_full()
                .bg(accent.color())
                .border_2()
                .border_color(if self.accent == name { ring } else { border })
                .cursor_pointer()
                .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
                .on_click(cx.listener(move |this, _, _, cx| this.pick_accent(name, cx)))
        });
        Self::section("Accent Color", cx)
            .child(h_flex().gap_2().flex_wrap().children(swatches))
            .into_any_element()
    }

    fn interface_size(&self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let current = scale::current(cx);
        let sizes = SCALES.into_iter().map(|percent| {
            let button = Button::new(SharedString::from(format!("scale-{percent}")))
                .label(format!("{percent}%"))
                .small();
            let button = if percent == current {
                button.primary()
            } else {
                button.ghost()
            };
            button.on_click(cx.listener(move |_, _, _, cx| {
                scale::choose(percent, cx);
                cx.notify();
            }))
        });
        let shortcuts = if cfg!(target_os = "macos") {
            "Cmd and + or - also change it, and Cmd and 0 restores the default."
        } else {
            "Ctrl and + or - also change it, and Ctrl and 0 restores the default."
        };
        Self::section("Interface Size", cx)
            .child(
                div()
                    .text_sm()
                    .text_color(muted)
                    .child("The size of text and everything else in the window.")
                    .when(!gpui_kit::is_mobile(), |text| {
                        text.child(" ").child(shortcuts)
                    }),
            )
            .child(h_flex().gap_1().flex_wrap().children(sizes))
            .into_any_element()
    }

    fn privacy(&self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let row = |privacy: Privacy, cx: &mut Context<Self>| {
            h_flex()
                .gap_3()
                .items_center()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(privacy.label()),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(muted)
                                .child(privacy.description()),
                        ),
                )
                .child(
                    Switch::new(SharedString::from(format!("privacy-{}", privacy.key())))
                        .checked(self.privacy[&privacy])
                        .disabled(!self.privacy_loaded || self.saving.contains(&privacy))
                        .on_click(cx.listener(move |this, _, _, cx| this.flip(privacy, cx))),
                )
        };
        Self::section("Privacy", cx)
            .child(row(Privacy::Mdns, cx))
            .child(row(Privacy::Dht, cx))
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child("Changes take effect on next restart."),
            )
            .child(row(Privacy::ShareFollows, cx))
            .child(row(Privacy::ShareFollowers, cx))
            .child(row(Privacy::StageRelay, cx))
            .child(row(Privacy::KeepDeletedPosts, cx))
            .when_some(self.privacy_error.clone(), |section, error| {
                section.child(div().text_sm().text_color(cx.theme().danger).child(error))
            })
            .into_any_element()
    }

    fn storage(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, danger) = (theme.muted_foreground, theme.danger);
        let media = &self.media;
        let choices = RETENTIONS.into_iter().map(|(days, label)| {
            let button = Button::new(retention_id(days))
                .label(label)
                .small()
                .disabled(media.retention.is_none() || media.saving);
            let button = if media.retention == Some(days) {
                button.primary()
            } else {
                button.ghost()
            };
            button.on_click(cx.listener(move |this, _, _, cx| this.choose_retention(days, cx)))
        });
        let auto_loads = AUTO_LOADS.into_iter().map(|(choice, label)| {
            let button = Button::new(SharedString::from(format!("auto-load-{}", choice.as_str())))
                .label(label)
                .small()
                .disabled(media.auto_load.is_none() || media.saving);
            let button = if media.auto_load == Some(choice) {
                button.primary()
            } else {
                button.ghost()
            };
            button.on_click(cx.listener(move |this, _, _, cx| this.choose_auto_load(choice, cx)))
        });
        let usage = match media.usage {
            Some(usage) => format!(
                "Media on this device: {} {}, {}.",
                usage.files,
                if usage.files == 1 { "file" } else { "files" },
                format_size(usage.bytes)
            ),
            None => "Media on this device: ...".to_string(),
        };
        Self::section("Storage", cx)
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Load pictures automatically"),
            )
            .child(h_flex().gap_1().flex_wrap().children(auto_loads))
            .child(div().text_sm().text_color(muted).child(
                "Loading a picture connects this device to a device of its author, which \
                 learns this device's address and that the post was shown here. A picture \
                 that is held back has a Load button. Profile pictures and pictures this \
                 device already holds are always shown.",
            ))
            .child(div().text_sm().text_color(muted).child(
                "Pictures and videos of other people are downloaded when shown and kept \
                 forever, or removed once they are older than the time chosen here; shown \
                 again, they are downloaded again. Your own media and the media of \
                 bookmarked posts are always kept.",
            ))
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Keep downloaded media for"),
            )
            .child(h_flex().gap_1().flex_wrap().children(choices))
            .child(
                div()
                    .id("media-usage")
                    .test_support()
                    .text_sm()
                    .child(usage),
            )
            .when_some(media.status.clone(), |section, status| {
                section.child(
                    div()
                        .id("media-cleanup-status")
                        .test_support()
                        .text_sm()
                        .child(status),
                )
            })
            .when_some(media.error.clone(), |section, error| {
                section.child(div().text_sm().text_color(danger).child(error))
            })
            .child(
                Button::new("clean-up-media")
                    .label(if media.cleaning {
                        "Cleaning up..."
                    } else {
                        "Clean up now"
                    })
                    .small()
                    .outline()
                    .disabled(media.cleaning)
                    .on_click(cx.listener(|this, _, _, cx| this.clean_up_media(cx))),
            )
            .into_any_element()
    }

    fn security(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, warning, danger) = (theme.muted_foreground, theme.warning, theme.danger);
        let description = if self.backed_up == Some(false) {
            div()
                .id("backup-reminder")
                .test_support()
                .text_sm()
                .text_color(warning)
                .child(
                    "The recovery phrase is not backed up. If this device is lost or its data \
                     is deleted, the identity cannot be recovered. Show the phrase, write it \
                     down, then verify it.",
                )
        } else {
            div()
                .id("phrase-description")
                .test_support()
                .text_sm()
                .text_color(muted)
                .child(
                    "The 24-word recovery phrase restores this identity on another device. \
                 Anyone who reads it controls the identity.",
                )
        };
        Self::section("Security", cx)
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Recovery phrase"),
            )
            .child(description)
            .when_some(self.phrase_error.clone(), |section, error| {
                section.child(div().text_sm().text_color(danger).child(error))
            })
            .child(
                Button::new("show-phrase")
                    .label(if self.loading_phrase {
                        "Waiting for confirmation..."
                    } else {
                        "Show recovery phrase"
                    })
                    .small()
                    .outline()
                    .disabled(self.loading_phrase)
                    .on_click(cx.listener(|this, _, window, cx| this.show_phrase(window, cx))),
            )
            .into_any_element()
    }

    fn danger_zone(&self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        Self::section("Danger Zone", cx)
            .child(div().text_sm().text_color(muted).child(
                "Delete all posts, messages, follows, notifications, bookmarks, preferences \
                 and downloaded media stored on this device, then restart the app. Your \
                 identity keys, your profile, the settings for sharing your follow lists and \
                 the list of your devices are kept. Copies that other peers or servers \
                 already hold are not deleted.",
            ))
            .when_some(self.wipe_status.clone(), |section, status| {
                section.child(
                    div()
                        .id("wipe-status")
                        .test_support()
                        .text_sm()
                        .child(status),
                )
            })
            .child(
                Button::new("wipe-data")
                    .label(if self.wiping {
                        "Deleting..."
                    } else {
                        "Delete all data"
                    })
                    .small()
                    .danger()
                    .disabled(self.wiping)
                    .on_click(cx.listener(|this, _, _, cx| this.wipe(cx))),
            )
            .into_any_element()
    }

    /// Quitting, and before it what the app receives while it is not on screen: all of
    /// it on a desktop, and on Android what the user chooses here.
    fn application(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, danger) = (theme.muted_foreground, theme.danger);
        let section = Self::section("Application", cx);
        let section = if background::supported(cx) {
            let kept = &self.background;
            section
                .child(
                    h_flex()
                        .gap_3()
                        .items_center()
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child("Keep running in the background"),
                                )
                                .child(div().text_sm().text_color(muted).child(
                                    "Messages, mentions and posts keep arriving after you \
                                     leave the app, and their notifications appear. The \
                                     system shows a notification while Proscenium runs this \
                                     way, and the app uses more battery. Swiping Proscenium \
                                     away from the recent apps, or restarting the phone, \
                                     stops it until you open it again.",
                                )),
                        )
                        .child(
                            Switch::new("run-in-background")
                                .checked(kept.stored.unwrap_or(true))
                                .disabled(kept.stored.is_none() || kept.saving)
                                .on_click(cx.listener(|this, _, _, cx| this.flip_background(cx))),
                        ),
                )
                .when_some(kept.error.clone(), |section, error| {
                    section.child(
                        div()
                            .id("run-in-background-error")
                            .test_support()
                            .text_sm()
                            .text_color(danger)
                            .child(error),
                    )
                })
        } else {
            section.child(div().text_sm().text_color(muted).child(
                "Closing the window quits Proscenium; messages and calls arrive while it runs.",
            ))
        };
        section
            .child(
                Button::new("quit-app")
                    .label("Quit Proscenium")
                    .small()
                    .outline()
                    .on_click(|_, _, cx| cx.quit()),
            )
            .into_any_element()
    }

    #[cfg(test)]
    pub fn privacy_value(&self, privacy: Privacy) -> bool {
        self.privacy[&privacy]
    }
}

impl Render for PreferencesView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let accounts = self.accounts(cx);
        let mut sections =
            vec![
                self.identity(cx),
                self.servers(cx),
                Self::section("Devices", cx)
                    .child(div().text_sm().text_color(muted).child(
                        "Link multiple devices to share your identity, follows, and messages.",
                    ))
                    .child(
                        Button::new("manage-devices")
                            .label("Manage devices")
                            .small()
                            .outline()
                            .on_click(|_, _, cx| open_devices(cx)),
                    )
                    .into_any_element(),
                self.audio(cx),
                self.accents(cx),
                self.interface_size(cx),
                self.privacy(cx),
                self.storage(cx),
                self.security(cx),
                self.application(cx),
                Self::section("Terms and Privacy", cx)
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("show-terms")
                                    .label("Terms of Use")
                                    .small()
                                    .outline()
                                    .on_click(|_, window, cx| {
                                        open_document(Document::Terms, window, cx)
                                    }),
                            )
                            .child(
                                Button::new("show-privacy")
                                    .label("Privacy Policy")
                                    .small()
                                    .outline()
                                    .on_click(|_, window, cx| {
                                        open_document(Document::Privacy, window, cx)
                                    }),
                            ),
                    )
                    .into_any_element(),
                self.danger_zone(cx),
            ];
        if let Some(accounts) = accounts {
            sections.insert(1, accounts);
        }
        let theme = cx.theme();
        v_flex()
            .size_full()
            .child(
                div()
                    .px_4()
                    .py_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Preferences"),
            )
            .child(
                div()
                    .id("preferences-page")
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(v_flex().gap_4().p_4().children(sections)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{click, open, reveal, shows};
    use crate::recovery::tests::shown_words;
    use crate::test_node::{TestNode, wait_until};
    use crate::test_server::discovery;
    use gpui_kit::component::theme::Theme;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{TestAppContext, px};

    /// The theme's primary color, after checking that primary buttons are drawn in it
    /// with white text.
    fn primary(cx: &mut TestAppContext) -> gpui_kit::Hsla {
        cx.update(|cx| {
            let theme = Theme::global(cx);
            assert_eq!(theme.tokens.button_primary.color, theme.primary);
            assert_eq!(theme.button_primary_foreground, gpui_kit::white());
            theme.primary
        })
    }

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

    #[gpui_kit::test]
    fn accounts_are_added_switched_to_and_removed(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        node.set_profile("Tess");
        let dir = tempfile::tempdir().expect("temporary directory");
        let root = dir.path().to_path_buf();
        // The first account is in use, and a second one exists.
        let mut accounts = Accounts::load(root.clone());
        let second = accounts.add().expect("a second account");
        accounts.switch("main").expect("the first account");
        let second_dir = Accounts::load(root.clone()).active_dir().join("accounts/2");
        std::fs::write(second_dir.join("social.db"), b"data").expect("write");
        cx.update(|cx| cx.set_global(accounts));
        let restarts = Rc::new(std::cell::Cell::new(0));
        let _restart = cx.update(|cx| {
            let restarts = restarts.clone();
            cx.on_app_restart(move |_| restarts.set(restarts.get() + 1))
        });
        let stored = |root: &std::path::Path| Accounts::load(root.to_path_buf());
        let (window, _) = open(cx, node.take_events());
        click(window, "nav-preferences", cx);

        // The account in use shows the profile's name, and cannot be switched to or
        // removed.
        wait_until(cx, |cx| {
            cx.read(|cx| cx.global::<Accounts>().list()[0].label() == "Tess")
        });
        reveal(window, "preferences-page", "account-add", cx);
        assert!(shows(window, "account-main", cx));
        assert!(!shows(window, "account-switch-main", cx));
        assert!(!shows(window, "account-remove-main", cx));
        assert_eq!(stored(&root).list()[0].label(), "Tess");

        // Switching names the other account as the one to open and restarts the app.
        click(window, &format!("account-switch-{second}"), cx);
        assert_eq!(restarts.get(), 1);
        assert_eq!(stored(&root).active(), second);
        assert_eq!(stored(&root).active_dir(), second_dir);
        cx.update(|cx| cx.global_mut::<Accounts>().switch("main"))
            .expect("the first account");
        cx.run_until_parked();

        // Removing asks first, then deletes the account's data.
        click(window, &format!("account-remove-{second}"), cx);
        wait_until(cx, |cx| cx.has_pending_prompt());
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert!(second_dir.exists());
        click(window, &format!("account-remove-{second}"), cx);
        wait_until(cx, |cx| cx.has_pending_prompt());
        cx.simulate_prompt_answer("Remove account");
        wait_until(cx, |_| !second_dir.exists());
        wait_until(cx, |cx| !shows(window, &format!("account-{second}"), cx));
        assert_eq!(stored(&root).list().len(), 1);
        assert!(!shows(window, "account-error", cx));

        // A new account is opened at once.
        click(window, "account-add", cx);
        assert_eq!(restarts.get(), 2);
        let accounts = stored(&root);
        assert_eq!(accounts.list().len(), 2);
        assert_ne!(accounts.active(), "main");
        assert!(accounts.active_dir().is_dir());
    }

    #[gpui_kit::test]
    fn settings_are_shown_and_changed(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        node.set_profile("Tess");
        let server = discovery("Commons", Vec::new(), Vec::new());
        let url = server.url().to_string();
        node.run(move |state| async move { api::add_server(&state, url).await });
        let post = node
            .run(|state| async move { api::create_post(&state, api::NewPost::text("Kept")).await });
        let (window, app) = open(cx, node.take_events());
        let view = app.read_with(cx, |app, _| app.preferences().clone());
        // The default accent colors the theme from the start.
        wait_until(cx, |cx| primary(cx) == accent::accent("red").color());

        click(window, "nav-preferences", cx);
        wait_until(cx, |cx| {
            view.read_with(cx, |view, _| view.node_id.is_some() && view.privacy_loaded)
        });
        assert_eq!(
            view.read_with(cx, |view, _| view.node_id.clone()),
            Some(node.node_id())
        );
        click(window, "copy-pubkey", cx);
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(copied, Some(node.pubkey().to_string()));
        assert!(shows(window, "audio-input", cx));

        assert!(view.read_with(cx, |view, _| view.privacy_value(Privacy::ShareFollows)));
        reveal(window, "preferences-page", "privacy-share-follows", cx);
        click(window, "privacy-share-follows", cx);
        wait_until(cx, |cx| {
            view.read_with(cx, |view, _| !view.privacy_value(Privacy::ShareFollows))
        });
        assert!(!node.run(|state| async move { api::get_share_follows(&state).await }));

        assert!(view.read_with(cx, |view, _| view.privacy_value(Privacy::StageRelay)));
        reveal(window, "preferences-page", "privacy-stage-relay", cx);
        click(window, "privacy-stage-relay", cx);
        wait_until(cx, |cx| {
            view.read_with(cx, |view, _| !view.privacy_value(Privacy::StageRelay))
        });
        assert!(!node.run(|state| async move { api::get_stage_relay(&state).await }));

        // Deleted posts are not kept unless the user turns that on.
        assert!(!view.read_with(cx, |view, _| view.privacy_value(Privacy::KeepDeletedPosts)));
        reveal(window, "preferences-page", "privacy-keep-deleted-posts", cx);
        click(window, "privacy-keep-deleted-posts", cx);
        wait_until(cx, |cx| {
            view.read_with(cx, |view, _| view.privacy_value(Privacy::KeepDeletedPosts))
        });
        assert!(node.run(|state| async move { api::get_keep_deleted_posts(&state).await }));

        reveal(window, "preferences-page", "accent-blue", cx);
        click(window, "accent-blue", cx);
        assert_eq!(primary(cx), accent::accent("blue").color());
        wait_until(cx, |_| {
            node.run(|state| async move { api::get_accent_color(&state).await })
                == Some("blue".into())
        });

        // Deleting all data asks the node's question first; declined, nothing changes.
        reveal(window, "preferences-page", "wipe-data", cx);
        click(window, "wipe-data", cx);
        wait_until(cx, |cx| cx.has_pending_prompt());
        cx.simulate_prompt_answer("Cancel");
        wait_until(cx, |cx| view.read_with(cx, |view, _| !view.wiping));
        assert!(view.read_with(cx, |view, _| view.wipe_status.is_none()));
        let id = post.id.clone();
        assert!(
            node.run(move |state| async move { api::get_post(&state, id).await })
                .is_some()
        );

        reveal(window, "preferences-page", "show-privacy", cx);
        click(window, "show-privacy", cx);
        wait_until(cx, |cx| shows(window, "legal-document", cx));
        click(window, "legal-close", cx);
        wait_until(cx, |cx| !shows(window, "legal-document", cx));

        reveal(window, "preferences-page", "manage-servers", cx);
        click(window, "manage-servers", cx);
        wait_until(cx, |cx| shows(window, "server-open-0", cx));
    }

    #[gpui_kit::test]
    fn the_recovery_phrase_is_shown_and_verified(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        // Before the profile exists the node gives the phrase without asking.
        let phrase = node.run(|state| async move { api::get_seed_phrase(&state).await });
        let words: Vec<String> = phrase.split(' ').map(str::to_string).collect();
        node.set_profile("Tess");
        let (window, app) = open(cx, node.take_events());
        let view = app.read_with(cx, |app, _| app.preferences().clone());
        click(window, "nav-preferences", cx);
        wait_until(cx, |cx| {
            view.read_with(cx, |view, _| view.backed_up == Some(false))
        });
        reveal(window, "preferences-page", "show-phrase", cx);
        assert!(shows(window, "backup-reminder", cx));

        // Declining the node's question shows nothing.
        click(window, "show-phrase", cx);
        wait_until(cx, |cx| cx.has_pending_prompt());
        cx.simulate_prompt_answer("Cancel");
        wait_until(cx, |cx| view.read_with(cx, |view, _| !view.loading_phrase));
        assert!(!shows(window, "seed-word-0", cx));
        assert!(view.read_with(cx, |view, _| view.phrase_error.is_none()));

        click(window, "show-phrase", cx);
        wait_until(cx, |cx| cx.has_pending_prompt());
        cx.simulate_prompt_answer("Show phrase");
        wait_until(cx, |cx| shows(window, "seed-word-23", cx));
        assert_eq!(shown_words(window, cx), words);

        click(window, "verify-backup", cx);
        wait_until(cx, |cx| shows(window, "verify-submit", cx));
        assert!(!shows(window, "seed-word-0", cx));
        let verification = view.read_with(cx, |view, _| {
            view.verification
                .as_ref()
                .map(|(verification, _)| verification.clone())
                .expect("the check is open")
        });
        let (positions, inputs) = verification.read_with(cx, |verification, _| {
            (
                verification.positions().to_vec(),
                verification.inputs().to_vec(),
            )
        });
        assert_eq!(positions.len(), 3);
        assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));
        let fill = |answers: Vec<String>, cx: &mut TestAppContext| {
            cx.update_window(window, |_, window, cx| {
                for (input, answer) in inputs.iter().zip(answers) {
                    input.update(cx, |input, cx| input.set_value(answer, window, cx));
                }
            })
            .expect("app window");
            cx.run_until_parked();
        };
        let disabled = |cx: &mut TestAppContext| {
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                window.find("verify-submit").disabled() == Some(true)
            })
            .expect("app window")
        };
        assert!(disabled(cx));

        // A wrong word is refused and the phrase stays unverified.
        let mut answers: Vec<String> = positions.iter().map(|ix| words[*ix].clone()).collect();
        let right = answers.clone();
        answers[1] = if right[1] == "zoo" { "abandon" } else { "zoo" }.to_string();
        fill(answers, cx);
        assert!(!disabled(cx));
        click(window, "verify-submit", cx);
        wait_until(cx, |cx| shows(window, "verify-error", cx));
        assert!(!node.run(|state| async move { api::is_seed_phrase_backed_up(&state).await }));

        // Spaces and capitals are ignored.
        let typed = right
            .iter()
            .map(|word| format!(" {} ", word.to_uppercase()));
        fill(typed.collect(), cx);
        click(window, "verify-submit", cx);
        wait_until(cx, |cx| !shows(window, "verify-submit", cx));
        assert!(node.run(|state| async move { api::is_seed_phrase_backed_up(&state).await }));
        assert_eq!(view.read_with(cx, |view, _| view.backed_up), Some(true));
        assert!(view.read_with(cx, |view, _| view.verification.is_none()));
        assert!(!shows(window, "backup-reminder", cx));
    }

    /// The interface size scales the controls, and the layout with them: a larger size
    /// gives the 1000-pixel window the narrow layout. It is stored, and the keys change it
    /// too.
    #[gpui_kit::test]
    fn the_interface_size_scales_the_layout(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            scale::init(cx);
        });
        let mut node = TestNode::start(cx);
        node.set_profile("Tess");
        let (window, _) = open(cx, node.take_events());
        let bounds = |id: &str, cx: &mut TestAppContext| {
            let id = SharedString::from(id.to_string());
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                window.find(id).bounds()
            })
            .expect("app window")
        };
        let stored =
            |node: &TestNode| node.run(|state| async move { api::get_ui_scale(&state).await });

        click(window, "nav-preferences", cx);
        wait_until(cx, |cx| shows(window, "copy-pubkey", cx));
        let button = bounds("copy-pubkey", cx).size.height;
        reveal(window, "preferences-page", "scale-150", cx);
        click(window, "scale-150", cx);
        wait_until(cx, |_| stored(&node) == Some(150));
        assert_eq!(cx.update(|cx| scale::current(cx)), 150);
        let scaled = bounds("copy-pubkey", cx).size.height;
        assert!(
            (scaled / button - 1.5).abs() < 0.05,
            "{button:?} -> {scaled:?}"
        );
        assert!(!shows(window, "nav-more", cx), "still the sidebar layout");

        #[cfg(target_os = "macos")]
        let (larger, reset) = ("cmd-=", "cmd-0");
        #[cfg(not(target_os = "macos"))]
        let (larger, reset) = ("ctrl-=", "ctrl-0");
        cx.simulate_keystrokes(window, larger);
        wait_until(cx, |cx| shows(window, "nav-more", cx));
        assert_eq!(cx.update(|cx| scale::current(cx)), 175);
        wait_until(cx, |_| stored(&node) == Some(175));

        cx.simulate_keystrokes(window, reset);
        wait_until(cx, |cx| shows(window, "own-profile", cx));
        assert_eq!(cx.update(|cx| scale::current(cx)), scale::DEFAULT_SCALE);
        assert!((bounds("copy-pubkey", cx).size.height - button).abs() < px(0.5));
    }

    /// An app that has to ask the system to keep running off screen has a switch for it,
    /// on until turned off: flipping it stores the choice and starts or stops running.
    /// Another app has no such switch.
    #[gpui_kit::test]
    fn running_in_the_background_is_turned_off_and_on(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        node.set_profile("Tess");
        let (window, app) = open(cx, node.take_events());
        let view = app.read_with(cx, |app, _| app.preferences().clone());
        click(window, "nav-preferences", cx);
        wait_until(cx, |cx| view.read_with(cx, |view, _| view.privacy_loaded));
        reveal(window, "preferences-page", "quit-app", cx);
        assert!(!shows(window, "run-in-background", cx));

        let asked = crate::background::tests::record(cx);
        view.update(cx, |view, cx| view.reload(cx));
        wait_until(cx, |cx| {
            view.read_with(cx, |view, _| view.background.stored.is_some())
        });
        assert_eq!(
            view.read_with(cx, |view, _| view.background.stored),
            Some(true)
        );
        for kept in [false, true] {
            reveal(window, "preferences-page", "run-in-background", cx);
            click(window, "run-in-background", cx);
            wait_until(cx, |cx| {
                view.read_with(cx, |view, _| view.background.stored == Some(kept))
            });
            let stored = node.run(|state| async move { api::get_run_in_background(&state).await });
            assert_eq!(stored, kept);
        }
        assert_eq!(*asked.borrow(), [false, true]);
        assert!(!shows(window, "run-in-background-error", cx));
    }

    /// The retention of downloaded media is chosen from a week to forever and stored by
    /// the node, as is whose pictures load by themselves; a cleanup asked for shows what
    /// it removed.
    #[gpui_kit::test]
    fn downloaded_media_is_kept_for_the_chosen_time_and_cleaned_up_on_request(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        node.set_profile("Tess");
        let (window, app) = open(cx, node.take_events());
        let view = app.read_with(cx, |app, _| app.preferences().clone());
        click(window, "nav-preferences", cx);
        wait_until(cx, |cx| {
            view.read_with(cx, |view, _| {
                view.media.retention.is_some() && view.media.usage.is_some()
            })
        });
        assert_eq!(
            view.read_with(cx, |view, _| view.media.retention),
            Some(None),
            "kept forever by default"
        );

        for (days, id) in [(Some(7), "retention-7"), (None, "retention-forever")] {
            reveal(window, "preferences-page", id, cx);
            click(window, id, cx);
            wait_until(cx, |cx| {
                view.read_with(cx, |view, _| view.media.retention == Some(days))
            });
            let stored =
                node.run(|state| async move { api::get_media_retention_days(&state).await });
            assert_eq!(stored, days);
        }

        // Whose pictures load by themselves: everyone's unless chosen otherwise.
        use api::MediaAutoLoad;
        assert_eq!(
            view.read_with(cx, |view, _| view.media.auto_load),
            Some(MediaAutoLoad::Always)
        );
        for (choice, id) in [
            (MediaAutoLoad::Follows, "auto-load-follows"),
            (MediaAutoLoad::Never, "auto-load-never"),
            (MediaAutoLoad::Always, "auto-load-always"),
        ] {
            reveal(window, "preferences-page", id, cx);
            click(window, id, cx);
            wait_until(cx, |cx| {
                view.read_with(cx, |view, _| view.media.auto_load == Some(choice))
            });
            let stored = node.run(|state| async move { api::get_media_auto_load(&state).await });
            assert_eq!(stored, choice);
        }

        reveal(window, "preferences-page", "clean-up-media", cx);
        click(window, "clean-up-media", cx);
        wait_until(cx, |cx| shows(window, "media-cleanup-status", cx));
        assert_eq!(
            view.read_with(cx, |view, _| view.media.status.clone()),
            Some("Nothing to remove.".into())
        );
        assert!(shows(window, "media-usage", cx));
    }
}
