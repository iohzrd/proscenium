# gpui-mobile (Android-only fork)

The Android platform for GPUI from
[gpui-mobile](https://github.com/itsbalamurali/gpui-mobile) 0.1.0 by Balamurali
Pandranki, commit `5f6afdb570ac2d14f239c8b1e81e483392e9afdd` (2026-11-26). gpui-mobile
is offered under GPL-3.0-or-later, AGPL-3.0-or-later or Apache-2.0; this copy is used
under Apache-2.0, whose text is in `LICENSE-APACHE`. Every file changed here carries a
notice saying so, as section 4(b) of the license requires.

## Why a fork

The fork was taken when upstream pinned `gpui-pre` 0.3.12, while the client needed a
newer GPUI, and Cargo cannot link two copies of GPUI into one app. The client is now on
gpui-kit 1.1, which uses Zed's `gpui` 0.3.0, and so is this copy. Upstream moved to
`gpui` 0.3.0 too (`fc9bd57`, 2026-12-18), but it lacks most of the additions below
(the background service, playback into frames, camera frames, saving documents, the
permission request that does not block the event loop), so the copy stays.

## Changes from upstream

- **GPUI 0.3.0.** `gpui` and `gpui_renderer_wgpu` (still imported as `gpui_wgpu`) are
  Zed's 0.3.0 from crates.io. The `Platform` and `PlatformWindow` methods added since
  `gpui-pre` 0.3.12 have default implementations, and the wgpu renderer API that the
  Android window uses is unchanged. The fallback sprite atlas, used until the renderer
  exists, implements `PlatformAtlas::remove_where`, `texture_bytes` and
  `take_glyphs_invalidated`, the last as upstream's `fc9bd57` does: set when a glyph
  tile is removed, as in the wgpu atlas. It holds no textures, so `texture_bytes` is 0,
  which GPUI reads as unknown.
- **Text system.** `android::text_system` wraps `gpui_wgpu::CosmicTextSystem` and
  resolves `.ZedSans` (IBM Plex Sans, which GPUI does not bundle) to the system UI font
  when it is not installed. GPUI resolves a missing family to the first installed one of
  its fallback stack and panics when there is none, and Android 16 has none of them:
  Roboto is its only Latin UI family. gpui-component resolves the theme's default
  monospace family at startup to see whether it is installed, which panicked there.
- **Android only.** Removed: the iOS platform (`src/ios`), the UI components
  (`src/components`, `src/momentum.rs`), the feature-gated packages (`src/packages`:
  camera, notifications, permissions, sensors and the rest; parts of notifications and
  permissions are back, and a camera of a different kind, see below), `src/target_platform.rs`, `src/frame_demand.rs` (iOS display link), and the
  example app with its Java classes other than those listed below. The deep-link and
  media-session hooks in `jni.rs` that called into the packages are removed; opened URLs
  go to GPUI instead, see below. The host-driven entry point (`src/android/host.rs`,
  with `set_host_activity` and the keyboard restore in `jni.rs`) is removed too: the
  app starts through `android-activity`.
- **Java.** `java/dev/gpui/mobile` holds the platform's Java half, compiled into the
  app's APK: `GpuiActivity` (without the media session), `GpuiInputActivity`,
  `GpuiPathPicker`, `GpuiPlatformView` with only the `container` view type, the
  permission helpers `GpuiPermissions` and `GpuiPermissionActivity`,
  `GpuiNotifications`, and `GpuiCamera`, `GpuiMediaPlayer` and `GpuiBackgroundService`,
  which are new.
- **Soft keyboard inset.** `GpuiInputActivity` passes `WindowInsets.Type.ime()` from a
  window-insets listener to the native side, which reports it as the window's `ime`
  inset and through `keyboard_height()`. Upstream leaves it at zero, so with
  edge-to-edge layout the keyboard covers the bottom of the window.
- **The enter key.** The platform implements GPUI's `set_text_input_configuration`: the
  focused input's `TextInputAction` goes to `GpuiInputActivity.gpuiSetImeAction`, which
  gives the keyboard's enter key that action (`IME_ACTION_*`, the field not marked
  multi-line, as keyboards show a line break on the enter key of one whatever it asks)
  or a line break, restarting a shown keyboard's input. The enter key, as an editor
  action or a key event, and each line break in committed text come to GPUI as the
  `enter` key, as a hardware keyboard's does, for the focused element to take; upstream
  typed a newline instead (and sent Escape for Done), so submit-on-Enter never fired.
