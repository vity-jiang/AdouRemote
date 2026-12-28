#!/bin/bash
# Run manually on macOS for an explicitly requested Mac build.
# Prerequisites: Xcode command line tools (macOS 15 SDK or newer),
# Rust via rustup, CMake, and Python 3.
set -euo pipefail
cd "$(dirname "$0")"
stage="$(mktemp -d "${TMPDIR:-/tmp}/adou-release.XXXXXXXX")"
trap 'rm -rf -- "$stage"' EXIT
export MACOSX_DEPLOYMENT_TARGET=13.0
export SDKROOT="$(xcrun --sdk macosx --show-sdk-path)"
export CARGO_TARGET_DIR="$stage/target"
export CMAKE_POLICY_VERSION_MINIMUM=3.5
rustup target add aarch64-apple-darwin x86_64-apple-darwin
for arch in arm64 x86_64; do
    target="$arch-apple-darwin"
    if [ "$arch" = arm64 ]; then target=aarch64-apple-darwin; fi
    cargo build --release --locked --target "$target"
    xcrun clang -arch "$arch" -isysroot "$SDKROOT" -mmacosx-version-min=13.0 \
        -O2 -fobjc-arc -fblocks -Wno-deprecated-declarations -Wl,-dead_strip \
        app.m input.m media.m "$CARGO_TARGET_DIR/$target/release/libadou.a" \
        -framework AppKit -framework Foundation -framework CoreFoundation \
        -framework CoreGraphics -framework ApplicationServices -framework CoreServices -framework ScreenCaptureKit \
        -framework CoreMedia -framework CoreVideo -framework AVFoundation -framework AVFAudio \
        -framework VideoToolbox -framework QuartzCore -framework Security -framework AudioToolbox \
        -framework CoreAudio -framework SystemConfiguration -liconv -lresolv -o "$stage/$arch"
done
xcrun lipo -create "$stage/x86_64" "$stage/arm64" -output "$stage/AdouRemote"
bundle="$stage/阿斗远程.app"
python3 package.py "$bundle" "$stage/AdouRemote"
# Release machines can reuse an Apple signing identity across app updates.
codesign --force --sign "${ADOU_CODESIGN_IDENTITY:--}" "$bundle"
codesign --verify --strict --verbose=2 "$bundle"
xcrun lipo "$bundle/Contents/MacOS/AdouRemote" -verify_arch arm64 x86_64
ditto -c -k --keepParent "$bundle" "$stage/阿斗远程-macOS.zip"
mv -f "$stage/阿斗远程-macOS.zip" ../阿斗远程-macOS.zip
