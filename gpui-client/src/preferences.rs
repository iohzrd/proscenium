//! The Preferences page, as the Svelte one: the identity, the discovery servers, the
//! audio devices, the accent color, the privacy settings, quitting and deleting all data.

use crate::accent::{self, ACCENTS};
use crate::app::open_servers;
use crate::node::Node;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme, Disableable, Sizable, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext, ClipboardItem, Context, FontWeight, IntoElement, ParentElement,
    Render, SharedString, Styled, Task, TestSupportExt, Window, div, prelude::*, px,
};
use proscenium_core::api;
use proscenium_core::error::CmdResult;
use proscenium_types::ServerEntry;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

/// A privacy setting stored by the node.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Privacy {
    Mdns,
    Dht,
    ShareFollows,
    ShareFollowers,
}

impl Privacy {
    const ALL: [Privacy; 4] = [
        Privacy::Mdns,
        Privacy::Dht,
        Privacy::ShareFollows,
        Privacy::ShareFollowers,
    ];

    fn key(self) -> &'static str {
        match self {
            Privacy::Mdns => "mdns",
            Privacy::Dht => "dht",
            Privacy::ShareFollows => "share-follows",
            Privacy::ShareFollowers => "share-followers",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Privacy::Mdns => "Local network discovery (mDNS)",
            Privacy::Dht => "Global discovery (DHT)",
            Privacy::ShareFollows => "Share follow list",
            Privacy::ShareFollowers => "Share followers list",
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
        }
    }

    /// The value shown until the stored one is read, as in the Svelte page.
    fn initial(self) -> bool {
        matches!(self, Privacy::ShareFollows | Privacy::ShareFollowers)
    }
}

/// An audio device: its name and whether it is the system default.
type Device = (String, bool);

/// The audio devices and the stored choices; the lists are read only when asked for.
#[derive(Default)]
struct Audio {
    input: Option<String>,
    output: Option<String>,
    devices: Option<(Vec<Device>, Vec<Device>)>,
    listing: bool,
    error: Option<SharedString>,
}

pub struct PreferencesView {
    node_id: Option<String>,
    servers: Vec<ServerEntry>,
    privacy: HashMap<Privacy, bool>,
    privacy_loaded: bool,
    saving: HashSet<Privacy>,
    privacy_error: Option<SharedString>,
    accent: &'static str,
    audio: Audio,
    wipe_status: Option<SharedString>,
    wiping: bool,
    /// The value last copied, shown as "Copied" for a moment.
    copied: Option<&'static str>,
    _copied_reset: Option<Task<()>>,
}

impl PreferencesView {
    pub fn new() -> Self {
        Self {
            node_id: None,
            servers: Vec::new(),
            privacy: Privacy::ALL.iter().map(|p| (*p, p.initial())).collect(),
            privacy_loaded: false,
            saving: HashSet::new(),
            privacy_error: None,
            accent: accent::DEFAULT_ACCENT,
            audio: Audio::default(),
            wipe_status: None,
            wiping: false,
            copied: None,
            _copied_reset: None,
        }
    }

