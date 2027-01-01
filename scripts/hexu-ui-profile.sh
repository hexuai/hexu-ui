#!/bin/sh
set -eu

if [ "$#" -ne 3 ]; then
    echo "Usage: $0 hexu-ui CASE=SIZE PERF_DATA" >&2
    exit 2
fi

scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
mkfifo "$scratch/control" "$scratch/ack"

env HEXU_HOME="$scratch/hexu" XDG_CONFIG_HOME="$scratch/config" XDG_STATE_HOME="$scratch/state" \
    XDG_CACHE_HOME="$scratch/cache" XDG_DATA_HOME="$scratch/data" \
    HEXU_UI_PERF_CTL="$scratch/control" HEXU_UI_PERF_ACK="$scratch/ack" \
    perf record --delay=-1 --control="fifo:$scratch/control,$scratch/ack" \
    -e instructions:u -c 1000003 --call-graph dwarf,8192 -m 2048 -o "$3" \
    -- "$1" --bench-scale "$2"
