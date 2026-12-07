#!/usr/bin/env bash
# Builds the Android APK of the GPUI client: the Rust library for each ABI, then the APK.
#
#   android/build.sh [debug|release] [ABI...]
#
# The ABIs default to arm64-v8a and x86_64 (the emulator). Needs the Android SDK with an
# NDK ($ANDROID_HOME, or ~/Android/Sdk; the newest NDK unless $ANDROID_NDK_HOME is set),
# the matching Rust targets (`rustup target add aarch64-linux-android x86_64-linux-android`)
# and Gradle. The APK is written to android/app/build/outputs/apk/<profile>/.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
client=$(dirname "$here")
# gpui-client is a member of the repository's workspace, which builds into its target/.
target_dir=$(dirname "$client")/target
export ANDROID_HOME=${ANDROID_HOME:-$HOME/Android/Sdk}
ndk=${ANDROID_NDK_HOME:-$(ls -d "$ANDROID_HOME"/ndk/* | sort -V | tail -n 1)}
bin=$ndk/toolchains/llvm/prebuilt/linux-x86_64/bin
api=26

profile=${1:-debug}
shift || true
abis=("$@")
[ ${#abis[@]} -eq 0 ] && abis=(arm64-v8a x86_64)

cargo_profile=()
case $profile in
    debug) ;;
    release) cargo_profile=(--release) ;;
    *) echo "unknown profile: $profile" >&2; exit 1 ;;
esac

for abi in "${abis[@]}"; do
    case $abi in
        arm64-v8a) target=aarch64-linux-android clang=aarch64-linux-android ;;
        x86_64) target=x86_64-linux-android clang=x86_64-linux-android ;;
        armeabi-v7a) target=armv7-linux-androideabi clang=armv7a-linux-androideabi ;;
        *) echo "unknown ABI: $abi" >&2; exit 1 ;;
    esac
    triple=${target//-/_}
    env "CC_$triple=$bin/$clang$api-clang" \
        "CXX_$triple=$bin/$clang$api-clang++" \
        "AR_$triple=$bin/llvm-ar" \
        "CARGO_TARGET_${triple^^}_LINKER=$bin/$clang$api-clang" \
        ANDROID_NDK_HOME="$ndk" ANDROID_NDK_ROOT="$ndk" \
        cargo rustc --manifest-path "$client/Cargo.toml" --lib --crate-type cdylib \
        --target "$target" "${cargo_profile[@]}" \
        `# The emulator's Vulkan driver crashes on the object names wgpu sets in debug builds.` \
        --config 'profile.dev.package.wgpu-types.debug-assertions=false'
    mkdir -p "$here/app/src/main/jniLibs/$abi"
    "$bin/llvm-strip" --strip-debug \
        -o "$here/app/src/main/jniLibs/$abi/libproscenium_gpui.so" \
        "$target_dir/$target/$profile/libproscenium_gpui.so"
done

# Android's own emoji font is COLRv1, which the text system cannot draw; gpui-mobile loads
# this color-bitmap (CBDT) Noto Color Emoji from the APK's assets instead.
fonts=$here/app/src/main/assets/fonts
noto=https://raw.githubusercontent.com/googlefonts/noto-emoji/v2.051/fonts
if [ ! -f "$fonts/NotoColorEmoji.ttf" ]; then
    mkdir -p "$fonts"
    curl -sSfL -o "$fonts/NotoColorEmoji.ttf.part" "$noto/NotoColorEmoji.ttf"
    curl -sSfL -o "$fonts/LICENSE-OFL.txt" "$noto/LICENSE"
    echo "72a635cb3d2f3524c51620cdde406b217204e8a6a06c6a096ff8ed4b5fd6e27b  $fonts/NotoColorEmoji.ttf.part" |
        sha256sum -c --quiet
    mv "$fonts/NotoColorEmoji.ttf.part" "$fonts/NotoColorEmoji.ttf"
fi

gradle -p "$here" "assemble${profile^}"
