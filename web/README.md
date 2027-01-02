# hexu-ui Web (Experimental)

> [!WARNING]
> **Experimental:** hexu-ui Web is available as a separate WebAssembly build.

The `hexu_ui_web` example compiles the desktop interface for `wasm32-unknown-unknown` and renders it on an HTML canvas using WebGL2 by default. To use it with a live workspace, connect over WebSocket to the [Hexu server gateway](../docs/architecture.md#client-and-backend-boundary). The in-page demo uses sample data.

## Prerequisites

- Rust 1.98 or newer with the `wasm32-unknown-unknown` target installed (`rustup target add wasm32-unknown-unknown` when using rustup).
- `wasm-bindgen` CLI matching the `wasm-bindgen` version in [../Cargo.lock](../Cargo.lock).
- `bun` to run [build.ts](build.ts).
- Optional: `wasm-opt` (from Binaryen) to shrink the release `.wasm` bundle.

## Build and run locally

From the repository root, build the release bundle into `builds/hexu-ui-web/`:

```sh
make web
```

Or build and serve locally with a same-origin `/ws` proxy to the running Hexu server:

```sh
bun web/build.ts --serve --daemon http://127.0.0.1:6767
```

Open `http://127.0.0.1:4173/` in a browser. The default WebSocket URL comes from `window.location` (`ws://<host>/ws` on `http:`, `wss://<host>/ws` on `https:`).

Query parameters:

- `?url=wss://host:port/ws` overrides the initial daemon WebSocket URL. For a direct cross-origin connection, allow the app's HTTP origin in the daemon configuration.
- Paste a protected relay pairing link in Connection settings, or paste its `#offer=…` fragment after the app URL. An encoded `relay://` address also works as `?url=`. After reading the address, the browser removes pairing material and query-bearing endpoint overrides from its address bar. Use Connection settings when an endpoint has credentials so the initial page URL stays clear of them.
- `?renderer=webgpu` prefers WebGPU and falls back to WebGL2 if initialization fails.
- `?renderer=webgl2` prefers WebGL2 and falls back to WebGPU if initialization fails.
- `?renderer=auto` uses the default order, WebGL2 then WebGPU. The canvas reports the active backend in its `data-renderer` attribute.
- `?theme=<name>` sets the initial theme using any desktop theme name (`light`, `dark`, `midnight`, `liquid-glass`, `vista-aero`, `win2k`, `winxp`, `macos9`, etc.; defaults to Light).
- `?demo` starts the [demo](#demo) and ignores `?url`.

## Demo

`?demo` runs the UI with local sample data for workspaces, agents, conversations, pending permission prompts, Explorer files and diffs, and Workspace Board posts. The [demo adapter](../src/web/demo.rs) drives `AppState` through `UiCommand` and `DaemonEvent`. Reloading the page resets the demo.

## Same-origin deployment

Deploy the entire `builds/hexu-ui-web/` directory. The browser loads `index.html`,
`hexu_ui_web.js`, `hexu_ui_web_bg.wasm`, and `wasm-plugins.json`. Keep the plugin
inventory even when it is empty, along with any plugin files it lists.
Serve `.wasm` files with `application/wasm` and proxy WebSocket upgrades on the
same origin's `/ws` path to `hexu-server`.

If the static file handler omits the `application/wasm` MIME type, the generated JavaScript loader falls back to `ArrayBuffer` instantiation.

## Wasm plugins

Copy the client component of a locally available ABI 1 plugin into the browser
bundle by passing its directory. The matching server plugin must be enabled
on the connected daemon.

```sh
bun web/build.ts --serve --daemon http://127.0.0.1:6767 --wasm-plugin ../alias
```

For Alias, try `/alias add webcheck Hello from the browser` in a workspace,
then run `/webcheck` in an agent conversation. The browser uses the packaged
client Wasm while the daemon reads and saves the alias settings. Use
`--wasm-plugin` again to make another local client component available.
The browser does not compile clients from daemon file paths.

## Verification

Run host unit tests for the browser module (`url_util`, demo backend):

```sh
make web-check
```

Or directly:

```sh
cargo test --locked web::
```

Build the bundle with `make web` before running the browser tests. They use
headless Chromium on Linux with SwiftShader. `smoke.ts` checks startup
recovery, both renderers, fallback, and WebSocket connections. `e2e.ts` uses the
app against a mock daemon: chat, approvals, Explorer, terminals, uploads,
reconnects, a relay connection, and what the browser saves.

```sh
npm install --no-save --no-package-lock playwright@1.60.0 @getpaseo/relay@0.23.3
npx playwright install --with-deps --no-shell chromium
export PLAYWRIGHT_MODULE="$PWD/node_modules/playwright/index.mjs"
export HEXU_RELAY_MODULE="$PWD/node_modules/@getpaseo/relay/dist/e2ee.js"
bun web/smoke.ts
bun web/e2e.ts
```

## Current limitations

- The browser uses the Paseo adapter's JSON WebSocket protocol through the gateway. Protected relay connections carry the same JSON protocol inside encrypted WebSocket frames.
- The browser build leaves out what needs the desktop: local SQLite caches, the embedded Chromium browser, local MicroVMs, compiled AOT plugins, and self-updates. A command that needs the desktop app says so.
- Terminals use a [small VT parser](../src/web/terminal_vt.rs) instead of Ghostty. Every character takes one column, so wide characters are misaligned, and programs get no mouse events.
- An attached file can have at most 32 MiB.
- Daemon passwords and relay keys stay in the memory of the current tab and are never persisted or logged. Hosts added by a relay address are not remembered after a reload.
