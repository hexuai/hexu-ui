# Desktop VM End-to-End (E2E) Testing

`hexu-ui` includes a cross-platform desktop UI E2E harness under `e2e/` that drives a real compiled binary inside real virtual machines on **Desktop Linux (X11 and Wayland)** and **Windows 11**.

## Architecture

1. **Opt-in Loopback Introspection Bridge (`src/e2e.rs`)**:
   - Completely inert (single relaxed atomic check, zero threads, zero sockets) unless `HEXU_UI_E2E_PORT` is set in the environment.
   - Binds strictly to `127.0.0.1:<port>` and exposes:
     - `GET /health`: process ID, frame counter, connection status, and active GPU backend string.
     - `GET /state`: structured snapshot of views, workspaces, agents, tabs, splits, sidebar, explorer, composer, timeline, permissions, questions, overlays, theme palette RGB, terminal output preview, plugins, bug reports, window geometry, semantic layout rects, and segmented control alignment records.
     - `POST /screenshot`: triggers `ctx.request_screenshot`, saves the rendered PNG, and returns dimensions, mean luminance, standard deviation, non-uniform pixel ratio, and SHA-256 digest.
     - `POST /op`: deterministic checkpoint/injection operations (viewport commands, fixture injections, file drop simulation, clean close).
2. **Deterministic Mock Daemon (`e2e/mock-daemon.ts`)**:
   - Speaks the WebSocket protocol at `/ws` with full feature flags, rich Markdown/Mermaid/tool-call timelines, local Git fixtures, real OS shell PTY terminals, permissions, questions, steer queues, plugins (Manager, Alias, Subscriptions, Sortie, Cleanup), and plugin storage.
   - Exposes an HTTP control API at `/__control/*` for inspecting wire requests and injecting permissions, questions, attention alerts, turn holds, and connection drops.
3. **Real OS Input & Windowing Drivers (`e2e/drivers/`)**:
   - `linux-x11.ts`: `xdotool`, `wmctrl`, `xclip`, and `import`/`scrot`.
   - `linux-wayland.ts`: headless Sway (`swaymsg`), `wtype`, `wl-clipboard`, and `grim`.
   - `windows.ts`: PowerShell + Win32 P/Invoke (`SendInput`, `User32`, `System.Windows.Forms.Clipboard`, `Graphics.CopyFromScreen`).
4. **Disposable VM Runners (`e2e/vm/`)**:
   - `e2e/vm/run-linux-vm.sh`: creates a disposable qcow2 CoW overlay from an Ubuntu 24.04 cloud image, installs X11 + Wayland (Sway) + Mesa software rendering + Bun, runs the complete suite on both X11 and Wayland, collects artifacts, and removes the overlay on exit.
   - `e2e/vm/run-win11-vm.sh`: creates a disposable qcow2 CoW overlay plus copied `OVMF_VARS.fd` and `tpm/` state from a base Windows 11 VM, runs headless QEMU (`-display none`) on isolated ports, executes the suite in the interactive Windows desktop session, collects artifacts, and cleans up on exit.

## Running the Suite

### Directly inside a desktop session

```sh
# Linux X11
bun e2e/suite.ts --bin ./target/release/hexu-ui --platform linux-x11 --out ./e2e-results/x11

# Linux Wayland (under Sway)
bun e2e/suite.ts --bin ./target/release/hexu-ui --platform linux-wayland --out ./e2e-results/wayland

# Windows 11
bun e2e/suite.ts --bin .\hexu-ui.exe --platform windows --out .\e2e-results\windows
```

### In disposable KVM VMs

```sh
# Desktop Linux (X11 + Wayland)
chmod +x e2e/vm/run-linux-vm.sh
LINUX_BASE_IMG=/var/lib/libvirt/images/noble-base.img \
  e2e/vm/run-linux-vm.sh --bin ./dist/hexu-ui-linux-x64 --out ./e2e-results/linux

# Windows 11
chmod +x e2e/vm/run-win11-vm.sh
WIN11_BASE_DIR=/path/to/win11-base-vm \
  e2e/vm/run-win11-vm.sh --bin ./dist/hexu-ui-windows-x64.exe --out ./e2e-results/windows
```

## Coverage Matrix

| Category | Verified Interactions |
| --- | --- |
| 1. Lifecycle & Windowing | Cold launch, WS handshake, GPU render sanity, narrow/standard/wide resize, maximize/restore, zoom scaling, single-instance `hexu://` deep links, clean restart persistence, exit code 0, zero orphans, zero crash dumps |
| 2. Hosts & Connection | Connection settings, Add Host modal, offline disconnect handling, automatic reconnect recovery, hard daemon crash responsiveness (no UI freeze, frames + real OS input continue while disconnected) + automatic reconnect, Windows console window close survival (daemon + plugins survive `WM_CLOSE` / `CTRL_CLOSE_EVENT`, no `0xC000013A` / `3221225786` kill) |
| 3. Workspaces, Sidebar & Panes | Sidebar toggle (`Ctrl+B`), grouping, filtering, workspace switching, split right (`Ctrl+\`), split down (`Ctrl+Shift+\`), OS mouse drag on split divider, maximize/restore pane, unsplit |
| 4. Conversation & Composer | OS click focus, multiline (`Shift+Enter`), OS clipboard text copy/paste and image paste, file drops, slash menu, streaming Markdown/tables/code/Mermaid/tool cards, prompt recall (`Up`/`Down`), active-turn queuing, cancel turn, create agent (`Ctrl+T`) |
| 5. Approvals, Questions & Alerts | Tool permission `allow_once`, `allow_always`, `deny`, interactive questions, attention alert, toast notification |
| 6. Search & Command Palette | Global palette (`Ctrl+K`), typing query, `Escape` dismissal, in-chat Find (`Ctrl+F`) |
| 7. Workspace Tools & Terminal | Overview drawer, Changes/Diffs viewer on real Git fixture, File Explorer, Tasks/Disk/Processes/Subagents/Board/Sortie/Memory tabs, integrated Terminal executing real OS shell commands |
| 8. Plugins & Manager | Alias view, Subscriptions view, Plugins settings, Manager memory, segmented control highlight alignment |
| 9. Settings, Themes & Bug Reports | Settings sections, FPS HUD, typography/sound/motion config, update banner, Bug Reports log findings + severity + prefill + repo override, 17-theme live switching with pixel luminance & distinct hash checks |
