# Proscenium

**Alpha software. Expect breaking changes, data loss, and rough edges. Nothing is stable yet.**

**Privacy notice:** Proscenium connects peers directly over QUIC. It is NOT an anonymity network. Peers you communicate with can see your IP address.

**Protocol version 3:** Wire formats, signature formats and post ids changed after 0.2.52. A version 3 node does not connect to older nodes, and content signed by older versions does not verify. Discovery servers delete their version 2 posts, interactions and registrations on upgrade; users register again.

**Posts version 4:** An attachment may carry a video's poster, so posts, their ids, the peer and DM protocols and the feed topics moved to version 4 (DMs to 5) after 0.3.0. Such a node does not exchange posts or messages with older nodes, and posts signed before do not verify. Discovery servers delete their posts, interactions and tombstones on upgrade; registrations stay.

A decentralized peer-to-peer social network built with [Iroh](https://iroh.computer/) and [GPUI](https://www.gpui.rs).

Successor to [follow](https://github.com/iohzrd/follow) and [identia](https://github.com/iohzrd/identia), rebuilt on iroh's QUIC transport with end-to-end encrypted messaging.

Every user runs their own node. Posts, profiles, and follows are stored locally. Peers exchange data directly -- no central server, no accounts, no passwords. Optional discovery servers provide search, trending, and user directories without compromising the P2P foundation.

## Iroh

[Iroh](https://iroh.computer/) is a networking library that gives every node a persistent identity (an Ed25519 keypair) and connects peers directly over QUIC, punching through NATs with the help of relay servers. Peers discover each other via DNS, mDNS on local networks, and the Mainline DHT. Iroh provides two higher-level primitives on top of raw QUIC connections: **iroh-gossip** for real-time pub/sub broadcast, and **iroh-blobs** for content-addressed data transfer. Proscenium uses all of these -- gossip for live feed updates, blobs for media, and direct QUIC connections for DMs, calls, and stage audio.

## How It Works

### Identity and Key Architecture

Each user has one master key, and each device its own transport key:

- **Master key** (Ed25519) -- The identity. The master public key is what others follow. The master key signs all of the user's content: posts, interactions, profiles, deletions, device lists, follow requests, server registrations and Stage messages. Stored in `master_key.key` (mode 0600) on every device of the user. A 24-word BIP39 recovery phrase encodes it.
- **Transport key** (Ed25519) -- Generated at random on each device and stored in `transport_key.key` (mode 0600). It is the iroh NodeId of that device. Never signs content. Recovery from the phrase and linking generate a new one.

Content is verified against the public key in its `author` field, so it verifies without other cached data. There is no key rotation: a leaked master key can only be replaced by a new identity.

A user's devices, and the NodeIds of removed devices, are listed in a `LinkedDevicesAnnouncement` signed by the master key. The signature proves only that the master named those NodeIds, not that the devices agreed, so a NodeId is mapped to a master (for blocking, push, sync authorization and calls) only when that NodeId itself delivered a list of that master that lists it, over a connection QUIC authenticates. Lists from gossip or a link bundle are used to dial a user's devices, never to identify an incoming connection. A list's version is its creation time, raised above the highest version of the user's own lists that the device has seen. A version more than 5 minutes after the receiver's clock is ahead of it: such a list still authenticates its device and is cached when no current list is, but never replaces a current list, and any current list replaces it. Otherwise the higher version wins, and between equal versions the greater signature, so two devices that sign different lists with the same version leave every cache with the same list whatever the arrival order.

Every signed byte string is the postcard encoding of a tuple that starts with a type tag (`proscenium/<type>/3`, and `/4` for posts and post ids), so a signature made for one message type does not verify as another. Public keys, ids, signatures and hashes are typed values (`crates/protocol/src/ids.rs`): raw bytes in postcard, lowercase hex in JSON and SQLite, and hex that is not lowercase or not the right length is refused. Post ids are the first 16 bytes of a SHA-256 hash over the post's other fields, including the author. Profiles carry a signed `updated_at`; a profile replaces the stored one only if its `(updated_at, signature)` is greater, so an older profile never replaces a newer one and two profiles with the same `updated_at` leave the same stored profile in any arrival order. Tests in `crates/node/src/ingest.rs` and `server/src/storage/tests.rs` apply posts, deletions, likes, profiles and device lists in every order, with duplicates, and require one stored state.

### Protocols

The ALPNs are `proscenium/peer/4`, `proscenium/dm/5`, `proscenium/call/3` and `proscenium/stage/3`. Peers encode every message, frame and gossip payload with postcard (`crates/protocol/src/wire.rs`): fields and enum variants by position, so their order is part of the protocol. The discovery server's HTTP API is JSON.

- **Gossip** -- Real-time pub/sub (iroh-gossip, 64 KiB frames). Each user has a topic derived from the master public key. Followers receive posts, deletions, profile updates, device lists and Stage announcements. A message is stored only if the topic owner is its author and signed it.
- **Sync** -- Historical pull over the peer ALPN. A node serves its own posts to the user's other devices and to requesters its visibility allows (Public: anyone; Listed: approved followers; Private: mutuals). The requester sends its signed device list, counts and a digest of the post ids it holds, and the earliest timestamp it stores (`since`); the responder considers only content at or after `since`. At most 64 connections and 4 syncs are served at once, at most 8 connections and 1 sync of any one remote NodeId, each sync for at most 5 minutes; the DM ALPN takes 64 connections, 8 of one NodeId. Blobs are served to anyone who asks by hash, over at most 32 connections at once and 8 of one NodeId (a node of this app downloads at most 8 blobs at once). A profile view of a user the local user does not follow is recorded before its sync and trimmed after it, also after a failed sync, and at the next start. A blocked user is refused at any visibility, and blocking withdraws its approval as follower. A requester that the visibility does not allow has its connection closed with a code that says so (a blocked one is not told). The node of a follower that receives this code asks to follow again by itself, at most once an hour per user and not within an hour of a follow request the user sent that is still pending, and syncs again at once if the request is approved; otherwise it stores the answer (pending, denied, approved yet not followed back by a Private user, or no answer) as the reason that the user's posts do not arrive, which the profile page shows, also after a restart (`access.rs`). Syncing the profile of a user the local user does not follow keeps that user's newest 2,000 posts and interactions, for at most 50 such users and 7 days; once that limit is reached, a sync of the user sets `since` to the oldest post or interaction kept, so viewing the profile again does not download the trimmed content again (a mention in it does not notify again). A requester holding more than 50,000 posts of an author, more than its id list can name, sets `since` to the oldest one it lists, so older posts are not sent again; a device syncing the user's own content from another device asks for all of it. Content of an author that is neither followed, recorded as viewed nor blocked is deleted when a sync or push of that author ends, so one that ran while the user unfollowed leaves nothing behind, and at every start. The responder answers up-to-date, sends newer posts, or asks for the id list and sends the missing posts. Signed deletion records (tombstones) are part of the exchange, so deletions reach followers that were offline, and a deleted post is not stored again. The responder sends the newest 10,000 when the two counts differ, counted up to 10,000 on both sides, so an author with more does not mismatch for good; the requester skips those it holds before it checks their signatures. A deletion is a request that the receiving node carries out: a user can choose to keep the posts of others that this device holds when their authors delete them (off by default; undone reposts and the user's own posts are never kept). The node stores the deletion all the same and passes it on, shows the kept post as deleted by its author, and leaves it out of every count, id digest and response of a sync, as a requester and as a mirror, so it does not pass the post on and stays up to date with the author. Turning the setting off deletes the posts kept so far. The responder's signed device list travels with every sync and push, so a follower learns device list changes it missed.
- **Mirrors** -- When none of an author's devices answers a sync of a followed author whose stored profile is Public, the requester asks up to 3 of its neighbors on the author's gossip topic (other followers that are online; stored discovery servers are skipped), each for at most 60 s, and sends them no device list. Such a node serves the author's stored posts, post deletions and signed profile only if its own profile is Public and it shares its follow list (serving reveals that it follows the author), it follows the author and has not muted or blocked the author, it holds the author's profile as Public and a device of the author sent that Public profile in a sync within the last 7 days, and the requester is not mapped to a user it blocked. The author signs all of it, so the requester verifies it as it verifies the author's own response. A mirror sends no interactions (interaction deletions are not signed records it could relay; the requester discards any it receives), no device list and no stage announcement. The requester applies a mirror's signed post deletions and deletes nothing else because of its response. Every push carries the author's current profile, stored before the pushed posts, so a follower that holds non-Public posts also holds the non-Public profile. A follower from the author's Public period that missed a switch to Listed or Private receives neither push nor sync from the author, and stops serving it within 7 days.
- **Push** -- Listed and Private users deliver new content directly to their followers. A node accepts a push only from a user it follows, and a Private node only from a mutual. A refused push is closed with a code that says so, and the sender then pushes nothing to that user for 6 hours; should they follow again, they get the content by sync meanwhile. A user none of whose devices answers a push gets no pushes for 5 minutes, doubling with each further unanswered push up to an hour, until a push is acknowledged or one of their devices connects; they get the content by sync meanwhile, and offline followers do not slow every push. Such a pause is recorded only when another recipient of the same push answered: if none did, this device may be the one offline. A stage starting or ending is pushed to unanswered users all the same, as it is live; a refusal still holds.
- **Blobs** -- Content-addressed media (iroh-blobs). The size of a remote blob is proven by the provider before download; blobs over 50 MiB are rejected. Media and avatars load without a click only if the declared size and the proven size are at most 10 MiB. A setting in Preferences limits the pictures and posters that load without a click to those of the users the user follows, or to none; the user's own, avatars and blobs the device already holds load in any case, and a picture held back has a Load button. Such automatic loads and the loads the user requests have separate limits of 4 transfers each, and a load connects to the provider only once it holds a transfer slot. An automatic load ends after 2 minutes, a requested one after 10, and either ends when no data arrives within 30 s. The client adds a picked, dropped or pasted file to the blob store from a file on disk (a pasted image is written to a temporary file first), and "Save as" writes the blob's bytes to the file the user chose. An attached video gets a poster: the client decodes the frame a second in (halfway through a shorter video), fits it to 960 by 720 and adds it as a JPEG blob of at most 256 KiB, whose ticket, size and dimensions the attachment carries and the post signs. Posters load without a click, whatever the video's size; a video is sent without one if none can be made, and Android sends none yet.
- **Media retention** -- A downloaded blob is kept forever, unless the user chooses a retention of 7 days or more. A cleanup then removes it once it is older, once a day and whenever the user asks; shown again, it is downloaded again. The media of the user's own posts, of bookmarked posts and of the direct messages the user sent, with their videos' posters, and the user's avatar are kept. A blob the user adds from a file is recorded as downloaded when it is added, so it is kept like a download until something of the user's names it; earlier versions tagged such blobs forever, and the node deletes those tags at start, marking the blobs that nothing names any more. The node records when each download starts, before it starts, and dates a blob it finds without a record at the cleanup that finds it. Which blobs the stored posts, messages and profiles name is read from an index that database triggers keep (`media_refs`), not from every stored row. iroh-blobs deletes blobs only through its garbage collection, which asks the node every 5 seconds whether to sweep and which blobs to keep; the node answers no unless a cleanup is due or asked for, or a blob is marked for removal. Wherever the node deletes stored posts (an unfollow, the expiry or trimming of a profile that was only viewed, a block when the user asks for it, a deletion by the post's author, the user's own included, and the removal of a kept deleted post) or a conversation (deleted by the user or another of their devices, or the stranger conversation a new one replaces), or a profile replaces its avatar, the media that no other stored post, direct message or profile names is marked, as are the attachments the user removes from a post or message or does not send; a cleanup that runs for the marks removes them whatever the retention, unless they are kept for one of the reasons above, and then forgets only the marks it read before it planned: one made while it ran stays for the next. Deleting the content of a user, on an unfollow, the expiry of a viewed profile or a block, deletes their interactions too; for a blocked user it also marks their avatar, as a blocked user's avatar counts as named by nothing. Deleting a user's posts also deletes the signed deletions of their posts, which then keep nothing out (a later sync brings them again with the posts), and deleting their interactions deletes those of their interactions. The profile, device list and NodeId mappings of a user are deleted once nothing stored refers to them: no follow either way (one that ended counts too, so the profile of a user just unfollowed still syncs and says why it is refused), conversation, follow request, mute or block, notification, post or interaction of theirs, or post replying to or quoting theirs.
- **DM** -- End-to-end encrypted direct messages. See "Direct Messaging".
- **Call** -- 1:1 voice calls. Opus at 48 kHz mono in 20 ms frames over a QUIC bi-stream. Signaling travels as DMs. The audio connection is accepted only after the local user accepted the call, and both sides prove knowledge of the call id before audio starts.
- **Stage** -- Live audio rooms. See "Stage (Live Audio Rooms)".

When a user follows a NodeId, the node asks that NodeId for its identity, verifies the response as described above, and caches it. The caller can pass the expected master public key; a mismatch is an error.

All data is persisted in a local SQLite database, in WAL mode with `synchronous=NORMAL`: a commit does not wait for the disk, and a power loss can undo the last commits but not corrupt the database. The app works offline and syncs when peers are available.

## Features

- Create and delete posts (text + media attachments); deleting asks the devices that hold a post to delete it, and a setting lets a device keep the posts others delete, marked as deleted
- Likes, reposts, and replies with real-time interaction counts
- Follow/unfollow users by Node ID, with the expected identity checked
- Follow requests for Listed and Private profiles. The follow is stored when the request is sent and removed if the request is denied, so content arrives once the request is approved. A Private user approves requests from users they follow, then sends a follow request back; a request from a user they do not follow is stored as pending and shown, and following that user later approves it, so a Private user and anyone who follows them become mutuals in either order. The follow and the request can be on different devices of the user: after a device sync merges either, the pending requests of followed users are approved. The approval is made only once the user's own follow request was not denied. A node returns a Listed or Private profile only to approved followers (Private: mutuals) and the user's other devices. At most 500 pending requests are kept; a new request replaces the oldest. Followers are also learned from the user's own gossip topic, which anyone can join while the profile is Public: a neighbor's identity is queried (at most 16 at once, each neighbor once until its query ends) and recorded as a follower. A neighbor whose NodeId is mapped to a recorded follower marks that follower online at once, and its identity is queried again only every 6 hours. A follower is online while one of its devices is a neighbor on the topic; approving a request does not make one online, and every follower is offline when the topic is opened or closed. If the node misses neighbor events of the topic, it subscribes again, which reports the current neighbors. At 10,000 follower rows a new one takes the place of the offline follower seen longest ago whom the user neither approved nor follows, whose cached identity is deleted if nothing else refers to it, or is not recorded. A follower whose approval was withdrawn, for example by a block that was later removed, does not need to follow again: its node sends a new request the next time its sync is refused (see Sync).
- View user profiles with their post history and media filters
- Profile page with your own post history
- Thread view with inline reply composer
- Drafts: the text of an unsent post, reply or quote is kept on the device (table `drafts`, not synced) and is there again when the composer opens, also after a restart. Posting or Cancel removes it; the drafts of replies and quotes not touched for 30 days are deleted at start
- End-to-end encrypted direct messages with typing indicators and read receipts; a conversation can be deleted from all of the user's devices
- DM media attachments (images, videos, files)
- Offline message queuing with automatic retry
- Notifications feed (replies, likes, reposts, new followers)
- Bookmark state on posts (private, copied between the user's devices; there is no list view yet)
- Links to posts and profiles: Copy link gives the address of the page on a discovery server that shows it, which opens in any browser and offers "Open in app", or else a `proscenium://` link. With more than one server, the user can choose on the Servers page which one the links name first
- Report on the posts and profiles of others, in the Android and iOS builds (the desktop builds leave it to the server's web form): a reason is sent, with the user's key and the post's id, to the discovery server chosen for links, else the first added, else `https://discovery.identia.app`; the dialog then offers to block the user. Not offered while the own profile is Private and no server is added
- First-run onboarding flow
- Prepared for translation: the client's texts go through one lookup with the English text as the key (`client/src/translate.rs`), and `client/locales/en.json` lists them all. No translation is included yet
- Inline reply context showing parent post preview
- Image lightbox for fullscreen viewing
- File downloads for non-media attachments
- Media downloads: at most 4 automatic and 4 requested transfers at once
- A setting for whether pictures load by themselves: always, from followed users only, or never
- Linux: one running app per user; a second launch hands its arguments, such as a `proscenium://` link, to the running app
- Infinite scroll with cursor-based pagination
- Real-time feed updates via gossip
- Unread message badge in navigation
- Automatic sync request every 10 minutes while the window is active, and when it becomes active a minute or more after the last request
- Connection status indicator (relay + peer count)
- Confirmation dialogs for destructive actions
- Dark theme UI
- 1:1 voice calls with Opus audio over QUIC
- Stage live audio rooms (host, speakers, listeners) with SFU forwarding
- Stage hand-raising, host muting, and chat
- Live stages sidebar showing active rooms from followed users
- Echo cancellation (AEC) for stage audio
- Stage relays: speakers and co-hosts pass the stage audio on to listeners the host has no room for, so a stage holds up to 1,000 participants
- Stream authentication with hash-chain + Ed25519 checkpoint signatures
- mDNS and Mainline DHT peer discovery
- Discovery server integration (find users, search posts, trending hashtags)
- Search over the posts stored on the device, without a server: the posts whose text contains every word typed, in any letter case, of all stored authors or only the user's own, newest first. The posts of muted and blocked users are left out. The node reads the `posts` table for it (ASCII words narrowed in SQL with `LIKE`, every word then compared in lower case); there is no search index
- Server management in settings (add/remove servers, register with visibility levels)

**Backend state model:** Services (`GossipService`, `DmHandler`, `CallHandler`, `StageHandler`, `PeerHandler`) are cloneable handles. The network stack (endpoint, router, services) can be stopped and rebuilt in place when the identity changes (recovery, device linking). One cancellation token stops the background loops; the router is shut down on exit so peers receive a QUIC close.

## Prerequisites

- [Rust](https://www.rust-lang.org/tools/install) (latest stable)
- On Linux, the GStreamer 1.x libraries, which play video and audio attachments: gst-plugins-base, -good for VP8/WebM, and -bad or -libav for other formats. On macOS and Windows, [alhazen-core](https://github.com/alhazen-rs/alhazen-core) plays them with the system's decoders and pure-Rust ones, with nothing to install; building it needs `nasm` on x86-64 (`brew install nasm`, `choco install nasm`).

## Running

```bash
cargo run
```

The client (`client/`, crate `proscenium`) is the workspace's default member. [client/README.md](client/README.md) describes how it is built, its data directory, a demo peer that fills an empty identity, and its checks.

## Building

```bash
cargo build --release
```

Writes the client to `target/release/proscenium`.

Packages, which the release workflow builds (`.github/workflows/release.yml`):

```bash
client/packaging/linux/appimage.sh   # target/packaging/Proscenium-<version>-x86_64.AppImage
client/packaging/macos/bundle.sh     # on macOS: target/packaging/Proscenium-<version>-macos.dmg
iscc /DVersion=<version> client\packaging\windows\proscenium.iss
                                     # on Windows, after cargo build --release:
                                     # target\packaging\Proscenium-<version>-windows-x86_64-setup.exe
```

The AppImage bundles the client, its desktop entry and icon, and xkbcommon; it uses the system's GStreamer, GLib, ALSA and graphics libraries. The macOS app is a universal binary (Apple silicon and Intel), signed ad hoc. The Windows installer (Inno Setup 6) installs for the current user without administrator rights, adds a Start menu entry and makes the client the handler of `proscenium://` links. The icon is `client/assets/icon.svg`, from which `icon.png`, `icon.ico` and the Android launcher icons are rendered.

## Releases

Pushing a tag `v<version>`, where `<version>` is the client's, runs CI and builds the AppImage, the macOS disk image, a Windows installer and zip, and a signed Android APK (arm64-v8a and x86_64), and attaches them to a draft release of the tag once CI and the builds have passed. A tag that is not the client's version fails the run. Run by hand from the Actions tab, the workflow builds the same files as the run's artifacts, without a release.

The APK is signed with a keystore from the repository's secrets; without them the release has no APK: `ANDROID_KEYSTORE_BASE64` (the keystore file, base64-encoded), `ANDROID_KEYSTORE_PASSWORD`, `ANDROID_KEY_ALIAS` and `ANDROID_KEY_PASSWORD`. Keep the keystore: Android installs an update only if it is signed with the same key. The Tauri app's release builds were signed with an upload key, `proscenium-upload.jks` (alias `upload`); the secrets name that keystore, so that the client updates them. The macOS and Windows builds are not signed or notarized.

## Versions

- The client's version is `version` in `client/Cargo.toml`. The Android build reads it: `versionName` is the version and `versionCode` is `major * 1000000 + minor * 1000 + patch`, as for the Tauri app's builds, so a new version installs over them. The Tauri app's releases went up to 0.2.52; the client continues from 0.3.0.
- The discovery server reports the date (UTC) and short hash of the commit it was built from, for example `2026.12.06+abc1234` (`.modified` when `server/`, `crates/protocol/`, `Cargo.toml` or `Cargo.lock` differed from that commit), at `/api/v1/info`. `scripts/server-version.sh` prints it, and `deploy-server.sh` and `provision-server.sh` build with it. A build without it reports `dev`.
- The library crates and the server take their version from `[workspace.package]` in `Cargo.toml`, which stays `0.0.0`: nothing reads it, and a version that never changes leaves the lockfile and build caches unchanged between commits.

## Android

### Prerequisites

1. Install [Android Studio](https://developer.android.com/studio)
2. Install the Android SDK (API level 36) and NDK via Android Studio's SDK Manager
3. Install the Android Rust targets (`armv7-linux-androideabi` too, for `armeabi-v7a`):
   ```bash
   rustup target add aarch64-linux-android x86_64-linux-android
   ```
4. Set environment variables (add to your shell profile):
   ```bash
   export ANDROID_HOME="$HOME/Android/Sdk"
   # The Gradle wrapper (client/android/gradlew, Gradle 9.9.4) runs on JDK 17 to 27;
   # Android Studio bundles one.
   export JAVA_HOME=/opt/android-studio/jbr
   ```
   The build uses the newest NDK under `$ANDROID_HOME/ndk` unless `ANDROID_NDK_HOME` names one.

### Building

```bash
client/android/build.sh                     # debug APK for arm64-v8a and x86_64
client/android/build.sh release arm64-v8a   # release APK for arm64-v8a
adb install client/android/app/build/outputs/apk/debug/app-debug.apk
```

A release APK is signed when `PROSCENIUM_KEYSTORE` names a keystore, with `PROSCENIUM_KEYSTORE_PASSWORD`, `PROSCENIUM_KEY_ALIAS` and `PROSCENIUM_KEY_PASSWORD`; without them it is unsigned (`app-release-unsigned.apk`).

To view logs:

```bash
adb logcat -s proscenium
```

### Notes

- Network change detection does not work natively on Android with iroh -- the app polls `endpoint.network_change()` every 30 seconds to keep connectivity alive
- QR code scanning reads camera frames (Camera2); the CAMERA permission is asked on the first scan, and without a camera a link code can still be pasted
- Deep links use the `proscenium://` scheme: `profile/<pubkey>` and `post/<author>/<id>`
- App data, which holds the master and transport keys, is excluded from cloud backup and device-to-device transfer (`android:allowBackup="false"` and `res/xml/data_extraction_rules.xml`)
- The application ID is `com.proscenium.app`

## Terms of Use and Privacy Policy

[docs/terms-of-use.md](docs/terms-of-use.md) and [docs/privacy-policy.md](docs/privacy-policy.md) are bundled into the app and shown from Preferences. The app shows them over every screen until they are accepted; the acceptance is stored with the terms' "Last updated" date, so a new date asks again, and "Delete all data" removes it. The app renders a Markdown subset (`#` and `##` headings, paragraphs, `- ` lists, no inline formatting); keep both files to that subset.

## Discovery Server

A self-hosted server binary (`server/`) that adds opt-in search, trending and a user directory. A user registers with a request signed by the master key; the server verifies the signature, the timestamp, and that the request names this server. The server then subscribes to the user's gossip topic, syncs the user's posts, and indexes them in SQLite with FTS5. It stores and serves posts only for users whose registration and profile are both Public; of a Listed user it shows the profile with the avatar. Every `interval_minutes` (30) the server syncs each Public user, at most `max_concurrent_syncs` at once; a round does not wait for the syncs of the one before, and a user whose sync is still queued or running is skipped. A round also skips a user whose gossip topic has a neighbor and whose last sync completed within `connected_interval_minutes` (60): gossip delivers their posts meanwhile, and each sync wakes their device. A user is synced at once, not in a round, after registering, when their topic gains a neighbor after having none, and when the server missed gossip events of their topic. A sync fails if it takes over 5 minutes, or if after its first 30 seconds of data the user's device has sent less than 16 KiB per second on average. After a failed sync a user is not synced again for 5 minutes, doubling per further failure up to 6 hours. A registration without an accepted signed request or completed sync for `registration_expiry_days` (30) is deactivated; a later profile update is answered 410, and the client registers again with its stored visibility. The client sends its profile to each server it is registered with at least weekly, so an active device keeps its registration. A 404 (no registration, as after an unregistration from another device of the user) records the server as not registered. When a registration stops being Public, its posts, interactions and deletions are deleted in batches of 1,000 rows after the change is stored, so other writes wait for one batch at most; a deletion cut short by a stop of the server is completed at its next start. Per user the server keeps the newest `max_posts_per_user` posts, `max_interactions_per_user` interactions and `max_tombstones_per_user` deletions of posts and of interactions each. The profile setup screen offers to add and register with `https://discovery.identia.app`; the option starts switched on for Public and Listed profiles and is unavailable for Private ones, which servers refuse.

The server is an overlay. Users who never connect to a server lose nothing. Clients verify the signatures of posts a server returns and discard posts that do not verify.

### Running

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

### Pages and media

The pages are HTML written by the server itself, styled like the app, without scripts. A post page shows the post with the post it replies to above it and up to 100 replies below; quoted and reposted posts are shown inside the post that names them, if the server has them.

With `[media] enabled`, the server fetches the avatars of registered users and the attachments of stored posts, with the posters of videos, from the devices registered for the user who names them, and serves them at `/media/{hash}`. It asks at most 3 of the user's devices, first the one the attachment's ticket names if that is a device of the user. The device proves a blob's size before any content is sent, and iroh-blobs verifies the content against the hash. A blob over `max_file_mb` is not fetched. A blob waits while the user's media would exceed `max_user_mb` or all media `max_total_mb`, counting the blobs being fetched, and is tried again hourly. A blob whose devices do not answer is tried again after 5 minutes, doubling up to 6 hours.

The content type is read from the first bytes of the file, never from the post. Only JPEG, PNG, GIF, WebP and AVIF pictures, MP4 and WebM videos and MP3, AAC, Ogg, FLAC, WAV and M4A sounds are kept; any other attachment is discarded after the fetch and shown on the page by name and size only. Media responses carry `Content-Security-Policy: default-src 'none'; sandbox` and `X-Content-Type-Options: nosniff`.

A file is served only while a stored post or the profile of an active registration names it, so a deleted post, an unregistration, `remove-post` and `ban` take its media off the pages at once. The files are in `<data_dir>/media`; those nothing names any more are deleted by the running server when its next round of fetches starts (rounds are 20 seconds apart), and by `remove-post` and `ban` before they return. With `enabled = false` nothing is fetched or served and the pages show attachments by name and size.

### Policies, reports and removal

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

### Provisioning

```bash
PROVISION_HOST=root@host PUBLIC_HOSTNAME=discovery.example.org scripts/provision-server.sh
```

Prepares a fresh Debian or Ubuntu host once: installs Caddy from its package repository as the TLS reverse proxy (it obtains the certificate when the name resolves to the host), opens 80, 443 and UDP in ufw if ufw is active, creates the `proscenium` user, `/opt/proscenium` with a config whose `public_url` is `https://$PUBLIC_HOSTNAME` and whose server listens on `127.0.0.1:3000`, and the systemd unit, then installs and starts the server and checks that it answers. Run again, it keeps an existing config, binary and database, but upgrades all packages, writes the unit file and the Caddyfile again (replacing any other site in it) and restarts the service. Optional: `PROVISION_SSH_KEY`, `SERVER_NAME`, `SERVER_DESCRIPTION`, `SERVER_CONTACT`, `DEPLOY_DIR`, `DEPLOY_SERVICE`, `SERVER_PORT`.

### Deploying

```bash
DEPLOY_HOST=user@host DEPLOY_HEALTH_URL=https://example.org/api/v1/info scripts/deploy-server.sh
```

Builds the binary, uploads it to a temporary directory on the host, verifies its checksum, stops the systemd service, copies the database files, replaces the binary and starts the service. The health check passes once `/api/v1/info` reports the version the binary was built with. If the service does not start or the health check fails, the previous binary and the copied database are restored. Optional: `DEPLOY_SSH_KEY`, `DEPLOY_DIR`, `DEPLOY_DATA_DIR` (default `$DEPLOY_DIR/data`), `DEPLOY_SERVICE`.

### API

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

### Registration Visibility

- **Public** -- Profile, posts and their media are stored and served. At `max_posts_per_user` the newest posts are kept: the server requests only posts at or after its oldest kept post and its retention floor. Signed deletions of posts and interactions are kept, so a replayed original is not stored again.
- **Listed** -- Profile is in the directory, with the avatar; posts are not stored.
- **Private** -- Rejected. A Private profile received later removes the registration.

## Direct Messaging

Direct messages over a QUIC protocol (`proscenium/dm/4`), sent from one device to another. Only the two participants' devices can read them.

### Transport and Checks

Every payload (message, receipt, typing signal, call signal) is sent on its own QUIC connection to each device it is for. There is no session state and no encryption layer of its own: the QUIC connection (TLS 1.3 with the NodeIds of both devices and an ephemeral X25519MLKEM768 key exchange, which combines X25519 with the post-quantum ML-KEM-768; X25519 alone with a peer that does not offer it) encrypts the payload and authenticates both devices, and no server or other device stores or forwards it.

- **Envelope**: the recipient's master pubkey, the sender's signed device list and the payload.
- **Checks**: the receiving device accepts an envelope only if the recipient is the local user, the device list verifies, is not the local user's, and lists the NodeId of the connection, the sender (the master of that list) is not blocked, and the payload is valid. The device list is cached after a stored message, or for another payload if a conversation with the sender exists or the sender is followed; a list that is cached already, from a NodeId already mapped to its user, writes nothing.
- **Unknown senders**: a sender the local user does not follow, has not approved as follower and has not written to is a stranger. A stranger's conversation holds at most 50 of its messages; further ones are refused. At most 100 stranger conversations are kept: a new one deletes the one with the oldest last message. Messages that device sync copies from another device of the user are subject to the same limits.
- **Notifications**: each message of a contact raises an OS notification with its text. Of a stranger, only the first message of a new conversation raises one, at most 3 per hour, without its text ("New message request").
- **Connections**: at most 64 incoming connections are handled at once.

**At rest.** Message text is stored unencrypted in the local database. Key files are created with mode 0600 in a 0700 directory; there is no passphrase.

### Delivery and Queuing

Messages, receipts and typing signals go to every device in the recipient's cached device list at once. Each device answers with an acknowledgement; the sender marks a message delivered when one device acknowledges it. Call signals go to one device: the offer to the first device that answers, every later signal to the device of the call.

Undelivered messages are queued with their payload. Retries back off from 30 seconds to 15 minutes; the messages of up to 8 peers are sent at the same time, those of one peer in order. A message the peer rejects, or one still undelivered after 7 days, is not sent again: it is marked failed, and sending it again queues it for another 7 days. A delivery receipt that arrives later clears the mark. The message view can request an immediate retry of the queue.

A received message keeps the sender's timestamp, so every device of the recipient stores it with the same time. A message dated more than 5 minutes after the receiver's clock is not acknowledged, so the sender keeps it queued until the receiver's clock has caught up.

Device sync copies messages between the devices of one user, so a device that was offline when a message arrived, or that did not send it, receives it from a sibling device.

Deleting a conversation deletes its messages, with the queued ones not yet delivered, and records the deletion up to its newest message. Device sync sends the recorded deletions to the user's other devices, which delete the same messages, and no device stores them again from another; a later message starts the conversation again. The peer keeps their copy. Deleting the content of a blocked user deletes the conversation with them too.

### Features

- Typing indicators and read receipts. A read receipt names the newest message read and covers every earlier one, so opening a conversation sends one receipt.
- Media attachments (images, videos, files)
- Delivery state from the acknowledgement
- Conversation list with unread badges and previews
- Blocked users are rejected by transport NodeId and again by identity after the envelope is checked

## Voice Calls

1:1 voice calls over a QUIC protocol (`proscenium/call/3`).

- An offer rings only if the caller is no stranger (the local user follows the caller, approved them as follower or has written to them); any other offer is ignored without a reply.
- Signaling (offer, answer, reject, hangup) travels as DMs. The offer goes to the first device of the callee that answers; the answer, and every later signal, come from and go to the two devices of the call, and the caller opens the audio connection to the device that answered.
- Call phases: Ringing (caller), Incoming, Connecting, Active. The audio connection is served only for a call the local user accepted. Microphone capture starts in phase Active.
- The callee serves the audio connection only from the device that sent the offer, and only for the call it accepted; the caller dials the device that answered. QUIC authenticates both NodeIds, and only one call is active at a time, so the connection belongs to that call without a further check.
- Timeouts: 30 seconds ringing, 15 seconds for the audio connection after the answer.
- Opus at 48 kHz mono, 20 ms frames, echo cancellation, mute.

## Stage (Live Audio Rooms)

Multi-participant audio rooms over a QUIC protocol (`proscenium/stage/3`) with roles Host, Co-host, Speaker and Listener.

- **Identity**: participants are identified by master public key, and the master key signs their control messages. A control message from a signer that has not sent a verified presence message is discarded.
- **Roles**: only messages signed by the host (or, for promote, demote, mute and kick, by a co-host the host appointed) change roles. The app has no command that appoints a co-host yet, so in practice only the host changes roles. The host broadcasts a signed room-state snapshot periodically and on every change. A promotion starts the microphone only if the local user raised a hand.
- **Control plane**: iroh-gossip on a per-room topic. Signatures cover the stage id and a timestamp that must increase per signer.
- **Audio plane**: speakers stream Opus to the host. The host accepts a speaker connection only from the NodeId of a participant with a speaking role, mixes the streams and fans the mix out to listeners. Speakers receive individual forwarded streams.
- **Limits**: a listener's audio hello is a signed `Presence`, so a listener connection counts as presence and is refused when the stage holds 1,000 participants; the host and each relay serve at most 2 listener connections of one user's devices. At most 32 incoming audio connections, 2 of one NodeId, have their hello read at once. Each participant's chat messages (5) and reactions (10) are shown per 10 s; more are dropped.
- **Relays**: the host serves 64 listeners directly. Once a stage has 48 listeners, each speaker or co-host whose speaker connection the host accepted offers to relay the mixed stream to up to 64 more, one relay per identity and at most 16 relays. The host assigns listeners to itself first, then to the relay with the most free slots. Relaying is a preference (on by default, off on Android: up to 4 Mbit/s of upload, and the relayed listeners connect to the device directly); turning it off withdraws the offer and the host reassigns that relay's listeners.
- **Stream authentication**: a SHA-256 hash chain over frames with a checkpoint every 10 frames (200 ms), signed over the stage id, a sequence number and the host time. A listener plays a frame only after a checkpoint that extends a verified chain covers it, so frames after a sequence gap are not played until the chain is verified again; this adds up to 200 ms of delay. A checkpoint more than 60 s from the listener's clock, with an earlier time than the previous one, or below a sequence already verified is rejected as a replay. A listener stops playback from a source that sends too many frames without a verifiable checkpoint, and does not return to a relay that failed verification or answered with the ban code.
- **Moderation**: hand raising, promote and demote, host mute, kick, ban, in-room chat. Demotion stops the speaker's capture. A kicked identity is refused for 10 minutes, a banned one for the session. A node discards control messages signed by its own identity, which only a replay by another node delivers.
- **Microphone**: a speaker whose microphone cannot be opened stays connected, hears the other speakers and sends one frame of silence per second, so the host keeps the connection; the room shows a warning. On Android the app requests the microphone permission before a call or before speaking.
- **Admission**: when the participant or sender table is full, a newcomer replaces the least recently seen entry that has no speaking role and no audio connection. The host keeps 16 of its 80 listener connections for identities with a speaking role (relays).
- **End**: a stage ends when the host ends it, and for the others also when nothing was heard of the host for 150 s: no control message it signed, no verified audio of its mix and no open speaker connection to it. A device that was away (frozen in the background, asleep, or its clock set forward), seen by more than 90 s between two of its 45 s presence sweeps, gives the host a new 150 s instead, and removes no participant at that sweep.
- **Announcements**: signed by the host and broadcast on the host's feed topic every 30 s. A host that is not Public has no feed topic: it pushes the announcement to its push recipients (approved followers; for Private, mutuals) every 90 s and pushes the end of the stage, each to up to 4 devices of every recipient (other pushes stop at the first device that acknowledges, as device sync copies their content). The app lists an announced stage for 120 s after the last announcement.

## Linked Devices

Several devices can share one identity.

- **Pairing**: the existing device shows a QR code (or its text form for a device without a camera) that holds its NodeId and a one-time secret valid for 60 seconds. The new device generates a new transport key, dials that NodeId, so QUIC authenticates the existing device, and sends the secret, the NodeId of the new key and its device name. The existing device compares the secret in constant time.
- **Link code**: both devices then show a 6-digit code computed from the existing NodeId and the new NodeId (SHA-256). The existing device sends the link bundle only after the user confirmed in a dialog that the codes match. It does not store the new NodeId then: it stores it when the new device first device-syncs with it, so a new device that fails to install the identity leaves no device entry behind. The new NodeId is generated after the QR code was read and travels only inside the QUIC connection, so a device that also read the QR code cannot produce the same code.
- **Bundle**: the master key, the signed device list (with the removed NodeIds), profile, follows, moderation entries, bookmarks and the device lists of followed users. Linking replaces the identity, the transport key and all local data of the new device, after confirmation in a dialog.
- **Keys**: every device holds the master key and its own random transport key.
- **Removal**: removing a device records its NodeId as removed; each device keeps the 256 newest removed NodeIds and does not store them as devices again, and the device list carries the 16 newest. Followers stop dialing it when they receive the newer list. Removals are accepted only from a device that is already stored as one of the user's devices. When a device sync shows a device a list that removes it, it asks in a dialog whether to delete its data, key files included, and restart with a new identity; any holder of the master key can sign a removal, so nothing is deleted without that confirmation. A device that is not connected keeps the identity until then, and a device that someone else controls can decline: only a new identity protects against a stolen device.
- **Device sync**: each side sends its device list signed by the master key, and the other side continues only if the list is signed by its own master key, contains the NodeId of the connection, and that NodeId was not removed and is a stored device or one this device linked (recorded when it sent the link bundle). Every device holds the master key, so a removed device that generates a new NodeId is refused until a stored device's list names it. A device learned through device sync is stored with the time it was learned: the own device list holds the 16 devices stored longest, so a removed device that syncs with a device that has not merged its removal cannot push stored devices out of that list. Both sides store the devices of the other's list, and its removed NodeIds if the other side is a stored device. The responder sends its list before it checks the requester, so a removed requester receives the list that removes it. Devices exchange follows with the device lists of the followed users, moderation entries, bookmarks and follow requests (last writer wins, and a removal at equal times; for a follow request, the later approval or denial, and a denial at equal times; a time more than 5 minutes after the receiver's clock is stored as that limit, and a local change is stamped after the time it replaces, so a device whose clock is fast cannot undo a later change), direct messages (by id, among the newest 50,000; an own message neither delivered nor failed and the newest unread message of each conversation except message requests of strangers, up to 200 and sent within the last 8 days (the 7 days after which the outbox gives a message up, and a day more), are sent again, so their delivery and read state reach the other device), deletions of conversations and deletions of own interactions. After that, each side fetches the other's own posts, interactions and post deletions with the sync protocol; a device serves that sync to its other devices whatever its visibility. Every device syncs with its other devices every 5 minutes, but leaves out one that completed a device sync with it, as either side, within the last 4.5: the exchange goes both ways, so two devices sync once per interval, whichever comes first. A device sync that stores new devices is followed at once by one with each other device, so a device linked while another was off is passed on before the linking device may be gone.
- **Not replicated**: the failed mark of a direct message, and that the peer read an own message the other device has as delivered.

## Recommended IDE Setup

[VS Code](https://code.visualstudio.com/) + [rust-analyzer](https://marketplace.visualstudio.com/items?itemName=rust-lang.rust-analyzer).

## License

MIT
