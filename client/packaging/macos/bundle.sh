#!/usr/bin/env bash
# Builds the macOS app of the client, a universal binary for Apple silicon and Intel, as
# a disk image:
#
#   client/packaging/macos/bundle.sh                  # both builds, then the disk image
#   client/packaging/macos/bundle.sh build <target>   # the build for one Rust target
#   client/packaging/macos/bundle.sh package          # the disk image, from both builds
#
# The release workflow makes the two builds on two machines at once. Runs on macOS with the Rust targets aarch64-apple-darwin and x86_64-apple-darwin. Writes
# target/packaging/Proscenium-<version>-macos.dmg. The app is signed ad hoc only, so
# Gatekeeper asks before its first start.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
client=$(cd "$here/../.." && pwd)
root=$(dirname "$client")
out=$root/target/packaging
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' "$client/Cargo.toml" | head -n 1)

targets=(aarch64-apple-darwin x86_64-apple-darwin)
package=true
case ${1:-} in
    '') ;;
    build) targets=("${2:?the Rust target to build}") package=false ;;
    package) targets=() ;;
    *) echo "unknown step: $1" >&2; exit 1 ;;
esac
# macOS has bash 3.2, where expanding an empty array is an error under `set -u`.
for target in ${targets[@]+"${targets[@]}"}; do
    cargo build --release --locked --manifest-path "$client/Cargo.toml" --bin proscenium \
        --target "$target"
done
[ "$package" = true ] || exit 0

app=$out/Proscenium.app
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
lipo -create -output "$app/Contents/MacOS/proscenium" \
    "$root/target/aarch64-apple-darwin/release/proscenium" \
    "$root/target/x86_64-apple-darwin/release/proscenium"
sed "s/@VERSION@/$version/g" "$here/Info.plist" > "$app/Contents/Info.plist"

iconset=$out/Proscenium.iconset
rm -rf "$iconset"
mkdir -p "$iconset"
for size in 16 32 128 256; do
    sips -z $size $size "$client/assets/icon.png" --out "$iconset/icon_${size}x${size}.png" >/dev/null
    double=$((size * 2))
    sips -z $double $double "$client/assets/icon.png" \
        --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
done
cp "$client/assets/icon.png" "$iconset/icon_512x512.png"
iconutil -c icns -o "$app/Contents/Resources/Proscenium.icns" "$iconset"

codesign --force --deep --sign - "$app"

dmg=$out/Proscenium-$version-macos.dmg
rm -f "$dmg"
staging=$out/dmg
rm -rf "$staging"
mkdir -p "$staging"
cp -R "$app" "$staging/"
ln -s /Applications "$staging/Applications"
hdiutil create -volname Proscenium -srcfolder "$staging" -fs HFS+ -format UDZO "$dmg"
echo "$dmg"
