#!/usr/bin/env bash
# Runs the full hexu-ui desktop E2E suite inside a disposable Windows 11 KVM VM.
# Always creates a disposable CoW qcow2 overlay + copied OVMF_VARS.fd + copied tpm/ state
# and runs completely headless (-display none) on isolated ports so the base VM stays untouched.
#
# Usage:
#   WIN11_BASE_DIR=/path/to/win11-vm \
#     e2e/vm/run-win11-vm.sh --bin /path/to/hexu-ui.exe --out /path/to/results

set -euo pipefail

BIN=""
OUT_DIR=""
BASE_DIR="${WIN11_BASE_DIR:-}"
WORK_ROOT="${E2E_VM_DIR:-/tmp/e2e-vms/win11}"
SSH_PORT="${E2E_WIN11_SSH_PORT:-22522}"
VNC_DISPLAY="${E2E_WIN11_VNC_DISPLAY:-25}"
RAM_MB="${E2E_VM_RAM_MB:-6144}"
VCPUS="${E2E_VM_VCPUS:-4}"
SSH_USER="${E2E_WIN11_USER:-user}"
REPO_ROOT="$(cd "$(dirname "$0")/../.." && pwd)"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --bin) BIN="$(realpath "$2")"; shift 2 ;;
    --out) OUT_DIR="$(realpath -m "$2")"; shift 2 ;;
    --base-dir) BASE_DIR="$2"; shift 2 ;;
    --user) SSH_USER="$2"; shift 2 ;;
    *) echo "Unknown arg: $1" >&2; exit 2 ;;
  esac
done

if [[ -z "$BIN" || ! -f "$BIN" ]]; then
  echo "Missing Windows hexu-ui.exe binary (--bin)" >&2
  exit 2
fi
if [[ -z "$BASE_DIR" || ! -f "$BASE_DIR/disk.qcow2" ]]; then
  echo "Missing Windows 11 base VM directory (--base-dir or WIN11_BASE_DIR)" >&2
  exit 2
fi
if [[ -z "$OUT_DIR" ]]; then
  OUT_DIR="$REPO_ROOT/e2e-results/windows"
fi

mkdir -p "$OUT_DIR"
rm -rf "$WORK_ROOT"
mkdir -p "$WORK_ROOT"

QEMU_PID=""
TPM_PID=""
cleanup() {
  if [[ -n "$QEMU_PID" ]] && kill -0 "$QEMU_PID" 2>/dev/null; then
    echo "system_powerdown" | socat - "UNIX-CONNECT:$WORK_ROOT/monitor.sock" >/dev/null 2>&1 || true
    for _ in $(seq 1 20); do
      kill -0 "$QEMU_PID" 2>/dev/null || break
      sleep 0.5
    done
    kill "$QEMU_PID" 2>/dev/null || true
    sleep 1
    kill -9 "$QEMU_PID" 2>/dev/null || true
  fi
  if [[ -n "$TPM_PID" ]] && kill -0 "$TPM_PID" 2>/dev/null; then
    kill "$TPM_PID" 2>/dev/null || true
  fi
  rm -rf "$WORK_ROOT"
}
trap cleanup EXIT

echo "[win11-vm] Creating disposable CoW overlay backed by $BASE_DIR/disk.qcow2..."
qemu-img create -q -f qcow2 -F qcow2 -b "$BASE_DIR/disk.qcow2" "$WORK_ROOT/disk.qcow2"
cp "$BASE_DIR/OVMF_VARS.fd" "$WORK_ROOT/OVMF_VARS.fd"
if [[ -d "$BASE_DIR/tpm" ]]; then
  cp -a "$BASE_DIR/tpm" "$WORK_ROOT/tpm"
else
  mkdir -p "$WORK_ROOT/tpm"
fi
cp "$BASE_DIR/ssh_key" "$WORK_ROOT/ssh_key"
chmod 600 "$WORK_ROOT/ssh_key"

