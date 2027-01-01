#!/usr/bin/env bash
set -euo pipefail

zig=${1:-zig}
# Keep these pins in sync with the aro dependency of Ghostty's translate_c package.
revision=d0c8c4d9c55daa7ef6e40cf0f630a5b5e900989b
checksum=42f5ac4d1fb7c55ad4073dc462b02d485ace4da6d7fc29b35acfa99e28f2cb7d
expected=aro-0.0.0-JSD1QtuBNwCASyBtNF3pqTl_W3oAJQGEVyFAtrBSE_Pa

cache=${ZIG_GLOBAL_CACHE_DIR:-}
if [[ -z "$cache" ]]; then
    cache=$("$zig" env | sed -n 's/^    \.global_cache_dir = "\(.*\)",$/\1/p')
    # Zig escapes native Windows path separators in its env output.
    cache=$(printf '%b' "$cache")
    : "${cache:?Could not determine Zig global cache directory}"
fi
# Zig 0.17 stores global packages as archives and extracts them into zig-pkg at build time.
cached="$cache/p/$expected.tar.gz"
[[ ! -f "$cached" ]] || exit 0

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
curl -fsSL --retry 5 "https://codeberg.org/ziglang/arocc/archive/$revision.tar.gz" -o "$tmp/arocc.tar.gz"
if command -v sha256sum >/dev/null; then
    sha256=(sha256sum)
else
    sha256=(shasum -a 256)
fi
printf '%s  %s\n' "$checksum" "$tmp/arocc.tar.gz" | "${sha256[@]}" -c -

# Fetch the extracted directory so Zig writes a cache archive with the manifest at the package root.
tar -xzf "$tmp/arocc.tar.gz" -C "$tmp"
actual=$("$zig" fetch "$tmp/arocc")
if [[ "$actual" != "$expected" || ! -f "$cached" ]]; then
    printf 'Failed to cache Zig package %s (zig fetch returned %s)\n' "$expected" "$actual" >&2
    exit 1
fi
printf 'Cached Zig package %s\n' "$actual"
