//! The privacy settings of the Preferences page: switches the node stores.

use super::PreferencesView;
use crate::bridge::Node;
use crate::translate::tr;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme, Disableable, h_flex, v_flex};
use gpui_kit::{
    AnyElement, Context, FontWeight, IntoElement, ParentElement, SharedString, Styled, div,
    prelude::*,
};
use node::api;
use node::error::CmdResult;
use std::collections::HashMap;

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

    fn label(self) -> SharedString {
        match self {
            Privacy::Mdns => tr!("Local network discovery (mDNS)"),
            Privacy::Dht => tr!("Global discovery (DHT)"),
            Privacy::ShareFollows => tr!("Share follow list"),
            Privacy::ShareFollowers => tr!("Share followers list"),
            Privacy::StageRelay => tr!("Relay stages you speak in"),
            Privacy::KeepDeletedPosts => tr!("Keep posts their authors delete"),
        }
    }

    fn description(self) -> SharedString {
        match self {
            Privacy::Mdns => tr!(
                "Announce on your local network so nearby peers can discover and connect \
                 directly. Only exposes your IP to devices on the same LAN."
            ),
            Privacy::Dht => tr!(
                "Publish your IP address to the Mainline DHT so any peer who knows your \
                 public key can connect directly without a relay. Exposes your IP globally."
            ),
            Privacy::ShareFollows => {
                tr!("Allow others to see who you follow when they visit your profile.")
            }
            Privacy::ShareFollowers => {
                tr!("Allow others to see who follows you when they visit your profile.")
            }
            Privacy::StageRelay => tr!(
                "When a stage you speak in has more listeners than its host can serve, pass \
                 the stage audio on to up to 64 of them. Uses up to 4 Mbit/s of upload, and \
                 those listeners connect to your device directly."
            ),
            Privacy::KeepDeletedPosts => tr!(
                "When someone deletes a post that this device has, keep it here, marked as \
                 deleted. A kept post is not passed on to others. Turning this off removes \
                 the posts kept so far."
            ),
        }
    }

    /// Every setting with the value shown until the stored one is read.
    pub(super) fn initial_values() -> HashMap<Privacy, bool> {
        Self::ALL.iter().map(|p| (*p, p.initial())).collect()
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

impl PreferencesView {
    /// Read the privacy settings.
    pub(super) fn load_privacy(&mut self, cx: &mut Context<Self>) {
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
                            Some(tr!("Failed to load privacy settings: {error}", error = e))
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl PreferencesView {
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
                        this.privacy_error = Some(tr!(
                            "Failed to change \"{label}\": {error}",
                            label = privacy.label(),
                            error = e
                        ))
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn privacy(&self, cx: &mut Context<Self>) -> AnyElement {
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
        Self::section(&tr!("Privacy"), cx)
            .child(row(Privacy::Mdns, cx))
            .child(row(Privacy::Dht, cx))
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(tr!("Changes take effect on next restart.")),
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

    #[cfg(test)]
    pub fn privacy_value(&self, privacy: Privacy) -> bool {
        self.privacy[&privacy]
    }
}
