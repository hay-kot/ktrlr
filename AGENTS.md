# ktrlr

ktrlr is a desktop control plane for coding agents: a native GPUI app (`ktrlr`) on top of stock [herdr-core](https://github.com/herdrdev/herdr-core). It is a hard fork of [herdr-app](https://github.com/herdrdev/herdr-app) and a personal tool, kept in a public repo.

Read `.hive/design-docs/ktrlr-architecture.md` before you change anything structural. It explains the plan (app, `ktrl` CLI and daemon, crates, UI model, mods) and the build order. If `AGENTS.local.md` exists, read it too.

## How we build ktrlr

These are Hayden's standing rules. `.hive/design-docs/hayden-preferences.md` keeps the full list and how often he has said each one.

- Ship small and often. Push every working slice green; never hold a big unpushed batch, even for a large feature.
- The app is a view pane over its daemon: no domain logic in the app, everything through daemon ops ("Where code goes").
- Every feature is multi-machine from the start: sessions, tasks, chats, inboxes, workspaces, Drive and tracked repos ("Where code goes").
- Daemon config reloads live: every key, always, with a test ("Code").
- Nothing talks to herdr's servers or sends herdr anything: no updater, telemetry or feedback endpoints of theirs. The one allowed contact is the download of the pinned herdr-core from releases.herdr.dev (`src/core_bin.rs`; on WSL, core's own `install.sh` from there, `src/wsl.rs`).
- Every op is open to agents: never refuse a call because an agent session made it (Hayden, 8643cf67 and bde5e4cd removed such gates). An op may record who made a call, as `memory.approve` does. Unenforced: no test can tell a refusal from a real check.
- Features are hackable: pages, views and sidebar sections come from registered kinds and features, so a feature or a mod adds one without editing menus.

## Delivery

ktrlr is in rapid-iteration mode. There are no PRs, and GitHub Actions runs release builds only.

1. Work on `main` and commit.
2. Run `git pull --rebase origin main`.
3. Run `mise run fmt`, then `mise run cargo check -p <crate>` and `mise run cargo test -p <crate>` for each crate you touched. Run the `ktrlr` app crate's tests only when `src/` changed.
4. Push fast-forward only: no merge commits, no force pushes.

The full `mise run build` and `mise run test` run on `main` after the push, in a dedicated gate session, only when `main` moved since its last green run. Whoever broke `main` fixes it forward. A green `mise run test` on a clean worktree records its commit for every checkout of this Mac (`scripts/green`), and `mise run pre-release` then skips its own full run when only the version, `CHANGELOG.md`, `README.md`, `AGENTS.md`, `docs/` or `site/docs/` changed since; it says so, and `KTRLR_RETEST=1` runs the tests anyway.

Builds share one machine with other sessions. Several checkouts that built at once with every core locked it up and forced a hard reboot, so:

- Run cargo through mise (`mise run build`, `mise run test`, `mise run cargo <args>`), never bare. The tasks cap jobs at 6 (`CARGO_BUILD_JOBS` in `mise.toml`) and run cargo under `nice -n 10` (`scripts/cargo`).
- Scripts in `scripts/` follow the same rule: they call `scripts/cargo ...`, and `scripts/cargo-calls.test.ts` fails on a bare cargo call. The one exception is `scripts/box`, whose build runs inside the rust container, where the host's `scripts/cargo` does not exist.
- Subagents never build or test in their own git worktree. Builds and tests run only in the session's main checkout, where cargo's build lock queues them.

