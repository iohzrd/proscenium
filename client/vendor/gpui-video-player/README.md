# gpui-video-player (vendored)

A copy of [gpui-video-player](https://github.com/cijiugechu/gpui-video-player) 0.1.3 by
nemurubaka, MIT licensed (see `LICENSE`), taken from the crates.io package.

Changes from the published crate:

- Built only against Zed's `gpui`, pinned to 0.3.0, the GPUI of gpui-kit 1.1. The
  `gpui` 0.2 and `gpui-pre` backends and the `gpui`/`gpui-pre` features are gone.
- The manual `IntoElement` impl for `VideoElement` is removed: GPUI implements
  `IntoElement` for every `Element`.
- The unused `gstreamer-base` dependency is dropped; the others are at their latest
  versions.
- `VideoOptions::audio_sink` chooses the audio sink, so tests can send sound nowhere.
- `VideoElement::fill` sizes the element to its parent, so it can narrow with a column.
- Dropping the last handle of a `Video`, and pausing or resuming it, log a GStreamer state
  change failure instead of panicking.
- Frames convert to BGRA with the range and matrix of the appsink caps' colorimetry
  (`color.rs`). The published crate tried BT.709 full range first, which fails only on a
  size error, so every frame was converted as full range and limited-range video lost
  contrast and saturation.
- The examples, the bundled clips and the crate-level docs are not copied.

The macOS path (`CVPixelBuffer` and `paint_surface`) is kept as published but is not built
or tested here. It still declares every frame full range
(`kCVPixelFormatType_420YpCbCr8BiPlanarFullRange`).

## Checking

The crate is a path dependency of the client, not a workspace member, so `cargo clippy`
and `cargo test` in the client neither lint nor test it. Check a copy that has its own
workspace and the client's lockfile:

```sh
cp -r vendor/gpui-video-player /tmp/gvp && echo '[workspace]' >> /tmp/gvp/Cargo.toml
cp Cargo.lock /tmp/gvp/
cd /tmp/gvp && cargo clippy --all-targets -- -D warnings && cargo test
```

The tests need GStreamer with `videotestsrc`, `videoconvert`, `vp8enc`, `vp8dec` and
`webmmux`.
