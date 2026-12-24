use crate::error::AppError;
use crate::types::ConversationMeta;
use protocol::{DmDeletion, Id, MediaAttachment, Pubkey, StoredMessage};
use sha2::{Digest, Sha256};
use sqlx::Row;

use super::Storage;

/// Conversations with strangers that are kept: peers the local user does not follow, has
/// not approved as follower and has not written to in that conversation. A new one evicts
/// the one with the oldest last message.
pub const MAX_STRANGER_CONVERSATIONS: i64 = 100;
/// Messages of a stranger stored in its conversation before further ones are refused.
pub const MAX_STRANGER_MESSAGES: i64 = 50;

/// Condition on a conversation `c` and the local user `?1`: the peer is not followed, has
/// no approved follow request, and the local user wrote no message in it.
const STRANGER_CONVERSATION: &str = "NOT EXISTS (SELECT 1 FROM social_graph s
         WHERE s.follower = ?1 AND s.followee = c.peer_pubkey
           AND s.state = 'active' AND s.followed_at IS NOT NULL)
     AND NOT EXISTS (SELECT 1 FROM follow_requests fr
         WHERE fr.pubkey = c.peer_pubkey AND fr.status = 'approved')
     AND NOT EXISTS (SELECT 1 FROM dm_messages m
         WHERE m.conversation_id = c.conversation_id AND m.from_pubkey = ?1)";

/// Result of `Storage::receive_dm_message`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceivedDm {
    /// The message was stored.
    Stored,
    /// A message with the same id is stored; nothing was written.
    Duplicate,
    /// The sender is a stranger with `MAX_STRANGER_MESSAGES` messages in the
    /// conversation; nothing was written.
    Refused,
}

/// The flags `Storage::merge_synced_dm_flags` set on a stored message.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MergedDmFlags {
    /// The message became delivered.
    pub delivered: bool,
    /// The message became read, with the earlier unread messages of its sender in the
    /// conversation.
    pub read: bool,
}

