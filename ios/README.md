# ktrlr for iOS

A SwiftUI app on a shared Rust core. The core (`crates/ktrlr-mobile`) is a client of the ktrl daemon's JSON-RPC protocol, exposed to Swift through UniFFI. The app is a view over that core and holds no domain logic. The Needs you, Sessions and Machines tabs read the hub live, a session opens as Chat or Terminal, and Add a device connects the app to a real hub over ssh; Settings lists the device and its key.

## Prerequisites

Xcode 27.2 with the iOS 26 simulator runtime, the rust targets `aarch64-apple-ios` and `aarch64-apple-ios-sim` (`rustup target add`), and `xcodegen` (`brew install xcodegen`). Later slices also need `vendor/ghostty` initialized and Zig 0.16 on PATH (`mise install`), as the desktop build does.

## Recipes

Run them in this order from the repo root.

1. `just ios-core` builds the Rust core for both targets (arm64 only), generates the Swift bindings into `ios/KtrlrCore/Sources/KtrlrCore/`, and packs `ios/KtrlrCore/KtrlrMobileCore.xcframework`. Both outputs are gitignored.
2. `just ios-project` regenerates `ios/Ktrlr.xcodeproj` from `ios/project.yml`. The generated project is checked in so plain Xcode opens it.
3. `just ios-build` or `just ios-test` builds the app, or runs the unit tests, on the iPhone 17 Pro simulator. Output goes to `ios/build/`.
4. `just ios-shot [screen] [out.png]` launches the built app on the simulator and saves a screenshot, by default to `/var/tmp/ktrlr-ios-<screen>.png`. The simulator stays booted; `xcrun simctl shutdown booted` stops it.

`just ios-tables` regenerates `ios/Ktrlr/Generated/` (the status words and hive / hive-light tokens, taken from `src/status.rs` and `src/settings.rs`); the tests `swift_status_table_is_current` and `swift_theme_table_is_current` fail while the checked-in files are stale. `just mobile-test` runs the Rust tests of the core. None of these recipes is part of `just build` or `just test`.

## Poke build

A debug build that connects the app on the simulator to your local ktrlr hub, so you can feel the phone terminal before the ssh link exists. Run `just ios-poke`. It builds the core and the app, starts a bridge on 127.0.0.1 (ports 7781 for `ktrl daemon stdio`, 7782 for `hc connect` in the `ktrlr` core session), boots the iPhone 17 Pro simulator and launches the app. The Sessions tab lists your sessions by repository and workspace, with filter chips (All, Needs you, one per lane, one per machine when there are several) and your loose terminals under Terminals; tap a session to open it on its default view (Chat for a session whose agent runs the conversation, Terminal otherwise, see Chat below), or a loose terminal to open it alone. The Machines tab lists the machines the hub links. Typing and the key row go into the real terminal. The terminal takes the phone's size while it is open (it resizes again on rotation and when the keyboard shows or hides), and herdr-core gives the desktop its size back when the phone's attach ends: on leaving the screen, in the background, when the link drops, and when the app is killed. Ctrl-c in the recipe stops the bridge. `crates/ktrlr-mobile/tests/poke_terminal.rs` checks the size comes back on a clean close, a dropped link and a killed client, against a scratch core session.

The simulator window is DeviceHub in Xcode 27 (there is no Simulator.app); `just ios-poke` opens it. `xcrun simctl io booted screenshot` works with or without a window.

The bridge has no authentication and listens on loopback only. Overrides: `KTRLR_POKE_KTRL` (the ktrl to run), `KTRLR_POKE_HC`, `KTRLR_POKE_HC_SESSION`, `KTRLR_POKE_DAEMON_PORT`, `KTRLR_POKE_CORE_PORT`. `KTRLR_POKE_NO_BUILD=1` reuses the last builds. `KTRLR_SIM` (a UDID or a device name, default "iPhone 17 Pro") picks the simulator for `just ios-build`, `just ios-test`, `just ios-shot` and `just ios-poke`; a second poke instance also needs its own `KTRLR_POKE_DAEMON_PORT` and `KTRLR_POKE_CORE_PORT`. The app builds its hub over the bridge only when launched with `KTRLR_POKE_DAEMON` and `KTRLR_POKE_CORE` set (host:port), and only in debug builds (`ios/Ktrlr/Poke`, under `#if DEBUG`). The hub is the same `Hub` the ssh link uses: it takes a link factory, and the bridge is one. When the poke variables are set they win over a saved device, so `just ios-poke` works as before.

