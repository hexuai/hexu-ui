# hexu-ui

Run and orchestrate coding agents across local and remote hosts in a native Rust desktop, web, and mobile-shared UI built with `fastframe` and `egui`.

No Electron or WebView. `hexu-ui` targets a sub-1 ms p50/p95 whole-frame UI budget across Linux, Windows, and macOS, compiles to WebAssembly for browser previews, and shares core code with the separate iOS and Android apps.

Website: [https://hexu.ai](https://hexu.ai)

## Install

### Prebuilt releases

Download unified desktop installers and packages (`hexu-installer-linux-x64` 3.7 MB static musl GUI installer, `hexu-installer-windows-x64.exe`, AppImage, Flatpak, universal macOS DMG) from [`hexuai/hexu` Releases (`hexu-packages-v*`)](https://github.com/hexuai/hexu/releases), download raw platform binaries from [`hexuai/hexu-ui` Releases (`hexu-ui-v*`)](https://github.com/hexuai/hexu-ui/releases), or install via `hexu`:

```sh
curl -fsSL https://hexu.ai/install.sh | sh
```

### Run from source

Build and test from a checkout using `gust` (or plain `cargo`):

```sh
git clone https://github.com/hexuai/hexu-ui.git
cd hexu-ui
gust cargo test --locked -j 64
gust cargo run --release --locked --bin hexu-ui -j 64
```

To enable native embedded terminals, build `libghostty-vt` once before compiling:

```sh
make ghostty
```

## CLI options

Launch `hexu-ui [OPTIONS] [HEXU_LINK]`. Environment overrides: `PASEO_DAEMON_URL`, `PASEO_DAEMON_PASSWORD`, `HEXU_UI_NO_BUILTIN_PLUGINS`, and `HEXU_UI_AOT_PLUGINS`.

| Option | Effect |
| --- | --- |
| `-h`, `--help` | Show CLI usage and exit |
| `--version` | Print `hexu-ui <version>` and exit |
| `--url <WS_URL>` | Connect to a daemon at this WebSocket URL |
| `--password <VALUE>` | Authenticate with this daemon password |
| `--open-url <LINK>` | Open a `hexu://` or `paseo://` deep link |
| `--theme <NAME>` | Start with a named theme (30 built-in themes plus `auto`, such as `light`, `dark`, `tokyo-night`, `e-ink`, `vista-aero`, `liquid-glass`, `win2k`, `winxp`, `macos9`, `nextstep`, `kde2`, `cde`, `beos`) |
| `--titlebar <STYLE>` | Select `custom` or `system` window titlebar |
| `--size <WIDTHxHEIGHT>` | Set the initial window size in logical pixels |
| `--renderer <NAME>` | Select `wgpu` (`vulkan`) or `glow` (`gl`, `opengl`) |
| `--no-builtin-plugins` | Start with built-in plugin interfaces disabled |
| `--test-daemon` | Check the configured daemon connection without opening a window |
| `--plugin-slot-schema` | Print the JSON Schema for `hexu.slot.v1.*` native plugin UI slots and exit |
| `--manager-log [--json]` | Inspect local `Ctrl+Space` Manager request timing and failure logs |

## Key capabilities

- **Workspaces, File previews, and Tasks Kanban:** Multi-word workspace filtering, read-only workspace **File preview** tabs (rendered Markdown by default, Source for line links, splits/pinning/session restore), and one unified native **Tasks** Kanban renderer switching between **Agents** and workspace **Work cards**.
- **Per-workspace Hive & Agent Arena:** Run independent Hive worker trees and Agent Arena duels concurrently across separate workspaces, while retaining **Host Hive** access and shared Blind Compare ratings.
- **First-class Connectors (`Settings > Connectors` & Setup Wizard):** 15 curated built-in MCP presets across 5 categories (`Mail & Calendar`, `Files & Storage`, `Knowledge`, `Engineering`, `Communication`) plus custom remote URL or local stdio connectors. Defaults to lazy-on-demand startup, read-only access, and zero-plaintext `SecretRef` storage (`EnvVar`, `Keychain`, `DaemonSecret`), compiling to standard `mcpServers` for stock Paseo compatibility.
- **Zero-cost Agent Profiler & Flamegraph:** Open the Activity Inspector **Profile** tab (or Command Palette **Open agent profiler**) for an interactive GPU Flamegraph, chronological Waterfall, slowest-tools table, and Chrome Trace JSON / `.folded` export. Computes purely on demand from in-memory timeline rows with zero daemon RPCs, timers, or overhead when closed, across both Hexu and stock Paseo daemons.
- **Reusable UI & SciViz Library (`hexu.ui.elements@1`):** GPU-rendered `LinePlot`, `ScatterPlot`, `BarChart`, `Histogram`, `Heatmap`, `MetricCard`, `MetricGrid`, `Sparkline`, `DataTable`, and structural widgets shared by Plugin AOT, Visual Ask, and native screens.
- **Adaptive Prefetch, Context Footprints, and Resources:** Local on-device probabilistic prefetch learner (`Settings > Performance`), per-plugin and per-skill context footprint totals, and vertical hold-and-drag tree depth scrubbing in Resources.
- **Stock Paseo compatibility & warm handover:** Connects directly to `hexu-server` or unmodified upstream Paseo daemons. Reconnects silently and immediately when a daemon advertises `features.warmHandover`, and falls back automatically to standard exponential backoff on stock Paseo daemons.

## Plugin install links

`hexu://plugin/install/<owner>/<slug>` (alias `hexu://plugins/<owner>/<slug>`) opens **Settings > Plugins** and prompts before installing. The dialog displays the [Plugin Shop](https://github.com/hexuai/hexu-plugins) entry, its pinned commit, permissions, and review status; **Install** pins the connected host to that commit. Append `?registry=<https-url>` to target another registry.

## Components

| Path | Role |
| --- | --- |
| `src/` | Native desktop UI, retained panes, `src/ui/elements/`, `src/connectors.rs`, `src/agent_profiler.rs`, `src/prefetch/`, themes, terminals, CUA Desktop tab, and client adapters |
| `web/` | WebAssembly browser build entrypoint and interactive demo |
| `deps/ghostty/` | `libghostty-vt` C bridge for native terminals |
| `assets/`, `linux/`, `macos/`, `windows/` | Icons, fonts, audio, Linux dependencies, macOS app support, and Windows resource packaging |
| `skills/` | Self-contained bundled UI skills (`hexu-ui`, `hexu-tidy`, `hexu-ui-tabbar`, `hexu-ui-plugin`, bug triage/fix) |
| `bundled-plugins/manager/` | Bundled Manager plugin snapshot for standalone offline builds |
| `vendor/` | Vendored `egui` / `eframe` / `wgpu-core` patches |

## Documentation

- [Documentation index](docs/README.md)
- [Architecture, views, shortcuts, and subsystems](docs/architecture.md)
- [Native plugin UI slots](docs/plugin-slots.md)
- [Remote hosts and pairing](docs/remote-hosts.md)
- [Development guide](docs/development.md)
- [Testing and stock Paseo compatibility](docs/testing.md)
- [Agent guidelines](AGENTS.md)

## Related repositories

- [hexuai/hexu](https://github.com/hexuai/hexu): umbrella documentation, bundled plugins, GUI installers, unified desktop releases (`hexu-packages-v*`), and examples
- [hexuai/hexu-cli](https://github.com/hexuai/hexu-cli): CLI manager and shell installer
- [hexuai/hexu-server](https://github.com/hexuai/hexu-server): Tokio gateway, warm-handover controller, WASM plugin host, and self-extracting server bundle
- [hexuai/hexu-core](https://github.com/hexuai/hexu-core): shared Rust crates and plugin/connector/protocol contracts
- [hexuai/hexu-paseo](https://github.com/hexuai/hexu-paseo): Paseo backend runtime
- [hexuai/hexu-plugins](https://github.com/hexuai/hexu-plugins): SHA-pinned community Plugin Shop
