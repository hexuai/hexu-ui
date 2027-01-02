#!/usr/bin/env bash
# Runs the full hexu-ui desktop E2E suite inside a disposable Ubuntu 24.04 KVM VM
# covering both X11 (Xvfb + Openbox) and Wayland (headless Sway) with Mesa software rendering.
# Never mutates the base cloud image (uses a disposable qcow2 CoW overlay).
#
# Usage:
#   LINUX_BASE_IMG=/var/lib/libvirt/images/noble-base.img \
#     e2e/vm/run-linux-vm.sh --bin /path/to/hexu-ui --out /path/to/results

set -euo pipefail

BIN=""
OUT_DIR=""
BASE_IMG="${LINUX_BASE_IMG:-/var/lib/libvirt/images/noble-base.img}"
WORK_ROOT="${E2E_VM_DIR:-/tmp/e2e-vms/linux-desktop}"
SSH_PORT="${E2E_LINUX_SSH_PORT:-22422}"
RAM_MB="${E2E_VM_RAM_MB:-4096}"
VCPUS="${E2E_VM_VCPUS:-4}"
REPO_ROOT="$(cd "$(dirname "$0")/../.." && pwd)"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --bin) BIN="$(realpath "$2")"; shift 2 ;;
    --out) OUT_DIR="$(realpath -m "$2")"; shift 2 ;;
    --base-img) BASE_IMG="$2"; shift 2 ;;
    *) echo "Unknown arg: $1" >&2; exit 2 ;;
  esac
done

if [[ -z "$BIN" || ! -f "$BIN" ]]; then
  echo "Missing Linux hexu-ui binary (--bin)" >&2
  exit 2
fi
if [[ -z "$OUT_DIR" ]]; then
  OUT_DIR="$REPO_ROOT/e2e-results/linux"
fi
if [[ ! -f "$BASE_IMG" ]]; then
  echo "Base Linux cloud image not found: $BASE_IMG" >&2
  exit 2
fi

mkdir -p "$OUT_DIR"
rm -rf "$WORK_ROOT"
mkdir -p "$WORK_ROOT"

QEMU_PID=""
cleanup() {
  if [[ -n "$QEMU_PID" ]] && kill -0 "$QEMU_PID" 2>/dev/null; then
    kill "$QEMU_PID" 2>/dev/null || true
    for _ in $(seq 1 20); do
      kill -0 "$QEMU_PID" 2>/dev/null || break
      sleep 0.25
    done
    kill -9 "$QEMU_PID" 2>/dev/null || true
  fi
  rm -rf "$WORK_ROOT"
}
trap cleanup EXIT

echo "[linux-vm] Generating ephemeral SSH key and CoW overlay backed by $BASE_IMG..."
ssh-keygen -q -t ed25519 -N "" -f "$WORK_ROOT/id_ed25519"
PUB_KEY="$(cat "$WORK_ROOT/id_ed25519.pub")"

BASE_FMT="$(qemu-img info --output=json "$BASE_IMG" | python3 -c 'import json,sys; print(json.load(sys.stdin)["format"])')"
qemu-img create -q -f qcow2 -F "$BASE_FMT" -b "$BASE_IMG" "$WORK_ROOT/disk.qcow2" 20G

cat > "$WORK_ROOT/meta-data" <<EOF
instance-id: hexu-e2e-linux-1
local-hostname: hexu-e2e-linux
EOF

cat > "$WORK_ROOT/user-data" <<EOF
#cloud-config
users:
  - name: e2e
    sudo: ALL=(ALL) NOPASSWD:ALL
    shell: /bin/bash
    ssh_authorized_keys:
      - $PUB_KEY
ssh_pwauth: false
package_update: false
EOF

cloud-localds "$WORK_ROOT/seed.iso" "$WORK_ROOT/user-data" "$WORK_ROOT/meta-data"

echo "[linux-vm] Booting headless QEMU/KVM VM (${VCPUS} vCPU, ${RAM_MB}MB RAM, SSH 127.0.0.1:${SSH_PORT})..."
qemu-system-x86_64 \
  -name hexu-e2e-linux \
  -machine q35,accel=kvm \
  -cpu host \
  -smp "$VCPUS" \
  -m "${RAM_MB}M" \
  -display none \
  -serial "file:$WORK_ROOT/serial.log" \
  -drive "file=$WORK_ROOT/disk.qcow2,if=virtio,format=qcow2,cache=writeback" \
  -drive "file=$WORK_ROOT/seed.iso,if=virtio,media=cdrom,readonly=on" \
  -netdev "user,id=net0,hostfwd=tcp:127.0.0.1:${SSH_PORT}-:22" \
  -device virtio-net-pci,netdev=net0 \
  -daemonize \
  -pidfile "$WORK_ROOT/qemu.pid"

QEMU_PID="$(cat "$WORK_ROOT/qemu.pid")"

SSH_OPTS=(-i "$WORK_ROOT/id_ed25519" -p "$SSH_PORT" -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o ConnectTimeout=5 -o LogLevel=ERROR)
vm_ssh() { ssh "${SSH_OPTS[@]}" e2e@127.0.0.1 "$@"; }

echo "[linux-vm] Waiting for guest SSH..."
for i in $(seq 1 90); do
  if vm_ssh "echo ready" >/dev/null 2>&1; then
    echo "[linux-vm] SSH ready after ${i}s"
    break
  fi
  if ! kill -0 "$QEMU_PID" 2>/dev/null; then
    echo "[linux-vm] QEMU exited unexpectedly! Serial tail:" >&2
    tail -n 60 "$WORK_ROOT/serial.log" >&2 || true
    exit 1
  fi
  sleep 1
