# gpui-video-player (vendored)

A copy of [gpui-video-player](https://github.com/cijiugechu/gpui-video-player) 0.1.3 by
nemurubaka, MIT licensed (see `LICENSE`), taken from the crates.io package.

Changes from the published crate:

- Built only against `gpui-pre`, pinned to 0.3.15, the GPUI of gpui-kit 0.12. The
  `gpui` 0.2 backend and the `gpui`/`gpui-pre` features are gone.
- The manual `IntoElement` impl for `VideoElement` is removed: GPUI 0.3.15 implements
  `IntoElement` for every `Element`.
- The unused `gstreamer-base` dependency is dropped; the others are at their latest
  versions.
- `VideoOptions::audio_sink` chooses the audio sink, so tests can send sound nowhere.
- `VideoElement::fill` sizes the element to its parent, so it can narrow with a column.
- Dropping the last handle of a `Video`, and pausing or resuming it, log a GStreamer state
  change failure instead of panicking.
- The examples, the bundled clips and the crate-level docs are not copied.

The macOS path (`CVPixelBuffer` and `paint_surface`) is kept as published but is not built
or tested here.