Keep `.github/workflows/ci.yml` building and testing, so CI can start again later. It is disabled on GitHub (`gh workflow disable ci`): Actions runs only `release-platforms.yml`, which adds the Linux app and static Linux ktrl to each published release and to its `latest.json` (Hayden, #181 and #29) and then points the dev channel's `channels/dev.json` at it (`scripts/channel-publish`, t-nularfv5), and `site.yml`. It also builds and smoke-tests the Ktrlr Cloud image, and pushes it to ghcr.io only when the repository variable `CLOUD_IMAGE_PUBLISH` is `true` (unset: Hayden has not approved a registry push). Its build-only `workflow_dispatch` builds any ref and publishes nothing, and also builds and tests on Windows: run it (`gh workflow run release-platforms.yml -f ref=main`) to check Windows work, since there is no Windows machine here (#34). Add no workflow that runs on push or pull requests, and do not enable `ci`. Commits are signed.

Releases: `KTRLR_RELEASE_NOTES=<file> mise run release <version>` on an Apple Silicon Mac cuts one on GitHub (README, "Release"). The notes are for people: plain sentences, internal chores left out, grouped by the area they touch and then by kind, so Hayden sees at a glance what each release changed where. An area is a `###` heading, one of Sessions, Chats, Drive, Cloud, Plugins, Workflows, Inbox, Tasks, Memory, Settings, Notifications, Machines, CLI, Platforms, Docs (`AREAS` in `scripts/changelog.ts`). Under it a kind is a `####` heading: Features, Improvements or Fixes, empty ones left out. A `[CLI only]`, `[Backend only]` or `[UI coming]` marker still starts the line. Between releases, add your lines under `## [Unreleased]` at the top of `CHANGELOG.md`, never under a released version, under the right area and kind, and add those headings when they are missing:

```
## [Unreleased]

### Plugins

#### Fixes

- A plugin that ... no longer ...
```

The release turns that section into the version's entry. Entries released before v0.1.176 have flat `### Features` kinds with no area; leave them as they shipped. A `git pull --rebase` over a release commit can slide your new line into the version just cut, so the mise tasks set up a merge driver that keeps it under `[Unreleased]` and a pre-push hook that refuses a push which changed a released entry, or whose `[Unreleased]` has a heading that is not a known area or kind or a line outside one (`scripts/changelog.ts`). If the hook stops you, move the line back up or under its area and kind, and push again. The release pushes a `chore: release v<version>` commit to main and a tag. Installed apps update from the latest release. Each release also becomes the dev channel's (`channels/dev.json`). The stable channel moves only by hand: `mise run promote <version>` (Hayden's call, never an agent's own; `--dry-run` reads and checks without writing, `--withdraw <version> "<reason>"` pulls a bad stable). It prints a report and builds nothing. It also uploads `stable-<version>.md` to the `channels` release: every dev entry since the last stable merged by area and kind, with the known issues on top (`bun scripts/changelog.ts stable <last stable|-> <version> [stable.json]` prints the same). A regression is a task tagged `regression` and `affects:<version>`, then `fixed-in:<version>` when the fix ships: the report lists the ones that affect the version, and `--known <task id>` puts one in stable's known issues.

A Features line ships with its docs, as the changelog line does. ktrlr.app (`site/`, deployed on each release) documents every feature: `site/features.yml` maps each one to its page. In the same commit, add or update the feature's row there and its page or section (the `docs-page` skill does both, `docs-style` sets the voice), or add the row as `status: missing` so the gap shows. A change to what a documented feature does updates its page. `bun site/coverage.mts --gaps` lists features without a page and the `[Unreleased]` Features lines to check; the gate session runs it and lists new gaps in its report.

Commit subjects are lowercase conventional commits (`fix: ...`, `feat: ...`). Add a body that says why when the change is not mechanical.

## Building and testing

`mise install` sets up the tools `mise.toml` pins: Rust (the toolchain sessions build and format with), Zig 0.16.0 (the only version `ghostty-sys` builds with), Bun, uv, jq, cargo-about and, on macOS, xcodegen. The code builds with Rust 1.95.0 or newer, which CI uses. `mise tasks` lists every task; `mise run <task>` runs one. Init the submodule once: `git submodule update --init vendor/ghostty`.

- `mise run build`: debug build.
- `mise run fmt`: formats the workspace with the Rust toolchain `mise.toml` pins, so every checkout formats the same way. `mise run fmt-check` checks it, and the pre-push hook runs it. Never run `cargo fmt --all`: it formats `vendor/`.
- `mise run test`: Bun script tests plus the Rust tests. The Rust test binaries run three at a time (`scripts/test-rust.ts`; `KTRLR_TEST_JOBS` sets how many), the slowest first, and the ones that measure CPU or time run alone after them. On Windows it skips the `ktrlr-shell` tests, because some of them fail there and predate the fork. On a Mac it ends with the iOS app's tests (`scripts/mobile-tests`): the `ktrlr-mobile` Rust tests, then the Swift unit tests and the demo mode's UI test on the simulator. The Swift tests run only when what they build from (`scripts/ios-inputs`) changed since a commit they passed on in any checkout of this Mac, or since the last release, and the output says when they are skipped (`scripts/green`). `KTRLR_MOBILE_TESTS=all` runs them anyway, `=rust` leaves the Swift tests out and `=none` both; without Xcode, its simulator or the rust simulator target the Swift tests skip themselves and say so, and that run is not recorded as green (`ios/README.md`, "Recipes").
- `mise run install`: release build, installed with the platform installer.
- `mise run cloud-image`: the Ktrlr Cloud container image (`deploy/cloud/Dockerfile`), built locally as `ktrlr-cloud:dev`. Docker builds load the machine too: build one at a time.
- `mise run target-size`: how much disk this checkout's `target/` takes.
- `mise run trim`: drops stale build output (see below).
- `mise run box-test`: the tests against a real machine over real ssh (`crates/ktrl/tests/box_ssh.rs`), after `scripts/box up` starts the Docker container (OrbStack) with sshd and a Linux ktrl. `scripts/box up --stable` puts the last stable release's ktrl on the box instead, and `mise run box-test` then runs only the tests of this build's hub against it. Manual only, never in `mise run test`; `scripts/box down` when done.
- `mise run notices`: regenerates `THIRD-PARTY-NOTICES` after a dependency or bundled-asset change (cargo-about 0.9.3 comes from `mise install`). `cargo test` fails until you do.

Every session checkout builds into its own `target/`, and together they filled the disk once. Dev and test builds keep only line tables for workspace crates and no debug info for dependencies; set `debug = true` locally when you need a debugger. sccache (`~/.cargo/config.toml`, 20 GiB cap) shares dependency builds across checkouts, but it cannot cache workspace crates, whose incremental data is most of `target/`. Vendored path crates build without incremental data.

Run `mise run trim` after each slice you push. Every release bumps the workspace version, so each pull of `main` builds every workspace crate again under a new hash, and the old copies stay in `target/` (one checkout reached 70G). `mise run trim` removes the workspace crates' artifacts, all incremental data and `target/release`; dependencies stay built, so the next build only recompiles the workspace crates. Do not build release in a session: the gate builds and releases it.

A dev build (anything not made by `scripts/package`) run without `KTRLR_APP_HOME` uses `~/.config/ktrlr-dev`, and without `KTRLR_HC_SESSION` the core session `ktrlr-dev` (`dev_env` in `src/build_info.rs`), so it never opens on your real setup or the installed app's daemon. All dev builds of every checkout share that dev home, so still point `KTRLR_APP_HOME` at a scratch home and set `KTRLR_HC_SESSION` to a test name for a test. A dev window names itself: `Ktrlr (dev · <session> · <commit>)` in its title and a chip in the page bar. Subcommands and `--help` only talk.

On Linux, test UI changes in the sandbox: `scripts/sandbox up`, then `do <command> [json]`, `status`, `shot` (screenshot), `record` (video), `move|click|drag|hold|release` (pointer input, window px), `type`, `key <keysym> [Control_L ...]`, `log`, `opened` (links the window asked to open), `hc ...`, `ktrl ...`, `restart`, `down`. It has its own core session, home and headless display (Weston + Xwayland) under `/var/tmp/ktrlr-sandbox`. Never fake input on a real display. Run `scripts/sandbox down` when done.

Clean up what you start. A session that launches the app, a `ktrl` daemon or capture fixtures stops them when the check or screenshot is done, and always before it posts `DONE:`. Run `mise run dev-stop` before a handoff or a stop: it ends every dev app, daemon and scratch core started from this checkout, and nothing else. A dev build's daemon stops with the app that started it, and tests tie theirs to the test process (`KTRLR_DAEMON_EXIT_WITH`).

A check script that runs its own daemon sets `KTRLR_DAEMON_EXIT_WITH=<its pid>`, so the daemon and its agents end with the script, also when it is killed. Without it, an agent of the conversation view outlives its daemon by 15 minutes on purpose, so that a restart or an update keeps it (`ORPHAN_SECS` in `crates/ktrlr-daemon/src/conversation/host.rs`); a core that stops ends none. Then stop in this order: `ktrl session stop` for each session, `ktrl daemon stop`, `hc server stop`, and move `<data home>/conversation-hosts` away, which ends any agent left within seconds. Never kill the `/bin/sh -c D=$1; orphan=$2` shells by pid: they are what ends the agent, and without them it runs forever. Look for leftovers by working folder (`lsof -a -d cwd`), since an agent's command line does not name the scratch home.

Never stop, signal or restart someone else's app or core, including a herdr-app install on the same machine. Use an isolated app home and core session for testing.

## Screenshots and videos

`screencapture` does not work in agent sessions: they run without the macOS Screen Recording permission. Capture through the app instead. It renders its own frame back from the GPU, at full Retina size, with no permission:

- `mise run shot [out.png]`: one frame of the window.
- `mise run record <secs> [out.mp4] [fps]`: a video (default 10 fps, needs `ffmpeg`) plus a poster `out.png` beside it. Debug builds take a few frames per second at Retina size; slow frames repeat, so the length stays right.

Both talk to the app on `KTRLR_APP_HOME`. Without it they use this checkout's scratch home under `/var/tmp/ktrlr-<id>`, start this build there when nothing answers, and stop it again when they end. To drive it between captures, start it with `scripts/capture up` (it prints its `KTRLR_APP_HOME`), run `KTRLR_APP_HOME=<that home> target/debug/ktrlr do ...`, and stop it with `scripts/capture down`. Embedded web views (WKWebView) come out blank: they are not part of GPUI's frame. The scratch app draws its updates while its window is covered (`KTRLR_DRAW_WHILE_HIDDEN`, which `scripts/capture` sets): a covered macOS window gets no frames, so a shot would otherwise show an async update, such as a loaded image, only shots later.

A `do` call is an agent's call, so it skips the dialogs a person's click opens. To record those, start the app with `KTRLR_CONTROL_AS_PERSON=1`: then `{"do": ..., "person": true}` takes the person path and `{"dialog": "confirm" | "cancel"}` answers an open risk dialog (`cancel` also closes any other open dialog). `ktrlr do overlay.close` closes the top dialog, popup or window, and takes a name from `ktrlr status` as its `id`. An app started without the variable refuses a `"person": true` call with an error, so a delete never runs unconfirmed. `scripts/capture up` reuses an app that already answers, so run `scripts/capture down` first when you add the variable.

Every screenshot and video shows a scratch home with made-up data: no real host names, users, paths, repos or people (Hayden). The scratch app that `mise run shot`, `mise run record` and `scripts/capture up` start runs with `HOME` set to a demo home from `scripts/demo-home` (stub claude, codex and pi on its PATH, fake repos under `~/code`, no Hive setup) and `KTRLR_HOST_NAME=demo-mac`, so the daemon shows that name instead of this computer's. Make up any other data you need in that home (tasks, sessions, Drive documents); never point a capture at your real home or a real repo. The scratch app starts with a clean environment, not your terminal's: an agent terminal's `KTRLR_TOKEN`, `KTRLR_SESSION` and `HC_TERMINAL_*` would connect it to the real daemon and core. Before every shot, record and `up`, `scripts/capture` checks the app that answers: its `HOME` must be a demo home (the `.ktrlr-demo-home` marker), its config home inside it, none of those variables set, `USER`, `LOGNAME` and `HOSTNAME` not this machine's, and the demo home's `.profile`, `.bashrc` and `.zshrc` must each set a made-up prompt (`demo@demo-mac`) with no `\u`, `\h`, `%n` or `%m`, which read the real user and host whatever `USER` says. Otherwise it refuses, whoever started the app. `scripts/capture check` runs the check alone. `tests/capture_guard.rs` tests it. So start the app only through `scripts/capture up`, never by hand on the scratch home.

Upload with `pra put <file>`, and put the URLs in your hc `CHECKPOINT:` or `DONE:` comment. pra uploads to github.com/hay-kot/ktrlr: they are public and expire after 30 days, so never capture private data (your real window, tokens, other repos).

## herdr-core

ktrlr runs stock herdr-core. Do not fork or vendor it.

- One version: `distribution/core-pin`. The app unpacks that release into `~/.local/share/ktrlr/core/<version>`, links `hc` to it in `~/.local/share/ktrlr/bin`, and never takes an `hc` from PATH or shares `~/.local/share/herdr-core` (`src/core_bin.rs`). `distribution/core-version` is the oldest core the app accepts.
- One session: the app sets `HC_SESSION=ktrlr`, so its terminals never mix with another herdr-core client. `KTRLR_HC_SESSION` overrides it for tests, the sandbox and the bench.
- To move the pin, change `distribution/core-pin` and, in the same commit, the version and hashes in `distribution/core-hashes.json`: copy each target's `sha256` from `https://releases.herdr.dev/core/<version>/manifest.json`. The app installs an official core only when its archive has the committed hash (not on WSL, where core's `install.sh` does the download). Then run the tests, also `the_pinned_core_release_installs_and_runs` (ignored by default, it downloads the release), and check the app against the new core.

