#!/usr/bin/env bash
# Keeps cargo from building again what a cached target folder has. Cargo compares file times, and a
# checkout makes every file new.
#
# Usage: scripts/ci-source-times.sh save|restore <target folder> <source folder>...
#
# `save` lists the checked out content beside the build. `restore` gives an old time to the files with
# the same content as in that list. Changed and new files keep the time of the checkout.
set -euo pipefail
mode=$1 target=$2
shift 2
list=$target/ci-sources.txt
sources() { git ls-files -s -- "$@" | LC_ALL=C sort; }
case "$mode" in
  save)
    # A build of anything else than the commit would be taken for one of the commit.
    git diff --quiet HEAD -- "$@"
    sources "$@" > "$list"
    ;;
  restore)
    if [ ! -f "$list" ]; then echo "no cached build in $target"; exit 0; fi
    git diff --quiet HEAD -- "$@"
    LC_ALL=C comm -12 "$list" <(sources "$@") | cut -f2- | tr '\n' '\0' | xargs -0r touch -h -d '2001-01-01T00:00:00Z' --
    echo "changed since the cached build:"
    LC_ALL=C comm -13 "$list" <(sources "$@") | cut -f2- | awk 'NR <= 50'
    ;;
  *) echo "unknown mode: $mode" >&2; exit 2 ;;
esac