- **Runtime permissions.** `android::permissions` checks and requests one permission at
  a time, from upstream's `permission_handler` package (its Android half) with its Java
  helpers `GpuiPermissions` and `GpuiPermissionActivity`, cut down to that.
  `request_permission` returns a future and runs the blocking request on a thread of its
  own: upstream blocks the caller, and on the event loop's thread that deadlocks, since
  `android-activity` holds the Java UI thread in `onPause` until the event loop
  acknowledges the pause. The helper activity releases the caller as soon as the answer
  arrives, or when it ends without one. If the helper activity has not started within 5
  seconds (Android starts none for an app that has just left the foreground), the
  request ends as denied, where upstream waits forever and holds up every later request.
  The app's manifest declares `GpuiPermissionActivity`.
- **Notifications.** The platform implements GPUI's `show_system_notification` and
  `dismiss_system_notification` with `android::notifications` and its Java helper
  `GpuiNotifications`, from upstream's `notifications` package (its Android half), cut
  down to that. A notification's GPUI tag is its Android notification tag, so posting
  under the tag of a shown one replaces it. It goes on the channel `default` (named
  Default) with the app's drawable `ic_notification`, or the system's info icon if the
  app has none, and a tap reopens the app and is reported to
  `on_system_notification_response` with the tag: the tap's intent carries it as the
  extra `dev.gpui.mobile.NOTIFICATION_TAG` (each tag its own intent identifier, from
  Android 10, and request code, so pending intents of different tags stay apart), which `GpuiActivity.onNewIntent` passes to
  `nativeOnNotificationTapped` and the native side reads from the intent that started the
  activity; the event loop hands the tags over once GPUI listens. Action buttons are not
  shown.
  `request_permission` asks for `POST_NOTIFICATIONS` from Android 13 and resolves to
  granted before it. The app's manifest declares the permission.
- **Running in the background.** `android::background` starts and stops the foreground
  service `GpuiBackgroundService`, which is new. The service does no work: while it
  runs, Android neither freezes nor readily ends the process, so the event loop and the
  app's threads keep running after the activity left the screen. Its ongoing
  notification, on the channel `background` at low importance, carries the texts the
  app passes and reopens the app. The service is not started again after the process
  died, and stops when the app's task is removed. From Android 11 a process off screen
  records only silence unless a foreground service of the microphone type runs that
  entered the foreground while the app was on screen, so `start` takes `microphone`:
  the service enters the foreground again with the microphone type (with special use
  from Android 14) while the app records, and without it afterwards. Where Android
  refuses the type (Android 14 without `RECORD_AUDIO` granted, or the app off screen)
  the service runs without it rather than stop. A change to a running service goes to
  it directly rather than through `startForegroundService`, which Android 12 refuses an
  app off screen; a service that cannot enter the foreground again keeps its type and
  posts the new texts. The app's manifest declares the service with its
  `foregroundServiceType` (`specialUse|microphone`) and the matching permissions.
- **Sensitive screens.** `android::sensitive::set` protects a secret on the screen
  (a recovery phrase): `GpuiInputActivity.gpuiSetSensitive` sets `FLAG_SECURE` on the
  activity's window, which keeps it out of screenshots, recordings and the thumbnail of
  Recents, and gives the keyboard `IME_FLAG_NO_PERSONALIZED_LEARNING` and, for text,
  `TYPE_TEXT_FLAG_NO_SUGGESTIONS`, restarting a shown keyboard's input; `set(false)`
  undoes both.
- **Opened URLs.** The data URI of the intent that started the activity, and each one
  `GpuiActivity.onNewIntent` passes to `nativeOnDeepLink` on the UI thread, is queued;
  the event loop hands the queue to GPUI's `on_open_urls` once GPUI registered it.
  Upstream's `deeplink` package keeps the latest link for the app to ask for instead.
  The app's manifest declares the intent filter.
