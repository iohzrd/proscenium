-- Indexes for what refers to a user, which `delete_unreferenced_identities_tx` looks up
-- for each identity it may forget, while it holds the write lock: without them each
-- lookup read every post and notification.
CREATE INDEX idx_posts_reply_to_author ON posts(reply_to_author)
    WHERE reply_to_author IS NOT NULL;
CREATE INDEX idx_posts_quote_of_author ON posts(quote_of_author)
    WHERE quote_of_author IS NOT NULL;
CREATE INDEX idx_notifications_actor ON notifications(actor);
