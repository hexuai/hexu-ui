#!/bin/bash
set -euo pipefail
base=$1
candidate=$2
results=$(mktemp -d)
export DBUS_SESSION_BUS_ADDRESS=unix:path=/nonexistent
for protocol in x11 wayland; do
  for settings in fresh warm; do
    for sample in {1..10}; do
      if (( sample % 2 )); then order=(base candidate); else order=(candidate base); fi
      for variant in "${order[@]}"; do
        if [[ "$settings" == fresh ]]; then data=$(mktemp -d); else
          data="$results/home-$protocol-$variant"
          mkdir -p "$data"
        fi
        export HOME="$data" HEXU_HOME="$data/hexu" XDG_CONFIG_HOME="$data/config" XDG_STATE_HOME="$data/state" XDG_CACHE_HOME="$data/cache" XDG_DATA_HOME="$data/data"
        if [[ "$protocol" == wayland ]]; then
          export XDG_RUNTIME_DIR
          XDG_RUNTIME_DIR=$(mktemp -d)
          export WAYLAND_DISPLAY=tempo-pgo
          weston --backend=headless --socket="$WAYLAND_DISPLAY" > "$results/weston.log" 2>&1 &
          compositor=$!
          for _ in {1..120}; do
            [[ -S "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" ]] && break
            sleep 0.05
          done
          trap 'kill "$compositor" 2>/dev/null || true' EXIT
          env -u DISPLAY timeout 30s "${!variant}" --bench-startup-json --url ws://127.0.0.1:9/ws > "$results/$protocol-$settings-$variant-$sample.json"
          kill "$compositor"
          wait "$compositor" || true
          trap - EXIT
        else
          env -u WAYLAND_DISPLAY timeout 30s xvfb-run -a "${!variant}" --bench-startup-json --url ws://127.0.0.1:9/ws > "$results/$protocol-$settings-$variant-$sample.json"
        fi
      done
    done
  done
done
python3 - "$results" <<'PY'
import json, pathlib, statistics, sys
root = pathlib.Path(sys.argv[1])
for protocol in ("x11", "wayland"):
    for settings in ("fresh", "warm"):
        for variant in ("base", "candidate"):
            samples = []
            for path in sorted(root.glob(f"{protocol}-{settings}-{variant}-*.json")):
                result = json.loads(path.read_text())
                samples.append(result["phases"]["first_frame_swapped_exit"]["from_launch_ms"])
            assert len(samples) == 10, (protocol, settings, variant)
            print(f"{protocol} {settings} {variant}: median {statistics.median(samples):.3f}ms, max {max(samples):.3f}ms, n={len(samples)}")
PY
