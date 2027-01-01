#!/usr/bin/env bash
set -euo pipefail

target=$1
cross_root="${HEXU_CROSS_ROOT:-$RUNNER_TEMP}"
tools="$cross_root/hexu-cross-tools"
mkdir -p "$tools"
export PATH="$tools:$PATH"

download() {
    local url=$1 sha=$2 archive="$tools/${1##*/}"
    if [[ ! -f "$archive" ]] || ! printf '%s  %s\n' "$sha" "$archive" | sha256sum --check --status; then
        local tmp
        tmp=$(mktemp "$tools/download.XXXXXX")
        curl --fail --silent --show-error --location --retry 3 "$url" -o "$tmp"
        printf '%s  %s\n' "$sha" "$tmp" | sha256sum --check
        mv -f "$tmp" "$archive"
    else
        printf '%s  %s\n' "$sha" "$archive" | sha256sum --check
    fi
    tar -xf "$archive" -C "$tools"
}

case "$target" in
    x86_64-pc-windows-msvc)
        download https://github.com/rust-cross/cargo-xwin/releases/download/v0.20.2/cargo-xwin-v0.20.2.x86_64-unknown-linux-musl.tar.gz \
            81eb698b63fc196ad0601167dbc4bd191fdf7543b48ff1ab6cded6eb354f92bd
        if [[ ! -f "$cross_root/hexu-xwin/xwin/DONE" ]]; then
            download https://github.com/Jake-Shadle/xwin/releases/download/0.8.0/xwin-0.8.0-x86_64-unknown-linux-musl.tar.gz \
                8a354e12475dd154d0a2d3084eefd2c105f872ec8062965baaa7e9f2f76fe611
            cache=$(mktemp -d "$RUNNER_TEMP/hexu-xwin-download.XXXXXX")
            manifest_id=f026598c793676fad0c8dfd413108f108123689687c6f04063d6d8119c11bcb4
            manifest_url="https://download.visualstudio.microsoft.com/download/pr/818333a1-5ddd-4c7f-90ab-8c5c9d9fe944/$manifest_id/VisualStudio.vsman"
            mkdir -p "$cache/dl" "$cross_root/hexu-xwin"
            manifest="$cache/dl/pkg_manifest_$manifest_id.vsman"
            curl -fsSL --retry 3 "$manifest_url" -o "$manifest"
            printf '%s  %s\n' bd78f6c7cb9edc1e9247ef071a42c47fb0a5fe5c5636a118744c8388d801dae1 "$manifest" | sha256sum --check
            # xwin reads the verified package manifest from its download cache and checks its SDK payload hashes.
            cat > "$cache/channel.json" <<JSON
{"channelItems":[{"id":"Microsoft.VisualStudio.Manifests.VisualStudio","version":"17.14.38010.16","type":"Manifest","payloads":[{"fileName":"VisualStudio.vsman","sha256":"$manifest_id","size":30443625,"url":"$manifest_url"}]}]}
JSON
            "$tools/xwin-0.8.0-x86_64-unknown-linux-musl/xwin" --accept-license --arch x86_64 \
                --cache-dir "$cache" --manifest "$cache/channel.json" \
                --crt-version 14.44.17.14 --sdk-version 10.0.22621 splat --output "$cache/splat"
            # cargo-xwin 0.20.2 uses this marker to reuse the splat without downloading another SDK.
            echo x86_64 > "$cache/splat/DONE"
            rm -rf "$cross_root/hexu-xwin/xwin"
            mv "$cache/splat" "$cross_root/hexu-xwin/xwin"
            rm -rf "$cache"
        fi
        for tool in clang lld-link llvm-lib llvm-rc llvm-readobj; do
            command -v "$tool"
        done
        {
            echo "XWIN_CACHE_DIR=$cross_root/hexu-xwin"
            echo 'XWIN_ARCH=x86_64'
            echo 'CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER=lld-link'
            echo 'CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS=-C target-feature=+crt-static'
            echo 'RC_x86_64_pc_windows_msvc=llvm-rc'
        } >> "$GITHUB_ENV"
        ;;
    *) echo "Unsupported cross target: $target" >&2; exit 2 ;;
esac

echo "$tools" >> "$GITHUB_PATH"

rustup toolchain install 1.101.0 --profile minimal
rustup default 1.101.0
rustup target add "$target"