done
vm_ssh "cloud-init status --wait >/dev/null 2>&1 || true"

echo "[linux-vm] Installing desktop X11 + Wayland + Mesa software GPU + tools..."
vm_ssh "sudo DEBIAN_FRONTEND=noninteractive apt-get update -qq && sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends \
  xvfb openbox xdotool wmctrl xclip x11-utils imagemagick \
  sway wtype wl-clipboard grim \
  mesa-vulkan-drivers libgl1-mesa-dri libegl1 libgles2 libvulkan1 \
  libxkbcommon0 libxkbcommon-x11-0 libxcb-xkb1 libxi6 libxcursor1 libxrandr2 \
  libwayland-client0 libwayland-cursor0 libwayland-egl1 libfontconfig1 fonts-dejavu-core \
  git curl unzip ca-certificates procps"

echo "[linux-vm] Installing Bun inside guest..."
vm_ssh "curl -fsSL https://bun.sh/install | bash >/dev/null && ~/.bun/bin/bun --version"

echo "[linux-vm] Uploading hexu-ui binary and e2e suite..."
vm_ssh "mkdir -p ~/e2e-run/e2e ~/e2e-run/out-x11 ~/e2e-run/out-wayland"
scp -q -i "$WORK_ROOT/id_ed25519" -P "$SSH_PORT" -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null \
  "$BIN" e2e@127.0.0.1:~/e2e-run/hexu-ui
tar -C "$REPO_ROOT" -cf - e2e | vm_ssh "tar -C ~/e2e-run -xf -"
vm_ssh "chmod +x ~/e2e-run/hexu-ui"

X11_STATUS=0
WL_STATUS=0

echo "[linux-vm] === Running FULL E2E Suite on Desktop Linux X11 ==="
vm_ssh 'bash -s' <<'EOF' || X11_STATUS=$?
set -euo pipefail
export PATH="$HOME/.bun/bin:$PATH"
export LIBGL_ALWAYS_SOFTWARE=1
export GALLIUM_DRIVER=llvmpipe
export MESA_GL_VERSION_OVERRIDE=3.3
Xvfb :99 -screen 0 1920x1080x24 -nolisten tcp >/tmp/xvfb.log 2>&1 &
XVFB_PID=$!
sleep 1
export DISPLAY=:99
openbox >/tmp/openbox.log 2>&1 &
OB_PID=$!
sleep 1
set +e
bun ~/e2e-run/e2e/suite.ts --bin ~/e2e-run/hexu-ui --platform linux-x11 --renderer glow --out ~/e2e-run/out-x11
RC=$?
set -e
kill $OB_PID $XVFB_PID 2>/dev/null || true
exit $RC
EOF

echo "[linux-vm] === Running FULL E2E Suite on Desktop Linux Wayland (Sway) ==="
vm_ssh 'bash -s' <<'EOF' || WL_STATUS=$?
set -euo pipefail
export PATH="$HOME/.bun/bin:$PATH"
export XDG_RUNTIME_DIR="/tmp/xdg-wl-$(id -u)"
mkdir -p "$XDG_RUNTIME_DIR"
chmod 700 "$XDG_RUNTIME_DIR"
export WLR_BACKENDS=headless
export WLR_LIBINPUT_NO_DEVICES=1
export WLR_RENDERER=pixman
export LIBGL_ALWAYS_SOFTWARE=1
export GALLIUM_DRIVER=llvmpipe
export MESA_GL_VERSION_OVERRIDE=3.3
cat > /tmp/sway-e2e.conf <<SWAYCFG
output HEADLESS-1 resolution 1920x1080
default_border none
SWAYCFG
sway -c /tmp/sway-e2e.conf >/tmp/sway.log 2>&1 &
SWAY_PID=$!
SOCK=""
WL=""
for i in $(seq 1 40); do
  SOCK=$(ls "$XDG_RUNTIME_DIR"/sway-ipc.*.sock 2>/dev/null | head -n1 || true)
  WL=$(ls "$XDG_RUNTIME_DIR"/wayland-* 2>/dev/null | grep -v lock | head -n1 || true)
  if [[ -n "$SOCK" && -n "$WL" ]]; then break; fi
  sleep 0.25
done
export SWAYSOCK="$SOCK"
export WAYLAND_DISPLAY="$(basename "$WL")"
echo "Wayland ready: WAYLAND_DISPLAY=$WAYLAND_DISPLAY SWAYSOCK=$SWAYSOCK"
set +e
bun ~/e2e-run/e2e/suite.ts --bin ~/e2e-run/hexu-ui --platform linux-wayland --renderer glow --out ~/e2e-run/out-wayland
RC=$?
set -e
kill $SWAY_PID 2>/dev/null || true
exit $RC
EOF

echo "[linux-vm] Downloading artifacts to $OUT_DIR..."
mkdir -p "$OUT_DIR/x11" "$OUT_DIR/wayland"
vm_ssh "tar -C ~/e2e-run/out-x11 -cf - ." | tar -C "$OUT_DIR/x11" -xf - || true
vm_ssh "tar -C ~/e2e-run/out-wayland -cf - ." | tar -C "$OUT_DIR/wayland" -xf - || true

echo "[linux-vm] Done. X11 exit=$X11_STATUS, Wayland exit=$WL_STATUS"
if [[ $X11_STATUS -ne 0 || $WL_STATUS -ne 0 ]]; then
  exit 1
fi