The terminal view (`ios/Ktrlr/Terminal`) scrolls with a drag and coasts after it, shows a jump-to-bottom button while scrolled up, selects on a long press (drag the handles to change it; the edit menu offers Copy and Paste), takes a pinch to change the font size (9 to 24 pt, kept across launches), draws wide characters, emoji, box drawing and blocks in their cells, and accepts input-method composition (the marked text shows at the cursor until it is committed). Hardware keys: ctrl and alt chords, arrows, home, end, page up and down and F1 to F12 go through the key encoder, cmd+c and cmd+v copy and paste, other cmd chords do nothing. The key row scrolls sideways; the symbols and paging keys follow the first ten.

`ios/KtrlrUITests` holds the scripted walk-through (scheme `KtrlrPoke`) that takes the screenshots against a scratch hub. It skips itself without its environment. `TerminalPolishUITests` drives `ios/KtrlrUITests/fixture/fixture.sh`, which a scratch core session must run: `HC_SESSION=ktrlr-poke-test-ui hc run --bg bash ios/KtrlrUITests/fixture/fixture.sh`, with the bridge started on `KTRLR_POKE_HC_SESSION=ktrlr-poke-test-ui` and a scratch `KTRLR_APP_HOME`.

## Live state

`Hub` (`crates/ktrlr-mobile/src/hub.rs`) holds one link to the daemon (a connection for calls and one for events, because the daemon sends only notifications on a connection that subscribed), reads `session.list`, `machine.list` and `terminal.list`, applies `session.*` events to that snapshot and reads everything again after a `missed` notice or a machine change, and pushes each snapshot to `HubStore` (`ios/Ktrlr/Hub`). The daemon's 15 s heartbeat is the keepalive: 45 s of silence drops the link. A dropped link reconnects at once, then with a 1 s to 30 s backoff. `wake()` (the app coming to the foreground, or `NWPathMonitor` seeing another network) retries a waiting hub and probes a connected one. The last snapshot persists in the app's caches folder, so a cold start shows it faded, with the link capsule saying "Offline, as of" its time. While the hub is not connected, rows are faded and cannot be opened, and nothing is queued.

## Needs you

The Needs you tab (`ios/Ktrlr/NeedsYou`) lists what waits on the person, by machine, newest first, and its badge counts the items. The list comes from the core (`crates/ktrlr-mobile/src/needs_you.rs`), which the hub fills from five sources: a blocked terminal agent (its report from `session.list`, plus the numbered menu on its screen, read with `terminal.read` once per report and only for blocked terminals), a blocked conversation session's pending question or permission request (`conversation.show`), a `ktrl ask` question (`ask.list`), and a plugin approval (an unread `mod` notification that asks for action). Every blocked session has at least one item, so the Sessions "Needs you" chip, which counts the sessions that have an item, always agrees with the tab.

One tap answers an option through the op that takes it: a terminal menu sends the option's digit with `terminal.keys` (no Enter), an ask uses `ask.answer`, a conversation question or permission uses `conversation.answer`. Several questions in one request, a multi-pick ask, a menu the screen did not show and a plugin approval have no one-tap answer: the row lists the words and offers Open terminal or Open session (approvals say to answer on the desktop). Nothing is queued: with the hub away the buttons are off. A sent answer shows "Sent" until the daemon's next snapshot drops the item, and a `not_found` or `conflict` reply shows "Answered elsewhere". `terminal_question.rs` finds the menu in a terminal's text; the desktop has no such reader, so its cases are the shapes claude draws and its own tests.

`ios/KtrlrUITests/NeedsYouUITests.swift` drives it against a scratch hub with two blocked stub agents (a numbered menu, and a dialog with no menu); it needs `TEST_RUNNER_POKE_ASK_SESSION` and `TEST_RUNNER_POKE_TRUST_SESSION` besides the poke variables.

## Chat

A session has two views, Chat and Terminal, as chips under the title. The session opens on Chat when `conversation.show` says its agent runs the conversation view, and on its first terminal otherwise (a TUI agent or a shell). The Chat chip is off for a session in the terminal view, because there is nothing to read or send until the desktop switches it. Leaving the session closes the conversation; the Terminal chip attaches the terminal at the phone's size as before and detaches when the view changes.

