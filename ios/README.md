# ktrlr for iOS

A SwiftUI app on a shared Rust core. The core (`crates/ktrlr-mobile`) is a client of the ktrl daemon's JSON-RPC protocol, exposed to Swift through UniFFI. The app is a view over that core and holds no domain logic. This is the scaffold: four empty tabs and the core's version in Settings.

## Prerequisites

Xcode 27.2 with the iOS 26 simulator runtime, the rust targets `aarch64-apple-ios` and `aarch64-apple-ios-sim` (`rustup target add`), and `xcodegen` (`brew install xcodegen`). Later slices also need `vendor/ghostty` initialized and Zig 0.16 on PATH (`mise install`), as the desktop build does.

## Recipes

Run them in this order from the repo root.

1. `just ios-core` builds the Rust core for both targets (arm64 only), generates the Swift bindings into `ios/KtrlrCore/Sources/KtrlrCore/`, and packs `ios/KtrlrCore/KtrlrMobileCore.xcframework`. Both outputs are gitignored.
2. `just ios-project` regenerates `ios/Ktrlr.xcodeproj` from `ios/project.yml`. The generated project is checked in so plain Xcode opens it.
3. `just ios-build` or `just ios-test` builds the app, or runs the unit tests, on the iPhone 17 Pro simulator. Output goes to `ios/build/`.
4. `just ios-shot [screen] [out.png]` launches the built app on the simulator and saves a screenshot, by default to `/var/tmp/ktrlr-ios-<screen>.png`. The simulator stays booted; `xcrun simctl shutdown booted` stops it.

`just mobile-test` runs the Rust tests of the core. None of these recipes is part of `just build` or `just test`.

## Poke build

A debug build that connects the app on the simulator to your local ktrlr hub, so you can feel the phone terminal before the ssh link exists. Run `just ios-poke`. It builds the core and the app, starts a bridge on 127.0.0.1 (ports 7781 for `ktrl daemon stdio`, 7782 for `hc connect` in the `ktrlr` core session), boots the iPhone 17 Pro simulator and launches the app. The Sessions tab lists your sessions and loose terminals; tap one to open it live. Typing and the key row go into the real terminal. The terminal takes the phone's size while it is open (it resizes again on rotation and when the keyboard shows or hides), and herdr-core gives the desktop its size back when the phone's attach ends: on leaving the screen, in the background, when the link drops, and when the app is killed. Ctrl-c in the recipe stops the bridge. `crates/ktrlr-mobile/tests/poke_terminal.rs` checks the size comes back on a clean close, a dropped link and a killed client, against a scratch core session.

The simulator window is DeviceHub in Xcode 27 (there is no Simulator.app); `just ios-poke` opens it. `xcrun simctl io booted screenshot` works with or without a window.

The bridge has no authentication and listens on loopback only. Overrides: `KTRLR_POKE_KTRL` (the ktrl to run), `KTRLR_POKE_HC`, `KTRLR_POKE_HC_SESSION`, `KTRLR_POKE_DAEMON_PORT`, `KTRLR_POKE_CORE_PORT`. `KTRLR_POKE_NO_BUILD=1` reuses the last builds. The app enters poke mode only when launched with `KTRLR_POKE_DAEMON` and `KTRLR_POKE_CORE` set (host:port), and only in debug builds.

`ios/KtrlrUITests` holds the scripted walk-through (scheme `KtrlrPoke`) that takes the screenshots against a scratch hub. It skips itself without its environment.

## Layout

`crates/ktrlr-mobile` is its own cargo workspace with its own `Cargo.lock` and `target/`, listed in the root `exclude`. It builds with the `mobile` profile (size-optimized, stripped).

`ios/KtrlrCore` is a local Swift package: the xcframework as a binary target plus the generated bindings.

`ios/Ktrlr` holds the app sources and `ios/KtrlrTests` the unit tests. The app has no signing team and builds for the simulator only.

## Builds

This machine is shared by several sessions. Run cargo only through `just cargo` (the recipes above do), and run the recipes through the build guard so builds queue instead of running at once.