/// Convert a millisecond timestamp to the SQLite integer type; values above `i64::MAX`
/// become `i64::MAX`.
fn to_db_millis(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

impl Storage {
    /// Id of the conversation of two users: the hex SHA-256 of a tag and both keys in
    /// ascending order, the same for both users.
    pub fn conversation_id(pubkey_a: &Pubkey, pubkey_b: &Pubkey) -> String {
        let mut keys = [pubkey_a, pubkey_b];
        keys.sort();
        let mut hasher = Sha256::new();
        hasher.update(b"proscenium-dm-v2:");
        hasher.update(keys[0].as_bytes());
        hasher.update(keys[1].as_bytes());
        hex::encode(hasher.finalize())
    }

    pub async fn get_conversations(&self) -> Result<Vec<ConversationMeta>, AppError> {
        let rows = sqlx::query(
            "SELECT peer_pubkey, last_message_at, last_message_preview, unread_count
             FROM dm_conversations ORDER BY last_message_at DESC",
        )
        .fetch_all(&self.pool)
        .await?;
        let mut convos = Vec::new();
        for row in &rows {
            convos.push(ConversationMeta {
                peer_pubkey: row.get(0),
                last_message_at: row.get::<i64, _>(1) as u64,
                last_message_preview: row.get(2),
                unread_count: row.get::<i32, _>(3) as u32,
            });
        }
        Ok(convos)
    }

    /// Set the unread count of the conversation with `peer_pubkey` to 0 and mark the
    /// messages received from `peer_pubkey` as read. The local user's own messages keep
    /// their `read` flag, which the peer's read receipt sets.
    pub async fn mark_conversation_read(
        &self,
        peer_pubkey: &Pubkey,
        my_pubkey: &Pubkey,
    ) -> Result<(), AppError> {
        let conv_id = Self::conversation_id(my_pubkey, peer_pubkey);
        let mut tx = self.pool.begin().await?;
        sqlx::query("UPDATE dm_conversations SET unread_count = 0 WHERE conversation_id=?1")
            .bind(&conv_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "UPDATE dm_messages SET read = 1
             WHERE conversation_id=?1 AND from_pubkey=?2 AND read = 0",
        )
        .bind(&conv_id)
        .bind(peer_pubkey)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Store a message written by the local user: the conversation row (created or its
    /// preview replaced), the message row, and the outbox entry holding `payload_json`,
    /// in one transaction. The outbox entry is not selected by
    /// `get_due_outbox_entries` before `next_attempt_at`.
    pub async fn insert_outgoing_dm(
        &self,
        message: &StoredMessage,
        preview: &str,
        payload_json: &str,
        next_attempt_at: u64,
    ) -> Result<(), AppError> {
        let media_json = serde_json::to_string(&message.media)?;
        let timestamp = to_db_millis(message.timestamp);

        let mut tx = self.pool.begin().await?;

        sqlx::query(
            "INSERT INTO dm_conversations
                 (conversation_id, peer_pubkey, last_message_at, last_message_preview, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?3)
                 ON CONFLICT(conversation_id) DO UPDATE SET
                    last_message_at = MAX(last_message_at, ?3),
                    last_message_preview = ?4",
        )
        .bind(&message.conversation_id)
        .bind(&message.to_pubkey)
        .bind(timestamp)
        .bind(preview)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            "INSERT INTO dm_messages
                 (id, conversation_id, from_pubkey, to_pubkey, content, timestamp,
                  media_json, read, delivered, reply_to)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        )
        .bind(&message.id)
        .bind(&message.conversation_id)
        .bind(&message.from_pubkey)
        .bind(&message.to_pubkey)
        .bind(&message.content)
        .bind(timestamp)
        .bind(&media_json)
        .bind(message.read as i32)
        .bind(message.delivered as i32)
        .bind(&message.reply_to)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            "INSERT INTO dm_outbox
                 (message_id, peer_pubkey, payload_json, created_at, attempts, next_attempt_at)
                 VALUES (?1, ?2, ?3, ?4, 0, ?5)",
        )
        .bind(&message.id)
        .bind(&message.to_pubkey)
        .bind(payload_json)
        .bind(timestamp)
        .bind(to_db_millis(next_attempt_at))
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(())
    }

    /// Return up to `limit` messages of a conversation in ascending `(timestamp, id)`
    /// order: the newest ones, or with a cursor the newest ones older than the cursor.
    ///
    /// `before` and `before_id` are the timestamp and id of the oldest message of the
    /// previous page. With `before` alone, only messages with a lower timestamp are returned.
    pub async fn get_dm_messages(
        &self,
        conversation_id: &str,
        limit: usize,
        before: Option<u64>,
        before_id: Option<&Id>,
    ) -> Result<Vec<StoredMessage>, AppError> {
        let rows = sqlx::query(
            "SELECT id, conversation_id, from_pubkey, to_pubkey, content, timestamp, media_json, read, delivered, reply_to
             FROM dm_messages
             WHERE conversation_id=?1
               AND (?2 IS NULL OR timestamp < ?2 OR (timestamp = ?2 AND ?3 IS NOT NULL AND id < ?3))
             ORDER BY timestamp DESC, id DESC LIMIT ?4",
        )
        .bind(conversation_id)
        .bind(before.map(to_db_millis))
        .bind(before_id)
        .bind(i64::try_from(limit).unwrap_or(i64::MAX))
        .fetch_all(&self.pool)
        .await?;
        let mut messages = Vec::with_capacity(rows.len());
        for row in &rows {
            messages.push(Self::row_to_stored_message(row)?);
        }
        messages.reverse();
        Ok(messages)
    }

    fn row_to_stored_message(row: &sqlx::sqlite::SqliteRow) -> Result<StoredMessage, AppError> {
        let media_json: String = row.get(6);
        let media: Vec<MediaAttachment> = serde_json::from_str(&media_json)?;
        Ok(StoredMessage {
            id: row.get(0),
            conversation_id: row.get(1),
            from_pubkey: row.get(2),
            to_pubkey: row.get(3),
            content: row.get(4),
            timestamp: row.get::<i64, _>(5) as u64,
            media,
            read: row.get::<i32, _>(7) != 0,
            delivered: row.get::<i32, _>(8) != 0,
            reply_to: row.get(9),
        })
    }

    /// Set `delivered` on message `message_id`, clear its failed state and delete its
    /// outbox entry, only if the message is in `conversation_id` and was sent by
    /// `from_pubkey`.
    /// Returns true if such a message exists.
    pub async fn mark_dm_delivered(
        &self,
        conversation_id: &str,
        from_pubkey: &Pubkey,
        message_id: &Id,
    ) -> Result<bool, AppError> {
        let mut tx = self.pool.begin().await?;
        let updated = sqlx::query(
            "UPDATE dm_messages SET delivered = 1, failed = 0
             WHERE id=?1 AND conversation_id=?2 AND from_pubkey=?3",
        )
        .bind(message_id)
        .bind(conversation_id)
        .bind(from_pubkey)
        .execute(&mut *tx)
        .await?
        .rows_affected()
            > 0;
        if updated {
            sqlx::query("DELETE FROM dm_outbox WHERE message_id=?1")
                .bind(message_id)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(updated)
    }

    /// Set `read` on message `message_id` and on every earlier message, by
    /// `(timestamp, id)`, that `from_pubkey` sent in `conversation_id`: the meaning of a
    /// `DmPayload::Read` receipt. Nothing changes unless `message_id` is a message of
    /// `from_pubkey` in `conversation_id`. Returns true if `message_id` exists there.
    pub async fn mark_dm_read_up_to(
        &self,
        conversation_id: &str,
        from_pubkey: &Pubkey,
        message_id: &Id,
    ) -> Result<bool, AppError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let reference: Option<i64> = sqlx::query_scalar(
            "SELECT timestamp FROM dm_messages
             WHERE id=?1 AND conversation_id=?2 AND from_pubkey=?3",
        )
        .bind(message_id)
        .bind(conversation_id)
        .bind(from_pubkey)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(timestamp) = reference else {
            tx.commit().await?;
            return Ok(false);
        };
        sqlx::query(
            "UPDATE dm_messages SET read = 1
             WHERE conversation_id=?1 AND from_pubkey=?2 AND read = 0
               AND (timestamp < ?3 OR (timestamp = ?3 AND id <= ?4))",
        )
        .bind(conversation_id)
        .bind(from_pubkey)
        .bind(timestamp)
        .bind(message_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(true)
    }

    /// Return `(message_id, peer_pubkey, attempts)` of up to `limit` outbox entries,
    /// oldest first: those with `next_attempt_at <= now`, and if `include_backed_off`
    /// also every entry with at least one failed attempt.
    pub async fn get_due_outbox_entries(
        &self,
        now: u64,
        include_backed_off: bool,
        limit: u32,
    ) -> Result<Vec<(Id, Pubkey, u32)>, AppError> {
        let rows = sqlx::query(
            "SELECT message_id, peer_pubkey, attempts FROM dm_outbox
             WHERE next_attempt_at <= ?1 OR (?2 AND attempts > 0)
             ORDER BY created_at ASC, message_id ASC LIMIT ?3",
        )
        .bind(to_db_millis(now))
        .bind(include_backed_off)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|r| {
                let attempts = u32::try_from(r.get::<i64, _>(2)).unwrap_or(u32::MAX);
                (r.get(0), r.get(1), attempts)
            })
            .collect())
    }

    /// Return the queued `DmPayload` JSON of a message, or `None` if it is not queued.
    pub async fn get_outbox_payload(&self, message_id: &Id) -> Result<Option<String>, AppError> {
        let payload: Option<String> =
            sqlx::query_scalar("SELECT payload_json FROM dm_outbox WHERE message_id=?1")
                .bind(message_id)
                .fetch_optional(&self.pool)
                .await?;
        Ok(payload)
    }

    /// Give up sending `message_id`: delete its outbox entry and, if it is an undelivered
    /// message sent by `from_pubkey`, mark it failed (`get_failed_dm_ids`). Returns the
    /// peer it was sent to if it was marked.
    pub async fn fail_queued_dm(
        &self,
        message_id: &Id,
        from_pubkey: &Pubkey,
    ) -> Result<Option<Pubkey>, AppError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        sqlx::query("DELETE FROM dm_outbox WHERE message_id=?1")
            .bind(message_id)
            .execute(&mut *tx)
            .await?;
        let peer: Option<Pubkey> = sqlx::query_scalar(
            "UPDATE dm_messages SET failed = 1
             WHERE id=?1 AND from_pubkey=?2 AND delivered = 0 RETURNING to_pubkey",
        )
        .bind(message_id)
        .bind(from_pubkey)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(peer)
    }

    /// Ids of the messages of `conversation_id` that are marked failed, oldest first.
    pub async fn get_failed_dm_ids(&self, conversation_id: &str) -> Result<Vec<Id>, AppError> {
        Ok(sqlx::query_scalar(
            "SELECT id FROM dm_messages WHERE conversation_id=?1 AND failed = 1
             ORDER BY timestamp, id",
        )
        .bind(conversation_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Queue an undelivered message that `from_pubkey` sent again, with `payload_json`
    /// due at once, and clear its failed state. The new entry is created at `now`, so it
    /// is kept another `OUTBOX_MAX_AGE`. Returns false, and writes nothing, unless
    /// `message_id` is such a message without an outbox entry.
    pub async fn requeue_dm(
        &self,
        message_id: &Id,
        from_pubkey: &Pubkey,
        payload_json: &str,
        now: u64,
    ) -> Result<bool, AppError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let peer: Option<Pubkey> = sqlx::query_scalar(
            "UPDATE dm_messages SET failed = 0
             WHERE id=?1 AND from_pubkey=?2 AND delivered = 0
               AND NOT EXISTS (SELECT 1 FROM dm_outbox WHERE message_id=?1)
             RETURNING to_pubkey",
        )
        .bind(message_id)
        .bind(from_pubkey)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(peer) = peer else {
            tx.commit().await?;
            return Ok(false);
        };
        sqlx::query(
            "INSERT INTO dm_outbox
                 (message_id, peer_pubkey, payload_json, created_at, attempts, next_attempt_at)
                 VALUES (?1, ?2, ?3, ?4, 0, 0)",
        )
        .bind(message_id)
        .bind(&peer)
        .bind(payload_json)
        .bind(to_db_millis(now))
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(true)
    }

    /// Record a failed delivery of `message_id`: increment its attempt counter and set its
    /// next attempt time. Every other entry for `peer_pubkey` with an earlier next attempt
    /// time is moved to `next_attempt_at`; its attempt counter is unchanged.
    pub async fn record_outbox_failure(
        &self,
        message_id: &Id,
        peer_pubkey: &Pubkey,
        next_attempt_at: u64,
    ) -> Result<(), AppError> {
        let next_attempt_at = to_db_millis(next_attempt_at);
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "UPDATE dm_outbox SET attempts = attempts + 1, next_attempt_at = ?2
             WHERE message_id=?1",
        )
        .bind(message_id)
        .bind(next_attempt_at)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE dm_outbox SET next_attempt_at = ?2
             WHERE peer_pubkey=?3 AND message_id != ?1 AND next_attempt_at < ?2",
        )
        .bind(message_id)
        .bind(next_attempt_at)
        .bind(peer_pubkey)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Clear the next attempt time of the entries for `peer_pubkey` that have at least one
    /// failed attempt and a next attempt time after `now`. Returns the number of entries
    /// changed. Entries without a failed attempt keep their time: their first delivery
    /// may still be running. Called for every envelope a peer sends, so it reads before
    /// it writes: with no such entry, the usual case, it takes no write lock.
    pub async fn make_peer_outbox_due(
        &self,
        peer_pubkey: &Pubkey,
        now: u64,
    ) -> Result<u64, AppError> {
        let backed_off: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM dm_outbox
                 WHERE peer_pubkey=?1 AND attempts > 0 AND next_attempt_at > ?2)",
        )
        .bind(peer_pubkey)
        .bind(to_db_millis(now))
        .fetch_one(&self.pool)
        .await?;
        if !backed_off {
            return Ok(0);
        }
        let result = sqlx::query(
            "UPDATE dm_outbox SET next_attempt_at = 0
             WHERE peer_pubkey=?1 AND attempts > 0 AND next_attempt_at > ?2",
        )
        .bind(peer_pubkey)
        .bind(to_db_millis(now))
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    /// Give up the outbox entries created before `created_before`: delete them and mark
    /// their messages failed, as `fail_queued_dm` does. Returns `(message_id, peer)` of
    /// each message marked.
    pub async fn expire_outbox(&self, created_before: u64) -> Result<Vec<(Id, Pubkey)>, AppError> {
        let created_before = to_db_millis(created_before);
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let failed: Vec<(Id, Pubkey)> = sqlx::query_as(
            "UPDATE dm_messages SET failed = 1
             WHERE delivered = 0
               AND id IN (SELECT message_id FROM dm_outbox WHERE created_at < ?1)
             RETURNING id, to_pubkey",
        )
        .bind(created_before)
        .fetch_all(&mut *tx)
        .await?;
        sqlx::query("DELETE FROM dm_outbox WHERE created_at < ?1")
            .bind(created_before)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(failed)
    }

    /// True if `peer_pubkey` is a stranger to `me`: `me` does not follow it, has not
    /// approved it as follower and wrote no message in their conversation.
    pub async fn is_stranger(&self, me: &Pubkey, peer_pubkey: &Pubkey) -> Result<bool, AppError> {
        let conv_id = Self::conversation_id(me, peer_pubkey);
        let stranger: bool = sqlx::query_scalar(
            "SELECT NOT EXISTS (SELECT 1 FROM social_graph s
                     WHERE s.follower = ?1 AND s.followee = ?2
                       AND s.state = 'active' AND s.followed_at IS NOT NULL)
                AND NOT EXISTS (SELECT 1 FROM follow_requests fr
                     WHERE fr.pubkey = ?2 AND fr.status = 'approved')
                AND NOT EXISTS (SELECT 1 FROM dm_messages m
                     WHERE m.conversation_id = ?3 AND m.from_pubkey = ?1)",
        )
        .bind(me)
        .bind(peer_pubkey)
        .bind(&conv_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(stranger)
    }

    /// True if a conversation with `peer_pubkey` is stored.
    pub async fn has_conversation(&self, peer_pubkey: &Pubkey) -> Result<bool, AppError> {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM dm_conversations WHERE peer_pubkey = ?1)",
        )
        .bind(peer_pubkey)
        .fetch_one(&self.pool)
        .await?;
        Ok(exists)
    }

    /// Store a message received from `peer_master_pubkey` and update its conversation:
    /// the preview and `last_message_at` follow the newest message, and `unread_count`
    /// grows by one.
    ///
    /// For a stranger (see `MAX_STRANGER_CONVERSATIONS`), at most `MAX_STRANGER_MESSAGES`
    /// messages are stored in its conversation, and a new stranger conversation beyond
    /// `MAX_STRANGER_CONVERSATIONS` evicts the stranger conversation with the oldest last
    /// message, with its messages and the cached identity of its peer if nothing else
    /// refers to it. Messages from generated identities therefore cannot fill the
    /// database.
    pub async fn receive_dm_message(
        &self,
        peer_master_pubkey: &Pubkey,
        message: &StoredMessage,
        preview: &str,
    ) -> Result<ReceivedDm, AppError> {
        self.insert_dm_message(peer_master_pubkey, message, preview, 1, true)
            .await
    }

    /// Store a message of the conversation with `peer_pubkey` that another device of the
    /// local user sent during device sync. `incoming` is true if `peer_pubkey` wrote it;
    /// `unread_count` grows by one only for an incoming message that is not read. An
    /// incoming message is subject to the stranger limits of `receive_dm_message`.
    /// Returns false, and writes nothing, if a message with the same id is stored (whose
    /// flags `merge_synced_dm_flags` updates), the limits refuse it, or the user deleted
    /// the conversation after it (`delete_conversation`).
    pub async fn import_synced_dm(
        &self,
        peer_pubkey: &Pubkey,
        message: &StoredMessage,
        incoming: bool,
    ) -> Result<bool, AppError> {
        let deleted_through: Option<i64> =
            sqlx::query_scalar("SELECT through FROM dm_deletions WHERE peer_pubkey = ?1")
                .bind(peer_pubkey)
                .fetch_optional(&self.pool)
                .await?;
        if deleted_through.is_some_and(|through| to_db_millis(message.timestamp) <= through) {
            return Ok(false);
        }
        let preview = crate::util::message_preview(&message.content);
        let unread = i64::from(incoming && !message.read);
        Ok(self
            .insert_dm_message(peer_pubkey, message, &preview, unread, incoming)
            .await?
            == ReceivedDm::Stored)
    }

    /// Take the delivered and read flags of a copy of a stored message that another device
    /// of the local user sent during device sync, where the stored message lacks them. The
    /// stored message must have the id, conversation and sender of `message`.
    ///
    /// A message that becomes delivered loses its failed state and its outbox entry, as
    /// with a delivery receipt (`mark_dm_delivered`). One that becomes read marks the
    /// earlier messages of its sender in the conversation read too, as a read receipt
    /// (`mark_dm_read_up_to`) or reading the conversation (`mark_conversation_read`) did on
    /// the other device, and the conversation's `unread_count` is counted again.
    pub async fn merge_synced_dm_flags(
        &self,
        message: &StoredMessage,
    ) -> Result<MergedDmFlags, AppError> {
        let mut merged = MergedDmFlags::default();
        if !message.delivered && !message.read {
            return Ok(merged);
        }
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let stored: Option<(bool, bool, i64)> = sqlx::query_as(
            "SELECT delivered != 0, read != 0, timestamp FROM dm_messages
             WHERE id=?1 AND conversation_id=?2 AND from_pubkey=?3",
        )
        .bind(&message.id)
        .bind(&message.conversation_id)
        .bind(&message.from_pubkey)
        .fetch_optional(&mut *tx)
        .await?;
        let Some((delivered, read, timestamp)) = stored else {
            tx.commit().await?;
            return Ok(merged);
        };
        if message.delivered && !delivered {
            sqlx::query("UPDATE dm_messages SET delivered = 1, failed = 0 WHERE id=?1")
                .bind(&message.id)
                .execute(&mut *tx)
                .await?;
            sqlx::query("DELETE FROM dm_outbox WHERE message_id=?1")
                .bind(&message.id)
                .execute(&mut *tx)
                .await?;
            merged.delivered = true;
        }
        if message.read && !read {
            sqlx::query(
                "UPDATE dm_messages SET read = 1
                 WHERE conversation_id=?1 AND from_pubkey=?2 AND read = 0
                   AND (timestamp < ?3 OR (timestamp = ?3 AND id <= ?4))",
            )
            .bind(&message.conversation_id)
            .bind(&message.from_pubkey)
            .bind(timestamp)
            .bind(&message.id)
            .execute(&mut *tx)
            .await?;
            // Only messages of the peer count as unread.
            sqlx::query(
                "UPDATE dm_conversations SET unread_count = (SELECT COUNT(*) FROM dm_messages
                     WHERE conversation_id = ?1 AND from_pubkey = ?2 AND read = 0)
                 WHERE conversation_id = ?1 AND peer_pubkey = ?2",
            )
            .bind(&message.conversation_id)
            .bind(&message.from_pubkey)
            .execute(&mut *tx)
            .await?;
            merged.read = true;
        }
        tx.commit().await?;
        Ok(merged)
    }

    /// Insert `message` and create or update its conversation with `peer_pubkey`, in one
    /// transaction, adding `unread_increment` to `unread_count`. Writes nothing if a
    /// message with the same id is stored. With `limit_strangers`, applies the limits of
    /// `receive_dm_message` to a message from `peer_pubkey` to `message.to_pubkey`.
    async fn insert_dm_message(
        &self,
        peer_pubkey: &Pubkey,
        message: &StoredMessage,
        preview: &str,
        unread_increment: i64,
        limit_strangers: bool,
    ) -> Result<ReceivedDm, AppError> {
        let conv_id = &message.conversation_id;
        let media_json = serde_json::to_string(&message.media)?;
        let timestamp = to_db_millis(message.timestamp);

        // BEGIN IMMEDIATE takes the write lock, so no other writer can insert the same
        // message id between the existence check and the insert below.
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;

        let exists: bool = sqlx::query_scalar("SELECT COUNT(*) > 0 FROM dm_messages WHERE id=?1")
            .bind(&message.id)
            .fetch_one(&mut *tx)
            .await?;
        if exists {
            tx.commit().await?;
            return Ok(ReceivedDm::Duplicate);
        }
        if limit_strangers
            && !self
                .admit_stranger_message_tx(&mut tx, peer_pubkey, message)
                .await?
        {
            tx.commit().await?;
            return Ok(ReceivedDm::Refused);
        }

        sqlx::query(
            "INSERT INTO dm_conversations
                 (conversation_id, peer_pubkey, last_message_at, last_message_preview,
                  unread_count, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?3)
                 ON CONFLICT(conversation_id) DO UPDATE SET
                    unread_count = unread_count + ?5,
                    last_message_preview = CASE WHEN ?3 >= last_message_at
                        THEN ?4 ELSE last_message_preview END,
                    last_message_at = MAX(last_message_at, ?3)",
        )
        .bind(conv_id)
        .bind(peer_pubkey)
        .bind(timestamp)
        .bind(preview)
        .bind(unread_increment)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            "INSERT INTO dm_messages
                 (id, conversation_id, from_pubkey, to_pubkey, content, timestamp,
                  media_json, read, delivered, reply_to)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        )
        .bind(&message.id)
        .bind(conv_id)
        .bind(&message.from_pubkey)
        .bind(&message.to_pubkey)
        .bind(&message.content)
        .bind(timestamp)
        .bind(&media_json)
        .bind(message.read as i32)
        .bind(message.delivered as i32)
        .bind(&message.reply_to)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(ReceivedDm::Stored)
    }

    /// The stranger limits of `receive_dm_message` for `message` from `peer_pubkey`.
    /// Returns false if the message is refused; evicts a stranger conversation if a new
    /// one would exceed `MAX_STRANGER_CONVERSATIONS`, marking the media of its messages
    /// that nothing else names for removal (`mark_unreferenced_media_for_removal`).
    async fn admit_stranger_message_tx(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        peer_pubkey: &Pubkey,
        message: &StoredMessage,
    ) -> Result<bool, AppError> {
        let me = &message.to_pubkey;
        let conv_id = &message.conversation_id;
        let (exists, stranger): (bool, bool) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT EXISTS (SELECT 1 FROM dm_conversations WHERE conversation_id = ?2),
                    NOT EXISTS (SELECT 1 FROM dm_conversations c
                        WHERE c.conversation_id = ?2 AND NOT ({STRANGER_CONVERSATION}))
                    AND NOT EXISTS (SELECT 1 FROM social_graph s
                        WHERE s.follower = ?1 AND s.followee = ?3
                          AND s.state = 'active' AND s.followed_at IS NOT NULL)
                    AND NOT EXISTS (SELECT 1 FROM follow_requests fr
                        WHERE fr.pubkey = ?3 AND fr.status = 'approved')"
        )))
        .bind(me)
        .bind(conv_id)
        .bind(peer_pubkey)
        .fetch_one(&mut **tx)
        .await?;
        if !stranger {
            return Ok(true);
        }
        if exists {
            let from_peer: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM dm_messages WHERE conversation_id = ?1 AND from_pubkey = ?2",
            )
            .bind(conv_id)
            .bind(peer_pubkey)
            .fetch_one(&mut **tx)
            .await?;
            return Ok(from_peer < MAX_STRANGER_MESSAGES);
        }
        let strangers: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT COUNT(*) FROM dm_conversations c WHERE {STRANGER_CONVERSATION}"
        )))
        .bind(me)
        .fetch_one(&mut **tx)
        .await?;
        if strangers < MAX_STRANGER_CONVERSATIONS {
            return Ok(true);
        }
        let evicted: Vec<(String, Pubkey)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT c.conversation_id, c.peer_pubkey FROM dm_conversations c
             WHERE {STRANGER_CONVERSATION}
             ORDER BY c.last_message_at ASC, c.conversation_id ASC LIMIT ?2"
        )))
        .bind(me)
        .bind(strangers - MAX_STRANGER_CONVERSATIONS + 1)
        .fetch_all(&mut **tx)
        .await?;
        let mut peers = Vec::with_capacity(evicted.len());
        let mut media = Vec::new();
        for (conversation, peer) in evicted {
            let hashes: Vec<Option<String>> = sqlx::query_scalar(
                "SELECT json_extract(media.value, '$.hash')
                 FROM dm_messages, json_each(dm_messages.media_json) AS media
                 WHERE conversation_id = ?1
                 UNION
                 SELECT json_extract(media.value, '$.poster.hash')
                 FROM dm_messages, json_each(dm_messages.media_json) AS media
                 WHERE conversation_id = ?1",
            )
            .bind(&conversation)
            .fetch_all(&mut **tx)
            .await?;
            media.extend(hashes.into_iter().flatten());
            sqlx::query("DELETE FROM dm_messages WHERE conversation_id = ?1")
                .bind(&conversation)
                .execute(&mut **tx)
                .await?;
            sqlx::query("DELETE FROM dm_conversations WHERE conversation_id = ?1")
                .bind(&conversation)
                .execute(&mut **tx)
                .await?;
            peers.push(peer);
        }
        super::peer_identities::delete_unreferenced_identities_tx(tx, &peers).await?;
        Self::mark_unreferenced_media_for_removal(tx, &media).await?;
        Ok(true)
    }

    /// Delete the conversation with `peer_pubkey`: every message stored in it, with the
    /// queued sending of own ones, and the conversation itself. The deletion is recorded
    /// up to the newest of those messages, so device sync neither stores them again nor
    /// leaves them on the user's other devices (`apply_dm_deletion`); a later message
    /// starts the conversation again. The media of the messages is released, and the
    /// cached identity of the peer if nothing else refers to it. Returns the number of
    /// messages deleted.
    pub async fn delete_conversation(
        &self,
        me: &Pubkey,
        peer_pubkey: &Pubkey,
    ) -> Result<u64, AppError> {
        let conv_id = Self::conversation_id(me, peer_pubkey);
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let newest: Option<i64> =
            sqlx::query_scalar("SELECT MAX(timestamp) FROM dm_messages WHERE conversation_id = ?1")
                .bind(&conv_id)
                .fetch_one(&mut *tx)
                .await?;
        let deleted = match newest {
            Some(through) => {
                Self::delete_conversation_through_tx(&mut tx, &conv_id, peer_pubkey, through)
                    .await?
            }
            None => {
                sqlx::query("DELETE FROM dm_conversations WHERE conversation_id = ?1")
                    .bind(&conv_id)
                    .execute(&mut *tx)
                    .await?;
                super::peer_identities::delete_unreferenced_identities_tx(
                    &mut tx,
                    std::slice::from_ref(peer_pubkey),
                )
                .await?;
                0
            }
        };
        tx.commit().await?;
        Ok(deleted)
    }

    /// Apply the deletion of a conversation that another device of the user made, unless a
    /// deletion of the same conversation up to the same time or later is recorded. Returns
    /// whether it was applied; it deleted the messages up to `deletion.through`.
    pub async fn apply_dm_deletion(
        &self,
        me: &Pubkey,
        deletion: &DmDeletion,
    ) -> Result<bool, AppError> {
        if deletion.peer == me {
            return Ok(false);
        }
        let through = to_db_millis(deletion.through);
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let recorded: Option<i64> =
            sqlx::query_scalar("SELECT through FROM dm_deletions WHERE peer_pubkey = ?1")
                .bind(&deletion.peer)
                .fetch_optional(&mut *tx)
                .await?;
        if recorded.is_some_and(|recorded| recorded >= through) {
            tx.commit().await?;
            return Ok(false);
        }
        let conv_id = Self::conversation_id(me, &deletion.peer);
        Self::delete_conversation_through_tx(&mut tx, &conv_id, &deletion.peer, through).await?;
        tx.commit().await?;
        Ok(true)
    }

    /// Every recorded deletion of a conversation, newest first, at most `limit`.
    pub async fn get_dm_deletions(&self, limit: usize) -> Result<Vec<DmDeletion>, AppError> {
        let rows: Vec<(Pubkey, i64)> = sqlx::query_as(
            "SELECT peer_pubkey, through FROM dm_deletions ORDER BY through DESC LIMIT ?1",
        )
        .bind(i64::try_from(limit).unwrap_or(i64::MAX))
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(peer, through)| DmDeletion {
                peer,
                through: u64::try_from(through).unwrap_or(0),
            })
            .collect())
    }

    /// Delete the messages of conversation `conv_id` with `peer_pubkey` up to `through`
    /// and their outbox entries, and record the deletion. The conversation row goes if no
    /// message is left, or else follows the newest message left. Releases the media of
    /// the deleted messages and, once the conversation row is gone, the cached identity
    /// of the peer if nothing else refers to it. Returns the number of messages deleted.
    async fn delete_conversation_through_tx(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        conv_id: &str,
        peer_pubkey: &Pubkey,
        through: i64,
    ) -> Result<u64, AppError> {
        let media: Vec<Option<String>> = sqlx::query_scalar(
            "SELECT json_extract(media.value, '$.hash')
             FROM dm_messages, json_each(dm_messages.media_json) AS media
             WHERE conversation_id = ?1 AND timestamp <= ?2
             UNION
             SELECT json_extract(media.value, '$.poster.hash')
             FROM dm_messages, json_each(dm_messages.media_json) AS media
             WHERE conversation_id = ?1 AND timestamp <= ?2",
        )
        .bind(conv_id)
        .bind(through)
        .fetch_all(&mut **tx)
        .await?;
        sqlx::query(
            "DELETE FROM dm_outbox WHERE message_id IN
                 (SELECT id FROM dm_messages WHERE conversation_id = ?1 AND timestamp <= ?2)",
        )
        .bind(conv_id)
        .bind(through)
        .execute(&mut **tx)
        .await?;
        let deleted =
            sqlx::query("DELETE FROM dm_messages WHERE conversation_id = ?1 AND timestamp <= ?2")
                .bind(conv_id)
                .bind(through)
                .execute(&mut **tx)
                .await?
                .rows_affected();
        sqlx::query(
            "INSERT INTO dm_deletions (peer_pubkey, through) VALUES (?1, ?2)
             ON CONFLICT(peer_pubkey) DO UPDATE SET through = MAX(through, excluded.through)",
        )
        .bind(peer_pubkey)
        .bind(through)
        .execute(&mut **tx)
        .await?;

        let newest: Option<(String, i64)> = sqlx::query_as(
            "SELECT content, timestamp FROM dm_messages WHERE conversation_id = ?1
             ORDER BY timestamp DESC, id DESC LIMIT 1",
        )
        .bind(conv_id)
        .fetch_optional(&mut **tx)
        .await?;
        match newest {
            Some((content, timestamp)) => {
                sqlx::query(
                    "UPDATE dm_conversations SET last_message_at = ?2, last_message_preview = ?3,
                         unread_count = (SELECT COUNT(*) FROM dm_messages
                             WHERE conversation_id = ?1 AND from_pubkey = ?4 AND read = 0)
                     WHERE conversation_id = ?1",
                )
                .bind(conv_id)
                .bind(timestamp)
                .bind(crate::util::message_preview(&content))
                .bind(peer_pubkey)
                .execute(&mut **tx)
                .await?;
            }
            None => {
                sqlx::query("DELETE FROM dm_conversations WHERE conversation_id = ?1")
                    .bind(conv_id)
                    .execute(&mut **tx)
                    .await?;
                super::peer_identities::delete_unreferenced_identities_tx(
                    tx,
                    std::slice::from_ref(peer_pubkey),
                )
                .await?;
            }
        }
        let media: Vec<String> = media.into_iter().flatten().collect();
        Self::mark_unreferenced_media_for_removal(tx, &media).await?;
        Ok(deleted)
    }

    /// Ids of the newest `limit` messages by `(timestamp, id)`, newest first.
    pub async fn get_newest_dm_ids(&self, limit: usize) -> Result<Vec<Id>, AppError> {
        Ok(sqlx::query_scalar(
            "SELECT id FROM dm_messages ORDER BY timestamp DESC, id DESC LIMIT ?1",
        )
        .bind(i64::try_from(limit).unwrap_or(i64::MAX))
        .fetch_all(&self.pool)
        .await?)
    }

    /// Ids of the messages whose delivered or read state another device of `me` may have
    /// advanced, newest first by `(timestamp, id)`, at most `limit`: the messages of `me`
    /// that are neither delivered, read nor failed, and in each conversation that is not a
    /// stranger's the newest message of the peer that is not read. One message per
    /// conversation is enough for the read state, as a read message marks the earlier ones
    /// of its sender read (`merge_synced_dm_flags`).
    ///
    /// Only messages sent at or after `since` count. Another device sends each of these
    /// messages in full at every sync, so a message that never settles, an own message the
    /// outbox gave up or an unread message of a conversation never opened, must leave the
    /// set at some point. Message requests of strangers are left out, as up to
    /// `MAX_STRANGER_CONVERSATIONS` of them would otherwise be sent at every sync.
    pub async fn get_unsettled_dm_ids(
        &self,
        me: &Pubkey,
        since: u64,
        limit: usize,
    ) -> Result<Vec<Id>, AppError> {
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT id FROM (
                 SELECT id, timestamp FROM dm_messages
                 WHERE from_pubkey = ?1 AND delivered = 0 AND read = 0 AND failed = 0
                   AND timestamp >= ?2
                 UNION ALL
                 SELECT id, timestamp FROM (
                     SELECT m.id, m.timestamp, ROW_NUMBER() OVER (
                         PARTITION BY m.conversation_id
                         ORDER BY m.timestamp DESC, m.id DESC) AS rank
                     FROM dm_messages m
                     JOIN dm_conversations c ON c.conversation_id = m.conversation_id
                     WHERE m.to_pubkey = ?1 AND m.read = 0 AND m.timestamp >= ?2
                       AND NOT ({STRANGER_CONVERSATION}))
                 WHERE rank = 1)
             ORDER BY timestamp DESC, id DESC LIMIT ?3"
        )))
        .bind(me)
        .bind(to_db_millis(since))
        .bind(i64::try_from(limit).unwrap_or(i64::MAX))
        .fetch_all(&self.pool)
        .await?)
    }

    /// The stored messages whose id is in `ids`, oldest first. Unknown ids are skipped.
    pub async fn get_dm_messages_by_ids(&self, ids: &[Id]) -> Result<Vec<StoredMessage>, AppError> {
        let rows = sqlx::query(
            "SELECT id, conversation_id, from_pubkey, to_pubkey, content, timestamp, media_json, read, delivered, reply_to
             FROM dm_messages WHERE id IN (SELECT value FROM json_each(?1))
             ORDER BY timestamp, id",
        )
        .bind(serde_json::to_string(ids)?)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(Self::row_to_stored_message).collect()
    }
}