`Hub::open_conversation` (`crates/ktrlr-mobile/src/conversation.rs`) reads `conversation.show`, follows `conversation.item` and `conversation.changed` on the hub's events connection, and pushes a whole `ChatView` to the app after each batch of events. `chat.rs` turns the daemon's items into turns: markdown text, tool calls as one line (name, command or path, `+3 -1`, state) with a collapsed body, and diffs. The daemon's items carry no diff, so the core builds one from an edit call's input as the desktop does (old and new text, or the per-file unified diff of codex), cut at 40 lines with "N more lines". The daemon has no paging for a conversation: the whole item list is read once, the core shows the last 60 turns and "Show earlier" widens the window. A new link and a `missed` notice read the conversation again. Messages go out with `conversation.send`, Stop is `conversation.interrupt`, and a docked question or permission request answers through `Hub::answer` like a Needs you item (one tap for a single question; several questions or a multi-pick say to answer elsewhere). Nothing is queued: with the hub away the composer, Stop and the ask buttons are off.

The app side is `ios/Ktrlr/Session`: `ChatStore` (what the screen holds between pushes), `ChatScreen` (transcript, live line with Stop, composer), `ToolCallRow` and `DiffView`, `AskDock`, `Composer` and `Markdown` (fenced code, headings, lists and quotes as blocks, inline styling from `AttributedString(markdown:)`; no markdown library). The transcript follows the end while the person has not scrolled up, and a jump button shows the way back, with a dot for turns that arrived meanwhile. The transcript is a plain `VStack`, not a lazy one: a lazy stack with bottom anchoring and an opened diff kept SwiftUI in a layout loop.

`ios/KtrlrUITests/ChatUITests.swift` drives it against a scratch hub whose sessions run a made-up claude (a shell script that speaks stream-json: a transcript with a long edit, a permission request, a turn that never ends). It needs the poke variables and `TEST_RUNNER_POKE_CHAT_SESSION`, `_ASK_SESSION`, `_SLOW_SESSION` and `_TERMINAL_SESSION` (session names); it skips itself without them.

## Banners

`ios/Ktrlr/Banner` shows a banner over every screen (a root overlay, above the tabs and the pushed screens). A new Needs you item gets a banner with the session, machine and question, and the same one-tap options as the Needs you row (`AnswerOptionButton` is the one button both use, so they share `HubStore.answer` and its states). Tapping the top of the banner opens the session or terminal, or the Needs you tab for an item with neither. A swipe up dismisses it (VoiceOver has a Dismiss action), it hides itself after 12 s unless a finger is on it (3 times longer with VoiceOver on), and the next queued question follows; "+N more" opens the Needs you tab. A session that goes from working to idle or done gets a smaller banner with no buttons, 5 s long, and a tap opens the session. A shown banner gives a haptic and a VoiceOver announcement, and with Reduce Motion on it fades instead of sliding. There are no local or push notifications: the banner shows only while the app is open.

`BannerPolicy` decides when a banner shows. It is a pure Swift struct (tested in `BannerPolicyTests`) and not Rust, because what it reads that no snapshot holds is the screen the person is on, which `AppNavigation` tracks: the selected tab and the session or terminal on screen. The first snapshot pushed over a live link only sets the baseline, so the cached copy and the items found at launch never show. After that an item id shows once while it stays in the list, never on the Needs you tab, never for the session or terminal on screen, and a queued banner leaves when its item is answered elsewhere or the person opens what it is about. Questions come before finished turns, and at most three finished turns wait.

`ios/KtrlrUITests/BannerUITests.swift` drives it against a scratch hub whose agents act when the test creates files (`go-1`, `go-2`, `go-3` in `TEST_RUNNER_POKE_BANNER_DIR`); it needs `TEST_RUNNER_POKE_BANNER_ONE`, `_TWO`, `_THREE` and `_DONE` (session names) besides the poke variables.

## The ssh link

