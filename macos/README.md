# hexu-ui for macOS

From the repository root (Xcode, Rust 1.98+), `./macos/build.sh` builds the Rust desktop binary and AppKit handlers and ad-hoc signs `target/bench-fast/hexu.app`. Bundle ID `ai.hexu.app` and `Contents/MacOS/hexu-ui` stay fixed to keep permissions and preferences across upgrades.

`make dmg` builds the universal DMG (macOS 13+, Apple silicon and Intel) in `dist/`. It needs `rustup target add aarch64-apple-darwin x86_64-apple-darwin` and Zig 0.17+. Install the [Hexu server gateway](../docs/architecture.md#client-and-backend-boundary) separately to connect to a local workspace.

Unsigned downloads need **System Settings → Privacy & Security → Open Anyway** once. The updater needs a writable installation directory. Allow **Privacy & Security → App Management** if macOS blocks the update. Updates without a developer certificate can prompt again for permissions such as microphone access.

Run UI tests with `cargo test --locked --profile bench-fast --bin hexu-ui ui::`. To check the menus with isolated settings, start the mobile fixture and run the following from the repository root.
```sh
profile=$(mktemp -d)
HEXU_HOME="$profile/hexu" XDG_CACHE_HOME="$profile/cache" \
  target/bench-fast/hexu.app/Contents/MacOS/hexu-ui --url ws://127.0.0.1:17677/ws
```
Verify **View** toggles both side panels/palette/file finder/composer focus; both **File** actions open agent creation without submitting.

## SDK-free Linux builds

Needs Zig 0.17.1, LLVM (`llvm-ar` and `llvm-objcopy`), CMake, Python 3, and the Rust targets `aarch64-apple-darwin` and `x86_64-apple-darwin`.

From the repository root, run `bash macos/cross-build.sh hexu-ui aarch64-apple-darwin` for Apple silicon or use `x86_64-apple-darwin` for Intel. Pass `check` as a third argument to compile the tests. The build uses Zig Darwin headers and generates linker stubs from locked Cargo dependencies. The [macOS CI workflow](../.github/workflows/ci-macos.yml) checks both architectures.
