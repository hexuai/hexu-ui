#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")"
case "${1:-}" in
  simulator|device)
    target=aarch64-apple-ios-sim
    sdk=iphonesimulator
    if [[ $1 == device ]]; then target=aarch64-apple-ios; sdk=iphoneos; fi
    export IPHONEOS_DEPLOYMENT_TARGET=17.0
    cargo build --manifest-path ../Cargo.toml --locked --release --target "$target" --example hexu_ui_ios
    cd ios
    xcodegen generate
    xcodebuild -project hexu.xcodeproj -scheme hexu -configuration Release -sdk "$sdk" \
      -derivedDataPath build ARCHS=arm64 CODE_SIGNING_ALLOWED=NO build
    ;;
  android)
    export ANDROID_HOME="${ANDROID_HOME:-$HOME/Library/Android/sdk}"
    ndk="${ANDROID_NDK_HOME:-$ANDROID_HOME/ndk/28.2.13676358}"
    bin="$ndk/toolchains/llvm/prebuilt/darwin-x86_64/bin"
    export CC_aarch64_linux_android="$bin/aarch64-linux-android28-clang"
    export AR_aarch64_linux_android="$bin/llvm-ar"
    export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$CC_aarch64_linux_android"
    cargo build --locked --release --target aarch64-linux-android
    dest=android/src/main/jniLibs/arm64-v8a
    mkdir -p "$dest"
    cp target/aarch64-linux-android/release/libhexu_ui_mobile.so "$dest/"
    cd android
    "${GRADLE:-gradle}" assembleDebug
    ;;
  *) echo "Usage: $0 simulator|device|android" >&2; exit 2 ;;
esac