`crates/ktrlr-mobile/src/ssh.rs` is the link the app uses against a real hub (see Add a device below), and terminals open a third exec channel running `ktrl core stdio` on the hub. `Hub.overSsh(config:signer:cachePath:listener:)` builds a hub, `connect()` returns a `ConnectOutcome`, and `pinHostKey(openssh:)` pins the key a `hostKeyUnknown` offered.

- Key exchange order: `mlkem768x25519-sha256`, then `sntrup761x25519-sha512` (both names), then `curve25519-sha256`. The outcome and the `Connected` link state carry the negotiated name and `postQuantum`.
- Host key: pinned as `type base64`. With no pin the handshake finishes, no credentials are sent, and the outcome is `hostKeyUnknown` with the SHA-256 fingerprint. A different key than the pin is `hostKeyChanged`, with no way to trust it from there.
- Auth: `none`, then ECDSA P-256 through the `KeySigner` callback, which returns the raw 64 bytes r||s that CryptoKit gives. Rust builds the ssh signature. `keyRefused` carries the authorized_keys line to copy.
- Each daemon connection is an exec channel on one ssh session (`REMOTE_DAEMON_COMMAND`: `~/.local/share/ktrlr/bin/ktrl`, else the newest `ktrl-<version>` there, else `~/.local/bin/ktrl`, else PATH, then `daemon stdio`). `incompatible` means no `ktrl` (exit 127) or a daemon that refuses hello. Keepalive is 15 s, 3 misses, like the desktop's machine links.
- `cargo run --example probe -- <host[:port]> --user NAME --key FILE [--trust]` (from `crates/ktrlr-mobile`, through `just cargo`) prints the outcome and kex against a real sshd. It never reads `~/.ssh`. `examples/demo_hub.rs` is a made-up hub on 127.0.0.1 with a fixed host key that serves a scratch daemon and `ktrl core stdio` of a scratch core session with one made-up terminal, `bash demo-terminal.sh` (`--home`, `--hc-session`, `--ktrl`); its test key and `authorized_keys` are under `<home>/ssh`.
- `tests/ssh_daemon.rs` runs the link against an in-process russh server (`tests/support/ssh_server.rs`) that serves a scripted daemon.

## Add a device

`ios/Ktrlr/Device` holds it. With no device and no poke bridge the tabs show "No hub yet" with an Add a device button, and Settings has the same button. The form takes a name, host, port (22) and user, and shows this iPhone's key with Copy key, Share key and the command that adds it on the hub (`mkdir -p ~/.ssh && echo '<line>' >> ~/.ssh/authorized_keys`). Connect runs `Hub.connect` on a throwaway hub and acts on the `ConnectOutcome`:

- `hostKeyUnknown`: the trust sheet shows the host key's SHA-256 fingerprint and the key exchange with a "Post-quantum" chip. Trust pins the key with `pinHostKey` and connects again. Cancel leaves nothing pinned or saved.
- `keyRefused`: the form says the key is not on the hub yet and keeps the key and command in reach. Try again connects again.
- `unreachable` and `incompatible`: the form shows the step that failed or what `ktrl` on the hub said.
- `hostKeyChanged`: a blocking sheet with the trusted and the offered fingerprint and no way to trust the new key. From Settings it offers Remove device or Cancel, and nothing reconnects until the device is removed.
- `connected`: the device is saved (`DeviceStore`, a JSON file in Application Support with the pinned key and the kex seen), the app's hub connects to it and the app lands on Sessions.

`KeyStore` is the one ssh key of the install, ECDSA P-256 (`ecdsa-sha2-nistp256`), and implements the core's `KeySigner` (raw r||s). On a device it is a Secure Enclave key and the Keychain holds its handle. The simulator takes a software key and the Keychain: the simulator build is not code signed, so the Keychain answers errSecMissingEntitlement (-34018) and the key goes to a protected file in Application Support instead. A signed build uses the Keychain with no change. The authorized_keys comment is `ktrlr-<device name>`. The app holds one device for now.

