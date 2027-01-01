# hexu-ui

A blazingly fast native UI for all your coding agents, built in Rust with `fastframe` and `egui`.

No Electron or WebView. `hexu-ui` targets a sub-1 ms whole-frame UI budget across Linux, Windows, and macOS, compiles to WebAssembly for browser previews, and shares its transport core with mobile (`mobile/`).

Website: [https://hexu.ai](https://hexu.ai)

## Install

### Prebuilt releases

Download the latest Linux binary/AppImage/Flatpak, Windows `.exe`, or macOS universal `.dmg` from [Releases](https://github.com/maci0/hexu-ui/releases), or install via `hexu`:

```sh
curl -fsSL https://hexu.ai/install.sh | sh
```

### Run from source

Build and test from a checkout using `gust` (or plain `cargo`):

```sh
git clone https://github.com/maci0/hexu-ui.git
cd hexu-ui
HOME=/home/maci gust cargo test --locked -j 64
HOME=/home/maci gust cargo run --release --locked --bin hexu-ui -j 64
```

To enable native embedded terminals, build `libghostty-vt` once before compiling:

```sh
make ghostty
```

## Components

| Path | Role |
| --- | --- |
| `src/` | Native desktop UI, retained panes, themes, terminals, CUA Desktop tab, and client adapters |
| `mobile/` | Shared transport and FFI crate (`hexu-ui-mobile`) |
| `web/` | WebAssembly browser build entrypoint and interactive demo |
| `deps/ghostty/` | `libghostty-vt` C bridge for native terminals |
| `assets/`, `linux/`, `macos/`, `windows/` | Icons, fonts, audio, Flatpak/AppImage, DMG, and Windows resource packaging |
| `skills/` | Self-contained bundled UI skills (`hexu-ui`, `hexu-tidy`, `hexu-ui-tabbar`, `hexu-ui-plugin`, bug triage/fix) |
| `bundled-plugins/manager/` | Bundled Manager plugin snapshot for standalone offline builds |
| `vendor/` | Vendored `egui` / `eframe` / `wgpu-core` patches |

## Backends

`hexu-ui` talks to backends strictly through `UiCommand` and `DaemonEvent` adapters in `src/client/`. Paseo (via `hexu-server` or upstream `paseo`) is the first supported backend; additional backends implement the same client boundary without changing UI code.

## Documentation

- [Documentation index](docs/README.md)
- [Architecture](docs/architecture.md)
- [Development guide](docs/development.md)
- [Agent guidelines](AGENTS.md)

## Related repositories

- [maci0/hexu](https://github.com/maci0/hexu): umbrella documentation, plugins, and examples
- [maci0/hexu-cli](https://github.com/maci0/hexu-cli): CLI manager and installers
- [maci0/hexu-server](https://github.com/maci0/hexu-server): native background service and Porffor AOT packaging
- [maci0/hexu-paseo](https://github.com/maci0/hexu-paseo): Paseo backend runtime