Keep the names that belong to core: `herdr-core`, `hc`, `HC_*`, `HERDR_RELEASES_URL`, and the OSC protocols.

## Upstream

`UPSTREAM.md` records the fork point, the herdr-to-ktrlr name mapping, the names kept on purpose, and every ported change. `git merge` from upstream does not work after the rename. To port:

1. Add the remote once: `git remote add upstream https://github.com/herdrdev/herdr-app.git`.
2. Run `git fetch upstream`, then read `git log <last reviewed>..upstream/master`.
3. Port each change you want by hand, with the name mapping. Use one commit per port, and put the upstream sha in the message.
4. Add a row to "Ported changes" and move "Last reviewed upstream commit" forward, also when you skip everything.

## Where code goes

The app keeps view state (tabs, splits, focus). The daemon owns everything else (sessions, tasks, Drive, diffs, config). First-party views are Rust. Mods are the plugin layer: they render into slots that ktrlr declares and do not rebuild the window. When a change does not fit that split, ask Hayden before you build it.

Every feature is multi-machine from the start (`.hive/design-docs/ktrlr-architecture.md`, Topology > "Rule: every feature is multi-machine from the start"). The app is a view pane over its local daemon, and the daemon reaches the other machines. This covers sessions, tasks, chats, inboxes, workspaces, Drive, diffs, tracked repos and config, not only terminals:

