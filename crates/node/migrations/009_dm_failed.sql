-- 1 for a message the local user sent that will not be sent again: the peer rejected it,
-- or it stayed undelivered for `OUTBOX_MAX_AGE`, and its outbox entry was removed.
-- `api::retry_dm` queues it again and sets 0; so does a later delivery receipt.
ALTER TABLE dm_messages ADD COLUMN failed INTEGER NOT NULL DEFAULT 0;
