# hexu-ui mobile

- **iOS:** UIKit hosts Rust/egui UI+daemon client (separate workspace/conversation panes); SwiftUI handles connection form+QR scanner.
- **Android:** Views app links this crate's Rust client via JNI, sharing [protocol.rs](../src/protocol.rs) (agent models, timeline decoding, request builders): browses/searches <=200 active agents, loads latest timeline page (100 entries, whole turns), queues messages during active turns, clears composer on daemon acceptance.
- **Pairing:** `paseo daemon pair` (protected relay required), scan QR/pick QR image/paste link, **Connect** (in-memory for launch only).
- **Direct:** `wss://host/ws` (`ws://` trusted networks only, device-reachable) + optional daemon password (saved without query params).

## Build on Apple silicon

Needs rustup (Rust 1.98+), Xcode+iOS SDK, XcodeGen; Android adds JDK 21, Gradle 9.9.0, SDK 37.2, build tools 37.0.0, NDK 28.2.13676358 (`ANDROID_HOME` if not `~/Library/Android/sdk`, `ANDROID_NDK_HOME`, `GRADLE` if off PATH). From this directory:
```sh
rustup target add aarch64-apple-ios-sim aarch64-apple-ios aarch64-linux-android
export PATH="$(dirname "$(rustup which rustc)"):$PATH"
./build.sh simulator   # ./build.sh device | ./build.sh android
```
Outputs: unsigned `ios/build/Build/Products/Release-{iphonesimulator,iphoneos}/hexu.app`, `android/build/outputs/apk/debug/hexu-debug.apk`. For devices, set signing team+unique bundle ID in generated `ios/hexu.xcodeproj` (regenerating overwrites).

## Verify & TestFlight

- Unit tests: `cargo test --locked`. Live daemon (>=1 active agent): `HEXU_UI_TEST_URL=<ws-or-pairing-url> cargo test read_only_daemon -- --ignored`.
- Fixture (`cargo run --locked --example fixture` in another terminal): run the `hexu` scheme tests in Xcode (ARM64 simulator); Android emulator: `adb reverse tcp:17677 tcp:17677`, connect `ws://127.0.0.1:17677/ws`, open **Mobile test**, send **Hello**, verify under **You**.
- Android smoke (fixture running, APK installed): `ANDROID_SERIAL=emulator-5554 node android/smoke.mjs` (`adb devices` serial; restarts hexu-ui, port 17677).
- **TestFlight:** Sign into Xcode with Apple Developer team for `ai.hexu.mobile`, `DEVELOPMENT_TEAM=<team-id> ./ios/testflight.sh`.
