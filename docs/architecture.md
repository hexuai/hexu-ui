# Architecture

`hexu-ui` is a pure-Rust native client built on `egui`, `eframe`, and `fastframe` with a 1 ms p50/p95 whole-frame UI-thread budget.

## Client and backend boundary

- UI views never touch sockets, wire encodings, or backend-specific schemas directly.
- All backend communication flows through typed `UiCommand` requests and `DaemonEvent` updates in `src/client/`.
- Paseo (`hexu-server` or standard `paseo`) is implemented as the first backend adapter using JSON WebSocket and the version-negotiated TurboPaseo binary wire format (`src/turbopaseo.rs`).

## Rendering and hot paths

- Panels and rows remain retained (`src/pane.rs`) and repaint only on backend events, input, worker completions, or explicit deadlines.
- Cross-frame caches key every input read (theme, scale, font size, width, clip, atlas, revision) and bound memory size.
- Hot UI crates (`egui`, `epaint`, `egui-wgpu`, `egui_glow`, `fastframe-*`, `zlib-rs`, `memchr`) compile at `opt-level = 3`, while cold dependencies compile at `opt-level = "z"`.

## Targets

| Target | Entrypoint | Notes |
| --- | --- | --- |
| Linux / Windows / macOS | `src/main.rs` | Native wgpu/glow desktop app; optional `libghostty-vt` C bridge in `deps/ghostty/` |
| WebAssembly | `web/bridge.rs` (`hexu_ui_web`) | Full desktop UI compiled to `wasm32-unknown-unknown` (WebGL2/WebGPU) |
| Mobile core | `mobile/` (`hexu-ui-mobile`) | Reuses `src/protocol.rs` and `src/turbopaseo.rs` for iOS/Android FFI |

## Compile-time assets (`build.rs`)

- Compresses JetBrains Mono NL fonts, model pricing data, Win2k SVG icons, Rice-encoded PCM audio, and the Manager plugin snapshot (`bundled-plugins/manager/`, overridable via `HEXU_PLUGINS_DIR`) into `OUT_DIR`.
- Links `deps/ghostty/hexu-ui.c` against `builds/ghostty-vt` (or `HEXU_UI_GHOSTTY_PREFIX`) when present.
- Embeds Windows icons, `VS_VERSION_INFO`, and manifest via `windows/resource.rs`.
