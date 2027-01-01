#!/usr/bin/env bash
set -euo pipefail

product=${1:?Pass hexu or hexu-ui}
target=${2:?Pass aarch64-apple-darwin or x86_64-apple-darwin}
profile=${3:-release}
case "$target" in
    aarch64-apple-darwin) cpu=aarch64; arch=arm64 ;;
    x86_64-apple-darwin) cpu=x86_64; arch=x86_64 ;;
    *) echo "Unsupported macOS target: $target" >&2; exit 2 ;;
esac

cd "$(dirname "$0")/.."
root=$PWD
case "$product" in
    hexu-ui)
        manifest=Cargo.toml
        owners=(
            --owner NSApp=AppKit
            --owner UCKeyTranslate=CoreServices
            --owner CFStringGetCStringPtr=CoreFoundation
            --owner CGDisplayCreateUUIDFromDisplayID=ColorSync
            --owner CGDisplayGetDisplayIDFromUUID=ColorSync
        )
        ;;
    *) echo "Unsupported product: $product" >&2; exit 2 ;;
esac

export ZIG=${ZIG:-zig}
if [[ $("$ZIG" version) != 0.17.1 ]]; then
    echo 'Use Zig 0.17.1 for the Darwin headers and libSystem declarations' >&2
    exit 2
fi
zig_lib=$("$ZIG" env | sed -n 's/^    \.lib_dir = "\([^"]*\)",$/\1/p')
libsystem="$zig_lib/libc/darwin/libSystem.tbd"
test -s "$libsystem"

export MACOSX_DEPLOYMENT_TARGET=13.0 ZIG_TARGET="$cpu-macos.13.0"
unset SDKROOT
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$root/builds/macos-cross/$product}
mkdir -p "$CARGO_TARGET_DIR"
tools="$(cd "$CARGO_TARGET_DIR" && pwd)/tools/$target"
mkdir -p "$tools/include"

# Reuse the PeaceCraft parser and stub generator with its matching fixture headers.
stub_source=https://raw.githubusercontent.com/maci0/peacecraft3/0a6c6ab1fc42ed6971f6ff763e125c01295a0bc4/tools/apple-stubs
download() {
    local file=$1 checksum=$2
    if [[ -f "$tools/$file" ]] && printf '%s  %s\n' "$checksum" "$tools/$file" | sha256sum --check --status; then
        return
    fi
    curl -fsSL --retry 3 "$stub_source/$file" -o "$tools/$file.tmp"
    printf '%s  %s\n' "$checksum" "$tools/$file.tmp" | sha256sum --check
    mv "$tools/$file.tmp" "$tools/$file"
}
download apple_stubs.py 94b668bc4099ca90b2be365b273643d971f72ec9d9d3489c280946c5dfea6ef1
download include/assert.h a9756802e5eb04f7873e26ad031a834206035a3e7637932741b4b67f646d6b52
download include/string.h f435df8bae793efd6cfd6b85d55ffca7d0fb0b24bdff06f13fe8bebaf5261051

host=$(rustc -vV | sed -n 's/^host: //p')
cargo fetch --locked --target "$target" --target "$host" --manifest-path "$manifest"
if [[ "$product" == hexu-ui ]]; then
    if [[ -z "${HEXU_UI_GHOSTTY_PREFIX:-}" ]]; then
        # Retry once if fetching Ghostty's pinned Zig packages fails.
        args=(ghostty "HEXU_UI_GHOSTTY_DIR=ghostty-vt-$cpu" "HEXU_UI_ZIG_TARGET=$ZIG_TARGET")
        if ! make "${args[@]}"; then
            make "${args[@]}"
        fi
    fi
    ghostty=$(cd "${HEXU_UI_GHOSTTY_PREFIX:-$root/builds/ghostty-vt-$cpu}" && pwd)
    export HEXU_UI_GHOSTTY_PREFIX="$tools/ghostty"
    mkdir -p "$HEXU_UI_GHOSTTY_PREFIX/lib"
    ln -sfn "$ghostty/include" "$HEXU_UI_GHOSTTY_PREFIX/include"
    (
        cd "$HEXU_UI_GHOSTTY_PREFIX/lib"
        cp "$ghostty/lib/libghostty-vt.a" libghostty-vt.a.tmp
        llvm-ar x libghostty-vt.a.tmp compiler_rt.o
        # Ghostty provides its own memset. Keep compiler-rt's copy as a weak fallback.
        llvm-objcopy --weaken-symbol _memset compiler_rt.o
        llvm-ar rcs libghostty-vt.a.tmp compiler_rt.o
        rm compiler_rt.o
        if cmp -s libghostty-vt.a.tmp libghostty-vt.a; then
            rm libghostty-vt.a.tmp
        else
            mv libghostty-vt.a.tmp libghostty-vt.a
        fi
    )
fi
sdk="$tools/stubs"
python3 "$tools/apple_stubs.py" generate --arch "$arch" --out "$sdk" --libsystem "$libsystem" \
    --cargo-manifest "$manifest" "${owners[@]}"
if [[ "$product" == hexu-ui ]]; then
    # ld64.lld resolves Foundation's re-export by libobjc's versioned install name.
    ln -sfn libobjc.tbd "$sdk/usr/lib/libobjc.A.tbd"
fi
HEXU_DARWIN_STUBS_SHA256=$(find "$sdk" -type f -name '*.tbd' -print0 | sort -z | xargs -0 sha256sum | sha256sum)
export HEXU_DARWIN_STUBS_SHA256

# Rust's linker sees the generated stubs. Zig compiles against its bundled Darwin headers.
export HEXU_UI_ZIG_CC="$root/scripts/zig-cc.sh"
cat > "$tools/zig-cc" <<'WRAPPER'
#!/bin/sh
unset SDKROOT
case "${0##*/}" in zig-cxx) set -- c++ "$@" ;; esac
exec "$HEXU_UI_ZIG_CC" "$@"
WRAPPER
chmod +x "$tools/zig-cc"
ln -sfn zig-cc "$tools/zig-cxx"
env_target=${target//-/_}
export "CC_$env_target=$tools/zig-cc"
export "CXX_$env_target=$tools/zig-cxx"
export "AR_$env_target=llvm-ar"
# Zig enables C sanitizer checks in debug builds. Use traps with the standalone Rust linker.
export "CFLAGS_$env_target=-fsanitize-trap=undefined"
export "CXXFLAGS_$env_target=-fsanitize-trap=undefined"
export "CARGO_TARGET_${env_target^^}_LINKER=rust-lld"
export "CARGO_TARGET_${env_target^^}_RUSTFLAGS=-C linker-flavor=ld64.lld"
export SDKROOT=$sdk
if [[ "$profile" == check ]]; then
    cargo check --locked --manifest-path "$manifest" --target "$target" --tests
    exit 0
fi
cargo build --locked --manifest-path "$manifest" --target "$target" --profile "$profile" --bin "$product"
output=$profile
if [[ "$profile" == dev ]]; then output=debug; fi
python3 "$tools/apple_stubs.py" check "$CARGO_TARGET_DIR/$target/$output/$product" --stubs "$sdk"
