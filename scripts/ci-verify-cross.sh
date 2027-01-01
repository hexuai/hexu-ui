#!/usr/bin/env bash
set -euo pipefail
target=$1
binary=$2
file "$binary"

case "$target" in
    x86_64-pc-windows-msvc)
        headers=$(llvm-readobj --file-headers --coff-imports "$binary")
        grep -E 'Format: COFF-x86-64|Magic: 0x20B|Name: .*\.dll' <<< "$headers"
        grep -q 'Format: COFF-x86-64' <<< "$headers"
        grep -q 'Magic: 0x20B' <<< "$headers"
        if grep -Eiq 'Name: (vcruntime|msvcp|msvcr[0-9]|ucrtbase|api-ms-win-crt)' <<< "$headers"; then
            echo "Unexpected dynamic CRT import in $binary" >&2
            exit 1
        fi
        if [[ "${3:-}" == gui ]]; then
            grep -q 'Subsystem: IMAGE_SUBSYSTEM_WINDOWS_GUI' <<< "$headers"
            resources=$(llvm-readobj --coff-resources "$binary")
            for type in 'GROUP_ICON (ID 14)' 'VERSIONINFO (ID 16)' 'MANIFEST (ID 24)'; do
                grep -F "$type" <<< "$resources"
            done
        fi
        ;;
    *) echo "Unsupported cross target: $target" >&2; exit 2 ;;
esac
