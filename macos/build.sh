#!/bin/bash
# Builds hexu.app for this Mac. HEXU_UI_PROFILE names another cargo profile, and HEXU_UI_ARCHS the
# processors to build for, such as "arm64 x86_64".
set -euo pipefail
cd "$(dirname "$0")/.."
target="${CARGO_TARGET_DIR:-target}"
profile="${HEXU_UI_PROFILE:-bench-fast}"
out="$target/$profile"
bundle="$out/hexu.app"
icons="$out/hexu.iconset"
export MACOSX_DEPLOYMENT_TARGET=13.0
rm -rf "$bundle"
mkdir -p "$bundle/Contents/"{Resources,MacOS} "$icons"
slices=()
for arch in ${HEXU_UI_ARCHS:-$(uname -m)}; do
    cpu="${arch/arm64/aarch64}"
    prefix="${HEXU_UI_GHOSTTY_PREFIX:-$(pwd)/builds/ghostty-vt-$cpu}"
    if [[ -z "${HEXU_UI_GHOSTTY_PREFIX:-}" ]]; then
        make ghostty HEXU_UI_GHOSTTY_DIR="ghostty-vt-$cpu" \
            HEXU_UI_ZIG_TARGET="$cpu-macos.$MACOSX_DEPLOYMENT_TARGET"
    fi
    HEXU_UI_GHOSTTY_PREFIX="$prefix" cargo build --locked --profile "$profile" \
        --target "$cpu-apple-darwin" --bin hexu-ui
    slices+=("$target/$cpu-apple-darwin/$profile/hexu-ui")
done
lipo -create "${slices[@]}" -output "$bundle/Contents/MacOS/hexu-ui"
if [[ $profile == release ]]; then strip -S "$bundle/Contents/MacOS/hexu-ui"; fi
cp macos/Info.plist "$bundle/Contents/"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
plutil -replace CFBundleShortVersionString -string "$version" "$bundle/Contents/Info.plist"
plutil -replace CFBundleVersion -string "$version" "$bundle/Contents/Info.plist"
plutil -replace LSMinimumSystemVersion -string "$MACOSX_DEPLOYMENT_TARGET" "$bundle/Contents/Info.plist"
cp deps/ghostty/LICENSE "$bundle/Contents/Resources/libghostty-vt-LICENSE"
for size in 16 32 128 256 512; do
    for scale in 1 2; do
        suffix=""
        if [[ $scale == 2 ]]; then suffix=@2x; fi
        name="$icons/icon_${size}x${size}$suffix.png"
        pixels=$((size * scale))
        original="assets/icons/${pixels}x${pixels}/hexu.png"
        if [[ -f $original ]]; then
            cp "$original" "$name"
        else
            sips -Z "$pixels" assets/icons/512x512/hexu.png --out "$name" >/dev/null
        fi
    done
done
iconutil -c icns "$icons" -o "$bundle/Contents/Resources/hexu.icns"
codesign --force --sign - "$bundle"
codesign --verify --strict "$bundle"
echo "$bundle"