    /// Read every setting again, as the Svelte page does each time it opens.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let fetch = Node::global(cx).call(|state| async move {
            let node_id = api::get_node_id(&state).await?;
            let servers = api::list_servers(&state).await?;
            let accent = api::get_accent_color(&state).await?;
            let input = api::get_audio_input_device(&state).await?;
            let output = api::get_audio_output_device(&state).await?;
            Ok((node_id, servers, accent, input, output))
        });
        cx.spawn(async move |this, cx| {
            let result = fetch.await;
            let _ = this.update(cx, |this, cx| {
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
                cx.notify();
            });
        })
        .detach();
        let fetch = Node::global(cx).call(|state| async move {
            let mut values = Vec::new();
            for privacy in Privacy::ALL {
                let value = match privacy {
                    Privacy::Mdns => api::get_mdns_discovery(&state).await?,
                    Privacy::Dht => api::get_dht_discovery(&state).await?,
                    Privacy::ShareFollows => api::get_share_follows(&state).await?,
                    Privacy::ShareFollowers => api::get_share_followers(&state).await?,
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

    /// Apply the accent `name` and store it; storing is best effort, as in Svelte.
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

    /// List the audio devices. Listing opens each device to ask what it supports, so it
    /// happens only when the user asks for it.
    fn list_devices(&mut self, cx: &mut Context<Self>) {
        if self.audio.listing {
            return;
        }
        self.audio.listing = true;
        self.audio.error = None;
        let list = cx.background_spawn(async {
            let inputs: Vec<Device> = api::list_audio_input_devices()
                .into_iter()
                .map(|device| (device.name, device.is_default))
                .collect();
            let outputs: Vec<Device> = api::list_audio_output_devices()
                .into_iter()
                .map(|device| (device.name, device.is_default))
                .collect();
            (inputs, outputs)
        });
        cx.spawn(async move |this, cx| {
            let devices = list.await;
            let _ = this.update(cx, |this, cx| {
                this.audio.listing = false;
                this.audio.devices = Some(devices);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Store `name` (empty for the system default) as the input or the output device.
    fn choose_device(&mut self, input: bool, name: String, cx: &mut Context<Self>) {
        self.audio.error = None;
        let stored = name.clone();
        let set = Node::global(cx).call(move |state| async move {
            if input {
                api::set_audio_input_device(&state, stored).await
            } else {
                api::set_audio_output_device(&state, stored).await
            }
        });
        cx.spawn(async move |this, cx| {
            let result = set.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(()) => {
                        let chosen = Some(name).filter(|name| !name.is_empty());
                        if input {
                            this.audio.input = chosen;
                        } else {
                            this.audio.output = chosen;
                        }
                    }
                    Err(e) => this.audio.error = Some(format!("Error: {e}").into()),
                }
                cx.notify();
            });
        })
        .detach();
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
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(div().flex_none().w(px(90.)).text_color(muted).child(label))
                    .child(
                        div()
                            .id(SharedString::from(format!("pref-{key}")))
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .font_family(mono.clone())
                            .child(value.clone().unwrap_or_else(|| "...".into())),
                    )
                    .when_some(value, |row, value| {
                        row.child(
                            Button::new(SharedString::from(format!("copy-{key}")))
                                .label(if copied { "Copied" } else { "Copy" })
                                .small()
                                .ghost()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.copy(key, value.clone(), cx)
                                })),
                        )
                    })
            };
        let pubkey = Node::global(cx).pubkey().to_string();
        Self::section("Identity", cx)
            .child(row("node-id", "Node ID", self.node_id.clone(), cx))
            .child(row("pubkey", "Public Key", Some(pubkey), cx))
            .child(div().text_xs().text_color(muted).child(
                "Node ID is your transport address (share to connect). Public Key is your \
                 permanent identity.",
            ))
            .into_any_element()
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
        let chosen =
            |name: &Option<String>| name.clone().unwrap_or_else(|| "System default".to_string());
        let mut section = Self::section("Audio", cx)
            .child(div().text_sm().text_color(muted).child(
                "Choose which microphone and speaker to use for calls and stages. Changes \
                 apply to the next call.",
            ))
            .child(
                div()
                    .id("audio-input")
                    .test_support()
                    .text_sm()
                    .child(format!("Microphone: {}", chosen(&self.audio.input))),
            )
            .child(
                div()
                    .id("audio-output")
                    .test_support()
                    .text_sm()
                    .child(format!("Speaker: {}", chosen(&self.audio.output))),
            );
        match &self.audio.devices {
            None => {
                section = section.child(
                    Button::new("list-devices")
                        .label(if self.audio.listing {
                            "Listing devices..."
                        } else {
                            "Choose devices"
                        })
                        .small()
                        .outline()
                        .disabled(self.audio.listing)
                        .on_click(cx.listener(|this, _, _, cx| this.list_devices(cx))),
                );
            }
            Some((inputs, outputs)) => {
                for (input, devices, current) in [
                    (true, inputs, &self.audio.input),
                    (false, outputs, &self.audio.output),
                ] {
                    let kind = if input { "input" } else { "output" };
                    let mut options = vec![(String::new(), "System default".to_string())];
                    options.extend(devices.iter().map(|(name, default)| {
                        let label = if *default {
                            format!("{name} (default)")
                        } else {
                            name.clone()
                        };
                        (name.clone(), label)
                    }));
                    // A saved device that is not connected is not listed.
                    if let Some(saved) = current
                        .as_ref()
                        .filter(|saved| !devices.iter().any(|(name, _)| name == *saved))
                    {
                        options.push((saved.clone(), format!("{saved} (not connected)")));
                    }
                    let selected = current.clone().unwrap_or_default();
                    section = section.child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(if input { "Microphone" } else { "Speaker" }),
                    );
                    section = section.child(h_flex().gap_1().flex_wrap().children(
                        options.into_iter().enumerate().map(|(ix, (name, label))| {
                            let button =
                                Button::new(SharedString::from(format!("{kind}-device-{ix}")))
                                    .label(label)
                                    .small();
                            let button = if name == selected {
                                button.primary()
                            } else {
                                button.ghost()
                            };
                            button.on_click(cx.listener(move |this, _, _, cx| {
                                this.choose_device(input, name.clone(), cx)
                            }))
                        }),
                    ));
                }
            }
        }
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
                .size(px(28.))
                .rounded_full()
                .bg(accent.color())
                .border_2()
                .border_color(if self.accent == name { ring } else { border })
                .cursor_pointer()
                .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
                .on_click(cx.listener(move |this, _, _, cx| this.pick_accent(name, cx)))
        });
        Self::section("Accent Color", cx)
            .child(h_flex().gap_2().children(swatches))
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
            .when_some(self.privacy_error.clone(), |section, error| {
                section.child(div().text_sm().text_color(cx.theme().danger).child(error))
            })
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

    #[cfg(test)]
    pub fn privacy_value(&self, privacy: Privacy) -> bool {
        self.privacy[&privacy]
    }
}

