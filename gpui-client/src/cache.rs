use crate::node::Node;
use crate::util::probe_image;
use gpui_kit::{Context, Image, SharedString, Size};
use proscenium_core::api;
use proscenium_types::{Profile, short_id};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// The state of an image blob.
pub enum Media {
    Loading,
    /// The image and its size in pixels as drawn.
    Ready(Arc<Image>, Size<u32>),
    Failed(SharedString),
}

/// Profiles and decoded images shared by every view. Views observe the cache and redraw
/// when a load finishes.
pub struct Cache {
    profiles: HashMap<String, Profile>,
    requested_profiles: HashSet<String>,
    /// Keyed by blob ticket.
    media: HashMap<String, Media>,
}

impl Cache {
    pub fn new() -> Self {
        Self {
            profiles: HashMap::new(),
            requested_profiles: HashSet::new(),
            media: HashMap::new(),
        }
    }

    /// The display name of `pubkey`, or its short id while the profile is unknown or has
    /// no name.
    pub fn display_name(&self, pubkey: &str) -> SharedString {
        match self.profiles.get(pubkey) {
            Some(profile) if !profile.display_name.trim().is_empty() => {
                profile.display_name.clone().into()
            }
            _ => short_id(pubkey).to_string().into(),
        }
    }

    pub fn profile(&self, pubkey: &str) -> Option<&Profile> {
        self.profiles.get(pubkey)
    }

    pub fn avatar(&self, pubkey: &str) -> Option<Arc<Image>> {
        let ticket = self.profiles.get(pubkey)?.avatar_ticket.as_ref()?;
        match self.media.get(ticket)? {
            Media::Ready(image, _) => Some(image.clone()),
            _ => None,
        }
    }

    pub fn media(&self, ticket: &str) -> Option<&Media> {
        self.media.get(ticket)
    }

    #[cfg(test)]
    pub fn insert_media(&mut self, ticket: String, media: Media) {
        self.media.insert(ticket, media);
    }

    /// Load the stored profiles of `pubkeys` that were not requested before, and their
    /// avatars.
    pub fn load_profiles(
        &mut self,
        pubkeys: impl IntoIterator<Item = String>,
        cx: &mut Context<Self>,
    ) {
        let missing: Vec<String> = pubkeys
            .into_iter()
            .filter(|pubkey| self.requested_profiles.insert(pubkey.clone()))
            .collect();
        if missing.is_empty() {
            return;
        }
        let node = Node::global(cx);
        let own = node.pubkey().to_string();
        let lookup = node.call(move |state| async move {
            let mut found = Vec::new();
            for pubkey in missing {
                let profile = if pubkey == own {
                    api::get_my_profile(&state).await
                } else {
                    api::get_remote_profile(&state, pubkey.clone()).await
                };
                match profile {
                    Ok(Some(profile)) => found.push((pubkey, profile)),
                    Ok(None) => {}
                    Err(e) => log::warn!("profile of {}: {e}", short_id(&pubkey)),
                }
            }
            Ok(found)
        });
        cx.spawn(async move |this, cx| {
            let Ok(found) = lookup.await else { return };
            let _ = this.update(cx, |this, cx| {
                for (pubkey, profile) in found {
                    this.insert_profile(pubkey, profile, cx);
                }
            });
        })
        .detach();
    }

    /// Store the profile of `pubkey` and start loading its avatar.
    pub fn insert_profile(&mut self, pubkey: String, profile: Profile, cx: &mut Context<Self>) {
        if let Some(ticket) = &profile.avatar_ticket {
            self.load_image(ticket.clone(), None, cx);
        }
        self.requested_profiles.insert(pubkey.clone());
        self.profiles.insert(pubkey, profile);
        cx.notify();
    }

    /// Load the profile of `pubkey` again, after it changed.
    pub fn reload_profile(&mut self, pubkey: String, cx: &mut Context<Self>) {
        self.requested_profiles.remove(&pubkey);
        self.load_profiles([pubkey], cx);
    }

    /// Fetch and decode the image blob named by `ticket` unless it is loaded or loading.
    /// `max_size` is passed to `api::fetch_blob_bytes`: `None` for a download the user
    /// asked for.
    pub fn load_image(&mut self, ticket: String, max_size: Option<u64>, cx: &mut Context<Self>) {
        if matches!(
            self.media.get(&ticket),
            Some(Media::Loading | Media::Ready(..))
        ) {
            return;
        }
        self.media.insert(ticket.clone(), Media::Loading);
        let fetch_ticket = ticket.clone();
        let fetch = Node::global(cx).call(move |state| async move {
            api::fetch_blob_bytes(&state, fetch_ticket, max_size).await
        });
        cx.spawn(async move |this, cx| {
            let media = match fetch.await {
                Ok(bytes) => match probe_image(&bytes) {
                    Some((format, size)) => {
                        Media::Ready(Arc::new(Image::from_bytes(format, bytes)), size)
                    }
                    None => Media::Failed("unsupported image format".into()),
                },
                Err(e) => Media::Failed(e.to_string().into()),
            };
            let _ = this.update(cx, |this, cx| {
                this.media.insert(ticket, media);
                cx.notify();
            });
        })
        .detach();
    }
}