Settings shows the device (name, `user@host`, link state, a "Post-quantum" chip when the negotiated exchange was ML-KEM or sntrup, kept from the last connection while the link is down), "Copy key again" and Remove device (which forgets the hub and its pin; the key stays in the hub's authorized_keys). Terminals open over ssh: the first one opens a third exec channel running `ktrl core stdio`, and the channel closes with the last open terminal.

To try it in the simulator without a real machine, run `just ios-demo-hub` (`scripts/ios-demo-hub`). It builds `examples/demo_hub` and `ktrl`, makes three made-up sessions, one question and one terminal (a key menu, `bash demo-terminal.sh`) in a scratch home (`/var/tmp/ktrlr-ios-demo-hub`, core session `ktrlr-demo-hub`, never your own) and serves them over ssh on 127.0.0.1:7790 with a made-up host key, which stays up until ctrl-c. Build and install the app (`just ios-build`, then `xcrun simctl install booted ios/build/Build/Products/Debug-iphonesimulator/Ktrlr.app` and `xcrun simctl launch booted app.ktrlr.ios`, without the poke variables) and add a device with host `127.0.0.1`, port 7790 and user `demo`. Check the fingerprint the recipe prints, trust it, copy the key, append the line to `/var/tmp/ktrlr-ios-demo-hub/ssh/authorized_keys` in a terminal on the Mac and connect again. `KTRLR_DEMO_HUB_PORT`, `KTRLR_DEMO_HUB_HOME`, `KTRLR_DEMO_HUB_HC_SESSION`, `KTRLR_DEMO_KTRL` and `KTRLR_DEMO_NO_BUILD=1` override the defaults.

`ios/KtrlrUITests/AddDeviceUITests.swift` runs the flow against `demo_hub` (it appends the app's key to the hub's authorized_keys file itself, and needs the `TEST_RUNNER_ADD_DEVICE_*` variables listed in its comment) , opens the hub's terminal over ssh and types into it (`testOpenTheDemoHubsTerminalOverSshAndTypeIntoIt`, which also needs `TEST_RUNNER_ADD_DEVICE_TERMINAL=bash demo-terminal.sh`), and checks that a pinned key that differs from the hub's shows the blocking sheet. In debug builds `KTRLR_RESET_DEVICES=1` starts with no devices and `KTRLR_SEED_DEVICES` (a JSON array) starts with those, in a separate devices file (`ios/Ktrlr/Poke/DebugDevices.swift`).

## Routes

A device has one or more addresses, each with a rule: on Wi-Fi named X (one or more names), on any other network, or never automatically. The order is the order they are tried in. Add a device takes an optional second address, and Settings > Routes adds, edits, reorders and removes them. The Rust core picks (`route::choose_route`, pure and table-tested): the routes whose rule fits the network, never the others, so a home LAN address that is out of reach is not dialled away from home. "Any other network" means a network no Wi-Fi rule of the device names, whatever the order. Every route checks the device's one pinned host key, and a route that shows another key is a changed-key refusal. The link capsule and the Settings row say which route is in use ("Connected via Tailscale") when a device has more than one.

The app tells the core the network at launch, on foreground and when NWPathMonitor reports a change (`Hub.set_network`), and a live link over a route that no longer fits is closed so the hub reconnects on the right one. The Wi-Fi name comes from `NEHotspotNetwork.fetchCurrent` (`HotspotWifiName`), which iOS answers only with the Access Wi-Fi Information entitlement and location permission. This build has neither (they need the developer account), so the name is unknown and the core dials every route that may fit, in order, with a 3 second limit on lookup, connect and handshake while more than one is in the running. A lone route keeps the full timeouts.

The simulator has no Wi-Fi: in debug builds `KTRLR_DEBUG_SSID=<name>` or `KTRLR_DEBUG_NETWORK=wifi|cellular|wired|offline` sets the network, and Settings has a Debug network field for the Wi-Fi name. `ios/KtrlrUITests/RoutesUITests.swift` runs a two-route device against two `demo_hub`s that share one host key (its comment lists the `TEST_RUNNER_ROUTES_*` variables). Devices saved before routes load as one route that every network uses.

## Layout

`crates/ktrlr-mobile` is its own cargo workspace with its own `Cargo.lock` and `target/`, listed in the root `exclude`. It builds with the `mobile` profile (size-optimized, stripped).

`ios/KtrlrCore` is a local Swift package: the xcframework as a binary target plus the generated bindings.

`ios/Ktrlr` holds the app sources and `ios/KtrlrTests` the unit tests. The app has no signing team and builds for the simulator only.

## Builds

This machine is shared by several sessions. Run cargo only through `just cargo` (the recipes above do), and run the recipes through the build guard so builds queue instead of running at once.