impl Render for PreferencesView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let sections = vec![
            self.identity(cx),
            self.servers(cx),
            self.audio(cx),
            self.accents(cx),
            self.privacy(cx),
            Self::section("Application", cx)
                .child(div().text_sm().text_color(muted).child(
                    "Closing the window quits Proscenium; messages and calls arrive while it \
                     runs.",
                ))
                .child(
                    Button::new("quit-app")
                        .label("Quit Proscenium")
                        .small()
                        .outline()
                        .on_click(|_, _, cx| cx.quit()),
                )
                .into_any_element(),
            self.danger_zone(cx),
        ];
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
    use crate::test_node::{TestNode, wait_until};
    use crate::test_server::discovery;
    use gpui_kit::TestAppContext;
    use gpui_kit::component::theme::Theme;

    fn primary(cx: &mut TestAppContext) -> gpui_kit::Hsla {
        cx.update(|cx| Theme::global(cx).primary)
    }

    #[gpui_kit::test]
    fn settings_are_shown_and_changed(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        node.set_profile("Tess");
        let server = discovery("Commons", Vec::new(), Vec::new());
        let url = server.url().to_string();
        node.run(move |state| async move { api::add_server(&state, url).await });
        let post = node.run(|state| async move {
            api::create_post(&state, "Kept".into(), None, None, None, None, None).await
        });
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
        assert_eq!(copied, Some(node.pubkey()));
        assert!(shows(window, "audio-input", cx));

        assert!(view.read_with(cx, |view, _| view.privacy_value(Privacy::ShareFollows)));
        reveal(window, "preferences-page", "privacy-share-follows", cx);
        click(window, "privacy-share-follows", cx);
        wait_until(cx, |cx| {
            view.read_with(cx, |view, _| !view.privacy_value(Privacy::ShareFollows))
        });
        assert!(!node.run(|state| async move { api::get_share_follows(&state).await }));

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

        reveal(window, "preferences-page", "manage-servers", cx);
        click(window, "manage-servers", cx);
        wait_until(cx, |cx| shows(window, "server-open-0", cx));
    }
}
