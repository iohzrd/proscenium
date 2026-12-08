-- When each blob was downloaded (Unix ms). The media cleanup removes a downloaded blob
-- once this is older than the retention, unless the blob is kept for another reason.
CREATE TABLE media_downloads (
    hash TEXT PRIMARY KEY,
    downloaded_at INTEGER NOT NULL
);
CREATE INDEX idx_media_downloads_at ON media_downloads(downloaded_at);
