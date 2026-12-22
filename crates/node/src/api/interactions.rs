use crate::error::CmdResult;
use crate::state::AppState;
use crate::types::PostCounts;
use protocol::{
    Id, Interaction, InteractionKind, Pubkey, Signature, now_millis, sign_delete_interaction,
    sign_interaction,
};
use std::sync::Arc;

/// `interactions.kind` value of a like.
const KIND_LIKE: &str = "Like";

/// Like a post and broadcast the like.
///
/// If the local user already has a like for `target_post_id`, that stored interaction is
/// broadcast again and returned, so one target never has two interaction ids.
pub async fn like_post(
    state: &Arc<AppState>,
    target_post_id: Id,
    target_author: Pubkey,
) -> CmdResult<Interaction> {
    let (my_id, master_key) = {
        let id = state.identity.read().await;
        (id.master_pubkey.clone(), id.master_key.clone())
    };
    let existing = state
        .storage
        .get_interaction_by_target(&my_id, KIND_LIKE, &target_post_id)
        .await?;
    let interaction = match existing {
        Some(existing) => existing,
        None => {
            let mut interaction = Interaction {
                id: Id::random(),
                author: my_id.clone(),
                kind: InteractionKind::Like,
                target_post_id: target_post_id.clone(),
                target_author,
                timestamp: now_millis(),
                signature: Signature::default(),
            };
            sign_interaction(&mut interaction, &master_key);
            if state.storage.save_interaction(&interaction).await? {
                interaction
            } else {
                // A concurrent call stored a like for the same target first.
                state
                    .storage
                    .get_interaction_by_target(&my_id, KIND_LIKE, &target_post_id)
                    .await?
                    .ok_or("like was not stored")?
            }
        }
    };
    state.gossip().broadcast_interaction(&interaction).await?;
    Ok(interaction)
}

pub async fn unlike_post(state: &Arc<AppState>, target_post_id: Id) -> CmdResult<()> {
    let (my_id, master_key) = {
        let id = state.identity.read().await;
        (id.master_pubkey.clone(), id.master_key.clone())
    };
    let id = state
        .storage
        .delete_interaction_by_target(&my_id, KIND_LIKE, &target_post_id)
        .await?;
    if let Some(id) = id {
        let signature = sign_delete_interaction(&id, &my_id, &master_key);
        state
            .gossip()
            .broadcast_delete_interaction(&id, &my_id, &signature)
            .await?;
    }
    Ok(())
}

/// Most posts `get_engagement` answers for in one call.
pub const MAX_ENGAGEMENT_IDS: usize = 500;

/// The counts, bookmark state and deletion state of each post in `ids` (at most
/// `MAX_ENGAGEMENT_IDS`), in one query: what `get_post_counts`, `is_bookmarked` and
/// `is_post_deleted` return for each. A repeated id is answered once.
pub async fn get_engagement(
    state: &Arc<AppState>,
    ids: Vec<Id>,
) -> CmdResult<Vec<crate::types::PostEngagement>> {
    if ids.len() > MAX_ENGAGEMENT_IDS {
        return Err(format!("at most {MAX_ENGAGEMENT_IDS} posts at once").into());
    }
    let my_id = state.identity.read().await.master_pubkey.clone();
    let rows = state.storage.get_engagement(&my_id, &ids).await?;
    Ok(rows
        .into_iter()
        .map(
            |(id, counts, bookmarked, deleted)| crate::types::PostEngagement {
                id,
                counts,
                bookmarked,
                deleted,
            },
        )
        .collect())
}

pub async fn get_post_counts(state: &Arc<AppState>, target_post_id: Id) -> CmdResult<PostCounts> {
    let my_id = state.identity.read().await.master_pubkey.clone();
    let counts = state
        .storage
        .get_post_counts(&my_id, &target_post_id)
        .await?;
    Ok(counts)
}