echo "[win11-vm] Starting isolated swtpm..."
swtpm socket --tpm2 --tpmstate "dir=$WORK_ROOT/tpm" --ctrl "type=unixio,path=$WORK_ROOT/swtpm.sock" --terminate --daemon --pid "file=$WORK_ROOT/swtpm.pid"
for _ in $(seq 1 50); do [[ -S "$WORK_ROOT/swtpm.sock" ]] && break; sleep 0.1; done
TPM_PID="$(cat "$WORK_ROOT/swtpm.pid")"

OVMF_CODE="/usr/share/edk2/x64/OVMF_CODE.4m.fd"
if [[ ! -f "$OVMF_CODE" ]]; then
  OVMF_CODE="/usr/share/OVMF/OVMF_CODE_4M.fd"
fi

echo "[win11-vm] Booting headless Windows 11 QEMU/KVM VM (${VCPUS} vCPU, ${RAM_MB}MB RAM, SSH 127.0.0.1:${SSH_PORT})..."
qemu-system-x86_64 \
  -name hexu-e2e-win11 \
  -machine q35,accel=kvm,smm=off \
  -cpu host \
  -smp "$VCPUS,sockets=1,cores=$VCPUS,threads=1" \
  -m "${RAM_MB}M" \
  -rtc base=localtime,clock=host \
  -drive "if=pflash,format=raw,readonly=on,file=$OVMF_CODE" \
  -drive "if=pflash,format=raw,file=$WORK_ROOT/OVMF_VARS.fd" \
  -chardev "socket,id=chrtpm,path=$WORK_ROOT/swtpm.sock" \
  -tpmdev emulator,id=tpm0,chardev=chrtpm \
  -device tpm-tis,tpmdev=tpm0 \
  -drive "file=$WORK_ROOT/disk.qcow2,if=none,id=disk0,format=qcow2,cache=writeback,discard=unmap" \
  -device ide-hd,drive=disk0,bus=ide.0,bootindex=1 \
  -netdev "user,id=net0,hostfwd=tcp:127.0.0.1:${SSH_PORT}-:22" \
  -device e1000e,netdev=net0 \
  -device nec-usb-xhci,id=xhci \
  -device usb-tablet,bus=xhci.0 \
  -vga std \
  -display none \
  -vnc "127.0.0.1:${VNC_DISPLAY}" \
  -monitor "unix:$WORK_ROOT/monitor.sock,server,nowait" \
  -qmp "unix:$WORK_ROOT/qmp.sock,server,nowait" \
  -daemonize \
  -pidfile "$WORK_ROOT/qemu.pid"

QEMU_PID="$(cat "$WORK_ROOT/qemu.pid")"

SSH_OPTS=(-i "$WORK_ROOT/ssh_key" -p "$SSH_PORT" -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o ConnectTimeout=5 -o LogLevel=ERROR)
vm_ssh() { ssh "${SSH_OPTS[@]}" "${SSH_USER}@127.0.0.1" "$@"; }

echo "[win11-vm] Waiting for Windows 11 OpenSSH + desktop session..."
for i in $(seq 1 180); do
  if vm_ssh 'Write-Output ready' >/dev/null 2>&1; then
    echo "[win11-vm] SSH ready after ${i}s"
    break
  fi
  if ! kill -0 "$QEMU_PID" 2>/dev/null; then
    echo "[win11-vm] QEMU exited unexpectedly" >&2
    exit 1
  fi
  sleep 1
done

# Wait for either interactive desktop (explorer) or LogonUI before unlocking via QMP
for i in $(seq 1 60); do
  STATE="$(vm_ssh 'if (Get-Process explorer -ErrorAction SilentlyContinue) { "desktop" } elseif (Get-Process LogonUI -ErrorAction SilentlyContinue) { "logonui" } else { "booting" }' 2>/dev/null | tr -d '\r\n' || true)"
  if [[ "$STATE" == "desktop" || "$STATE" == "logonui" ]]; then
    echo "[win11-vm] Session state: $STATE (${i}s)"
    break
  fi
  sleep 2
done