- The app reads and writes domain data only through daemon ops and events. It never opens a store, scans folders, runs git or reads domain config itself. If a view needs something, add an op.
- Every record and id names its machine (`box/t7`, `box/session/<id>`), even while `local` is the only one.
- Lists merge every machine with a machine label or group, and create flows ask which machine (default local).
- Code that assumes the app and the daemon share a disk, or that there is one daemon, is a bug: fix it when you find it.
- What an agent (claude, codex, pi) can do is the daemon's to say: the app shows the flags and lists it is sent and does not branch on agent names. `the_app_names_agent_programs_only_where_listed` in `tests/architecture.rs` holds the remaining exceptions.

Read `.claude/skills/multi-machine/SKILL.md` before you add or change an op, a record, an event, a config key, a path, a process spawn, a create flow or a view of domain data. It is the rule as a checklist, with ktrlr examples and the mistakes Hive made. `tests/multi_machine.rs` checks the mechanical parts (every op takes a machine, every table has one, the app reaches domain data only through the daemon), and the gate reviews each new commit against the checklist before it releases.

`tests/architecture.rs` is the source of truth for crate direction. Each crate may link only the workspace crates its role allows (`ALLOWED_DEPS`), so a new crate fails until you place it there. It also checks that the app and the mods call only catalog ops by name. Its ratchets (daemon processes started outside `ktrlr-spawn`, mods that run a shell, POSIX-only calls such as `libc::kill` and `Command::new("sh")` outside the platform modules) list today's exceptions with a reason. They may shrink, never grow.

