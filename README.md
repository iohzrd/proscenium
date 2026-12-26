# Proscenium

A peer-to-peer social network with no central server, no accounts and no passwords. Every user runs their own node: your posts, profile and follows are stored on your devices and go straight to the people who follow you. Built with [Iroh](https://iroh.computer/) and [GPUI](https://www.gpui.rs).

> **Alpha software.** Expect breaking changes, data loss and rough edges.
>
> **Not an anonymity network.** Peers connect to each other directly and can see your IP address.

## Features

- Posts with pictures, video and files; replies, reposts, quotes, likes and bookmarks
- Public, Listed (approved followers) and Private (mutual follows) profiles
- End-to-end encrypted direct messages
- 1:1 voice calls and live audio rooms
- One identity on several devices, backed up as a 24-word recovery phrase
- Works offline and syncs when peers are available
- Optional discovery servers for search, trending hashtags and finding people

It runs on Linux, macOS, Windows and Android.

## Install

Download a build from the [releases page](https://github.com/iohzrd/proscenium/releases).

- **Linux**: the AppImage needs GStreamer with its base and good plugins.
- **macOS**: the app is not notarized; open it with Control-click, Open.
- **Windows**: the installer is not signed, so SmartScreen warns before the first start.

## Build from source

With stable [Rust](https://www.rust-lang.org/tools/install):

```bash
cargo run --release
```

[docs/building.md](docs/building.md) lists the libraries this needs on each system, and covers packages and Android.

## Documentation

- [How it works](docs/protocol.md): identity, sync, messages, calls, stages and linked devices
- [Discovery server](docs/server.md): running your own, its configuration and API
- [Building](docs/building.md): prerequisites, packages, Android and versions
- [Client](client/README.md): the app's code, data directory and checks
- [Terms of use](docs/terms-of-use.md) and [privacy policy](docs/privacy-policy.md)

## License

[MIT](LICENSE)
