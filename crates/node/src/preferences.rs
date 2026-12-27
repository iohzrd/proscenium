use crate::storage::Storage;

pub const MDNS_DISCOVERY: &str = "mdns_discovery";
pub const DHT_DISCOVERY: &str = "dht_discovery";
pub const SHARE_FOLLOWS: &str = "share_follows";
pub const SHARE_FOLLOWERS: &str = "share_followers";
pub const AUDIO_INPUT_DEVICE: &str = "audio_input_device";
pub const AUDIO_OUTPUT_DEVICE: &str = "audio_output_device";
pub const ACCENT_COLOR: &str = "accent_color";
/// The size of the interface, in percent of the client's default size.
pub const UI_SCALE: &str = "ui_scale";
/// The "Last updated" date of the terms of use the user accepted on this device.
pub const TERMS_ACCEPTED: &str = "terms_accepted";
/// Days a downloaded blob is kept; "0" keeps it forever (`media_cleanup`).
pub const MEDIA_RETENTION_DAYS: &str = "media_retention_days";
/// Whose pictures are downloaded without the user asking: "always" (also when absent),
/// "follows" or "never" (`api::MediaAutoLoad`).
pub const MEDIA_AUTO_LOAD: &str = "media_auto_load";
/// When the media cleanup last ran, in Unix ms.
pub const MEDIA_CLEANUP_AT: &str = "media_cleanup_at";
/// "1" lets the node relay the mixed stream of the stages it speaks in to listeners the
/// host has no room for.
pub const STAGE_RELAY: &str = "stage_relay";
/// "1" keeps a stored post of another user when its author deletes it
/// (`Storage::apply_post_tombstones`).
pub const KEEP_DELETED_POSTS: &str = "keep_deleted_posts";
/// "0" lets the node stop when the app leaves the screen; otherwise, also when absent,
/// the client keeps it running where the system needs to be asked for that (Android).
pub const RUN_IN_BACKGROUND: &str = "run_in_background";
/// "0" stops the client asking whether a newer version is out; it asks otherwise, also
/// when absent (`api::latest_release`).
pub const CHECK_FOR_UPDATES: &str = "check_for_updates";
/// The version whose update notice the user put off.
pub const DISMISSED_UPDATE: &str = "dismissed_update";
/// The URL of the discovery server whose pages the copied links name first
/// (`api::web_link_to_post`); empty or absent for none.
pub const LINK_SERVER: &str = "link_server";

/// Whether a stored post of another user stays when its author deletes it. Off by
/// default, and off when the preference cannot be read.
pub async fn get_keep_deleted_posts(storage: &Storage) -> bool {
    match storage.get_bool_preference(KEEP_DELETED_POSTS).await {
        Ok(keep) => keep,
        Err(e) => {
            log::error!("[preferences] failed to read {KEEP_DELETED_POSTS}: {e}");
            false
        }
    }
}

/// Whether the node relays the stages it speaks in. On by default, except on Android,
/// where relaying uploads the stream to up to 64 listeners over a mobile connection.
pub async fn get_stage_relay(storage: &Storage) -> bool {
    match storage.get_preference(STAGE_RELAY).await {
        Ok(Some(value)) => value == "1",
        Ok(None) => !cfg!(target_os = "android"),
        Err(e) => {
            log::error!("[preferences] failed to read {STAGE_RELAY}: {e}");
            false
        }
    }
}

pub async fn get_mdns_discovery(storage: &Storage) -> bool {
    storage
        .get_bool_preference(MDNS_DISCOVERY)
        .await
        .unwrap_or(false)
}

pub async fn get_dht_discovery(storage: &Storage) -> bool {
    storage
        .get_bool_preference(DHT_DISCOVERY)
        .await
        .unwrap_or(false)
}

/// True unless the stored value is "0" or the preference cannot be read: a list is
/// shared by default, and not shared when its setting is unknown.
async fn get_share_preference(storage: &Storage, key: &str) -> bool {
    match storage.get_preference(key).await {
        Ok(value) => value.is_none_or(|v| v != "0"),
        Err(e) => {
            log::error!("[preferences] failed to read {key}: {e}");
            false
        }
    }
}

/// See `get_share_preference`.
pub async fn get_share_follows(storage: &Storage) -> bool {
    get_share_preference(storage, SHARE_FOLLOWS).await
}

/// See `get_share_preference`.
pub async fn get_share_followers(storage: &Storage) -> bool {
    get_share_preference(storage, SHARE_FOLLOWERS).await
}