Within the daemon, controller modules own the primitives any client can use, agent modules add coding-agent behavior, and neutral helpers serve both. Agent modules can use controller modules, not the other way around. Put joins such as port discovery with session annotations in composition modules. `tests/daemon_layers/mod.rs` in the architecture test is the source of truth for module roles and the remaining source-to-destination exceptions. Classify each new module or place it in a subtree that has one role.

The mod API (`gpui-kit.d.ts`, `defaults/ktrlr.d.ts` and `defaults/ktrlr-ui/ktrlr-ui.d.ts`) is locked in `api/` and `api/released/`. After you add to it, run `mise run api-update` so the new declarations show in the diff. The op catalog (`api/ktrl-ops.json`) and the plugin file schemas (`api/schemas/`) are locked the same way: accept a change with `mise run ops-update` or `mise run schemas-update`. A breaking change to any of the three is allowed when it is on purpose (Hayden, approval #321): say what breaks in a `CHANGELOG.md` entry, update the shipped mods and layouts that use it, and accept a mod API break with `mise run api-bless`.

`ktrlr --skill` prints the window manual in `src/SKILL.md`. Keep it current when you change agent-facing behavior.

## The guide users' agents read

`defaults/AGENTS.md` is written into `~/.config/ktrlr` on every start: it is how agents learn what the app can do. A change to what people or agents can do (a command, a setting, a layout or mod feature, a file) updates it in the same commit. `cargo test` checks that it names every command and settings.json key; the rest is on you. Keep it a map with rules and short examples: the `.d.ts` files are generated and are the full API.

## What ships in the box

`defaults/` is built into the app: mods, `layouts/*.json`, `keys.json` (Linux, Windows) and `keys.macos.json` (Mac). Shipped mods run from the binary (`src/mods.rs`, `shipped_mods_dir`): nothing is copied to `~/.config/ktrlr/mods`, and a folder there of the same name shadows one. To iterate on `defaults/mods` without a rebuild, link the checkout's mods into a dev home with `scripts/dev-mods`. Shipped layouts are replaced on start; edited versions move to personal copies. Layout clicks are kept separately. `keys.json` is installed when missing, and a file that matches an earlier shipped original byte for byte is upgraded to the current defaults. Edited keys files are never replaced. Keep shipped originals in `src/keys/shipped/` when you change the defaults.

## Platform differences

Gate per OS only where the OS really behaves differently. A one-line `cfg!(windows)` next to the quirk is fine, with a comment that says why. Anything bigger goes behind one small module per concern, not `#[cfg]` spread through shared code. Give the quirk a test on its platform and keep the other platforms' behavior unchanged and tested. Check macOS and Linux changes on those systems, not only by cross-compiling.

## UI conventions

Load `.claude/skills/ui-design/SKILL.md` before any UI work, every time. Every side panel, sidebar and column resizes from its edge through the shared helper (`ui::side_width::SideWidth`, or a layout divider); `every_side_panel_resizes` fails on a fixed-width one. Read the skill before you change anything people see. It records Hayden's UI rules with code pointers: the principles (no layout shift, only real options, Hive's look, tokens and scales), one section per pattern (tree, flat list, menu, dialog, inline rename, drag, status, empty/load/error) with its component, keys, states and test, and the shared surfaces. Add a rule to the pattern it belongs to when Hayden states a new one.

