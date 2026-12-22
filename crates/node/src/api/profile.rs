use crate::error::CmdResult;
use crate::state::AppState;
use crate::types::NodeStatus;
use protocol::{
    BlobHash, Profile, Pubkey, Signature, Visibility, now_millis, sign_profile, validate_profile,
};
use std::sync::Arc;

pub async fn get_node_id(state: &Arc<AppState>) -> CmdResult<Pubkey> {
    Ok(state.identity.read().await.transport_node_id.clone())
}

pub async fn get_pubkey(state: &Arc<AppState>) -> CmdResult<Pubkey> {
    Ok(state.identity.read().await.master_pubkey.clone())
}

pub async fn get_my_profile(state: &Arc<AppState>) -> CmdResult<Option<Profile>> {
    let master_pubkey = state.identity.read().await.master_pubkey.clone();
    state.storage.get_profile(&master_pubkey).await
}

pub async fn save_my_profile(
    state: &Arc<AppState>,
    display_name: String,
    bio: String,
    avatar_hash: Option<BlobHash>,
    avatar_ticket: Option<String>,
    visibility: String,
) -> CmdResult<()> {
    let (node_id, master_key) = {
        let id = state.identity.read().await;
        (id.master_pubkey.clone(), id.master_key.clone())
    };
    let new_visibility: Visibility = visibility.parse()?;
    // `save_profile` replaces a row only if `(updated_at, signature)` is greater, so the new
    // `updated_at` must exceed the stored one even if the system clock moved backwards.
    let stored_updated_at = state
        .storage
        .get_profile(&node_id)
        .await?
        .map_or(0, |p| p.updated_at);
    let mut profile = Profile {
        display_name: display_name.clone(),
        bio: bio.clone(),
        avatar_hash,
        avatar_ticket,
        visibility: new_visibility,
        updated_at: now_millis().max(stored_updated_at.saturating_add(1)),
        signature: Signature::default(),
    };
    validate_profile(&profile)?;
    sign_profile(&mut profile, &node_id, &master_key);

    let old_visibility = state.storage.get_visibility(&node_id).await?;
    if old_visibility == Visibility::Public && new_visibility != Visibility::Public {
        state.gossip().leave_public(&profile).await?;
    }

    if !state.storage.save_profile(&node_id, &profile).await? {
        return Err("profile was not saved: the stored profile is newer".into());
    }
    log::info!("[profile] saved profile: {display_name} (visibility={new_visibility})");

    state.gossip().apply_stored_visibility().await?;
    state.gossip().broadcast_profile(&profile).await?;

    // The other devices of the user read the new visibility when they fetch this
    // profile in a device sync. Until then a device that was Public keeps broadcasting
    // and serving as Public, so the sync starts now instead of at the next interval.
    if old_visibility != new_visibility {
        let state = Arc::clone(state);
        tokio::spawn(async move { crate::device_sync::sync_all_devices(&state).await });
    }

    send_profile_to_servers(state);
    Ok(())
}

/// Send the stored own profile to every server the user is registered on, at the same
/// time, in a background task, so a slow or unreachable server does not hold up the save.
/// A server that did not accept it receives it again from `tasks::server_profile`.
fn send_profile_to_servers(state: &Arc<AppState>) {
    let state = Arc::clone(state);
    let token = state.shutdown().child_token();
    tokio::spawn(async move {
        let servers = match state.storage.get_servers().await {
            Ok(servers) => servers,
            Err(e) => {
                log::warn!("[profile] failed to read the server list: {e}");
                return;
            }
        };
        let mut sends = tokio::task::JoinSet::new();
        for server in servers.into_iter().filter(|s| s.registered_at.is_some()) {
            let state = Arc::clone(&state);
            sends.spawn(async move {
                if let Err(e) = crate::api::servers::sync_profile_to_server(
                    &state.http_client,
                    &state.storage,
                    &state.identity,
                    &server.url,
                )
                .await
                {
                    log::warn!("[profile] profile sync to {} failed: {e}", server.url);
                }
            });
        }
        tokio::select! {
            _ = token.cancelled() => {}
            _ = async { while sends.join_next().await.is_some() {} } => {}
        }
    });
}

pub async fn get_remote_profile(
    state: &Arc<AppState>,
    pubkey: Pubkey,
) -> CmdResult<Option<Profile>> {
    state.storage.get_profile(&pubkey).await
}

/// Most users `get_profiles` answers for in one call.
pub const MAX_PROFILE_IDS: usize = 500;

/// A user's stored profile, if any, and whether the user is blocked: `get_profiles`.
#[derive(Debug, Clone)]
pub struct UserProfile {
    pub pubkey: Pubkey,
    pub profile: Option<Profile>,
    pub blocked: bool,
}

/// The stored profile of each user in `pubkeys` (at most `MAX_PROFILE_IDS`), the user's
/// own included, and whether each is blocked, in one query. A repeated pubkey is answered
/// once.
pub async fn get_profiles(
    state: &Arc<AppState>,
    pubkeys: Vec<Pubkey>,
) -> CmdResult<Vec<UserProfile>> {
    if pubkeys.len() > MAX_PROFILE_IDS {
        return Err(format!("at most {MAX_PROFILE_IDS} users at once").into());
    }
    let found = state.storage.get_profiles(&pubkeys).await?;
    Ok(found
        .into_iter()
        .map(|(pubkey, profile, blocked)| UserProfile {
            pubkey,
            profile,
            blocked,
        })
        .collect())
}

pub async fn get_node_status(state: &Arc<AppState>) -> CmdResult<NodeStatus> {
    let (transport_node_id, my_id) = {
        let id = state.identity.read().await;
        (id.transport_node_id.clone(), id.master_pubkey.clone())
    };
    let addr = state.endpoint().addr();
    let relay_url = addr.relay_urls().next().map(|u| u.to_string());
    let has_relay = relay_url.is_some();
    let follow_count = state.gossip().get_subscription_count().await;
    let follower_count = state.storage.count_followers(&my_id).await.unwrap_or(0) as usize;

    Ok(NodeStatus {
        node_id: transport_node_id,
        has_relay,
        relay_url,
        follow_count,
        follower_count,
    })
}
