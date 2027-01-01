#!/usr/bin/env bash
set -euo pipefail
export LC_ALL=C

usage() {
    printf 'Usage: %s CASE=SIZE BEFORE_HEXU_UI AFTER_HEXU_UI OUTPUT_DIR\n       %s --render OUTPUT_DIR\n' "$0" "$0" >&2
    exit 2
}

if [[ $# == 2 && $1 == --render ]]; then
    out=$2
    workload=$(sed -n 's/^Workload: //p' "$out/profile.txt")
    period=$(sed -n 's/^Period: //p' "$out/profile.txt")
elif [[ $# == 4 ]]; then
    workload=$1
    before=$(realpath -e -- "$2")
    after=$(realpath -e -- "$3")
    out=$4
    period=${HEXU_UI_PERF_PERIOD:-100003}
    duration=${HEXU_UI_PERF_TIMEOUT:-90}
    if [[ ! -f $before || ! -x $before || ! -f $after || ! -x $after ]]; then
        echo "Both hexu-ui paths must be executable files built with --features bench." >&2
        exit 2
    fi
else
    usage
fi
if [[ ! $workload =~ ^[a-z][a-z0-9_.]*=[1-9][0-9]*$ ]]; then
    usage
fi
if [[ ! $period =~ ^[1-9][0-9]*$ || ! ${duration:-90} =~ ^[1-9][0-9]*$ ]]; then
    echo "The sample period and time limit must be positive integers." >&2
    exit 2
fi
for tool in perf timeout jq stackcollapse-perf.pl difffolded.pl flamegraph.pl; do
    if ! command -v "$tool" >/dev/null; then
        echo "Missing tool: $tool" >&2
        exit 1
    fi
done

scratch=$(mktemp -d /tmp/hexu-ui-picker-profile.XXXXXXXX)
recorder=
cleanup() {
    if [[ -n $recorder ]]; then
        kill -TERM "$recorder" 2>/dev/null || true
        wait "$recorder" || true
    fi
    rm -rf -- "$scratch"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

record() {
    local label=$1 binary=$2 session
    session="$scratch/$label"
    mkdir -- "$session"
    mkfifo -- "$session/control" "$session/ack"

    env HEXU_HOME="$session/hexu" XDG_CONFIG_HOME="$session/config" XDG_STATE_HOME="$session/state" \
        XDG_CACHE_HOME="$session/cache" XDG_DATA_HOME="$session/data" \
        HEXU_UI_PERF_CTL="$session/control" HEXU_UI_PERF_ACK="$session/ack" \
        timeout --kill-after=5s "$duration" \
        perf record --no-buildid-cache --delay=-1 \
        --control="fifo:$session/control,$session/ack" \
        -e instructions:u -c "$period" --call-graph dwarf,8192 -m 2048 \
        -o "$scratch/perf.data.$label" -- "$binary" --bench-scale "$workload" \
        >"$scratch/$label.json" 2>"$scratch/$label.log" &
    recorder=$!
    if ! wait "$recorder"; then
        recorder=
        cat -- "$scratch/$label.log" >&2
        echo "$label recording failed (time limit: ${duration}s)." >&2
        return 1
    fi
    recorder=
}

render() {
    local data=$1 label=$2 operations
    if ! operations=$(jq -er --arg case "${workload%=*}" --argjson size "${workload#*=}" \
        'select(.profile == "optimized")
         | .steps
         | select(length == 1 and .[0].case == $case and .[0].n == $size)
         | .[0] | .ops * .samples | select(. > 0)' "$data/$label.json"); then
        echo "$label did not report a single optimized benchmark for $workload." >&2
        return 1
    fi

    # Both binary names and unnamed worker threads belong to the recorded workload.
    perf script -i "$data/perf.data.$label" | stackcollapse-perf.pl | awk '{
        count = $NF
        sub(/ [0-9]+$/, "")
        if (index($0, ";")) {
            sub(/^[^;]*/, "hexu-ui")
        } else {
            $0 = "hexu-ui;[unresolved stack]"
        }
        counts[$0] += count
    }
    END {
        for (stack in counts) print stack, counts[stack]
    }' | sort >"$scratch/$label.folded"
    if [[ ! -s $scratch/$label.folded ]]; then
        echo "$label produced no stacks. Use a larger case size or lower HEXU_UI_PERF_PERIOD." >&2
        return 1
    fi

    # The benchmark can choose different sample counts for the same workload.
    awk -v period="$period" -v ops="$operations" '{
        count = $NF
        sub(/ [0-9]+$/, "")
        printf "%s %.6f\n", $0, count * period / ops
    }' "$scratch/$label.folded" >"$scratch/$label-per-op.folded"
    flamegraph.pl --title "$workload $label" --subtitle "perf instructions:u, period $period, DWARF" \
        --countname "estimated instructions/op" "$scratch/$label-per-op.folded" \
        >"$scratch/$label.svg"
}

if [[ $# == 4 ]]; then
    record before "$before"
    record after "$after"
    {
        printf 'Workload: %s\nEvent: instructions:u\nPeriod: %s\nUnwinding: DWARF, 8192 bytes\n' "$workload" "$period"
        perf version
        uname -srmo
        sha256sum -- "$before" "$after"
    } >"$scratch/profile.txt"
    data=$scratch
else
    data=$out
fi

render "$data" before
render "$data" after
difffolded.pl "$scratch/before-per-op.folded" "$scratch/after-per-op.folded" |
    sort >"$scratch/diff.folded"
flamegraph.pl --title "$workload after vs before" \
    --subtitle "After widths, red increases, blue decreases" \
    --countname "estimated instructions/op" "$scratch/diff.folded" >"$scratch/diff.svg"
difffolded.pl "$scratch/after-per-op.folded" "$scratch/before-per-op.folded" |
    flamegraph.pl --negate --title "$workload after vs before" \
        --subtitle "Before widths, red increases, blue decreases" \
        --countname "estimated instructions/op" >"$scratch/diff-before.svg"

mkdir -p -- "$out"
if [[ $# == 4 ]]; then
    mv -- "$scratch"/{before,after}.{json,log} "$scratch"/perf.data.{before,after} "$scratch/profile.txt" "$out/"
fi
mv -- "$scratch"/{before,after}.{folded,svg} "$scratch"/{before,after}-per-op.folded \
    "$scratch"/diff.{folded,svg} "$scratch/diff-before.svg" "$out/"