# Ensure interactive desktop session (Session 1) is logged in; unlock via QMP or AutoAdminLogon reboot on disposable overlay
qmp_sign_in() {
  local pw="$1"
  python3 - "$WORK_ROOT/qmp.sock" "$pw" <<'PY'
import json, socket, sys, time
sock_path, pw = sys.argv[1], sys.argv[2]
s = socket.socket(socket.AF_UNIX)
s.connect(sock_path)
f = s.makefile("rw")
def cmd(c):
    f.write(json.dumps(c) + "\n"); f.flush()
    while True:
        r = json.loads(f.readline())
        if "return" in r or "error" in r:
            return r
f.readline()
cmd({"execute": "qmp_capabilities"})
def send_keys(keys):
    cmd({"execute": "send-key", "arguments": {"keys": [{"type": "qcode", "data": k} for k in keys]}})
# Dismiss any error dialog / lock screen curtain, clear input box, enter password
send_keys(["ret"])
time.sleep(2.0)
send_keys(["ctrl", "a"])
time.sleep(0.15)
send_keys(["backspace"])
time.sleep(0.2)
for ch in pw:
    keys = ["shift", ch.lower()] if ch.isupper() else [ch]
    send_keys(keys)
    time.sleep(0.08)
time.sleep(0.4)
send_keys(["ret"])
PY
}

if [[ "${STATE:-}" != "desktop" ]]; then
  echo "[win11-vm] Interactive desktop not logged in yet; configuring ephemeral AutoAdminLogon on disposable overlay..."
  EPHEMERAL_PW="E2ePass1234"
  vm_ssh "
net accounts /maxpwage:unlimited | Out-Null
net user ${SSH_USER} ${EPHEMERAL_PW} | Out-Null
Set-LocalUser -Name ${SSH_USER} -PasswordNeverExpires \$true
\$wl = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon'
Set-ItemProperty -Path \$wl -Name AutoAdminLogon -Value '1'
Set-ItemProperty -Path \$wl -Name DefaultUserName -Value '${SSH_USER}'
Set-ItemProperty -Path \$wl -Name DefaultPassword -Value '${EPHEMERAL_PW}'
" >/dev/null 2>&1 || true
  sleep 4
  qmp_sign_in "$EPHEMERAL_PW"
  for _ in $(seq 1 8); do
    if vm_ssh 'if (Get-Process explorer -ErrorAction SilentlyContinue) { "desktop_ok" }' 2>/dev/null | grep -q desktop_ok; then
      STATE="desktop"
      break
    fi
    sleep 2
  done
  if [[ "${STATE:-}" != "desktop" ]]; then
    echo "[win11-vm] Rebooting disposable overlay into AutoAdminLogon desktop..."
    vm_ssh 'Restart-Computer -Force' >/dev/null 2>&1 || true
    sleep 8
    for i in $(seq 1 120); do
      if vm_ssh 'if (Get-Process explorer -ErrorAction SilentlyContinue) { "desktop_ok" }' 2>/dev/null | grep -q desktop_ok; then
        STATE="desktop"
        echo "[win11-vm] AutoAdminLogon desktop ready after ${i}s"
        break
      fi
      sleep 2
    done
  fi
fi

if [[ "${STATE:-}" == "desktop" ]]; then
  echo "[win11-vm] Interactive Windows desktop ready"
else
  echo "[win11-vm] Failed to sign into interactive Windows desktop" >&2
  exit 1
fi

echo "[win11-vm] Ensuring Bun is available inside Windows guest..."
vm_ssh '
$ErrorActionPreference = "Stop"
New-Item -ItemType Directory -Force -Path C:\e2e-run\e2e, C:\e2e-run\out | Out-Null
$bunExe = "$env:USERPROFILE\.bun\bin\bun.exe"
if (-not (Test-Path $bunExe)) {
  irm https://bun.sh/install.ps1 | iex
}
& $bunExe --version
'

