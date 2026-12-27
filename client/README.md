# Proscenium client

The Proscenium client, for the desktop and Android, built on [GPUI](https://www.gpui.rs)
through [gpui-kit](https://gpui-kit.com) 1.1 (Zed's `gpui` 0.3.0 and gpui-component):
the home feed, the post composer, notifications, direct messages, discovery servers (their
users, posts and tags, and registering with them), follows, preferences, linked devices,
profiles (with editing one's own), post threads, video and audio attachments, calls and
stages.

The crate, `proscenium`, is the default member of the repository's Cargo workspace; the
vendored crates in `vendor/` are members too, as path dependencies inside it. On Android
the platform comes from `vendor/gpui-mobile`, a fork of gpui-mobile moved to the client's
GPUI (its README lists the changes).

## Run

```sh
cargo run    # in the repository root or in client/
```

On Linux, video and audio play through GStreamer, so the GStreamer 1.x libraries (with
gst-plugins-base, -good for VP8/WebM and -bad or -libav for other formats) must be
installed to build and run. On Android they play through Android's `MediaPlayer`. On macOS
and Windows they play through alhazen-core, with the system's decoders (VideoToolbox, Media
Foundation) and pure-Rust ones (AV1, VP9, VP8, Opus, Vorbis, FLAC, AAC, MP3): nothing has
to be installed to run, and building needs `nasm` on x86-64 for the AV1 decoder.

The app's data lives in `$PROSCENIUM_DATA_DIR`, or else in `com.proscenium.app` under
the platform data directory. A device can hold several accounts (`accounts.rs`): each is
an identity with a data directory of its own that the node opens, the first one the data
directory itself and each further one a numbered directory in `accounts` below it. The
file `accounts.json` lists them, with the name and public key each had when it last ran,
and names the one the app opens. One account runs at a time: adding an account or
switching to one writes that file and restarts the app (on Android through the vendored
gpui-mobile, which asks the system for the launch activity again and exits).

On Linux and Windows, with the platform data directory, the client runs once per user: a
second launch hands its arguments to the running client (over the session bus on Linux, a
named pipe on Windows) and exits. On Linux it also makes itself the handler of
`proscenium://` links each time it starts (on Windows the installer registers it): it writes
`com.proscenium.app.handler.desktop` to `~/.local/share/applications` and runs `xdg-mime
default`. A client run with `$PROSCENIUM_DATA_DIR` does neither, so it can run beside
another one.

### Android

```sh
android/build.sh            # debug APK for arm64-v8a and x86_64
android/build.sh release arm64-v8a
adb install android/app/build/outputs/apk/debug/app-debug.apk
```

`android/build.sh` builds the library (`cargo rustc --lib --crate-type cdylib`) for each
ABI with the NDK's clang, strips it into `android/app/src/main/jniLibs`, and runs the Gradle
wrapper (`android/gradlew`, Gradle 9.9.4) on `android/`, which packages it with the Java half of `vendor/gpui-mobile`. It needs the
Android SDK with an NDK (`$ANDROID_HOME`, else `~/Android/Sdk`), the Rust targets and
a JDK. The first build downloads Noto Color Emoji 2.051 (checked by SHA-256) into the
APK's assets. The app id is `app.identia.proscenium` and the node's data lives in
the app's internal storage.

### Demo peer

An empty identity shows an empty feed. `examples/demo_peer.rs` fills one: with the client
closed, it opens the client's node headless, makes it follow a second node ("Bea Demo"),
and has that node publish 72 posts (images, mentions, a 14 MB image, a video, long and
non-Latin text) and send 60 direct messages. It then keeps the peer online to serve its
images and answer every direct message with `echo: ...`.

```sh
cargo run --example demo_peer -- /tmp/proscenium-client /tmp/proscenium-peer   # wait for "ready"
PROSCENIUM_DATA_DIR=/tmp/proscenium-client cargo run                          # in another terminal
```

### Checks

In `client/`; CI runs them from the repository root with `--all` and `--workspace`.

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

The tests run real GPUI windows on gpui-kit's headless test platform (`test-support`),
with simulated keystrokes, clicks and mouse drags, so they need no display. The profile,
navigation and direct message tests also start real nodes in temporary directories
(`test_node.rs`) and wait for their answers, a second or two each. Two nodes reach each
other over loopback, with each endpoint told the other's address, so no network is needed.
Discovery servers are stood in for by `test_server.rs`, a local HTTP listener that answers
each request with what the test routes it to, as the node's server client tests do.
The devices tests link a second node to the window's node, and the window's node to a
second node's identity, answering the second node's questions from a thread.
Calls and stages are never placed, answered, created or joined in tests, as that opens
the microphone: `TestNode::emit` delivers the node's call and stage events to the app as
the node would, and the views are checked from them.
No test opens an audio device: none presses "Choose devices" in Preferences, and audio
plays through a fakesink.

## How it is built

- `lib.rs`, `main.rs`, `android.rs`: `lib.rs` starts the node and opens the window;
  `main.rs` runs it on the desktop through `gpui_kit::application()`, and `android_main`
  in `android.rs` runs it through `Application::with_platform` with gpui-mobile's
  platform, keeping the node's data in the app's internal storage.
- `assets.rs`: the icons, registered with `Application::with_assets`: gpui-kit's
  default bundle, which gpui-component's checkboxes, dialogs, selects and inputs draw,
  and the Lucide icons it lacks (the bottom bar's five and the feed's pull-to-refresh
  arrow), embedded with
  `icon_assets!`. Without a registered source every icon is blank. gpui-kit embeds its
  bundle with rust-embed, which reads the files from the cargo registry at runtime in
  debug builds; the Android build turns on rust-embed's `debug-embed` so a debug APK
  carries them.
- `bridge.rs`: the node (the `node` crate) runs on its own Tokio runtime. GPUI has its own executors, so views
  start node operations on that runtime and await the `JoinHandle`, which any executor can
  poll. `GpuiFrontend` implements `node::host::Frontend` by sending events,
  confirmations and restart requests over a channel that the window's task drains.
- `app.rs`: navigation (a sidebar, with `scale::count_at_end` counting unread
  notifications and messages inside the right end of the Activity and Messages buttons; in
  a window narrower than 600 px at the default interface size, a bottom bar: Feed,
  Activity, Messages, Discover and Stage in a bar along the bottom, with
  `scale::count_badge` over the icons' top right corners, and the own profile, Follows and
  Preferences in its More menu), the node event loop, confirmations (`Window::prompt`) and
  restart (`App::restart`). The root view is padded by `Window::insets()`, which is zero
  on desktop. Views anywhere in the window open a profile or a thread through
  `app::open_profile` and `app::open_thread`, which reach the app view through a GPUI
  `Global`. Each opened profile or thread is a page carrying its own view entity, and Back
  returns through a history of up to 20 pages; the sidebar buttons start a new history.
  Escape, which is Back on Android, closes the More menu, then what the page has open (the
  profile form, asking first when it holds changes; a server's details; a step of the
  welcome, back to the one before), then a conversation that fills a narrow window, then
  returns through the history, and then to the feed; on the feed
  with nothing to close it falls through, and Android leaves the app. The overlays (the
  lightbox, the scanner, the player, prompts) take it first. With no focus GPUI hands keys
  only to the window's root, so the app view takes the focus while nothing else has it.
  Updates (own posts written anywhere, through `app::posted`; posts from the network;
  reposts; deletions) go to the feed and to every profile and thread in the history, so
  going back shows them current. The relay connection (`api::get_node_status`, read every
  10 seconds) shows as a dot with "Connected" or "Disconnected" in the sidebar and a dot
  in the narrow header, both with tooltips, and while there is no relay a "Relay
  disconnected" banner tops every page. `lib.rs` starts in gpui-component's dark theme and
  blocks in `on_app_quit` until the node has shut down, because GPUI gives quit handlers
  only 200 ms.
- `post_list.rs` / `feed.rs` / `post.rs`: a variable-height virtual list (`ListState`),
  newest first (oldest first in a thread), that asks for the next page as the end comes
  into view; the feed, the profile page and the thread share it. On each feed update a
  view reads its first posts again (as many as are shown, up to 100, or 200 replies) and
  `PostList::merge_head` makes the start of the list match them: new posts are inserted
  and posts deleted elsewhere removed, each with a `ListState::splice`. One such read runs
  at a time, and updates during it ask for one more after it; a read started before the
  list added or removed a post itself (the user's new post, a deletion) is not merged, as
  it would undo that, and is read again. `splice` moves the
  scroll position down past items inserted above it, which hides new posts even when the
  list is at the top, so the list scrolls back to the top after a change when it was
  there. Once the first post scrolls out of view a Top button appears over the list. The
  feed says "Loading..." until its first page arrives, and if that cannot be read shows
  the error with Retry, rather than an empty feed. The
  feed's Refresh button asks the node to sync every followed user (`api::sync_all_peers`),
  as do a timer every 10 minutes while the window is active and activating the window a
  minute or more after the last request; within 10 seconds of a request, Refresh only
  reads the feed again. On a touch screen, pulling the top of the feed down does the same:
  GPUI delivers a pan as touch `ScrollEvent`s that the list passes up to the feed, which
  shows an arrow that turns with the pull (half the finger's travel, at most 120 px) and
  refreshes, with a haptic impact, when released past 80 px. Clicking an author opens
  their profile. A tap anywhere else on a post opens its thread with its replies, as does
  clicking its age, a quoted post or the post a reply answers; a press that moves more
  than 8 px (selecting text, scrolling) does not, and its author, links, attachments and
  actions stop the press before it reaches the card. The Top button occludes the posts
  under it. Below each post are icon buttons with their counts, each at least 2.25 rem
  square for a finger and named by a tooltip: Reply with the reply count, Repost, Like
  and Bookmark, colored when set. A "..." button opens a gpui-component `Popover` with
  the rest: Quote, Copy link, Report on the posts of others (`report.rs`, Android and iOS
  only, `Cache::can_report`), and Delete on the user's own posts. A press outside the open menu closes
  it, and the post under that press does not open: the menu's `on_open_change` keeps where
  the pointer was when it closed (`MenuClosedAt`), and the card ignores a tap that began
  there. Copy link (`Cache::copy_link`) copies the address of the post's
  page on a discovery server that shows it ("Link copied", beside the menu button), which
  anyone can open, or
  else the `proscenium://post` link ("App link copied"): for the user's own post a server
  they are registered with as Public is named without asking, for another author the
  server chosen for links on the Servers page is asked for the page first and alone, then
  the next stored servers at once, at most three in all (`api::web_link_to_post`).
  Delete is confirmed with `Window::prompt`, which says that a device may keep its
  copy; a post kept after its author deleted it reads "Deleted by its author" and has
  only its reply count, Bookmark and, in its menu, Remove, which deletes it from this
  device. The icons are Lucide SVGs bundled by `assets.rs`; an action's error shows
  under the row,
  with counts read from storage again after each action and interaction event. Reply and
  Quote open a composer inside the post's list row; `ListState::remeasure_items` makes the
  list measure that row again. A quote without text is a repost. In the feed, a post and
  its reposts at most 50 posts apart show once (`PostList::collapsing_reposts`): the post
  itself, or, where it is further down or not in the feed, its newest repost, which names
  who else reposted it ("Tess and 2 others reposted"). The others keep their rows without a
  height, so that rows and posts stay the same and the next page follows the last post
  read; what depends on the scroll position (the Top button, the pull, the next page)
  counts only the rows that show. Profiles list every repost. Views that own a list
  implement `PostListOwner`. A repost card shows the post reposted, a quote shows the
  start of the quoted post, and a reply starts with the author and the start of the post
  it replies to, all loaded from storage (`api::get_post`) into the cache, which remembers
  the ones not stored ("Quoted post unavailable") and looks for them again after each feed
  update. Post and message text is a selectable gpui-component `TextView`, fed Markdown
  that `util::body_markdown` escapes so that the text renders literally; mentions become
  `@Name` links to the profile and web addresses become links that open in the browser.
  Images are sized from their headers (`util::probe_image`) and drawn through
  `pictures.rs`.
- `composer.rs`: posts, replies and quotes: a `Textarea` that submits on Enter
  (Shift+Enter adds a line; on Android, whose keyboards have no Shift+Enter, Enter adds
  the line and the Post button posts), with a mention list drawn with `deferred`. Capture-phase
  action handlers give the arrow keys, Enter and Escape to the list while it is open. A
  byte count warns at 90% of the node's 10,000-byte limit and Post is disabled over it;
  the message input shows the count only over its limit. The node keeps the text as a
  draft (`api::Draft`: the new post, or the reply to or quote of one post) on every
  change, one write at a time with the latest text last, and a composer starts with the
  draft of what it writes; posting removes the draft and so does Cancel. The writes run
  in a task that does not need the composer, so the last one is made after it closes.
  Attachments are not part of a draft.
- `messages.rs`: conversations beside a thread in gpui-component's `MessageScroller` (tail
  following, prepending older pages) with `Bubble`s; below 900 px at the default size, one
  of the two with a Back button. Attach and Send buttons sit beside the input, which
  sends on Enter and asks a soft keyboard for a Send key (`TextInputAction::Send`). Messages
  show their local time on a 24-hour clock and a divider ("Today", "Yesterday", "Mar 5")
  starts each day, both from jiff with the system time zone (jiff does not provide the
  locale's clock format). An open conversation is marked read, and the peer sent a read
  receipt, only while the Messages page is shown in the active window
  (`Window::is_window_active`, kept current with `observe_window_activation`). Typing
  sends the peer a typing signal at most every 3 seconds; the peer's signal shows "is
  typing..." for 4 seconds, or until their message arrives. An own message with no
  delivery acknowledgement 30 seconds after it was sent shows "failed, retry" (one GPUI
  timer per waiting message), as does one the node gave up on (`AppEvent::DmFailed`,
  `api::get_failed_dm_ids` when the conversation opens): refused by the peer, or not
  delivered for 7 days. Retry has the node queue a message it gave up on again
  (`api::retry_dm`), and otherwise flush its outbox. Delete in the
  thread header asks first, then deletes the conversation from all of the user's devices
  (`api::delete_conversation`) and goes back to the list. A sent message is added to its
  conversation only if that is still open once `api::send_dm` returns (it waits up to 10
  seconds for a first delivery attempt); if sending fails, the text and attachments come
  back to the input, or, if another conversation was opened meanwhile, become that
  conversation's draft. Each conversation keeps its unsent text and attachments as a
  draft while another is open, so that nothing written to one peer is sent to another;
  a file still being added when another conversation opens is left out, rather than
  added to that one.
  Messages that device sync brings take their places in an open
  conversation, which keeps its older pages and scroll position. Without an open
  conversation, errors (a pubkey that is not one) show under the pubkey field, in the
  narrow layout too, until the field changes.
- `activity.rs`: the Activity page: mentions, likes, replies, quotes, new followers and
  follow requests, newest first, under filter buttons by kind. A row names its actor
  ("You" for the user), what they did and when, then the post it is about (the liked post
  for a like) as a card without Reply and Quote, or "Post no longer available"; a follower
  links to their profile. A bar at the left marks the ones unread when loaded. The view
  lives as long as the window, for the unread count (`get_unread_notification_count`, read
  again on each notification event and after marking), and marks everything read while the
  page is shown in the active window: on showing, on activation and after each refresh.
  Each notification event reads the first rows again (up to 90) and merges them into the
  start of the list. Its list ends with a loading entry while older notifications remain;
  GPUI's list reports scrolling only for wheel events, so the entry asks for the next page
  when the list lays it out, which also keeps loading while a filter leaves too few rows
  to scroll. A page that fails to load stops paging and shows the error with Retry. Each row's elements sit under its own id, so a post shown by two
  notifications keeps separate element state. A follow request links to the Requests tab
  of the Follows page (`app::open_follow_requests`).
- `follows.rs`: the Follows page under a gpui-component `TabBar`: Following, with an input
  that follows a pasted Node ID (`follow_user` without an expected key, reporting a
  request sent or denied), Copy key and Unfollow (confirmed with `Window::prompt`; the
  feed is reloaded, as unfollowing deletes the user's posts); Scan, on Android, which
  reads a profile code with the camera (`scanner.rs`) and, once the key is confirmed,
  follows through the device the code names, checked against that key; Followers, with
  their online state; and Requests, with Approve and Deny and the resolved ones under a
  collapsible "Resolved (n)". Muted and blocked users are listed under every tab in
  collapsible sections with Unmute and Unblock; a blocked user also has Delete posts,
  which deletes what this device stores of them once confirmed. The lists are read
  again each time the page is shown, since follows, mutes and blocks also change on
  profiles, and the followers and requests on their node events. While a list could not
  be read it says so instead of being empty.
- `discover.rs`: the Discover page for the discovery servers the user added: a chip per
  server when there are several, a search input, and Users (with Follow through the device
  the server names, checked against the key it lists, and Following, which unfollows once
  confirmed), Posts (the server's feed, or a search, with author names from the user list)
  and Trending tabs; a tag searches its posts. Clearing the search shows the server's
  lists again, and a tab whose list was read for other words than those typed is
  searched again when it is selected. Answers from a server no longer selected,
  and to searches made before the latest, are dropped. The server list and follows are
  read again each time the page is shown, keeping the server shown if it is still listed;
  the view keeps its window's handle so that this reload, started by navigation, can clear
  the search input.
- `search.rs`: the Search page, opened with Search in the feed's header and left with
  Back: a field, All posts, My posts and Bookmarks tabs, and a `PostList` of the posts
  stored on the device whose text contains every word typed (`api::search_posts` with a
  `PostScope`), newest first, with
  older pages loaded as it scrolls. It searches on every change of the field; a counter
  drops the answers to earlier searches. The view lives as long as the app view, so the
  results and the scroll position are there after a post was opened from them. A post the
  user deleted leaves the results, and a block or mute runs the search again. Bookmarks
  lists the bookmarked posts before anything is typed, the words typed narrowing them,
  and lists them again each time the page opens.
- `servers.rs`: the Servers page, opened from Discover while no server is added
  (`app::open_servers`, keeping the page to go back to): adding a server by URL (with a
  warning for `http://`), removing one (confirmed), and a server's details: its statistics
  (`refresh_server_info`), registration as Public, Listed or Private and unregistration,
  trending tags and recent posts. With more than one server, the details have "Use for
  links" (`api::set_link_server`): the links the user copies then name that server's pages
  before those of the others, and the list marks it "Used for links". Answers for a server no longer shown are dropped.
- `preferences.rs`, `preferences/`: the Preferences page. `preferences.rs` holds the page,
  its state and what the sections share; each section's state, actions, drawing and tests
  are in a file of `preferences/` (`identity.rs` with the servers, `accounts.rs`,
  `audio.rs`, `appearance.rs`, `privacy.rs`, `storage.rs`, `security.rs`, and
  `application.rs` with the Danger Zone). The page shows the device's Node ID and the public key with
  Copy buttons, the accounts on the device (the one in use, and for each other one
  Switch and Remove, which asks first and deletes the account's directory; "Add account"
  opens a new one at the welcome page, whose first step offers the other accounts as the
  way back), a summary of the discovery servers with a button to the Servers page, a
  button to the devices page, the privacy switches (mDNS discovery, DHT discovery, sharing
  whom one follows and who follows one, relaying stages, and keeping the posts that their
  authors delete, which is off until the user turns it on), the accent color, the interface size, the audio
  input and output device, whose pictures load without a click (always, from the users
  the user follows, or never: `api::MediaAutoLoad`; changing it asks again for the
  pictures held, `Cache::load_held_pictures`), how long downloaded media is kept (a week,
  a month, three months, a year or forever) with the media stored and "Clean up now", the recovery
  phrase, Quit, the terms of use and privacy policy, and "Delete all data". The audio devices are listed only once "Choose devices" is
  pressed, since listing them opens each one (cpal's `supported_input_configs` opens the
  PCM). On Android the page also has the output choice (`audio_route.rs`), listed once
  "Choose output" is pressed. Deleting all data asks through the node's own confirmation
  (`Frontend::confirm`, a `Window::prompt`). The recovery phrase is shown once the node's
  confirmation is accepted, in a dialog that alone holds the words; while the phrase is
  not backed up the page says so and the dialog offers to verify it.
- `report.rs`: the dialog that reports a post or a user to a discovery server
  (`api::send_report`): a reason out of `ReportReason::ALL` and nothing else, sent to the
  server chosen for links, else the first added, else the server the setup offers
  (`api::report_server`). Once sent, the dialog offers Block and Block and delete.
  Report is offered only in the builds for Android and iOS, whose stores ask for it
  (`report::ON_THIS_PLATFORM`; the tests run it on desktop), and not while the own
  profile is Private and no server is added (`Cache::can_report`, worked out again when
  the profile or the server list changes).
- `recovery.rs`: the recovery phrase parts shared with the welcome page: the numbered
  word grid and the check that asks for three words at random positions (`rand`),
  ignoring spaces and case, and marks the phrase as backed up once the node finds them
  right.
- `devices.rs`: the devices page, opened from Preferences: the devices of the identity,
  with Remove (confirmed by the node); "Generate link code", which shows the node's link
  code as a QR code (`qr.rs`) with its countdown and a button that copies it as text (the
  clipboard is cleared when the dialog closes), and follows the link's progress events;
  and "Scan / Paste" ("Paste link code" without a camera), which reads the code with the
  camera and falls back to pasting it when the camera is refused or fails, or the code
  read is not a link code. The code is checked (`parse_link_code`); the page asks to
  acknowledge losing an identity whose phrase is not backed up, and once the node has
  replaced the identity starts the app again, as every view holds the old one. Opening
  the page clears what it said on an earlier visit, unless a link is in progress.
- `scanner.rs`: the QR code scanner, over the whole window like the lightbox: the
  camera's picture, dimmed outside a viewfinder, with a hint and Cancel (or Escape,
  which Android's Back is). The camera is a `Global` that only the Android app sets
  (`android::camera` of the fork, see the Android notes below), so the Scan buttons
  show only there. Each frame's luma is read with `rxing` and turned into the picture
  (upright, BGRA, full-range YCbCr as T.871 §7) on a background thread, always from
  the newest frame. The tests feed the scanner frames drawn from QR codes of `qr.rs`, never
  a real camera.
- `prompt.rs`: the app's prompts (`Window::prompt`), drawn in the window with the theme
  and wrapping their text. GPUI asks the platform first; Linux and Android have no
  prompt of their own, which left GPUI's fallback, a fixed-width box whose message and
  detail are cut off. Escape answers with the Cancel button and Enter with the first.
- `legal.rs`: the terms of use and the privacy policy, compiled in from `docs/` and parsed
  as a Markdown subset, shown in a dialog; and the screen shown instead of the app until
  the terms dated by their "Last updated:" line are accepted. Test nodes accept the
  current terms when they start.
- `call.rs`: the call overlay, over the whole window while the node reports a call: the
  peer, Calling... with Cancel, an incoming call with Answer and Decline, an active call's
  duration with Mute, Audio (the devices, listed only when opened, and on Android the
  output choice of `audio_route.rs`) and Hang up, and Call ended or Call failed, removed
  two seconds later. Profiles of other users have a Call button (`api::start_call`).
- `notifications.rs`: system notifications, through GPUI's `show_system_notification`: a
  direct message the node allows a notification for (`notify`), titled with the sender's
  name, with the text cut to 100 characters, or "New message request" for a stranger,
  unless its conversation is open in the active window; a mention, "Name mentioned
  you", unless the Activity page is shown in the active window; an incoming call, "Name
  is calling", while the window is not active, dismissed once the call stops coming in;
  and a follow request, unless the Follows page is shown in the active window, whose tap
  opens the requests, dismissed once the requests are shown. A newer message from the
  same peer replaces the older one's notification where the platform can (Android). The
  tag names what the notification is about, so a tap (`on_system_notification_response`)
  opens the conversation or the post. It also names the account: Android keeps
  notifications after the process ended, so one shown before an account switch or a
  recovery opens nothing when tapped in another account, where an answer would come from
  the wrong identity. A conversation read in the app, or the Activity page
  read, dismisses the notifications shown for it. On
  Android it asks for `POST_NOTIFICATIONS` at startup, and once that is answered has the
  background service show its notification again, which Android dropped if it was posted
  before the user allowed notifications.
- `updates.rs`: the notice that a newer version is out, in a desktop build. The app asks
  GitHub for the project's latest release (`api::latest_release`) 15 seconds after its
  start and then once a day, or an hour after a check that failed. A newer version than
  `client/Cargo.toml`'s shows as a bar above every page: Download opens the release's page
  in the browser, and Later hides the bar until the version after that one
  (`api::set_dismissed_update`). It installs nothing itself, as the macOS and Windows
  builds are not signed. "Check for updates" in Preferences turns the check off, and the
  version of the app shows beside it. Google Play updates the Android app, so only a
  desktop build sets the `Global` that checks; the tests set one that asks a local server.
- `background.rs`: receiving while the app is not on screen. Android freezes an app's
  process seconds after it left the screen, and messages, mentions and posts reach this
  device only while its node runs. The Android app therefore starts the fork's foreground
  service (`android::background`, of type `specialUse`) once the node runs, unless
  "Keep running in the background" in Preferences is off (`api::get_run_in_background`,
  on by default); Android shows an ongoing notification for it. The process ends with
  the activity (`android.rs`), so nothing arrives after the app was swiped away from the
  recent apps or the phone restarted, until the app is opened again. The CPU still
  sleeps while the screen is off, until data arrives from the network. How to keep
  running is a `Global` that only the Android app sets; elsewhere there is no setting.
  From Android 11 a process off screen records only silence unless such a service has
  the `microphone` type, which it can take only while the app is on screen: during a
  call (from the tap on Call or Answer, once the microphone permission is granted, until
  the call ends; the node reports the call only once the peer is reached, by when the
  screen may be off) and while the user may speak on a stage (a speaking role or a
  raised hand) the service runs with that type, and is started just for that when "Keep
  running in the background" is off.
- `sensitive.rs`: while a screen shows the recovery phrase or has it typed (the welcome
  page's phrase, recovery and check steps, the phrase and check dialogs of Preferences),
  the Android window is kept out of screenshots, recordings and the thumbnail of Recents,
  and the keyboard is asked not to suggest or learn words (the fork's
  `android::sensitive`). Each of those screens holds the protection while it shows the
  phrase, and the window is protected while any of them does; the welcome page lets go
  when another page is shown in its place. Elsewhere it does nothing.
- `links.rs`: `proscenium://` links: a link to a profile (`profile/<pubkey>` or
  `user/<pubkey>`) opens it, and its `transport` node ID is what the profile follows
  through when the node knows no device of the user. A link to a post
  (`post/<author>/<id>`) opens the post with its replies; a post that is not stored is
  asked for from its author's device once, which sends the author's newest posts, and a
  post that still is not there leaves a page that leads to the author's profile. The
  discovery server's post and profile pages offer these links as "Open in app". Links arrive from GPUI's
  `on_open_urls` (Android intents through the fork, and macOS), from the command line, and
  from a second launch.
- `single_instance.rs` (Linux): one running client per user. The first launch owns
  `com.proscenium.app.SingleInstance` on the session bus (zbus, with name replacement
  off) and serves an object there; a later launch calls it with its arguments and exits,
  and the running client comes to the front and opens the link among them.
- `windows_instance.rs` (Windows): the same over a named pipe, one per user, whose
  default security lets only that user (and administrators) write to it. The first
  launch creates it as the first instance and serves it from a thread; a later launch
  writes its arguments as JSON, after allowing the running client to take the
  foreground, which Windows otherwise refuses a background process. The next instance
  of the pipe is created before a connected one is handed on, so the pipe never stops
  existing.
- `scheme.rs` (Linux): the desktop entry that runs the client for a link, with its `Exec`
  value quoted and escaped as the Desktop Entry Specification 1.5 requires (§7 and §4),
  made the default for `x-scheme-handler/proscenium` with `xdg-mime`.
- `audio_route.rs`: on Android, where calls and stages play, from Android's communication
  devices: the earpiece, the speaker or a headset (`api::list_android_audio_devices`, from
  API 31), and choosing one (`api::set_android_audio_device`) moves the audio there,
  restarting a call's streams. Android does not report the device in use, so the choice
  made here is the one marked.
- `haptics.rs`: on Android, vibrations: a medium impact when a pull refreshes the feed,
  and two pulses when a scanned link code or profile code is accepted. It calls the fork's
  `android::jni::vibrate` (`VibrationEffect.createWaveform`), which needs the `VIBRATE`
  permission; elsewhere it does nothing.
- `microphone.rs`: the microphone permission. On Android it asks for `RECORD_AUDIO` before
  creating a stage, raising a hand, and placing or answering a call, and fails the action
  if it is denied; elsewhere it does nothing.
- `stage/`: stages. The model (`model.rs`) applies the node's stage events on every page: the snapshot,
  joins and departures, roles, mutes, raised hands, chat (200 messages of at most 500
  characters) and reactions (shown for two seconds), and the notice when the stage ends or
  the user is removed. The Stage page creates or joins a stage by ticket and shows the
  room: the speakers and listeners, raised hands with Promote, the chat, Mute or Raise
  Hand, quick reactions, Leave or End, the invite ticket for the host, and a host's or
  co-host's actions for a participant (promote, demote, mute, remove, ban after a
  confirmation). Below 640 px at the default size the chat is under the participants and
  the reactions have a row of their own. Participants, chat senders and announcing hosts
  are named, with their avatars, from their stored profiles in `Cache`, as on other pages
  (the node's `StageParticipant` carries no name). The room is `view.rs`. Other pages show
  a bar with the stage, Mute and Leave (`indicator.rs`). Stages announced by followed users
  are shown above the feed with Join (`live.rs`), which opens the Stage page with the ticket filled in,
  until the stage ends or its announcement is not repeated for two minutes; a window at
  least 1150 px wide at the default size also shows them beside every page.
- `accent.rs`: the accent presets, applied to gpui-component's theme: primary buttons
  (white text), switches, focus rings and links, set through `Theme::update` so the
  theme's tokens, which the buttons read, follow. The stored accent is applied at startup.
- `scale.rs`: the interface size, 75% to 200% in nine steps, stored in the node's
  preferences (`api::get_ui_scale` / `set_ui_scale`) and applied before the window
  opens. gpui-component sets the window's rem to the theme's font size, so the scale sets
  the font sizes and every length in rems follows: the client gives its widths, heights
  and the layout breakpoints in rems, and multiplies image and QR code sizes by the scale.
  gpui-component sizes avatars in pixels; `ScaledAvatar` replaces that with a box in
  rems. Its `Badge` places and sizes the count in pixels too, with no style to change
  that, so `count_badge` draws the count in rems, with its left edge at 55% of the icon
  so a longer count extends to the right, and `count_at_end` draws it inside a
  full-width button's right end, centered vertically. Ctrl (Cmd on macOS) with
  `=`/`+`, `-` and `0` change it too.
- `align.rs`: a ghost button at the start or end of a column (Back, Attach, Refresh,
  Cancel, Copy, Close, Mute) shows no box until hovered, so `AlignLabel` moves it out of
  the column by gpui-component's padding for its size and its label lines up with the
  column's text; its hover background extends past the column by that padding.
- `translate.rs`: the texts the app shows, in the user's language. The English text is
  written where it is shown, inside `tr!("Refresh")`, `tr!("Sync failed: {error}", error =
  e)` or, for a text that depends on a number, `tr_n!("{n} reply", "{n} replies", n =
  count)`, and is the key of its translation; `tr_key!` marks a text kept as a `&'static
  str`, shown with `translate::text`, and `tr_as!("the button that publishes", "Post")`
  gives one of two meanings of an English text a key of its own. A translation is a JSON file in `locales/` named by
  its language and listed in `CATALOGS`, from each English text to its translation, or to
  the forms its language has for a number (`one`, `few`, `many`, `other`, ...). None is
  compiled in yet, so the app is in English. `locales/en.json` lists every text with its
  English value, to copy and translate; a test reads the macros out of the source and
  fails when the file is not current (`UPDATE_LOCALES=1 cargo test -p proscenium
  translate` writes it). At start the app takes the first of the system's languages that
  has a translation; a text without one shows in English. In tests the language belongs
  to the thread, so that tests side by side do not share it. Not translated: the errors
  the node reports, the terms of use and the privacy policy, gpui-component's own
  texts, and dates and clock times (`util::date_time`, `day_label`, `clock_time` and the
  post dates of Discover and Servers write them the en-US way). `prompt.rs` knows the
  Cancel button of a prompt by the translation of "Cancel" too, as GPUI knows it only by
  its English label.
- `clock.rs`: ages that change as time passes, in posts, quoted posts, Activity, the
  conversation list and the devices list. `time_ago` returns `util::age`, the text of
  `Intl.RelativeTimeFormat` in en-US (`now`, `5 seconds ago`, `1 hour ago`, `yesterday`,
  `last week`, `in 2 minutes`), and records when that text changes next; one task redraws
  the windows (`App::refresh_windows`) at the earliest recorded time, and the redraw
  renders every drawn age again. The windows are redrawn every second only while a drawn
  age is under a minute, then at the minute, hour or day at which a drawn age changes.
  `date_time_tooltip` shows the date and time in the system time zone after a hover of 500
  ms, as `toLocaleString` formats it in en-US (`12/6/2026, 3:13:20 PM`). A post header's
  key is truncated before the author's name (`post::SHORT_ID_SHRINK`), and a device's key
  and age are placed on two lines when one line beside the Remove button is too narrow.
- `profile.rs`: a user's avatar, name and bio (in a narrow window Message, Call and
  Follow, or Edit profile, wrap under the name), the profile's QR code beside the avatar,
  which opens the QR dialog (`qr.rs`) when tapped, with the keys and the link to copy, a Message button that
  opens the conversation (`app::open_conversation`), follow and unfollow (confirmed with
  `Window::prompt`; while the user follows them and their device does not serve the
  user, a line says why: the request is pending, was denied, or their Private profile
  has not followed back, `api::get_follow_access`, read again on
  `AppEvent::FollowAccessChanged`; a refused sync of a user who is not followed says that
  they share their posts with approved followers only), mute, block and Report (`report.rs`) in the same row (blocking asks first, and offers to also delete
  what this device stores of the user: their posts with the media of those posts, their
  interactions and their avatar, `delete_blocked_user_content`; the user's other devices
  keep theirs; a blocked user is shown with initials, as the cache neither loads nor
  shows their avatar), whom they follow and who follows them (asked of their
  device or a server, `get_remote_follows` / `get_remote_followers`; each list opens on a
  click, or says the user hides it), and their stored posts under a "Posts (n)" heading
  (cards leave out the owner as author, naming only the author of a post they reposted)
  with how many are stored and, once their device was asked, how many it has. A filter bar
  lists only posts with images, videos, audio or other files, or without any
  (`get_user_posts`' media filter). Unfollowing, muting and blocking reload the home feed,
  whose query leaves those users out; once storage runs out, the user's device is asked
  for theirs, once (`api::sync_posts`).
- `thread.rs`: a post and its direct replies, oldest first: the post from `api::get_post`,
  then replies a page at a time from `api::get_replies` after the last one shown, under a
  "Replies (n)" heading counted from storage. Under the heading a reply composer is always
  open, without Cancel, and Reply on the post focuses it; the view creates it while
  rendering, the first place it has a `Window` once the post is loaded. A post that is not
  in storage, or was deleted while shown, says so; one that storage could not be read for
  shows the error with Retry.
- `qr.rs`: the profile QR code, drawn small to fill the profile's thumbnail
  (`fitted_code`, modules of whole device pixels) and in the profile QR dialog, a
  gpui-component `Dialog` (`WindowExt::open_dialog`):
  "Scan to follow", the code of `proscenium://profile/<pubkey>?transport=<first node ID>`,
  the public key and node IDs, each row copying its key when tapped
  (`App::write_to_clipboard`), and Copy link, which copies the address of the profile's
  page on a discovery server that shows it or else the code's link
  (`api::web_link_to_profile`, as Copy link on a post). Each part is escaped as ECMA-262's `encodeURIComponent` (§19.2.6.4
  and §19.2.6.5). The `qrcode` crate encodes it with error correction level H, and a
  `canvas` paints each row's runs of dark modules as quads, whole pixels each, inside a
  four-module quiet zone. A test draws the runs into a bitmap and reads the link back with
  the scanner's decoder.
- `profile_editor.rs`: the user's own profile, opened with Edit profile on the profile as
  stored (read from the node while the cache does not have it yet, as a blank form would
  replace the stored name, avatar and visibility on Save): an avatar picked
  with `App::prompt_for_paths` (pictures only; one larger than 512 px or 512 KB is fitted
  to 512 px and encoded again, as PNG with transparency and else JPEG, an animated GIF
  excepted) or removed, display name and bio
  (gpui-component `Input` and `Textarea`), and the Public, Listed or Private visibility,
  saved with `api::save_my_profile` once something changed. The same form, in its setup
  mode, creates the profile on the welcome page, with a switch that adds the default
  discovery server and registers with it (off and disabled for Private).
- `welcome.rs`: the welcome page, shown in place of the feed while the user has no profile
  (navigation stays, so that a device can still be linked): the identity's keys, the
  recovery phrase revealed on request and checked with `recovery.rs` (or skipped),
  recovering an identity from a typed phrase (the app starts again once the node has
  replaced it), the notice that another device removed this one, and the profile setup. A
  phrase already backed up leads straight to the setup. Tests offer a local stand-in
  server (`OfferedServer`) instead of the default one.
- `lightbox.rs`: a picture clicked in a post or a message opens over the whole window (an
  absolutely positioned, `occlude`d child of the app view, focused so that Escape closes
  it; a click beside the picture or Close does too). Save as there, and beside every
  attachment that is not a shown picture, asks for a file with `App::prompt_for_new_path`
  (on Android, see below, Android's save dialog), suggesting the sender's file name made
  safe (`util::sanitize_filename`), and writes the blob's bytes there
  (`api::fetch_blob_bytes`).
- `attachments.rs`: files picked with `App::prompt_for_paths`, dropped on a composer
  (`on_drop::<ExternalPaths>`, highlighted with `drag_over`), or pasted (the `Textarea`
  paste hook takes an image without text, or copied files), added to the blob store and
  shown with Remove buttons, at most 10; the composer and the message input share it. A
  pasted image has no file, so it is written to a temporary `pasted.png` (or its format's
  extension) for `api::add_blob_from_file`. A video file also gets a poster
  (`player::poster`, off the main thread, then `api::add_poster`) before it
  counts as added; without one it is attached all the same. On Android a picked path is the fork's copy
  of the document in the app's cache directory, removed once the file is added or left
  out over the limit (so is a picked avatar's); elsewhere it is the user's own file and
  stays, which the tests check. The headless tests answer the prompt with
  `simulate_path_prompt_response`, write to the test clipboard and dispatch
  `FileDropEvent`s.
- `player.rs`: video and audio attachments played in place. Play on a video or audio
  attachment fetches its blob into a file in a temporary directory (named by a counter,
  never by data from the post) and opens it on a background thread, since opening blocks
  until the file is ready to play. `player/gstreamer.rs` plays on Linux: video with the
  vendored `gpui-video-player`, sound with a `playbin` of its own (the vendored player
  requires a video stream). Both are a `playbin` underneath, which answers for the state,
  position, duration, mute and volume. `player/android.rs` plays on Android through the
  fork's `android::media_player`, and `player/frame.rs` turns the video's frames into
  pictures (see Video below). `player/alhazen.rs` plays on macOS and Windows through
  alhazen-core (0.7, local files only: no HTTP, HLS or ffmpeg fallback), which keeps the
  video in step with its sound and decodes at most 1920 by 1080; every 16 ms the player
  takes the frame due, if it is a new one, and copies its BGRA into a picture off the
  main thread. The cache keeps the players of the two attachments started or played last;
  an older one closes and its file is removed, and plays again from the start. Tests play into alhazen's `NullOutput`, pulled in real time by a thread.
  `player::poster` makes the poster sent with a video: the backend's `poster_frame`
  decodes one frame (GStreamer through `videoflip video-direction=auto`, so a turned
  phone video comes out upright; alhazen paused, after a seek; on Android the fork's
  `media_player::poster_frame`, Android's `MediaMetadataRetriever` taking the nearest
  sync frame, turned upright and already fitted), which is fitted to 960 by
  720 and encoded as JPEG at quality 80, 60 or 40, whichever first fits 256 KiB. Until
  the video plays, and while its player loads, the post shows the poster in a box of its
  shape under a Play mark (a box of that shape while the poster loads); a click on it
  plays the video.
  A video plays in place, fitted to 480 by 360 like pictures; below it, or alone for
  sound, are Pause/Play (a click on the picture works too), a seek bar (gpui-component's
  `Slider`, shown once the length is known; playback stops moving it while it is
  dragged, and the release seeks), the position, Mute, a volume slider, Full screen for a
  video, and Close. Full screen (or a double click on the picture) puts the window in
  full screen, unless it already is, and draws the video over it, fitted to the window
  above the controls, as a deferred element anchored to the window's corner, so no
  scroll area clips it; the box in place stays, empty, so the page keeps its layout.
  Escape, Exit full screen, another double click or Close put both back, and so does
  dropping the player. After the end, Play starts again. Starting one pauses the one playing,
  and changing page pauses all of them. A timer follows the playback four times a second
  (the end of a sound arrives on its bus), and the player redraws when the play state, the
  tenths of the position or the mute change; the video element itself requests animation
  frames while it plays (on Android each new frame redraws it). Tests send sound to a
  `fakesink`. On iOS the module is compiled out and the attachment says video and audio
  play on desktop and Android only. On Android the temporary directory is the app's cache
  directory; the app is stopped there without quitting, so the first Play of a run removes
  the directories of earlier runs. A played attachment has a Re-download link, which
  closes the player and plays the blob fetched again from a peer that has it
  (`api::refetch_blob_bytes`), past the local store.
- `pictures.rs`: pictures decoded at the size they are drawn at, not at full size: the box
  of a post or message picture, the largest avatar, or the display for the lightbox, in
  device pixels. `img` loads them through an `ImageSource::Custom`; the first draw decodes
  the blob in the background (two at a time, each held at full size only while it is
  resized), turned as its EXIF orientation says, GIF and WebP animations frame by frame
  (an animation whose frames would pass 16 MiB keeps only its first). It reads only the
  stored blob: a picture removed from the device since it loaded (by the media cleanup)
  shows "No longer stored on this device" with Redownload, rather than being downloaded
  again behind the user's automatic-loading setting.
  Once the decoded pixels pass 64 MiB, the pictures the last draw left out are released,
  drawn longest ago first, with `App::drop_image` for their atlas textures; a picture
  scrolled back into view is decoded again. A draw is every picture loaded between two
  turns of the event loop, and trimming runs between draws, so no picture on screen is
  released. GPUI's own `Image` sources would keep every encoded file, its full-size decode
  and its texture for the whole run: on Android, scrolling past 24 twelve-megapixel photos
  took the app from 360 MB to 1.4 GB, and on desktop from 390 MB to 1.4 GB plus 1 GB of
  GPU memory. With `pictures.rs` the app stays under 290 MB on Android and under 240 MB
  (and 125 MB of GPU memory) on desktop. On Linux with glibc that needs `lib.rs` to set
  glibc's mmap threshold to 1 MiB: with glibc's default, the freed decoding buffers stay
  in its heaps, about 400 MB after the same scroll. A picture that fails to load, or that
  loads but cannot be decoded, offers Re-download: the blob is fetched again from a peer
  (`api::refetch_blob_bytes`) and `Pictures::replace` keeps those bytes for the ticket, so
  the picture is decoded from them again after being released.
- `cache.rs`: profiles, the sizes of images whose blobs are stored, quoted posts, post
  counts and bookmark state, the users offered for mentions, and the media players by
  blob ticket, shared by all views; the post actions run here so every card of a post
  updates. Avatars load as automatic downloads of at most 5 MB, not in the slots of the
  downloads the user asks for. On each feed update, quoted and reposted posts that were
  not stored are looked up again, one lookup at a time and still shown as missing
  meanwhile; profiles that were not stored and avatars that failed to load are asked for
  again at most every 2 minutes. Counts that failed to load are loaded again when their
  posts are next shown. The users offered for mentions are read again after a follow,
  unfollow, block or mute. Reposts and quotes count the posts they show among the shown
  posts whose engagement is reloaded, as do the Activity page's cards.

## Findings

Verified on Linux (GNOME, on native Wayland and on X11 through XWayland) and on an
Android 16 emulator, with screenshots of the running client fed by the demo peer, and with
the headless tests.

What works well:

- **Driving the node.** No glue beyond `bridge.rs`: every operation is an `api::*` call, and
  events, confirmations, restart and shutdown map directly onto GPUI.
- **Feed and images.** A virtual list with mixed row heights, pagination, scrollbar,
  avatars, PNG/JPEG/GIF images fetched from a peer, the "Load" button for images above the
  10 MB automatic limit, wrapped long text, right-to-left text.
- **Text input.** Typing, the mention list, arrow keys, Enter, Escape and Shift+Enter all
  pass headless tests, as does IME composition through GPUI's input-handler protocol
  (marked text, commit, UTF-16 ranges against UTF-8 text). Marked text emits no `Change`
  event; only the commit does.
- **Components.** gpui-kit supplies most of what the app needs: inputs, buttons, avatars,
  popovers, chat bubbles, a message scroller, themes, and a headless UI test harness.
  Switching the engine to `gpui-fast` is a single Cargo feature.
- **Selectable text.** Dragging over post or message text selects it and the copy shortcut
  copies it (headless test). The text view parses Markdown, so `util::body_markdown`
  escapes the text per CommonMark 0.31.2: ASCII punctuation is backslash-escaped (§2.4),
  line breaks become hard breaks (§6.7) and web addresses become autolinks (§6.5). A test
  passes Markdown-looking input through the real parser and checks the rendered text.
  Leading indentation is not kept, and a blank line between paragraphs copies as a single
  line break.
- **Interface scale.** GPUI's rem makes a browser-style zoom cheap: one font size in the
  theme scales gpui-component's controls and every length given in rems, and the
  breakpoints compare the window width with rems, so a larger size moves to the narrow
  layout as a zoomed browser does. Lengths given in pixels need converting, and
  gpui-component's avatars (pixel sizes) need overriding. Checked on the Android
  emulator from 75% to 200% on the welcome and Preferences pages: at 200% a phone is
  about 200 logical pixels wide, and they fit once three rows were made to wrap; the
  other pages were not looked at at large sizes. A headless test checks the sizes, the
  layout switch and the keys.
- **Notifications.** GPUI has system notifications of its own:
  `show_system_notification` posts through notify-rust on Linux (the D-Bus connection
  stays open while the notification is shown, so GNOME does not close it at once), and
  through the macOS and Windows notification centers. Its test platform records them, so
  headless tests check what is shown, from real messages between two nodes and from
  emitted events, without posting a real notification. On a real desktop they are
  untried.
- **Links and single instance.** GPUI delivers opened URLs on macOS only; on Linux and
  Windows `register_url_scheme` is unimplemented and `on_open_urls` never fires, so the
  client registers the scheme and hands links between launches itself on Linux. Headless
  tests check how links are read, a link opening a profile whose Follow then goes through
  the device the link names between two real nodes, the hand-off between launches on a
  private `dbus-daemon` (never the session bus), and the desktop entry (checked with
  `desktop-file-validate`). Registering with the desktop and opening a link from a browser
  are untried, as is Windows, where the client neither registers the scheme nor stays
  single; macOS would need an app bundle declaring the scheme.
- **Size of the code.** The client is about 24,600 lines of Rust, tests included, plus
  the 230-line demo peer, the 1,400-line vendored video player and the 13,200 lines
  (Rust and Java) of the vendored gpui-mobile fork.

Problems and gaps:

- **Android.** Android is a required platform for Proscenium in the long run, so this is
  the gap that weighs most. Neither GPUI nor gpui-kit ships an Android platform. The
  third-party [gpui-mobile](https://github.com/itsbalamurali/gpui-mobile) implements one
  for Android and iOS: wgpu (Vulkan or GL), cosmic-text, IME through an
  `InputConnection`, and a file picker. The client carries an Android-only fork of it in
  `vendor/gpui-mobile`, taken when upstream was on `gpui-pre` 0.3.12 and moved since to
  `gpui` 0.3.0, which upstream uses now too (its README lists the changes). The fork leaves out iOS, gpui-mobile's UI components and
  its optional packages (camera and the rest), brings back the Android halves of runtime
  permissions and notifications, adds the keyboard inset, opening URLs, the system
  clipboard, camera frames, saving documents and video playback, and keeps the Java half
  of the platform (nine files) beside the Rust. Every gpui-kit upgrade that moves GPUI means
  moving the fork too.
  On the x86_64 Android 16 (API 36) image in Android Emulator 37.3.10, the current client
  runs from the APK that `android/build.sh` builds:
  - Seen working: the node starts; the terms, welcome, recovery phrase, profile setup and
    Stage pages; the narrow layout's bottom bar with all its icons and its More menu;
    taps; typed text; the soft keyboard; copying and pasting through Android's clipboard
    (a paste after restarting the app shows the text copied before); and emoji.
  - An earlier build (gpui-kit 0.10 and upstream gpui-mobile, with gpui-mobile's example
    Gradle project) also showed the feed with avatars and images fetched from the demo
    peer over iroh, CJK and Hebrew text, touch scrolling, and a direct message sent and
    answered. The current build has not been fed by the demo peer.
  - The soft keyboard: upstream reports only the safe area and leaves the keyboard inset
    (`ime`) at zero, and with edge-to-edge (target SDK 35 and up) Android does not resize
    the window either, so the keyboard covered the bottom of the window. The fork passes
    `WindowInsets.Type.ime()` from a window-insets listener in `GpuiInputActivity` to the
    native side as GPUI's `ime` inset; the root view's padding by `Window::insets()` then
    keeps the page and the bottom bar above the keyboard. A focused input low on a page
    that does not scroll can still end up under the bottom bar when the keyboard is tall.
  - Emoji: Android 16's own emoji font is COLRv1, which the text system cannot draw;
    gpui-mobile falls back to a color-bitmap Noto Color Emoji in the APK's assets.
  - The monospace font. Android 16 has none of the families GPUI falls back to for a
    missing one (Roboto is its only Latin UI family), and GPUI panics when it finds none.
    gpui-component checks whether the theme's default monospace family (DejaVu Sans
    Mono) is installed by resolving it, which therefore crashed the app at startup. The
    fork's text system resolves `.ZedSans`, one of GPUI's fallbacks, to the system UI font,
    so the check finds DejaVu Sans Mono and its alternates missing and the theme draws
    monospace text in `.SystemUIFont` (Roboto).
  - The microphone permission. The fork asks for `RECORD_AUDIO` directly
    (`android::permissions`, from upstream's `permission_handler`): `NativeActivity` does
    not receive `onRequestPermissionsResult`, so a translucent `GpuiPermissionActivity`
    asks and hands the answer back to a thread of its own, since blocking the event loop
    while Android pauses the activity would deadlock. Checked with a build that asked at
    startup: the system dialog shows over the app; "Don't allow" fails with "Microphone
    permission is required", a second denial and every later request with the one pointing
    to Android's settings, without a dialog; "While using the app" resolves, and so does
    every later request without a dialog. Creating a stage, raising a hand and calls have
    not been tried on Android.
  - Notifications. The fork implements GPUI's `show_system_notification` and
    `dismiss_system_notification` from upstream's `notifications` package, on a channel
    named Default with the system's info icon. Checked with a build that posted test
    notifications at startup: the app asks for `POST_NOTIFICATIONS` over the welcome page;
    after "Allow" the notifications show in the shade under the app's name, one posted
    with the tag of a shown one replaces it, a dismissed one goes away, and a tap brings
    the running app back to the front and clears the notification. After "Don't allow"
    Android drops them and the app runs on. A tap is not reported to the app, and a
    notification from a real message has not been seen there.
  - `proscenium://` links. The client's manifest has an intent filter for them on
    `GpuiActivity`, and the fork hands the URL of the intent that started the activity,
    and of each later one (`onNewIntent`), to GPUI's `on_open_urls`. Checked with `am
    start -a VIEW -d`: a link while the app was stopped started it on the profile, one
    while it ran in the background brought the same process to the front on the next
    profile, and a link to no profile was logged and ignored.
  - The QR scanner. The client's manifest declares the camera not required, and without
    one a link code can still be pasted. Upstream's `camera` package gives a preview and
    `take_picture`, not frames, so the fork streams frames from Camera2 to the app
    (`android::camera`), which decodes them in Rust. `rxing` reads codes that `rqrr` did
    not: of the emulator's camera picture of a profile code, `rqrr` read 2 of 13 scalings
    and `rxing` all of them. Checked with the emulator's virtual scene camera
    (`-camera-back virtualscene`, a code as the wall poster): the camera permission asked
    on the first Scan, "Don't allow" giving "Camera permission denied"; the picture
    upright and in colour; a profile code read into the confirmation; a code that is not a
    link code opening the paste dialog with "Not a device link code."; Back closing the
    scanner and the camera; and the camera closed while the app is in the background and
    opened again on its return. The picture in landscape is unchecked: the virtual scene
    turns with the emulated device and lost the poster.
  - Configuration changes. The activity handles every configuration change itself
    (`configChanges` in the manifest), including the language, font size and bold text,
    and the SIM card: a recreated activity would end the process, as the platform quits
    on Destroy.
  - Back. The fork hands Back to GPUI as the Escape key and leaves the app only when
    nothing consumed it. Targeting API 36, Android 16 sends predictive back to the
    activity instead of `KEYCODE_BACK` unless it opts out, which the client's manifest
    does (`android:enableOnBackInvokedCallback="false"`); otherwise Back left the app
    from an open scanner, dialog or prompt. Leaving the app moves its task to the back,
    as GPUI cannot start again in the same process. Checked: Back closes the scanner
    and a dialog with its keyboard, and then leaves the app, which comes back as it was.
  - Saving files. Android's save dialog (`ACTION_CREATE_DOCUMENT`) returns a `content://`
    document, not a path, and a path is all `App::prompt_for_new_path` can return, so the
    fork answers that prompt with an error and offers `document_picker::create_document`
    instead: it asks in the same dialog and hands back the document open for writing (mode
    `wt`), which `save_attachment` writes and closes. The document's type is the
    attachment's MIME type if it is well formed (RFC 6838 §4.2), else
    `application/octet-stream`; Android requires a concrete type. Checked by saving a
    posted picture: the dialog opens in Downloads with the file's name, the saved file
    matches the original byte for byte, a second save of the same name becomes `name
    (1).png`, and Back in the dialog saves nothing and shows no error.
  - Opening URLs (links in posts) starts an `ACTION_VIEW` intent; it has not been
    exercised, as that needs a post with a link.
  - Pull-to-refresh, haptics and the audio output choice, checked on the API 36 emulator
    with `adb shell input`: the pull indicator follows the finger and turns to "Release
    to refresh" past 80 px, and the release refreshes and vibrates with the impact
    waveform (`dumpsys vibrator_manager` lists 43 ms at amplitude 50 for the app); the
    emulator lists one communication device, Speaker, and choosing it sets Android's
    communication device for the app (`AudioDeviceBroker`). The success pulses of a
    scanned code, the picker in a call and Re-download were not tried there: the
    emulator has no camera picture of a code, no call and no broken blob.
  - The API 36.1 and 37 images abort surfaceflinger every few seconds in the guest gralloc
    mapper (`Assertion failed: !rcEnc->featureInfo()->hasReadColorBufferDma`), with every
    GPU mode and on emulator 37.2.13 and 37.3.10 alike. The API 36 image does not.
  - A debug build crashes in the emulator's Vulkan driver (`vulkan.ranchu.so`, in
    `vkSetDebugUtilsObjectNameEXT`). GPUI creates its wgpu instance with
    `InstanceFlags::default()`, which turns on validation and debug labels when
    `wgpu-types` is built with debug assertions. `android/build.sh` builds it without them.
  - The soft keyboard's enter key comes to GPUI as an `enter` keystroke (the fork's
    `text_input`), and shows the focused input's action: Send in a conversation, a line
    break in the post composer.
  - Video and audio. GStreamer stays out of the Android build (`gpui-video-player` is a
    desktop dependency); the fork plays through `MediaPlayer` instead (see Video below).
    Checked in the composer with an H.264/AAC MP4, a VP8/Vorbis WebM, an Ogg Vorbis sound
    and an MP4 whose display matrix turns it a quarter: the picture shows in place with
    exact colours (red and blue bars converted to 255,0,0 and 0,0,255; VP8 colour bars
    within 3 of ffmpeg's), the turned clip upright in a portrait box, and the clock runs.
    Pause holds the position, a seek while paused stays paused, a seek or Play after the
    end plays again, Close ends it, Mute sets the track to -inf dB and half volume to -6
    dB (AudioFlinger's track table), Home pauses it (and it stays paused on return, with
    its last frame), and starting a sound pauses the video, through audio focus. The
    emulator has no sound output, so nothing was heard, and a played post (rather than
    the composer's attachments) has not been tried.
  - The node's own JNI code (`audio/android.rs`) reaches the JVM through `ndk_context`,
    which android-activity 0.6.1, the base of gpui-mobile, initializes (`src/init.rs`).
- **Video.** `gpui-video-player` 0.1.3 (GStreamer, frames painted by GPUI) is built for
  `gpui` 0.2 or `gpui-pre` 0.3.9, so it is vendored in `vendor/gpui-video-player`, moved to
  `gpui` 0.3.0 (its README
  lists the changes). GStreamer decodes into NV12 in an appsink on a worker thread; on
  Linux and Windows each frame is converted to BGRA on the CPU (`yuv`) and painted as a
  new `RenderImage`, the previous one evicted from the sprite atlas. Only macOS hands
  frames to the GPU without the atlas (`CVPixelBuffer` and `paint_surface`). That is
  fine for attachments but not for a stage or a call. The headless tests play real VP8
  and Vorbis clips encoded with GStreamer's test sources (video frames go through the
  conversion and painting in the test window) and seek by clicking along the seek bar;
  playback on a real desktop and real sound output are untried. A video scrolled out of
  view keeps playing, as one in a web page does, until paused, closed or the page
  changes. There is no fullscreen, and nothing streams: each file plays from a complete
  copy of its blob on disk. Frames are converted with the range and matrix of the
  colorimetry GStreamer reports for the stream (the published player converted every
  frame as BT.709 full range); the vendored crate's tests check that red clips tagged
  BT.709, and VP8 clips (BT.601), convert to red.
  On Android, upstream gpui-mobile's `video_player` package overlays a native view, which
  would neither scroll nor clip with the page nor sit under GPUI's dialogs. The fork's
  `android::media_player` instead plays with `MediaPlayer` on a thread of its own (it
  answers on that thread's looper; the native side reads a snapshot of its state without
  waiting) and has it decode into an `ImageReader` (`YUV_420_888`). Each frame's planes
  are copied out with their crop and the chroma layout found from the buffers' addresses
  (planar, NV12 or NV21). The client converts them to BGRA with the `yuv` crate, picking
  the matrix and range from the track's `KEY_COLOR_STANDARD` and `KEY_COLOR_RANGE`
  (without them: limited range, BT.709 from 720 lines up and BT.601 below), turns them
  by the rotation `MediaMetadataRetriever` reports (a surface does not apply it), and
  paints each as a new `RenderImage`, as on Linux. The `yuv` crate's 4:2:0 conversion
  from an interleaved plane walks whole rows and leaves out a last row shorter than the
  stride, without an error, while Android's buffers may end with their last pixel, so the
  planes are padded to whole rows. Playing asks for audio focus (`USAGE_MEDIA`) and
  pauses on losing it, and the activity pauses every player when it is paused.
- **Stage and calls.** The node captures, encodes and plays their audio itself (cpal and
  Opus, `audio/` and `stage/`), so the client only adds their UI. That UI is tested from
  the node's events alone: creating or joining a stage, or placing or answering a call,
  opens the system's default microphone and speakers, and the node has no stand-in device
  that would let a headless test do it. Neither has been used with real audio.
- **Fonts.** The default UI font on Linux had no bold face on the test machine, and text
  in scripts without an installed font (CJK here) renders as boxes. On Android the system
  fonts cover both.
- **Native verification is still manual.** The headless tests do not cover a real OS IME,
  the file picker (xdg-desktop-portal on Linux), animated GIF playback, scrolling feel or
  native Wayland. The DM screens, the narrow layouts and the image sizing have been
  exercised by touch on the Android emulator, not yet by hand on desktop. The profile page
  is tested headlessly against a real node (paging the own posts, an unreachable user,
  following without a known device, clicking an author and the own avatar) and against a
  peer (unfollowing, answering the prompt, muting and blocking take the peer's post out of
  the feed; blocking keeps the peer's stored post unless asked to delete it), but not yet
  by hand. Direct messages are tested headlessly between two real nodes:
  a message typed and sent with Enter is delivered, the peer's read receipt, reply and
  later message arrive, a read receipt goes back only while the window is active, and
  typing signals travel both ways, and a picked picture is sent without text. A message to a user with no known device shows as
  failed after the timeout and can be retried. The timeouts run on the test clock. Also
  tested headlessly against real nodes, not yet by hand: threads (opened from a post's
  age, a quote or a reply's context, replies oldest first, a reply written there reaching
  the feed, a reply its author deleted leaving thread and feed), the profile's media
  filter, Copy, the QR dialog and follows lists, editing the own profile with an avatar, pasted images
  and dropped files in the composer, the lightbox and Save as, playing, pausing,
  seeking, muting and closing videos and sounds, and the feed's Top button.
  The clipboard image and the file drop come from the test platform; whether the Linux
  platform delivers a pasted image or a drop from a file manager is untried.
- **Build weight.** The debug binary is about 1.3 GB and the first build compiles the
  whole GPUI stack.
- **TLS provider.** iroh runs on aws-lc-rs (`tls-aws-lc-rs`): ring has no post-quantum key
  exchange, and rustls 0.23.48 deprecates its ring provider. The workspace's `iroh`
  dependency leaves out the default `tls-ring`, because iroh uses ring whenever that
  feature is on. With aws-lc-rs, rustls offers X25519MLKEM768 (X25519 combined with
  ML-KEM-768) first and X25519 to peers without it. The `node` crate installs the same
  provider (`iroh::tls::default_provider`) for reqwest, so QUIC, relays and HTTPS use one
  provider; `setup::tests::quic_handshakes_negotiate_post_quantum_key_exchange` checks the
  negotiation. iroh-blobs is built without its `rpc` feature, which adds noq's ring
  provider, so ring is not compiled. aws-lc-sys builds its C library for every target,
  the Android ones with the NDK's clang.

GPUI behaviours worth knowing when writing more of this:

- The test executor is deterministic and does not wait for other threads. To test views
  against the node, whose work finishes on its Tokio runtime, call
  `executor().allow_parking()` and alternate `run_until_parked` with short sleeps until
  the expected state appears (`test_node::wait_until`).
- A new window on the test platform stays inactive until `Window::activate_window`; on
  desktop and Android the platform reports activation.
- `gpui_kit::open_window` wraps the view in a `Root` and returns the view's entity beside
  the window handle; the handle does not downcast to the view.
- Events a view emits are delivered when the outermost update ends. In tests, run each
  user action in its own `update_window` (see `act` in `composer.rs`).
- A capture-phase action handler swallows the action only with `cx.stop_propagation()`.
- With edition 2024, a helper returning `impl IntoElement` captures the `&mut Context`
  borrow unless it is declared `+ use<>`.
- `img` turns an auto width or height into the image's natural size, then applies `max_w`
  and `max_h` to each side separately, without keeping the aspect ratio. To scale an image
  down with its container, `post.rs` draws it `size_full` inside a box with the fitted
  width (`util::fit`), `max_w_full` and the image's `aspect_ratio`.
- A column measures a child that sizes to its content (`flex_none` and aligned to the
  start, like gpui-component's `Bubble`) at its max-content width, where percentage maximum
  widths do not apply. A box narrowed by `max_w_full` inside it leaves the child as tall as
  the box would be at full width. In a row the child's width is settled first, so image
  boxes and message bubbles sit in an `h_flex`.
- Simulating input on a GNOME desktop with XTest triggers the Remote Desktop consent
  prompt. Use the headless test platform instead.
- `ListState::splice` keeps the item at the top of the view in place, so items inserted
  above it are scrolled out of view even when the list sits at its very top. Lists that
  should show new items at the top have to scroll back with `scroll_to` themselves.
- An `on_drop` handler runs only while its element's hitbox is hovered when the drop's
  mouse-up arrives. In a test, a click that leaves the pointer over a text area followed
  directly by a file drag does not reach the composer around it; a plain pointer move
  first, as a real pointer makes, does.
- gpui-component's `Button` does not register its id with the test harness, so the tests
  click elements made with `div().id(..).test_support()` instead.
- gpui-component's `Textarea::on_paste` sees the clipboard item before the text is
  inserted and can take it, which is how pasted images become attachments.
