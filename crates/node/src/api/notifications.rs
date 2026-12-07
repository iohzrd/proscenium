use super::page_cursor;
use crate::constants::DEFAULT_NOTIFICATION_LIMIT;
use crate::error::CmdResult;
use crate::state::AppState;
use crate::types::Notification;
use protocol::Id;
use std::sync::Arc;

/// Notifications, newest first. `before` and `before_id` are the timestamp and id of the
/// last notification of the previous page.
pub async fn get_notifications(
    state: &Arc<AppState>,
    limit: Option<usize>,
    before: Option<u64>,
    before_id: Option<Id>,
) -> CmdResult<Vec<Notification>> {
    let notifications = state
        .storage
        .get_notifications(
            limit.unwrap_or(DEFAULT_NOTIFICATION_LIMIT),
            page_cursor(before, &before_id),
        )
        .await?;
    Ok(notifications)
}

pub async fn get_unread_notification_count(state: &Arc<AppState>) -> CmdResult<u32> {
    let count = state.storage.get_unread_notification_count().await?;
    Ok(count)
}

pub async fn mark_notifications_read(state: &Arc<AppState>) -> CmdResult<()> {
    state.storage.mark_notifications_read().await?;
    Ok(())
}
