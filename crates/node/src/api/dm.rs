use crate::constants::DEFAULT_DM_LIMIT;
use crate::error::{AppError, CmdResult};
use crate::state::AppState;
use crate::storage::Storage;
use crate::types::ConversationMeta;
use protocol::{DmPayload, Id, MediaAttachment, Pubkey, StoredMessage, now_millis, short_id};
use std::sync::Arc;

/// Maximum number of messages `get_dm_messages` returns per call.
const MAX_DM_PAGE_LIMIT: usize = 200;

/// Store a message to `to` and attempt delivery.
///
/// Returns the stored message; `delivered` is true if the peer acknowledged it before
/// this function returned. A message that was not acknowledged stays in the outbox and is
/// sent again by the flush loop. Returns an error, and stores nothing, if `to` is not a
/// canonical pubkey of another user, or if the content, attachments or `reply_to` are
/// invalid or exceed the size limits.
pub async fn send_dm(
    state: &Arc<AppState>,
    to: Pubkey,
    content: String,
    media: Option<Vec<MediaAttachment>>,
    reply_to: Option<Id>,
) -> CmdResult<StoredMessage> {
    let my_id = state.identity.read().await.master_pubkey.clone();
    if to == my_id {
        return Err(AppError::Other("cannot send a message to yourself".into()));
    }
    let media = media.unwrap_or_default();
    if content.is_empty() && media.is_empty() {
        return Err(AppError::Other("message is empty".into()));
    }

    let mut stored = StoredMessage {
        id: Id::random(),
        conversation_id: Storage::conversation_id(&my_id, &to),
        from_pubkey: my_id,
        to_pubkey: to,
        content,
        timestamp: now_millis(),
        media,
        read: false,
        delivered: false,
        reply_to,
    };

    // Validates the content, attachments and `reply_to` before any row is written.
    stored.delivered = state.dm().send_dm(&stored).await?;
    log::info!(
        "[dm-cmd] message {} to {}: delivered={}",
        short_id(&stored.id),
        short_id(&stored.to_pubkey),
        stored.delivered
    );
    Ok(stored)
}

pub async fn get_conversations(state: &Arc<AppState>) -> CmdResult<Vec<ConversationMeta>> {
    let convos = state.storage.get_conversations().await?;
    log::info!("[dm-cmd] get_conversations: {} conversations", convos.len());
    Ok(convos)
}

/// Return up to `limit` (at most `MAX_DM_PAGE_LIMIT`) messages of the conversation with
/// `peer_pubkey`, ascending by `(timestamp, id)`. `before` and `before_id` are the
/// timestamp and id of the oldest message of the previous page; only older messages are
/// returned.
pub async fn get_dm_messages(
    state: &Arc<AppState>,
    peer_pubkey: Pubkey,
    limit: Option<usize>,
    before: Option<u64>,
    before_id: Option<Id>,
) -> CmdResult<Vec<StoredMessage>> {
    let my_id = state.identity.read().await.master_pubkey.clone();
    let conv_id = Storage::conversation_id(&my_id, &peer_pubkey);
    let limit = limit.unwrap_or(DEFAULT_DM_LIMIT).min(MAX_DM_PAGE_LIMIT);
    let msgs = state
        .storage
        .get_dm_messages(&conv_id, limit, before, before_id.as_ref())
        .await?;
    log::info!(
        "[dm-cmd] get_dm_messages: peer={}, conv={}, {} messages",
        short_id(&peer_pubkey),
        short_id(&conv_id),
        msgs.len()
    );
    Ok(msgs)
}

/// Ids of the messages the local user sent to `peer_pubkey` that are marked failed: the
/// peer rejected them, or they stayed undelivered for `OUTBOX_MAX_AGE`, so they are not
/// sent again unless `retry_dm` queues them. `AppEvent::DmFailed` reports each message
/// marked; `AppEvent::DmDelivered` one that was delivered after all.
pub async fn get_failed_dm_ids(state: &Arc<AppState>, peer_pubkey: Pubkey) -> CmdResult<Vec<Id>> {
    let my_id = state.identity.read().await.master_pubkey.clone();
    let conv_id = Storage::conversation_id(&my_id, &peer_pubkey);
    state.storage.get_failed_dm_ids(&conv_id).await
}

/// Queue the undelivered message `message_id` of the local user again, typically one
/// marked failed, and attempt it at once; its failed state is cleared. Returns before the
/// attempt ends: `AppEvent::DmDelivered` or `AppEvent::DmFailed` reports the outcome,
/// and an unreachable peer is tried again as for a new message. Returns an error if the
/// message is not an undelivered message of the local user, or is queued already.
pub async fn retry_dm(state: &Arc<AppState>, message_id: Id) -> CmdResult<()> {
    state.dm().retry_dm(&message_id).await
}

/// Delete the conversation with `peer_pubkey`: its messages, the sending of own messages
/// not yet delivered, and its place in the list. The user's other devices delete the
/// same messages at their next device sync, and do not send them back; the peer keeps
/// their copy. A later message starts the conversation again. Returns the number of
/// messages deleted.
pub async fn delete_conversation(state: &Arc<AppState>, peer_pubkey: Pubkey) -> CmdResult<u64> {
    let my_id = state.identity.read().await.master_pubkey.clone();
    let deleted = state
        .storage
        .delete_conversation(&my_id, &peer_pubkey)
        .await?;
    log::info!(
        "[dm-cmd] deleted the conversation with {}: {deleted} messages",
        short_id(&peer_pubkey)
    );
    Ok(deleted)
}

pub async fn mark_dm_read(state: &Arc<AppState>, peer_pubkey: Pubkey) -> CmdResult<()> {
    let my_id = state.identity.read().await.master_pubkey.clone();
    state
        .storage
        .mark_conversation_read(&peer_pubkey, &my_id)
        .await?;
    Ok(())
}

pub async fn send_dm_signal(
    state: &Arc<AppState>,
    to: Pubkey,
    signal_type: String,
    message_id: Option<Id>,
) -> CmdResult<()> {
    let payload = match signal_type.as_str() {
        "typing" => DmPayload::Typing,
        "read" => {
            let id = message_id.ok_or("message_id required for read signal")?;
            DmPayload::Read { message_id: id }
        }
        other => return Err(format!("unknown signal type: {other}").into()),
    };
    if let Err(e) = state.dm().send_signal(&to, payload).await {
        log::debug!(
            "[dm-signal] failed to send {signal_type} to {}: {e}",
            short_id(&to)
        );
    }
    Ok(())
}

/// Wake the outbox flush loop. The pass it starts also attempts messages whose retry
/// delay has not elapsed. Returns before the pass runs; `AppEvent::DmDelivered` is
/// emitted for each message a peer acknowledges.
pub async fn flush_dm_outbox(state: &Arc<AppState>) -> CmdResult<()> {
    state.dm().request_outbox_flush();
    Ok(())
}
