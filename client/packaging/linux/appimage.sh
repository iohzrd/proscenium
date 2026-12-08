#!/usr/bin/env bash
# Builds the Linux AppImage of the client:
#
#   client/packaging/linux/appimage.sh
#
# Writes target/packaging/Proscenium-<version>-x86_64.AppImage. Downloads linuxdeploy (a
# pinned release, checked against its hash) into target/packaging on first use.
#
# The AppImage runs on a system with GStreamer and its base and good plugins, which play
# video and audio attachments: GStreamer, GLib and the libraries they load are the
# system's, not bundled, since the plugins GStreamer loads from the system must match
# them. ALSA, D-Bus, systemd and the X and graphics libraries are the system's as well.
# What is bundled is the client and the few libraries a desktop may lack (xkbcommon).
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
client=$(cd "$here/../.." && pwd)
root=$(dirname "$client")
out=$root/target/packaging
arch=$(uname -m)
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' "$client/Cargo.toml" | head -n 1)

linuxdeploy_release=1-alpha-20251107-1
declare -A linuxdeploy_sha256=(
    [x86_64]=c20cd71e3a4e3b80c3483cef793cda3f4e990aca14014d23c544ca3ce1270b4d
)
[ -n "${linuxdeploy_sha256[$arch]:-}" ] || { echo "no linuxdeploy for $arch" >&2; exit 1; }

mkdir -p "$out"
linuxdeploy=$out/linuxdeploy-$linuxdeploy_release-$arch.AppImage
if [ ! -x "$linuxdeploy" ]; then
    curl -sSfL -o "$linuxdeploy.part" \
        "https://github.com/linuxdeploy/linuxdeploy/releases/download/$linuxdeploy_release/linuxdeploy-$arch.AppImage"
    echo "${linuxdeploy_sha256[$arch]}  $linuxdeploy.part" | sha256sum -c --quiet
    chmod +x "$linuxdeploy.part"
    mv "$linuxdeploy.part" "$linuxdeploy"
fi

cargo build --release --locked --manifest-path "$client/Cargo.toml" --bin proscenium

appdir=$out/AppDir
rm -rf "$appdir"
mkdir -p "$appdir"
cp "$client/assets/icon.png" "$out/com.proscenium.app.png"

excluded=(
    'libgst*' 'liborc-*' 'libglib-2.0*' 'libgobject-2.0*' 'libgmodule-2.0*' 'libgio-2.0*'
    'libffi*' 'libpcre2-*' 'libmount*' 'libblkid*' 'libunwind*' 'libdw*' 'libelf*'
    'libasound*' 'libsystemd*' 'libdbus-*' 'libdrm*' 'libz.so*' 'libzstd*' 'liblzma*'
    'libbz2*' 'libXau*' 'libXdmcp*'
)
exclude_args=()
for library in "${excluded[@]}"; do
    exclude_args+=(--exclude-library "$library")
done

# Without FUSE (as in containers) linuxdeploy runs extracted.
export APPIMAGE_EXTRACT_AND_RUN=1
# The libraries come stripped from the system's packages, and linuxdeploy's own strip
# cannot read those of newer toolchains (a `.relr.dyn` section).
export NO_STRIP=1
cd "$out"
LDAI_OUTPUT="Proscenium-$version-$arch.AppImage" "$linuxdeploy" \
    --appdir "$appdir" \
    --executable "$root/target/release/proscenium" \
    --desktop-file "$here/com.proscenium.app.desktop" \
    --icon-file "$out/com.proscenium.app.png" \
    "${exclude_args[@]}" \
    --output appimage
echo "$out/Proscenium-$version-$arch.AppImage"