- **Camera frames.** `android::camera` hands the frames of a camera to the app, which
  reads QR codes from them. `GpuiCamera` (Camera2) opens the back camera, or else the
  first, and streams `YUV_420_888` at the size closest to 1280x720 into an
  `ImageReader` with continuous autofocus; each frame's planes are copied with their
  strides, along with the clockwise rotation that turns it upright on the screen as
  it is now (from `SENSOR_ORIENTATION` and the display's rotation, as the Camera1
  `setDisplayOrientation` sample computes it) and whether it is mirrored. The app
  draws them. `GpuiActivity` closes the camera in `onPause` and opens it again in
  `onResume` while it is wanted, and an error (the camera disconnected, a session
  that could not be configured) closes it and reaches the app. `request_permission`
  asks for `CAMERA`. Upstream's `camera` package gives a preview and
  `take_picture`, not frames.
- **Video and audio.** `android::media_player` plays a file with `MediaPlayer` and hands
  a video's frames to the app, which draws them; upstream's `video_player` package
  overlays a native view instead. `GpuiMediaPlayer` creates each player on a
  `HandlerThread` of its own, whose looper its callbacks arrive on, and posts every
  command there; the native side reads a snapshot of the state (playing, ended,
  position, length, error) that a command updates at once, so it never waits on that
  thread except while the file is prepared. A video decodes into a `YUV_420_888`
  `ImageReader`; each frame's planes are copied, padded to whole rows, with their crop
  rectangle and the chroma layout found from the buffers' addresses (planar, or
  interleaved U first or V first). The size of the frames and their colour standard and
  range come from the video track's `MediaFormat` (`MediaExtractor`), the rotation from
  `MediaMetadataRetriever`: frames drawn to a surface carry neither. `MediaPlayer`'s own
  size is already turned by the rotation. Playing asks for audio focus (`USAGE_MEDIA`)
  and pauses on losing it, and `GpuiActivity` pauses every player in `onPause`. A pause
  gives the focus up, so that an app it interrupted (a music player) may play again.
  `media_player::poster_frame` takes one frame for a video's poster with
  `MediaMetadataRetriever.getFrameAtTime` (the nearest sync frame, which Android turns
  upright), scaled down in Java to the box asked for and returned as ARGB pixels. A video
  larger than the box is decoded at the box's size with `getScaledFrameAtTime` from
  Android 8.1, rather than at full size first (33 MB for a 4K frame).
- **Picked files.** `GpuiPathPicker` copies each picked document into a directory of its
  own in the cache directory, as upstream does, since access to it ends with the pick.
  Upstream never removes the copies; here the app removes each with
  `android::document_picker::remove_copy` once it is done with it (a path that is not
  such a copy is left alone), and the first prompt of a process removes those earlier
  processes left, as Android stops the app without letting it remove them. Copies made
  for a request that was already answered are removed at once. The app sets the most
  bytes a document may have (`document_picker::set_max_file_size`): a larger one fails
  the prompt without being copied, by the size its provider reports, or once the copy
  passes the limit, rather than be copied whole for the app to refuse.
- **Saving documents.** `android::document_picker::create_document` asks where to save
  a new document with `ACTION_CREATE_DOCUMENT`, through `GpuiPathPicker` as for opening
  files, and resolves to it open for writing: the helper opens the returned URI with
  `openFileDescriptor(uri, "wt")` and detaches the descriptor, which becomes a
  `std::fs::File`. A document the helper cannot open is deleted. GPUI's
  `prompt_for_new_path` answers with an error, as such a document has no path; upstream
  answered `None`, as if the user had cancelled.
