#!/bin/sh
# Builds the Rust library. Xcode runs this before it links the app.
set -eu
cd "$(dirname "$0")"
PATH="$HOME/.cargo/bin:$PATH"

./fetch-iced.sh

case "$PLATFORM_NAME" in
    iphonesimulator) target=aarch64-apple-ios-sim ;;
    iphoneos) target=aarch64-apple-ios ;;
    *) echo "error: $PLATFORM_NAME is not supported" >&2; exit 1 ;;
esac
case "$CONFIGURATION" in
    Release) profile=release; folder=release ;;
    *) profile=dev; folder=debug ;;
esac

# Xcode points SDKROOT at iOS, which breaks build scripts that run on the Mac.
unset SDKROOT
cargo build --locked --profile "$profile" --target "$target"
mkdir -p "$BUILT_PRODUCTS_DIR"
cp "target/$target/$folder/libgiga_grabber_ios.a" "$BUILT_PRODUCTS_DIR/"
