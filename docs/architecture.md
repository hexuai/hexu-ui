# Architecture

`hexu-ui` is a pure-Rust native client built on `egui`, `eframe`, and `fastframe` with a 1 ms p50/p95 whole-frame UI-thread budget.

## Table of Contents

- [Client and backend boundary](#client-and-backend-boundary)
- [Views, explorer tabs, and keyboard shortcuts](#views-explorer-tabs-and-keyboard-shortcuts)
- [Core UI subsystems](#core-ui-subsystems)
- [Rendering and hot paths](#rendering-and-hot-paths)
- [Targets](#targets)
- [Updates on Windows](#updates-on-windows)
- [Crash records and bug reports](#crash-records-and-bug-reports)
- [Compile-time assets (`build.rs`)](#compile-time-assets-buildrs)

## Client and backend boundary

UI views send typed `UiCommand` requests and receive `DaemonEvent` updates through [`src/client/`](../src/client/). Client adapters own sockets, wire encodings, and protocol negotiation.

On the default Hexu 1.0 TCP path, the UI connects to `hexu-server` on `127.0.0.1:6767`. The Tokio gateway transparently forwards traffic to its active `Backend`. `PaseoBackend` supervises the sibling `hexu-paseo-daemon`, and the gateway forwards traffic to the worker's private loopback endpoint.

```mermaid
flowchart LR
    UI["hexu-ui"] <-->|"UiCommand and DaemonEvent"| Client["Client adapter"]
    Client <-->|"Client protocol"| Gateway["hexu-server Tokio gateway"]
    Gateway <-->|"Private local endpoint"| Backend["Active Backend"]
    Backend --> Paseo["PaseoBackend: sibling hexu-paseo"]
    Client <-->|Paired device| Relay["Paseo relay"]
    Relay <-->|Protected session| Paseo
    Backend -.-> Future["Future backends"]
```

The Paseo backend handles wire protocol, authentication, and pairing in 1.0. The UI's Paseo adapter uses JSON over WebSocket and supports negotiated TP3 binary framing (and local `tp3.sock` Unix socket / SHM fast path) on native clients. It also connects directly to unmodified stock upstream Paseo daemons for full interoperability.

### Reconnect and warm handover

- **Warm handover (`server_info.features.warmHandover`):** When the connected daemon advertises `features.warmHandover: true` and sends a `daemon_handover` status notice followed by WebSocket close `1012` (`warm_handover`), `src/client/connection.rs` reconnects immediately and silently without emitting a disconnect banner.
- **Standard reconnect (including stock Paseo):** On a failed attempt or dropped connection without warm handover, the client waits 250 ms and doubles the wait with each further failure, up to 5 s for a local daemon and 30 s for a remote host (with up to 25% random jitter). A completed sign-in, system wake, or explicit **Reconnect** resets backoff to 250 ms; focusing the window triggers an immediate attempt.

Future backends can use the same UI and gateway endpoint by implementing the server's `Backend` trait and honoring the client protocol. See [`hexu-server` architecture](https://github.com/hexuai/hexu-server/blob/main/docs/architecture.md) for the gateway contract and [`hexu` roadmap](https://github.com/hexuai/hexu/blob/main/docs/roadmap.md) for planned changes.

## Views, explorer tabs, and keyboard shortcuts

### Views and tabs

- **`ActiveView` (25 views in `src/state.rs`):** `Conversation`, `NewWorkspace`, `Tasks`, `Schedules`, `Processes`, `Skills`, `Subscriptions`, `Aliases`, `Cleanup`, `Yolo`, `AotPlugin`, `Settings`, `AgentGraph`, `Arena`, `Spydr` (Hive), `Terminal`, `Browser`, `Cua`, `Statistics`, `Map`, `Sweep`, `ImportSessions`, `BugReports`, `VisualAsk`, and `FilePreview`.
- **Terminal workspaces (`src/state/terminal_launch.rs`):** The last control above the message on **New workspace** picks what opens: **Chat**, **Terminal**, or a terminal profile. **Terminal** types the message into the shell as a command, or opens a blank shell. A profile runs its program in place of the shell, with the message where its arguments have `{{{prompt}}}`. The workspace has no agent, and opens on its terminal when selected again. Profiles come from `terminalProfiles` in the daemon settings, or are Claude Code, Codex, OpenCode and Pi without any. Builds without `libghostty-vt`, including the web app, offer only chats.
- **`ExplorerTab` (10 right-pane tabs in `src/state/explorer.rs`):** `Files`, `Changes`, `Tasks`, `Disk`, `Processes`, `Subagents`, `Board`, `Sortie`, `Cua`, and `Memory`.
- **`SettingsSection` (24 sections in `src/ui/settings.rs`):** Organized across `Simple` (Appearance, Typography, Chat, Notifications, Updates), `Standard` (Animations & effects, Sidebar, Keyboard shortcuts, Timeline & tasks, Voice, Agents, Manager, Skills, Plugins, Connectors, MCP, Budgets, Connection, Local daemon, Bug reports), `Expert` (Git, Performance, Doctor), and `Experimental`.

### Default keyboard shortcuts (`src/keybindings.rs`)

All 28 `ShortcutAction` bindings are customizable in **Settings > Keyboard shortcuts** (single strokes or 2-stroke chords with a 1.2 s chord timeout). `Ctrl` maps to `Cmd` on macOS.

| Category | Action | Default binding | Terminal claim by default |
| --- | --- | --- | --- |
| Navigation and tabs | Command palette / commands / files | `Ctrl+K` / `Ctrl+Shift+K` / `Ctrl+P` | No |
| Navigation and tabs | Next agent needing attention | `Ctrl+Shift+I` | No |
| Navigation and tabs | New workspace / new agent / close tab / focus composer | `Ctrl+N` / `Ctrl+T` / `Ctrl+W` / `Ctrl+L` | No |
| Split panes and groups | Split right / split down / close split pane | `Ctrl+\` / `Ctrl+Shift+\` / `Ctrl+Shift+W` | Yes |
| Split panes and groups | Maximize pane / keep active pane only | `Ctrl+Shift+Enter` / `Ctrl+Alt+\` | Yes |
| Split panes and groups | Previous / next split pane | `Ctrl+[` / `Ctrl+]` | No |
| Split panes and groups | Toggle multi-send / add tab to new group | `Ctrl+Shift+M` / `Ctrl+Shift+G` | No |
| Panels, modes and tools | Focus mode / Zen Mode / Vibe Mode | `Ctrl+Shift+F` / `Ctrl+Shift+H` / `Ctrl+Shift+J` | No |
| Panels, modes and tools | Quick terminal | `` Ctrl+` `` | Yes |
| Panels, modes and tools | Toggle sidebar / toggle explorer / dictation / cycle theme | `Ctrl+B` / `Ctrl+E` / `Ctrl+D` / `Ctrl+Alt+T` | No |
| Panels, modes and tools | Agent Office / Tasks board / Settings | `Ctrl+Shift+P` / `Ctrl+Shift+Y` / `Ctrl+,` | No |

## Core UI subsystems

### Sidebar project order

Choose **Group and sort > Project** in the Workspaces sidebar. Drag a project header or a single-workspace project row to move the whole project. You can also focus the row and press `Alt+Up` or `Alt+Down`, or right-click it and choose **Move project up** or **Move project down**.

- **Pin project** puts the project above unpinned projects. Individually pinned workspaces keep their separate section and order.
- With **Nest projects** enabled, moves stay among siblings. Pinning a nested project brings it to the top level until you unpin it.
- Hexu saves the layout locally for each host. **Group and sort > Reset project order** restores alphabetical order within each group and keeps your pins.

### Reusable UI Element & Scientific Visualization Library (`hexu.ui.elements@1`)

`src/ui/elements/` provides a shared declarative widget and scientific visualization layer reused by Plugin AOT (`src/plugin_aot.rs`), Visual Ask (`src/ui/visual_ask/`), and native screens:

- **Decoupled data & math:** `model.rs` and `math.rs` contain zero `egui` imports (ready for `hexu-core` extraction) and enforce fail-closed validation, DoS caps (`MAX_TREE_DEPTH`), linear/log10 nice ticks, EMA smoothing, best-so-far frontier curves, LTTB + min-max envelope downsampling, Pareto dominance, histogram binning, exact p50/p95/p99 quantiles, and perceptual colormaps.
- **Theme-native GPU components:** `LinePlot`, `ScatterPlot`, `BarChart`, `Histogram`, `Heatmap`, `MetricCard`, `MetricGrid`, `Sparkline`, `DataTable`, `Callout`, `KeyValueGrid`, `Stepper`, `DiffStrip`, `Split`, and `Tabs` with colorblind-safe series palettes and distinct marker shapes across all themes.

### First-class Connectors (`src/connectors.rs`)

- **Curated catalog + custom MCP:** 15 built-in presets across 5 categories (`Mail & Calendar`, `Files & Storage`, `Knowledge`, `Engineering`, `Communication`) plus custom remote MCP URL and local stdio connectors, managed in **Settings > Connectors** and staged in the skippable `Connect your tools` Setup Wizard step.
- **Safe defaults & zero-plaintext boundary:** New connectors default to `StartupMode::LazyOnDemand` and `AccessMode::ReadOnly`. Persisted configuration stores only typed `SecretRef` (`EnvVar`, `Keychain`, `DaemonSecret`) and redacted `AuthState` (`Disconnected`, `Configured`, `Expired`, `Error`).
- **Stock Paseo interoperability:** Connectors compile to standard `mcpServers` entries plus optional additive `hexuConnector` metadata so stock Paseo daemons run configured connectors natively via standard MCP while Hexu daemons add OAuth refresh, lazy-start lifecycle, and daemon-measured context footprints.

### Zero-cost Agent Profiler & Flamegraph (`src/agent_profiler.rs`)

- **Strict zero-cost invariant:** Executes zero daemon RPCs, zero timers, zero disk I/O, and zero computation while the Activity Inspector or its **Profile** tab is closed. When open, results are memoized on timeline revision, row count, subagent fingerprint, pending permissions, and view toggles.
- **Interactive analysis & export:** Renders a GPU Flamegraph and chronological Waterfall with click-to-zoom breadcrumbs, Jump-to-timeline, search highlighting, Active-only vs Include-idle toggle, sortable Categories/Slowest-tools breakdown, and Chrome Trace JSON (`traceEvents`) / `.folded` export. Works identically against Hexu and stock Paseo daemons.

### Workspace Hive, Agent Arena, and Unified Tasks Kanban

- **Workspace-scoped Hive & Arena (`src/ui/spydr.rs`, `src/ui/arena.rs`):** Hive runs and Agent Arena duels are scoped per workspace so multiple workspaces advance concurrently. Legacy host-level runs remain accessible under **Host Hive**, and Blind Compare ratings remain shared.
- **Unified Tasks Kanban (`src/ui/tasks.rs`, `src/ui/work_cards.rs`):** **Tools > Tasks** shares one native Kanban board renderer switching between **Agents** and workspace **Work cards** (backed by the `kanban` plugin contract with revision-checked writes).

### Adaptive Prefetch (`src/prefetch/`)

A 100% local on-device probabilistic prefetch learner (`state_dir()/prefetch-model.json`, `0o600`, strict 128 KiB disk cap, zero network upload) models navigation transitions with hierarchical backoff and exponential forgetting under transport-tier budgets and foreground preemption guardrails. Toggle, inspect live status, or reset under **Settings > Performance**.

## Rendering and hot paths

- Panels and rows remain retained (`src/pane.rs`) and repaint only on backend events, input, worker completions, or explicit deadlines.
- Cross-frame caches key every input read (theme, scale, font size, width, clip, atlas, revision) and bound memory size.
- Hot UI crates (`egui`, `epaint`, `egui-wgpu`, `egui_glow`, `fastframe-*`, `zlib-rs`, `memchr`) compile at `opt-level = 3`, while cold dependencies compile at `opt-level = "z"`.

## Targets

| Target | Entrypoint | Notes |
| --- | --- | --- |
| Linux / Windows / macOS | `src/main.rs` | Native `wgpu`/`glow` desktop app with optional `libghostty-vt` C bridge in `deps/ghostty/` |
| WebAssembly | `web/bridge.rs` (`hexu_ui_web`) | [Browser build](../web/README.md) targeting `wasm32-unknown-unknown` (WebGL2/WebGPU) |
| iOS | `src/ios.rs` (`hexu_ui::ios`) | The separate iOS repository implements `ios::Host` and links this crate into its app |
| Android | None | The separate Android repository compiles `src/protocol.rs`, `src/turbopaseo.rs`, `src/connection.rs`, and `src/relay.rs` into its own JNI crate |

Both mobile repositories expect this checkout beside them as `../hexu-ui`.

[`skills/`](../skills/) contains the self-contained UI skills. Raw platform binaries publish under `hexu-ui-v*` on the [UI release track](https://github.com/hexuai/hexu-ui/releases); unified desktop installers and packages (Linux static musl GUI installer, Windows GUI installer, AppImage, Flatpak, universal macOS DMG) publish under matching `hexu-packages-v*` tags in [`hexuai/hexu`](https://github.com/hexuai/hexu/releases).

## Updates on Windows

| Installed by | Location | Updated by |
| --- | --- | --- |
| Direct download | Anywhere writable | `src/releases.rs` |
| The Windows installer or `hexu install` | `%USERPROFILE%\.local\opt\hexu\<release>\hexu-ui.exe` | `hexu.exe update --only hexu-ui`, started by the app |

Windows neither overwrites nor deletes a running program. `swap` in `src/releases.rs` gives it a second, hidden name (`.hexu-ui.exe.0.old`) and then renames the new program over the first, so the path always names a complete program. The app then restarts through `src/update.rs`, and the new process waits for the old one to end. It deletes old binaries, including those of `hexu`, soon after startup. If the new program exits before displaying a window for one second, `src/known_good.rs` restores the earlier version.

`src/releases/windows_tests.rs` covers this behavior. CI compiles the tests on Linux and runs them on Windows.

## Crash records and bug reports

`src/crash.rs` reads two folders and keeps the record's file name as the Bug ID:

| Folder | Written by | Components |
| --- | --- | --- |
| `<hexu home>/ui/crashes/` | `hexu-ui`, `hexu`, and the reader of older `daemon.log` files | `hexu-ui`, `hexu-cli`, `hexu-paseo` |
| `<hexu home>/crashes/` | `hexu-server` ([record fields](https://github.com/hexuai/hexu-server/blob/main/docs/architecture.md#crash-records)) | `hexu-server`, `hexu-paseo`, `plugin` |

Records without a `component` field derive one from their `kind`. A daemon crash already recorded by `hexu-server` is excluded from `daemon.log` scanning.

With the default repository setting, issues and pull requests go to the owning component repository:

| Component | Also covers | Repository |
| --- | --- | --- |
| `hexu-ui` | | `hexuai/hexu-ui` |
| `hexu-cli` | | `hexuai/hexu-cli` |
| `hexu-server` | `hexu-parquet`, `hexu-agent-freeze` | `hexuai/hexu-server` |
| `hexu-paseo` | Terminal and speech workers | `hexuai/hexu-paseo` |
| `plugin` | Plugin compiler | `hexuai/hexu`, or `maci0/paseo-<id>` for `alias`, `subscriptions`, `cleanup`, `daybreak`, and `yolo` |

Any custom repository configured in Settings receives all reports. Reports that an agent works on keep their repository. `src/redact.rs` strips personal data and credentials before a report reaches an agent or GitHub.

## Compile-time assets (`build.rs`)

- Compresses JetBrains Mono NL fonts, model pricing data, Win2k SVG icons, Rice-encoded PCM audio, and the Manager plugin snapshot (`bundled-plugins/manager/`, overridable via `HEXU_PLUGINS_DIR`) into `OUT_DIR`.
- Links `deps/ghostty/hexu-ui.c` against `builds/ghostty-vt` (or `HEXU_UI_GHOSTTY_PREFIX`) when present.
- Embeds Windows icons, `VS_VERSION_INFO`, and manifest via `windows/resource.rs`.
