# Building

## Prerequisites

- [Rust](https://www.rust-lang.org/tools/install) (latest stable)
- On Linux, the GStreamer 1.x libraries, which play video and audio attachments: gst-plugins-base, -good for VP8/WebM, and -bad or -libav for other formats. On macOS and Windows, [alhazen-core](https://github.com/alhazen-rs/alhazen-core) plays them with the system's decoders and pure-Rust ones, with nothing to install; building it needs `nasm` on x86-64 (`brew install nasm`, `choco install nasm`).

On Debian or Ubuntu, the libraries to build with:

```bash
sudo apt-get install libasound2-dev libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev \
  libunwind-dev libfontconfig-dev libxcb1-dev libxkbcommon-dev libxkbcommon-x11-dev
```

## The client

```bash
cargo run
```

The client (`client/`, crate `proscenium`) is the workspace's default member. [client/README.md](../client/README.md) describes how it is built, its data directory, a demo peer that fills an empty identity, and its checks.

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
client/android/build.sh bundle              # release app bundle for Google Play
adb install client/android/app/build/outputs/apk/debug/app-debug.apk
```

A release APK is signed when `PROSCENIUM_KEYSTORE` names a keystore, with `PROSCENIUM_KEYSTORE_PASSWORD`, `PROSCENIUM_KEY_ALIAS` and `PROSCENIUM_KEY_PASSWORD`; without them it is unsigned (`app-release-unsigned.apk`). An app bundle is signed the same way, and written to `client/android/app/build/outputs/bundle/release/app-release.aab`. Google Play takes it only if it is signed with the app's upload key, `proscenium-upload.jks` (alias `upload`), and its version is higher than that of every earlier upload; keep that keystore.

To view logs:

```bash
adb logcat -s proscenium
```

### Notes

- Network change detection does not work natively on Android with iroh -- the app polls `endpoint.network_change()` every 30 seconds to keep connectivity alive
- QR code scanning reads camera frames (Camera2); the CAMERA permission is asked on the first scan, and without a camera a link code can still be pasted
- Deep links use the `proscenium://` scheme: `profile/<pubkey>` and `post/<author>/<id>`
- App data, which holds the master and transport keys, is excluded from cloud backup and device-to-device transfer (`android:allowBackup="false"` and `res/xml/data_extraction_rules.xml`)
- The application ID is `app.identia.proscenium`; on Google Play, `com.proscenium.app` is taken. Earlier builds used `com.proscenium.app`, so this one installs beside them as a separate app, without their data

## Versions

- The client's version is `version` in `client/Cargo.toml`. The Android build reads it: `versionName` is the version and `versionCode` is `major * 1000000 + minor * 1000 + patch`, as for the Tauri app's builds. The Tauri app's releases went up to 0.2.52; the client continues from 0.3.0.
- The discovery server reports the date (UTC) and short hash of the commit it was built from, for example `2026.12.06+abc1234` (`.modified` when `server/`, `crates/protocol/`, `Cargo.toml` or `Cargo.lock` differed from that commit), at `/api/v1/info`. `scripts/server-version.sh` prints it, and `deploy-server.sh` and `provision-server.sh` build with it. A build without it reports `dev`.
- The library crates and the server take their version from `[workspace.package]` in `Cargo.toml`, which stays `0.0.0`: nothing reads it, and a version that never changes leaves the lockfile and build caches unchanged between commits.

## Terms of use and privacy policy

[docs/terms-of-use.md](terms-of-use.md) and [docs/privacy-policy.md](privacy-policy.md) are bundled into the app and shown from Preferences. The app shows them over every screen until they are accepted; the acceptance is stored with the terms' "Last updated" date, so a new date asks again, and "Delete all data" removes it. The app renders a Markdown subset (`#` and `##` headings, paragraphs, `- ` lists, no inline formatting); keep both files to that subset.
