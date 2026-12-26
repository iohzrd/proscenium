# Discovery server

A self-hosted server binary (`server/`) that adds opt-in search, trending and a user directory. A user registers with a request signed by the master key; the server verifies the signature, the timestamp, and that the request names this server. The server then subscribes to the user's gossip topic, syncs the user's posts, and indexes them in SQLite with FTS5. It stores and serves posts only for users whose registration and profile are both Public; of a Listed user it shows the profile with the avatar. Every `interval_minutes` (30) the server syncs each Public user, at most `max_concurrent_syncs` at once; a round does not wait for the syncs of the one before, and a user whose sync is still queued or running is skipped. A round also skips a user whose gossip topic has a neighbor and whose last sync completed within `connected_interval_minutes` (60): gossip delivers their posts meanwhile, and each sync wakes their device. A user is synced at once, not in a round, after registering, when their topic gains a neighbor after having none, and when the server missed gossip events of their topic. A sync fails if it takes over 5 minutes, or if after its first 30 seconds of data the user's device has sent less than 16 KiB per second on average. After a failed sync a user is not synced again for 5 minutes, doubling per further failure up to 6 hours. A registration without an accepted signed request or completed sync for `registration_expiry_days` (30) is deactivated; a later profile update is answered 410, and the client registers again with its stored visibility. The client sends its profile to each server it is registered with at least weekly, so an active device keeps its registration. A 404 (no registration, as after an unregistration from another device of the user) records the server as not registered. When a registration stops being Public, its posts, interactions and deletions are deleted in batches of 1,000 rows after the change is stored, so other writes wait for one batch at most; a deletion cut short by a stop of the server is completed at its next start. Per user the server keeps the newest `max_posts_per_user` posts, `max_interactions_per_user` interactions and `max_tombstones_per_user` deletions of posts and of interactions each. The profile setup screen offers to add and register with `https://discovery.identia.app`; the option starts switched on for Public and Listed profiles and is unavailable for Private ones, which servers refuse.

The server is an overlay. Users who never connect to a server lose nothing. Clients verify the signatures of posts a server returns and discard posts that do not verify.

## Running

```bash
cargo build --release -p proscenium-server
./target/release/proscenium-server --config config.toml
```

A `config.toml` is required; unknown keys are errors. `[server] public_url` is mandatory and must equal the URL users add in the client (compared without a trailing slash). Flags: `--config`, `--data-dir`, `--port`.

