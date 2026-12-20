use crate::audio::{self, AudioDevice};
use crate::error::CmdResult;
use crate::host::AppEvent;
use crate::preferences;
use crate::state::AppState;
use std::sync::Arc;
use std::time::Duration;

/// Time limit for stopping the network stack and for shutting down the blob store.
const WIPE_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

/// Delete all local data, then restart the app.
///
/// Asks the user to confirm first (`Frontend::confirm`) and returns the error
/// `"cancelled"` if the user declines. After confirmation:
/// 1. The network stack is stopped (`setup::stop_network`), so no peer request is
///    answered and no received message is stored while tables are empty (an absent own
///    profile row reads as public visibility).
/// 2. Every database row is deleted in one transaction, except the rows that list the
///    devices of the identity, the own profile and the sharing settings
///    (`Storage::wipe_data_keep_devices`).
/// 3. The blob store is shut down and its directory is removed.
/// 4. The process restarts. Key files are kept, so the identity is the same afterwards.
///
/// If the database transaction fails, nothing is deleted and the process still restarts,
/// because the endpoint is already closed.
pub async fn wipe_all_data(state: &Arc<AppState>) -> CmdResult<()> {
    let confirmed = state.host.confirm(
        "Delete all data",
        "Delete all posts, messages, follows, media and settings stored on this device? Your identity, your profile, the settings for sharing your follow lists and the list of your devices are kept, so your other devices copy your follows, messages and posts back at the next device sync. This cannot be undone. The app restarts afterwards.",
        "Delete everything",
    )
    .await;
    if !confirmed {
        return Err("cancelled".into());
    }
    let master_pubkey = state.identity.read().await.master_pubkey.clone();
    let data_dir = &state.data_dir;
    let blobs_dir = data_dir.join(crate::setup::BLOBS_DIR);
    // The keys are kept, so the identity is not new: `get_seed_phrase` keeps asking for
    // confirmation although no profile remains.
    let marker = data_dir.join(crate::setup::SEED_CONFIRM_FILE);
    tokio::task::spawn_blocking(move || protocol::key_file::write_secret_file(&marker, b"1"))
        .await
        .map_err(|e| format!("marker write task failed: {e}"))??;

    if tokio::time::timeout(WIPE_SHUTDOWN_TIMEOUT, crate::setup::stop_network(state))
        .await
        .is_err()
    {
        log::warn!("[wipe] stopping the network stack timed out");
    }

    if let Err(e) = state.storage.wipe_data_keep_devices(&master_pubkey).await {
        // Nothing was deleted (the deletes are one transaction). The network stack is
        // stopped, so the process restarts in either case.
        log::error!("[wipe] failed to delete database rows: {e}");
        state.host.request_restart();
        return Err(e);
    }
    log::info!("[wipe] database rows deleted");

    // iroh-blobs has no public call that deletes blobs from an open store. Stopping the
    // network stack closed the store, so its directory is removed; `FsStore::load`
    // creates it again at startup.
    match tokio::fs::remove_dir_all(&blobs_dir).await {
        Ok(()) => log::info!("[wipe] blob store removed"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => log::error!(
            "[wipe] failed to remove blob store {}: {e}",
            blobs_dir.display()
        ),
    }

    state.host.request_restart();
    Ok(())
}

/// Longest terms version `accept_terms` stores.
const MAX_TERMS_VERSION_LEN: usize = 64;

/// The version (the "Last updated" date) of the terms of use accepted on this device, or
/// `None` if none was accepted.
pub async fn get_terms_accepted(state: &Arc<AppState>) -> CmdResult<Option<String>> {
    state
        .storage
        .get_preference(preferences::TERMS_ACCEPTED)
        .await
}

/// Record that the user accepted the terms of use with version `version`.
pub async fn accept_terms(state: &Arc<AppState>, version: String) -> CmdResult<()> {
    if version.is_empty() || version.len() > MAX_TERMS_VERSION_LEN {
        return Err("invalid terms version".into());
    }
    state
        .storage
        .set_preference(preferences::TERMS_ACCEPTED, &version)
        .await
}

pub async fn get_mdns_discovery(state: &Arc<AppState>) -> CmdResult<bool> {
    state
        .storage
        .get_bool_preference(preferences::MDNS_DISCOVERY)
        .await
}

pub async fn set_mdns_discovery(state: &Arc<AppState>, enabled: bool) -> CmdResult<()> {
    state
        .storage
        .set_bool_preference(preferences::MDNS_DISCOVERY, enabled)
        .await
}

pub async fn get_dht_discovery(state: &Arc<AppState>) -> CmdResult<bool> {
    state
        .storage
        .get_bool_preference(preferences::DHT_DISCOVERY)
        .await
}

pub async fn set_dht_discovery(state: &Arc<AppState>, enabled: bool) -> CmdResult<()> {
    state
        .storage
        .set_bool_preference(preferences::DHT_DISCOVERY, enabled)
        .await
}

pub async fn get_share_follows(state: &Arc<AppState>) -> CmdResult<bool> {
    Ok(preferences::get_share_follows(&state.storage).await)
}

pub async fn set_share_follows(state: &Arc<AppState>, enabled: bool) -> CmdResult<()> {
    state
        .storage
        .set_bool_preference(preferences::SHARE_FOLLOWS, enabled)
        .await
}

/// Whether this node relays the stages it speaks in to listeners the host has no room for.
pub async fn get_stage_relay(state: &Arc<AppState>) -> CmdResult<bool> {
    Ok(preferences::get_stage_relay(&state.storage).await)
}

pub async fn set_stage_relay(state: &Arc<AppState>, enabled: bool) -> CmdResult<()> {
    state
        .storage
        .set_bool_preference(preferences::STAGE_RELAY, enabled)
        .await?;
    state.stage().actor_handle().set_relay_offer(enabled).await;
    Ok(())
}

/// Whether the client keeps the node running while the app is not on screen, where the
/// system has to be asked for that (Android). On unless the user turned it off.
pub async fn get_run_in_background(state: &Arc<AppState>) -> CmdResult<bool> {
    let stored = state
        .storage
        .get_preference(preferences::RUN_IN_BACKGROUND)
        .await?;
    Ok(stored.is_none_or(|value| value != "0"))
}

pub async fn set_run_in_background(state: &Arc<AppState>, enabled: bool) -> CmdResult<()> {
    state
        .storage
        .set_bool_preference(preferences::RUN_IN_BACKGROUND, enabled)
        .await
}

/// Whether a stored post of another user stays on this device when its author deletes it.
pub async fn get_keep_deleted_posts(state: &Arc<AppState>) -> CmdResult<bool> {
    Ok(preferences::get_keep_deleted_posts(&state.storage).await)
}

/// Keep the stored posts of other users that their authors delete from now on, or stop
/// keeping them. A kept post is shown as deleted and is left out of every sync, so this
/// node does not pass it on. Turning the setting off deletes the posts kept so far.
pub async fn set_keep_deleted_posts(state: &Arc<AppState>, enabled: bool) -> CmdResult<()> {
    state
        .storage
        .set_bool_preference(preferences::KEEP_DELETED_POSTS, enabled)
        .await?;
    if !enabled {
        let removed = state.storage.delete_kept_posts(None).await?;
        if removed > 0 {
            log::info!("[preferences] removed {removed} kept posts");
            state.host.emit(AppEvent::FeedUpdated);
        }
    }
    Ok(())
}

pub async fn get_share_followers(state: &Arc<AppState>) -> CmdResult<bool> {
    Ok(preferences::get_share_followers(&state.storage).await)
}

pub async fn set_share_followers(state: &Arc<AppState>, enabled: bool) -> CmdResult<()> {
    state
        .storage
        .set_bool_preference(preferences::SHARE_FOLLOWERS, enabled)
        .await
}

pub fn list_audio_input_devices() -> Vec<AudioDevice> {
    audio::list_input_devices()
}

pub fn list_audio_output_devices() -> Vec<AudioDevice> {
    audio::list_output_devices()
}

pub async fn get_audio_input_device(state: &Arc<AppState>) -> CmdResult<Option<String>> {
    state
        .storage
        .get_preference(preferences::AUDIO_INPUT_DEVICE)
        .await
}

pub async fn set_audio_input_device(state: &Arc<AppState>, name: String) -> CmdResult<()> {
    // An empty name is stored as is and selects the system default device.
    state
        .storage
        .set_preference(preferences::AUDIO_INPUT_DEVICE, &name)
        .await
}

pub async fn get_accent_color(state: &Arc<AppState>) -> CmdResult<Option<String>> {
    state
        .storage
        .get_preference(preferences::ACCENT_COLOR)
        .await
}

pub async fn set_accent_color(state: &Arc<AppState>, name: String) -> CmdResult<()> {
    state
        .storage
        .set_preference(preferences::ACCENT_COLOR, &name)
        .await
}

/// The interface size the user chose, in percent of the client's default size, or `None`
/// if none was chosen or the stored value is not a percentage.
pub async fn get_ui_scale(state: &Arc<AppState>) -> CmdResult<Option<u32>> {
    let stored = state.storage.get_preference(preferences::UI_SCALE).await?;
    Ok(stored.and_then(|value| value.parse().ok()))
}

/// Store the interface size `percent`, in percent of the client's default size.
pub async fn set_ui_scale(state: &Arc<AppState>, percent: u32) -> CmdResult<()> {
    if percent == 0 {
        return Err("invalid interface scale".into());
    }
    state
        .storage
        .set_preference(preferences::UI_SCALE, &percent.to_string())
        .await
}

pub async fn get_audio_output_device(state: &Arc<AppState>) -> CmdResult<Option<String>> {
    state
        .storage
        .get_preference(preferences::AUDIO_OUTPUT_DEVICE)
        .await
}

pub async fn set_audio_output_device(state: &Arc<AppState>, name: String) -> CmdResult<()> {
    // An empty name is stored as is and selects the system default device.
    state
        .storage
        .set_preference(preferences::AUDIO_OUTPUT_DEVICE, &name)
        .await
}