echo "[win11-vm] Uploading hexu-ui.exe and e2e suite..."
scp -q -i "$WORK_ROOT/ssh_key" -P "$SSH_PORT" -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null \
  "$BIN" "${SSH_USER}@127.0.0.1:C:/e2e-run/hexu-ui.exe"
scp -q -r -i "$WORK_ROOT/ssh_key" -P "$SSH_PORT" -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null \
  "$REPO_ROOT/e2e" "${SSH_USER}@127.0.0.1:C:/e2e-run/"

echo "[win11-vm] Launching FULL E2E suite in interactive desktop session (via Task Scheduler LogonType Interactive)..."
WIN_STATUS=0
vm_ssh '
$ErrorActionPreference = "Stop"
$bunExe = "$env:USERPROFILE\.bun\bin\bun.exe"
$runner = @"
`$ErrorActionPreference = "Continue"
`$env:PATH = "$env:USERPROFILE\.bun\bin;C:\Program Files\Git\cmd;`$env:PATH"
Set-Location C:\e2e-run
& "$bunExe" C:\e2e-run\e2e\suite.ts --bin C:\e2e-run\hexu-ui.exe --platform windows --out C:\e2e-run\out *> C:\e2e-run\suite.log
Set-Content -Path C:\e2e-run\suite.exit -Value `$LASTEXITCODE
"@
Set-Content -Path C:\e2e-run\run-in-desktop.ps1 -Value $runner -Encoding UTF8
Remove-Item -Force -ErrorAction SilentlyContinue C:\e2e-run\suite.exit, C:\e2e-run\suite.log
$me = (whoami).Trim()
Unregister-ScheduledTask -TaskName HexuUiE2E -Confirm:$false -ErrorAction SilentlyContinue
$action = New-ScheduledTaskAction -Execute "powershell.exe" -Argument "-WindowStyle Hidden -NoProfile -ExecutionPolicy Bypass -File C:\e2e-run\run-in-desktop.ps1"
$principal = New-ScheduledTaskPrincipal -UserId $me -LogonType Interactive -RunLevel Highest
$settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
Register-ScheduledTask -TaskName HexuUiE2E -Action $action -Principal $principal -Settings $settings -Force | Out-Null
Start-ScheduledTask -TaskName HexuUiE2E
'

# Poll completion from host while streaming progress and taking an independent host QMP screendump
for i in $(seq 1 360); do
  if [[ "$i" -eq 25 ]] && command -v socat >/dev/null 2>&1; then
    echo "screendump $WORK_ROOT/host-qmp.ppm" | socat - "UNIX-CONNECT:$WORK_ROOT/monitor.sock" >/dev/null 2>&1 || true
    sleep 1
    if [[ -f "$WORK_ROOT/host-qmp.ppm" ]] && command -v magick >/dev/null 2>&1; then
      magick "$WORK_ROOT/host-qmp.ppm" "$OUT_DIR/host-qmp-desktop.png" 2>/dev/null || true
    fi
  fi
  if vm_ssh 'Test-Path C:\e2e-run\suite.exit' 2>/dev/null | grep -qi true; then
    break
  fi
  sleep 2
done

echo "[win11-vm] Suite output:"
vm_ssh 'Get-Content C:\e2e-run\suite.log -Tail 120' || true
WIN_STATUS="$(vm_ssh '(Get-Content C:\e2e-run\suite.exit).Trim()' 2>/dev/null || echo 1)"

echo "[win11-vm] Downloading artifacts to $OUT_DIR..."
scp -q -r -i "$WORK_ROOT/ssh_key" -P "$SSH_PORT" -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null \
  "${SSH_USER}@127.0.0.1:C:/e2e-run/out/*" "$OUT_DIR/" || true
scp -q -i "$WORK_ROOT/ssh_key" -P "$SSH_PORT" -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null \
  "${SSH_USER}@127.0.0.1:C:/e2e-run/suite.log" "$OUT_DIR/suite.log" || true

echo "[win11-vm] Done. Windows 11 exit=$WIN_STATUS"
exit "$WIN_STATUS"