| Section | Keys |
| --- | --- |
| `[server]` | `name`, `description`, `listen_addr` (`127.0.0.1:3000`), `data_dir`, `public_url`, `registration_open`, `contact` (the operator's address on the policy pages), `trusted_proxies` (`["127.0.0.1", "::1"]`) |
| `[limits]` | `max_registered_users` (10,000), `max_posts_per_user` (10,000), `max_interactions_per_user` (50,000), `max_tombstones_per_user` (10,000), `retention_days`, `registration_expiry_days` (30; 0 never), `max_concurrent_requests`, `max_connections` (1,024), `max_reports_per_hour` (60; 0 closes reporting), `register_requests_per_address_per_hour` (60), `registrations_per_address_per_day` (20), `reports_per_address_per_hour` (10); 0 turns a limit per address off |
| `[sync]` | `interval_minutes` (30), `connected_interval_minutes` (60; 0 syncs every user each round), `startup_sync`, `max_concurrent_syncs` |
| `[trending]` | `recompute_interval_minutes`, `window_hours` |
| `[media]` | `enabled` (true), `max_file_mb` (50), `max_user_mb` (500), `max_total_mb` (20480) |

The server speaks plain HTTP/1. Terminate TLS in a reverse proxy; the default `listen_addr` accepts connections only from the same host. A connection that does not send the header of a request within 15 seconds, also while kept alive between requests, is closed. At most `max_connections` connections are open at once; further ones wait until one closes.

Requests to `/api/v1/register` and reports are limited per client address: per IPv4 address, and per /64 network for IPv6. A request is counted for the address of the connection, or, if that address is one of `trusted_proxies`, for the address the proxy appends to `X-Forwarded-For`, as Caddy and nginx do; entries the client wrote itself are ignored. The default trusts a proxy on the same host. A proxy on another host is listed by its address; with `trusted_proxies = []` the header is never read. A request over the hourly limit, and a registration that would create or reactivate one past the daily limit of its address, are answered 429; an update of an active registration is not counted against the daily limit.

## Pages and media

The pages are HTML written by the server itself, styled like the app, without scripts. A post page shows the post with the post it replies to above it and up to 100 replies below; quoted and reposted posts are shown inside the post that names them, if the server has them.

With `[media] enabled`, the server fetches the avatars of registered users and the attachments of stored posts, with the posters of videos, from the devices registered for the user who names them, and serves them at `/media/{hash}`. It asks at most 3 of the user's devices, first the one the attachment's ticket names if that is a device of the user. The device proves a blob's size before any content is sent, and iroh-blobs verifies the content against the hash. A blob over `max_file_mb` is not fetched. A blob waits while the user's media would exceed `max_user_mb` or all media `max_total_mb`, counting the blobs being fetched, and is tried again hourly. A blob whose devices do not answer is tried again after 5 minutes, doubling up to 6 hours.

The content type is read from the first bytes of the file, never from the post. Only JPEG, PNG, GIF, WebP and AVIF pictures, MP4 and WebM videos and MP3, AAC, Ogg, FLAC, WAV and M4A sounds are kept; any other attachment is discarded after the fetch and shown on the page by name and size only. Media responses carry `Content-Security-Policy: default-src 'none'; sandbox` and `X-Content-Type-Options: nosniff`.

A file is served only while a stored post or the profile of an active registration names it, so a deleted post, an unregistration, `remove-post` and `ban` take its media off the pages at once. The files are in `<data_dir>/media`; those nothing names any more are deleted by the running server when its next round of fetches starts (rounds are 20 seconds apart), and by `remove-post` and `ban` before they return. With `enabled = false` nothing is fetched or served and the pages show attachments by name and size.

## Policies, reports and removal

The server shows the documents of `docs/` as pages: `/terms`, `/privacy`, `/child-safety` and `/data-deletion`, with `server.contact` in place of `[CONTACT EMAIL]`. The app shows the terms and the privacy policy with the developer's address there (`CONTACT` in `client/src/legal.rs`). The documents are written for discovery.identia.app; an operator of another server replaces them with their own before building.

Anyone can report a user or a post at `/report`, which every post and profile page links to, or with `POST /api/v1/reports`, which Report in the Android app uses. A report is the user's public key, the post's id and a reason: it is not signed, names no reporter and carries no text. The server stores at most `reports_per_address_per_hour` reports within an hour from one client address, and `max_reports_per_hour` from everyone together; reports about the safety of children are not held to nor counted against `max_reports_per_hour` but to a limit of their own, ten times as many (unless it is 0, which closes reporting). A report of the same user or post for the same reason as an open report is answered as received and not stored again, and so is a report of a user without an active registration who was not removed. The post named need not be stored: the server keeps only public users' posts, and not all of them, and the operator acts on a report by removing the post or its author. Resolved reports are deleted 90 days after they were resolved. The operator reads and acts on reports with commands of the same binary, which work on the database of the data directory and exit, also while the server runs. Run them as the user the service runs as (`proscenium` on a host set up by `provision-server.sh`), so that every file they create stays writable by the server:

```bash
cd /opt/proscenium
sudo -u proscenium ./proscenium-server --config config.toml reports       # open reports; --all includes resolved ones
sudo -u proscenium ./proscenium-server --config config.toml resolve 3 4   # mark reports as resolved
sudo -u proscenium ./proscenium-server --config config.toml remove-post <author> <id>
sudo -u proscenium ./proscenium-server --config config.toml ban <pubkey> --reason "..."
sudo -u proscenium ./proscenium-server --config config.toml unban <pubkey>
sudo -u proscenium ./proscenium-server --config config.toml banned        # the removed users
```

`remove-post` deletes one post if it is stored and refuses it from then on, also if its author is not registered at the time, stops being public or registers again. `ban` deletes the user's registration, posts and interactions and refuses a new registration with status 403; a running server stops following the user at its next periodic sync. Neither reaches the devices of other users or other servers.

## Provisioning

```bash
PROVISION_HOST=root@host PUBLIC_HOSTNAME=discovery.example.org scripts/provision-server.sh
```

Prepares a fresh Debian or Ubuntu host once: installs Caddy from its package repository as the TLS reverse proxy (it obtains the certificate when the name resolves to the host), opens 80, 443 and UDP in ufw if ufw is active, creates the `proscenium` user, `/opt/proscenium` with a config whose `public_url` is `https://$PUBLIC_HOSTNAME` and whose server listens on `127.0.0.1:3000`, and the systemd unit, then installs and starts the server and checks that it answers. Run again, it keeps an existing config, binary and database, but upgrades all packages, writes the unit file and the Caddyfile again (replacing any other site in it) and restarts the service. Optional: `PROVISION_SSH_KEY`, `SERVER_NAME`, `SERVER_DESCRIPTION`, `SERVER_CONTACT`, `DEPLOY_DIR`, `DEPLOY_SERVICE`, `SERVER_PORT`.

## Deploying

```bash
DEPLOY_HOST=user@host DEPLOY_HEALTH_URL=https://example.org/api/v1/info scripts/deploy-server.sh
```

Builds the binary, uploads it to a temporary directory on the host, verifies its checksum, stops the systemd service, copies the database files, replaces the binary and starts the service. The health check passes once `/api/v1/info` reports the version the binary was built with. If the service does not start or the health check fails, the previous binary and the copied database are restored. Optional: `DEPLOY_SSH_KEY`, `DEPLOY_DIR`, `DEPLOY_DATA_DIR` (default `$DEPLOY_DIR/data`), `DEPLOY_SERVICE`.

## API

- `GET /api/v1/info` -- Server info
- `POST /api/v1/register` -- Register (signed)
- `PUT /api/v1/register` -- Replace the stored profile (signed profile inside a signed request)
- `DELETE /api/v1/register` -- Unregister (signed)
- `GET /api/v1/feed` -- Aggregated post feed, newest first (`limit`, `authors`; the next page with `before` and `before_id`, the timestamp and id of the last post of the page before, or `before` alone for the posts older than that timestamp)
- `GET /api/v1/trending` -- Trending hashtags
- `GET /api/v1/users` -- User directory
- `GET /api/v1/users/search?q=` -- Search users
- `GET /api/v1/users/{pubkey}` -- One user
- `GET /api/v1/users/{pubkey}/posts` -- Posts of one user, newest first (`limit`, `before`, `before_id` as for the feed)
- `GET /api/v1/users/{pubkey}/devices` -- Transport NodeIds of a registered user (404 without an active registration)
- `GET /api/v1/posts/search?q=` -- Full-text post search
- `GET /api/v1/posts/{author}/{id}/interactions` -- Interactions of one post
- `POST /api/v1/reports` -- Report a user or a post to the operator (`target`, optional `post`, `reason`; 429 at the hourly limit)
- `GET /media/{hash}` -- A fetched picture, video or sound (byte ranges supported; 404 unless a stored post or an active profile names it)
- HTML pages: `/`, `/users`, `/user/{pubkey}`, `/post/{author}/{id}`, `/trending`, `/report`, `/terms`, `/privacy`, `/child-safety`, `/data-deletion`. The post and user pages carry Open Graph tags, so a shared link shows the author, the text and the post's first picture or the avatar, and an "Open in app" link (`proscenium://post/...`, `proscenium://profile/...?transport=<the user's first device>`).

Signed requests are rejected if the timestamp is more than 5 minutes from the server clock or not greater than the last accepted timestamp of that user.

## Registration Visibility

- **Public** -- Profile, posts and their media are stored and served. At `max_posts_per_user` the newest posts are kept: the server requests only posts at or after its oldest kept post and its retention floor. Signed deletions of posts and interactions are kept, so a replayed original is not stored again.
- **Listed** -- Profile is in the directory, with the avatar; posts are not stored.
- **Private** -- Rejected. A Private profile received later removes the registration.
