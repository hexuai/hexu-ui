# hexu-ui for macOS

In `native/hexu-ui` (Xcode, Rust 1.98+), `./macos/build.sh` builds Rust desktop binary+AppKit handlers and ad-hoc signs `target/bench-fast/hexu.app` (shares config/session/daemon settings). Bundle ID `ai.hexu.app` and `Contents/MacOS/hexu-ui` stay fixed to keep permissions and preferences across upgrades.

Repo root: `make hexu-ui-dmg` builds universal DMG (macOS 13+, Apple silicon+Intel) in `dist/` (needs `rustup target add aarch64-apple-darwin x86_64-apple-darwin`, Zig 0.17+). Unsigned downloads need **System Settings → Privacy & Security → Open Anyway** once. Self-update needs writable dir (e.g. **Applications**; allow **Privacy & Security → App Management** if blocked); without developer cert, updates re-prompt permissions (e.g. mic).

UI tests: `cargo test --locked --profile bench-fast --bin hexu-ui ui::`. Isolated menu check (mobile fixture running, `native/hexu-ui`):
```sh
profile=$(mktemp -d)
HEXU_HOME="$profile/hexu" XDG_CACHE_HOME="$profile/cache" \
  target/bench-fast/hexu.app/Contents/MacOS/hexu-ui --url ws://127.0.0.1:17677/ws
```
Verify **View** toggles both side panels/palette/file finder/composer focus; both **File** actions open agent creation without submitting.

## SDK-free Linux builds

Needs Zig 0.17.1, LLVM (`llvm-ar`/`llvm-objcopy`), CMake, Python 3, Rust targets `aarch64-apple-darwin`+`x86_64-apple-darwin`. Repo root: `bash native/hexu-ui/macos/cross-build.sh hexu-ui aarch64-apple-darwin` (`hexu` CLI; `x86_64-apple-darwin` Intel; 3rd arg `check` type-checks hexu-ui tests). Uses Zig Darwin headers and generates linker stubs from locked Cargo deps. Release builds both arches on Sortie into ad-hoc-signed universal `hexu-ui-macos.dmg`; Linux/Windows publish independently. Run [hexu-ui macOS check](../../../.github/workflows/hexu-ui-check-macos.yml) (`sdk_free_product`=`hexu`|`hexu-ui`) to test release builds on both arches.
