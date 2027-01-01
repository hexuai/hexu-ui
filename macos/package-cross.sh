#!/usr/bin/env bash
set -euo pipefail

output=$(realpath -m "${1:?Pass a .app or .dmg path}")
shift
inputs=()
for binary in "$@"; do inputs+=("$(realpath -e "$binary")"); done
case "$output" in
    *.app) test "${#inputs[@]}" -eq 1 ;;
    *.dmg) test "${#inputs[@]}" -eq 2 ;;
    *) echo 'Output must end in .app or .dmg' >&2; exit 2 ;;
esac
root=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$(dirname "$output")"
cd "$work"

download() {
    local url=$1 archive=$2 checksum=$3
    curl -fsSL --retry 3 "$url" -o "$archive"
    printf '%s  %s\n' "$checksum" "$archive" | sha256sum -c -
}
download https://github.com/oven-sh/bun/releases/download/bun-v1.5.0/bun-linux-x64.zip \
    bun.zip a88270d43012c3dd0bf41f1977af753851c383b179c889ae1dba822c43533b8e
unzip -q bun.zip
download https://github.com/indygreg/apple-platform-rs/releases/download/apple-codesign/0.29.0/apple-codesign-0.29.0-x86_64-unknown-linux-musl.tar.gz \
    rcodesign.tar.gz dbe85cedd8ee4217b64e9a0e4c2aef92ab8bcaaa41f20bde99781ff02e600002
tar -xf rcodesign.tar.gz

binary=${inputs[0]}
bundle=$output
if [[ "$output" == *.dmg ]]; then
    mkdir stage
    llvm-lipo -create "${inputs[@]}" -output hexu
    llvm-lipo hexu -verify_arch arm64 x86_64
    binary=hexu
    bundle=stage/hexu.app
fi
./bun-linux-x64/bun "$root/bundle.ts" "$bundle" "$binary" 13.0
./apple-codesign-0.29.0-x86_64-unknown-linux-musl/rcodesign sign "$bundle"
if [[ "$output" == *.app ]]; then exit 0; fi

# Preserve the existing universal DMG consumed by installed updaters.
download https://codeload.github.com/mozilla/libdmg-hfsplus/tar.gz/fa1f1561cad074f5bd75811d3914a4d6191679e1 \
    libdmg.tar.gz edfd8feffd2a4115405116ab1d96e3f25e00e7be7a334ac1851aff02077844e1
download https://archive.ubuntu.com/ubuntu/pool/universe/h/hfsprogs/hfsprogs_540.1.linux3-5build3_amd64.deb \
    hfsprogs.deb 21aab68916cdba913b8571f1d83285f958878d2378255ee87a225575b917b77f
dpkg-deb -x hfsprogs.deb hfsprogs
mkdir libdmg
tar -xf libdmg.tar.gz --strip-components=1 -C libdmg
cmake -S libdmg -B libdmg/build -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_C_COMPILER=gcc -DCMAKE_CXX_COMPILER=g++
cmake --build libdmg/build --target dmg-bin hfsplus --parallel 2

ln -s /Applications stage/Applications
bytes=$(du -sb stage | cut -f1)
truncate -s "$(( (bytes / 1048576 + 32) * 1048576 ))" staged.hfs
hfsprogs/sbin/mkfs.hfsplus -v hexu staged.hfs
libdmg/build/hfs/hfsplus -s clone_link -m no staged.hfs addall stage
libdmg/build/dmg/dmg build staged.hfs "$output" --compression lzma --level 5 --run-sectors 2048
test -s "$output"
libdmg/build/dmg/dmg extract "$output" extracted.hfs
libdmg/build/hfs/hfsplus extracted.hfs extract /hexu.app/Contents/MacOS/hexu-ui extracted-hexu-ui
cmp "$bundle/Contents/MacOS/hexu-ui" extracted-hexu-ui