- **Background and lifecycle.** While the window cannot draw, the event loop blocks for
  up to 15 seconds with nothing due, not 1: queued and delayed tasks wake it themselves,
  and a foreground service may keep the process running all day. The loop's heartbeat is
  logged at trace level, not every 5 seconds at info. Of a pause and a resume that
  arrive before the loop handles either, the later one wins, where upstream handled them
  in a fixed order and could leave the window active in the background; and losing the
  surface (`term_window`) makes the window inactive through `set_active`, so GPUI's
  activation callback hears of it. Upstream also treats losing the input focus as going
  to the background; here focus only sets GPUI's active status (`set_focused`), so a
  window in split screen, in a freeform window or under the notification shade keeps
  drawing and stays visible.
- **Back.** When nothing in the app consumed Back (see `key_falls_through_to_activity`),
  `GpuiActivity.onBackPressed` moves the task to the back rather than finishing the
  activity: the event loop runs GPUI once per process, and an activity created again
  in the same process failed to start it (`must construct App on main thread`).
- **Later upstream commits.** Taken from upstream after the commit above: `f08d264`
  (2026-12-10), which opens `libandroid.so` to find `ANativeWindow_setFrameRate*`
  (looked up in the default namespace they were not found, so the request for a high
  frame rate was skipped), asks for the display's highest refresh rate at the current
  resolution, and gives the frame pacer and `refresh_interval` the active rate, read
  again on resume and on a configuration change. Its `device_api_level` is left out,
  see **API level** below. From `391d8b5`, only this: a clipboard item without text is
  not written, where it replaced the clip with an empty string.
  Taken on 2026-12-22, with the fork on `gpui` 0.3.0 like upstream:
  - `d919324`: the soft keyboard is asked for on the input proxy's next turn of the UI
    loop, and explicitly, so the first text field tapped after launch gets one.
  - `7c7d2a5`: a printable key of a hardware keyboard that nothing handled is typed into
    the focused input (`key_down_text`).
  - `c9fc280`: system fonts are mapped read-only instead of read onto the heap; the
    mapping helpers are private here.
  - `a6d4262`: two-finger touches also produce `PlatformInput::Pinch` (`src/pinch.rs`,
    unchanged).
  - `698c611` and `ea6fe47`: accessibility. `android::a11y` (from upstream's current
    file) attaches `accesskit_android`'s adapter to the content view, so TalkBack,
    UiAutomator and Appium see GPUI's elements that have an id and a role;
    `GpuiInputActivity` reports whether an accessibility client is connected and where
    the host view sits in the window, which the root node's bounds and transform use.
  Left out: `70549e9` (a reporter for JNI errors; its calls in `a11y.rs` are removed, and
  the app reports none), and `1e19318` (system bar styling on the UI thread), since the
  app does not call `set_system_chrome`.
- **API level.** `request_high_frame_rate` reads the device's API level with
  `AndroidApp::sdk_version()` (the `ro.build.version.sdk` property). Upstream calls
  `android_get_device_api_level`, which libc exports only from API 29 (the NDK's
  `android/api-level.h` defines it inline below that), so the library did not load on
  API 26 to 28.
- **URLs and the clipboard.** `open_url` starts an `ACTION_VIEW` intent, and the
  clipboard is the system `ClipboardManager`. Upstream logs URLs and keeps the clipboard
  inside the process.
- **Vibration.** `jni::vibrate` plays a one-shot waveform on the default `Vibrator`
  (`VibrationEffect.createWaveform`). Upstream's
  `vibration` package is left out with the other packages.
- **Dependencies.** Updated to the latest releases (`parking_lot` 0.13). The ones only
  Android code uses are Android-only; `ndk-context` and the `log` key-value features
  are dropped as unused.
- **Lints.** Clippy's fixes, an `allow` for a clippy false positive on a `const`
  thread-local in `frame_source.rs`, and the `platform_view` doc example marked `ignore`.

To bring back a removed part, copy it from the upstream commit above and adapt it.

## Checking

The crate is a path dependency of the client, not a workspace member, so `cargo clippy`
in the client does not lint it. Lint a copy that has its own workspace:

```sh
cp -r vendor/gpui-mobile /tmp/gm && echo '[workspace]' >> /tmp/gm/Cargo.toml
cd /tmp/gm && cargo clippy --target x86_64-linux-android --all-targets -- -D warnings
cargo test   # the host-runnable unit tests (fling guard, frame pacer)
```
