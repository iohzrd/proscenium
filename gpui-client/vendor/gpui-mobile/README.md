# gpui-mobile (Android-only fork)

The Android platform for GPUI from
[gpui-mobile](https://github.com/itsbalamurali/gpui-mobile) 0.1.0 by Balamurali
Pandranki, commit `5f6afdb570ac2d14f239c8b1e81e483392e9afdd` (2026-11-26). gpui-mobile
is offered under GPL-3.0-or-later, AGPL-3.0-or-later or Apache-2.0; this copy is used
under Apache-2.0, whose text is in `LICENSE-APACHE`. Every file changed here carries a
notice saying so, as section 4(b) of the license requires.

## Why a fork

Upstream pins `gpui-pre` 0.3.12, the GPUI of gpui-kit 0.10. The client is on gpui-kit
0.12, which uses `gpui-pre` 0.3.15, and Cargo cannot link two copies of GPUI into one
app. This copy is moved to 0.3.15.

## Changes from upstream

- **GPUI 0.3.15.** `gpui-pre` and `gpui-pre-wgpu` are 0.3.15. Nothing else needed to
  change for that: the `Platform` and `PlatformWindow` methods added in 0.3.13-0.3.15
  have default implementations, and the `gpui-pre-wgpu` API that the Android window uses
  is unchanged.
- **Android only.** Removed: the iOS platform (`src/ios`), the UI components
  (`src/components`, `src/momentum.rs`), the feature-gated packages (`src/packages`:
  camera, notifications, permissions, sensors and the rest), `src/target_platform.rs`,
  `src/frame_demand.rs` (iOS display link), the example app and its Java classes except
  the five below. The deep-link and media-session hooks in `jni.rs` that called into the
  packages are removed; `nativeOnDeepLink` only logs.
- **Java.** `java/dev/gpui/mobile` holds the platform's Java half, compiled into the
  app's APK: `GpuiActivity` (without the media session), `GpuiInputActivity`,
  `GpuiPathPicker`, and `GpuiPlatformView` with only the `container` view type.
- **Soft keyboard inset.** `GpuiInputActivity` passes `WindowInsets.Type.ime()` from a
  window-insets listener to the native side, which reports it as the window's `ime`
  inset and through `keyboard_height()`. Upstream leaves it at zero, so with
  edge-to-edge layout the keyboard covers the bottom of the window.
- **URLs and the clipboard.** `open_url` starts an `ACTION_VIEW` intent, and the
  clipboard is the system `ClipboardManager`. Upstream logs URLs and keeps the clipboard
  inside the process.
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