Colours come from the theme: UI code and bundled mods name theme tokens, never a literal colour. A missing role gets a token in the table of `src/settings/tokens.rs`, which copies another one or is worked out in `add_component_tokens` (`src/settings.rs`). `tests/theme_colors.rs` fails on a literal outside its short allowlist.

Statuses and sizes have one owner. `src/status.rs` gives each status (agent, notification level, PR, CI, changed file, run, machine link) its token, words and tone, and `src/ui/tokens.rs` holds the text, radius, fade, tint, size and motion scales; mods read both from `shell()`. A view never maps a status word to a colour itself, and `tests/theme_colors.rs` fails when one does. The skill's "Status" pattern and "Theme tokens, role tokens and scales" have the details.

## Code

- While drawing or handling input, the UI thread never reads or writes files, starts processes, or waits on the daemon. Do that work in the background, keep the result in memory, and draw from it.
- Run `mise run fmt` before you commit. `rustfmt.toml` sets the style; do not hand-format against it.
- Comment the why, never the what. Patches to vendored crates carry `HERDR:` markers, and `vendor/PATCHES.md` is their ledger; keep both up to date when you change `vendor/`.
- A landed store migration never changes and never goes: put a schema change in a new migration at the end of the store's `MIGRATIONS`. A database records only how far it migrated, so an edited or reset list makes old databases read as the new schema (e7a0001d, repaired in 49e648b0). `api/migrations/<store>.sql` keeps every landed migration and each store's `landed_migrations_are_unchanged` test compares against it; `mise run migrations-update` writes new ones and refuses a changed one.
- Delete obsolete code instead of keeping shims. This covers code, not user data: settings and databases already on people's machines must keep working, so read the old keys or migrate them (Hayden, approval #321).
- Tests run while other sessions build, so a test waits on a condition it can see, never on a sleep or a short deadline (345fead6, c1d8ad7c: four races failed the gate under load). A fake program reads all its inputs before it logs a call. `tests_wait_on_a_condition_not_on_time` in `tests/architecture.rs` counts the sleeps and deadlines under 10 s left in test code per file, and the counts may only shrink; a real timing check (nothing happens in a window, a clock under test) marks its line `// timing: <why>`.
- Tests that change process environment run in a child process (see `setup_can_replace_an_unusable_core_before_reconnecting` in `src/core_bin.rs`).
- When dependencies or bundled assets change, update their licenses (`licenses/README.md`) and run `mise run notices`.
- Every daemon config key reloads live: the watcher applies an edit with no restart, a bad edit keeps the last good config and writes `<name>.error`, and the daemon sends a `config` event. A new key comes with a test that edits the file under a running daemon and sees the change (see `daemon_json_edits_apply_live_and_a_bad_edit_keeps_the_last_good_config` in `crates/ktrlr-daemon/tests/sessions.rs`).
