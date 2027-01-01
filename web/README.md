# hexu-ui Web (Experimental)

> [!WARNING]
> **Experimental:** hexu-ui Web compiles the full desktop `native/hexu-ui` interface to WebAssembly. It is not part of the default desktop build or release packages.

hexu-ui Web builds `native/hexu-ui` (`--example hexu_ui_web`) for `wasm32-unknown-unknown`, rendering the desktop `AppState`, `ui::render_app`, icons, widgets, and all built-in themes onto an HTML `<canvas>` using an opaque high-performance WebGL2 context by default (with `?renderer=webgpu` override and fallback), and connecting over WebSocket to a Paseo server or running an in-page `?demo` backend.

## Prerequisites

- Rust 1.98 or newer with the `wasm32-unknown-unknown` target installed (`rustup target add wasm32-unknown-unknown` when using rustup).
- `wasm-bindgen` CLI matching the `wasm-bindgen` version in [../Cargo.lock](../Cargo.lock).
- `bun` to run [build.ts](build.ts).
- Optional: `wasm-opt` (from Binaryen) to shrink the release `.wasm` bundle.

## Build and run locally

From the repository root, build the release bundle into `builds/hexu-ui-web/`:

```sh
make hexu-ui-web
```

Or invoke the Bun script directly to build and serve locally with a same-origin `/ws` proxy to a Paseo server:

```sh
bun native/hexu-ui/web/build.ts --serve --daemon http://127.0.0.1:6767
```

Open `http://127.0.0.1:4173/` in a browser. By default hexu-ui Web derives the daemon WebSocket URL from `window.location` (`ws://<host>/ws` on `http:`, `wss://<host>/ws` on `https:`).

Query parameters:

- `?url=wss://host:port/ws` overrides the initial daemon WebSocket URL.
- `?renderer=webgpu` requires WebGPU without falling back to WebGL2.
- `?renderer=webgl2` skips WebGPU fallback and runs on WebGL2 only.
- `?theme=<name>` sets the initial theme using any desktop theme name (`light`, `dark`, `midnight`, `liquid-glass`, `vista-aero`, `win2k`, `winxp`, `macos9`, etc.; defaults to Light).
- `?demo` starts the [demo](#demo) and ignores `?url`.

## Demo

`?demo` runs the full desktop UI without a Paseo server. [../src/web/demo.rs](../src/web/demo.rs) drives `AppState` through `UiCommand` and `DaemonEvent` with sample workspaces, agents, conversations, pending permission prompts, Explorer files and diffs, and Workspace Board posts without opening a WebSocket. Reloading the page resets the demo.

## Same-origin deployment

Serve the files in `builds/hexu-ui-web/` (`index.html`, `hexu_ui_web.js`, `hexu_ui_web_bg.wasm`) on the same origin as the Paseo server's `/ws` endpoint:

- Configure your reverse proxy (Caddy, nginx, or Traefik) to serve `builds/hexu-ui-web/` with `application/wasm` for `.wasm` files and proxy `/ws` WebSocket upgrades to the Paseo daemon.
- If served directly behind Paseo's static handler without an `application/wasm` MIME rule, the generated JS loader falls back to `ArrayBuffer` instantiation automatically.

## Verification

Run host unit tests for the browser module (`url_util`, demo backend):

```sh
make hexu-ui-web-check
```

Or directly:

```sh
cargo test --manifest-path native/hexu-ui/Cargo.toml --locked web::
```

## Current limitations

- Connects over Paseo's JSON WebSocket protocol; binary hexu (`tp1`/`tp3`) framing and relay Noise tunnels are native-only.
- Desktop OS subsystems (local SQLite caches, PTY/Ghostty terminals, embedded Chromium CDP browser, local MicroVMs, native dictation/audio, compiled AOT plugins, and self-updates) are stubbed in the browser build.
- Daemon passwords entered in the browser stay in memory for the current tab only and are never persisted or logged.
