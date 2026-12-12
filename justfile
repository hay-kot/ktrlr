set windows-shell := ["powershell.exe", "-NoLogo", "-NoProfile", "-Command"]

# Builds stay below the machine's core count and at lower priority: several
# session checkouts building at once with every core hard-locked a Mac
# (2026-12-05). mise.toml sets the same job cap for raw cargo.
export CARGO_BUILD_JOBS := env("CARGO_BUILD_JOBS", "6")
nice := if os_family() == "unix" { "nice -n 10" } else { "" }
cargo := nice + " cargo"

# The daemon, CLI and their crates: headless, tested on every OS.
ktrl_pkgs := "-p ktrlr-proto -p ktrlr-tasks -p ktrlr-memories -p ktrlr-drive -p ktrlr-sessions -p ktrlr-ops -p ktrlr-client -p ktrlr-daemon -p ktrl"
# Domain library crates the daemon links later, and Ktrlr Cloud's server: headless, tested on every OS.
lib_pkgs := "-p ktrlr-core-client -p ktrlr-workspaces -p ktrlr-cloud-proto -p ktrlr-cloud-server -p ktrlr-plugins -p ktrlr-inbox -p ktrlr-kernel -p ktrlr-flows -p ktrlr-gitdiff -p ktrlr-reviews -p ktrlr-runs -p ktrlr-spawn -p ktrlr-config-watch -p ktrlr-test-support -p ktrlr-table -p ktrlr-vt"

default:
    @just --list

notes-clip scene version="":
    bun scripts/notes-media.ts clip "{{scene}}" "{{version}}"

notes-check version:
    bun scripts/notes-media.ts check "{{version}}"

check: test

# Each session checkout is its own clone, and git keeps merge drivers and the
# hooks path in the clone's config, so the recipes every session runs set
# them: the CHANGELOG.md driver keeps [Unreleased] lines out of a release a
# rebase passes over, and the pre-push hook refuses one that got there anyway.
# A hooks path someone already set is left alone. git blame skips the
# formatting-only commits in .git-blame-ignore-revs.
[private]
[unix]
git-setup:
    @git config merge.changelog.driver 'bun "{{justfile_directory()}}/scripts/changelog.ts" merge %O %A %B'
    @[ -n "$(git config core.hooksPath)" ] || git config core.hooksPath .githooks
    @git config blame.ignoreRevsFile .git-blame-ignore-revs

[private]
[windows]
git-setup:

# Any cargo command under the build caps: `just cargo test -p ktrlr-daemon`. Scripts in scripts/ call cargo only this way
# (scripts/cargo-calls.test.ts). On unix each argument reaches cargo as given: {{args}} would split one that holds a space.
[unix]
[positional-arguments]
cargo *args: git-setup
    {{cargo}} "$@"

[windows]
cargo *args: git-setup
    {{cargo}} {{args}}

notices:
    bun scripts/notices.ts

# The CSV table's speed and memory on generated files (crates/table/benches/table.rs). `just table-bench 1k,100k` runs some sizes.
table-bench sizes="": git-setup
    KTRLR_TABLE_BENCH="{{sizes}}" {{cargo}} bench -p ktrlr-table --bench table

# The Drive table in the app: open, frame times while scrolling, jump to end, sort, filter and memory (scripts/table_bench.py).
[unix]
table-bench-app sizes="100k,1m,10m,wide": build
    python3 -u scripts/table_bench.py --sizes "{{sizes}}"

# The tests against a real machine over ssh (crates/ktrl/tests/box_ssh.rs). Needs `scripts/box up` first; never part of `just test`.
[unix]
box-test:
    #!/usr/bin/env bash
    set -euo pipefail
    eval "$(scripts/box env | sed 's/^/export /')"
    {{cargo}} test --locked -p ktrl --test box_ssh -- --ignored --test-threads 1

# Drop stale build output: workspace crates in every version, incremental data, target/release.
[unix]
trim:
    scripts/trim

# How much disk this checkout's build output takes, biggest parts first.
[unix]
target-size:
    @du -sh target 2>/dev/null || echo "no target/ yet"
    @du -sh target/*/incremental target/*/deps target/*/build 2>/dev/null | sort -rh

# Regenerates every shipped icon from assets/icons/ktrlr.svg.
[unix]
icons:
    scripts/icons

# Before a release: tests, docs, the next version's notes and clips, then what
# changed since the last release, to review by hand.
[unix]
pre-release: test docs-check
    #!/usr/bin/env bash
    set -euo pipefail
    if ! cmp -s api/gpui-kit.d.ts api/released/gpui-kit.d.ts || ! cmp -s api/ktrlr.d.ts api/released/ktrlr.d.ts; then
      echo "error: api/released/ is behind api/: run \`just api-bless\` before tagging so shipped API additions become part of the compatibility floor." >&2
      exit 1
    fi
    if ! git diff --quiet HEAD -- api/; then
      echo "error: api/ has uncommitted changes: commit the updated api/released/ floor before tagging." >&2
      exit 1
    fi
    version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
    last=$(git describe --tags --abbrev=0 --match 'v*')
    if grep -q "^## \[$version\]" CHANGELOG.md; then
      bun scripts/notes-media.ts check "$version"
    else
      echo "note: CHANGELOG.md has no [$version] entry yet: write the release notes before tagging."
    fi
    echo; echo "Since $last:"; git log --oneline "$last"..HEAD
    echo
    if git diff --quiet "$last"..HEAD -- src/SKILL.md; then
      echo "review: the agent manual (ktrlr --skill, src/SKILL.md) is unchanged since $last. Does it still match the changes above?"
    else
      echo "review: the agent manual (ktrlr --skill) changed since $last. Read it once more."
    fi
    echo "review: the mod guide (defaults/AGENTS.md), README.md and docs/ describe the changes above."

# rustfmt output shifts between Rust releases, so formatting runs on one pinned toolchain whatever builds the code.
# `cargo +toolchain` also wins over RUSTUP_TOOLCHAIN. Never `fmt --all`: that reaches the excluded vendor crates.
rustfmt_toolchain := "1.100.1"

# The iOS core is outside the workspace, so `cargo fmt` skips it and it gets a call of its own.
fmt: git-setup
    {{cargo}} +{{rustfmt_toolchain}} fmt
    {{cargo}} +{{rustfmt_toolchain}} fmt --manifest-path crates/ktrlr-mobile/Cargo.toml

fmt-check: git-setup
    {{cargo}} +{{rustfmt_toolchain}} fmt --check
    {{cargo}} +{{rustfmt_toolchain}} fmt --check --manifest-path crates/ktrlr-mobile/Cargo.toml

build: git-setup
    {{cargo}} build --locked --workspace

# A PNG of the running window, read back from the app (starts a scratch one if needed).
[unix]
[no-cd]
shot out="ktrlr-shot.png":
    "{{justfile_directory()}}/scripts/capture" shot "{{out}}"

# Stop every dev Ktrlr, ktrl daemon and scratch core this checkout started.
[unix]
dev-stop:
    scripts/dev-stop

# A video of the running window (ffmpeg) plus a poster PNG beside it.
[unix]
[no-cd]
record secs out="ktrlr-record.mp4" fps="10":
    "{{justfile_directory()}}/scripts/capture" record "{{secs}}" "{{out}}" "{{fps}}"

# Point the stable channel at a dev release, or withdraw a stable one (scripts/promote.ts). Manual: Hayden's call.
promote *args:
    bun scripts/promote.ts {{args}}

# Cut a release on GitHub from this Mac: bump, build, tag, upload (scripts/release).
[macos]
release version sha="":
    {{nice}} bash scripts/release {{version}} {{sha}}

# Vendored gpui-base unit tests (Linux only; CI runs this on Linux alongside ktrlr-shell).
[linux]
test-base *args:
    {{nice}} bash scripts/test-base {{args}}

[linux]
test: git-setup
    bun install --frozen-lockfile
    bun install --frozen-lockfile --cwd web/cloud
    bun run test:scripts
    {{cargo}} test --locked -p ktrlr -p ktrlr-shell {{ktrl_pkgs}} {{lib_pkgs}}
    {{nice}} bash scripts/test-base

# ktrlr-shell tests run on Linux only, as in CI: some fail on macOS and
# Windows and predate the fork.
[macos]
[windows]
test: git-setup
    bun install --frozen-lockfile
    bun install --frozen-lockfile --cwd web/cloud
    bun run test:scripts
    {{cargo}} test --locked -p ktrlr {{ktrl_pkgs}} {{lib_pkgs}}

docs-generate: build
    bun scripts/docs.ts generate

api-update:
    {{cargo}} test --locked -p ktrlr --test api_lock update_api_baseline -- --ignored --nocapture

# Accept a change to the public op catalog (api/ktrl-ops.json). See docs/ktrl-protocol.md.
ops-update:
    {{cargo}} test --locked -p ktrlr-ops --test catalog_lock update_catalog_lock -- --ignored

# Write new store migrations to api/migrations/ (kernel migration_ledger). It refuses a changed or removed one.
migrations-update:
    KTRLR_MIGRATIONS_UPDATE=1 {{cargo}} test --locked -p ktrlr-tasks -p ktrlr-inbox -p ktrlr-sessions -p ktrlr-runs -p ktrlr-memories -p ktrlr-reviews -p ktrlr-cloud-server -p ktrlr-daemon --lib landed_migrations_are_unchanged

# Accept a change to the plugin file schemas (api/schemas/). They ship in the built-in plugin's schemas/ folder.
schemas-update:
    {{cargo}} test --locked -p ktrlr-daemon --lib schemas::tests::update_plugin_schemas -- --ignored
    {{cargo}} test --locked -p ktrlr --bin ktrlr mod_schema::tests::update_mod_schema -- --ignored

api-bless:
    {{cargo}} test --locked -p ktrlr --test api_lock bless_api_baseline -- --ignored --nocapture

docs-check: build
    bun test scripts/docs.test.ts
    bun scripts/docs.ts check

[linux]
install:
    {{nice}} bash scripts/install-linux

[macos]
install:
    {{nice}} bash scripts/install-macos

[windows]
install:
    powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts/install-windows.ps1

# Ktrlr Cloud's web app (web/cloud): Solid on Vite, installed with bun from its own lockfile.
[working-directory: 'web/cloud']
cloud-web: site-sync
    bun install --frozen-lockfile
    bun run build

# Lint, format check and type check for the Ktrlr Cloud web app.
[working-directory: 'web/cloud']
cloud-web-check: site-sync
    bun install --frozen-lockfile
    bun run check

# Regenerates licenses/cloud-web.txt from the npm packages that end up in web/cloud/dist.
[working-directory: 'web/cloud']
cloud-web-licenses:
    bun install --frozen-lockfile
    bun ../../scripts/cloud-web-licenses.ts

[working-directory: 'web/cloud']
cloud-web-dev: site-sync
    bun install --frozen-lockfile
    bun run dev

# Copies the repo's docs and assets into site/docs. The cloud web app imports the logo and fonts from there, so its
# recipes run this first and a fresh checkout builds.
site-sync:
    bun site/sync.mts

# The website and docs (site/). Copies the repo's docs in, then builds or serves with Zensical.
site-build: site-sync
    cd site && uv run zensical build --clean

site-serve: site-sync
    cd site && uv run zensical serve

# The Ktrlr Cloud container image (deploy/cloud/Dockerfile), built locally as ktrlr-cloud:dev. Pushes nowhere.
[unix]
cloud-image tag="ktrlr-cloud:dev":
    {{nice}} docker build -f deploy/cloud/Dockerfile --build-arg CARGO_BUILD_JOBS=$CARGO_BUILD_JOBS --build-arg VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1) -t {{tag}} .

# The iOS core's Rust tests. The crate has its own workspace, so `just test` does not run them.
[unix]
mobile-test: git-setup
    # tests/ssh_terminal.rs runs the repo's ktrl (core stdio), which just trim deletes.
    {{cargo}} build -p ktrl
    {{cargo}} test --manifest-path crates/ktrlr-mobile/Cargo.toml

# Regenerates the Swift status and theme tables in ios/Ktrlr/Generated from src/status.rs and src/settings.rs (scripts/ios-tables).
# The tests swift_status_table_is_current and swift_theme_table_is_current fail when the checked-in files are stale.
[unix]
ios-tables:
    sh scripts/ios-tables

# Builds the Rust core for iOS and packages the xcframework and Swift bindings in ios/KtrlrCore (scripts/ios-core).
[unix]
ios-core:
    sh scripts/ios-core

# Regenerates ios/Ktrlr.xcodeproj from ios/project.yml. The generated project is checked in.
[unix]
ios-project:
    cd ios && xcodegen generate

# Builds the iOS app for the simulator into ios/build. Run `just ios-core` first. KTRLR_SIM picks the simulator (UDID or name).
[unix]
ios-build:
    {{nice}} xcodebuild build -project ios/Ktrlr.xcodeproj -scheme Ktrlr -destination "$(sh scripts/ios-sim destination)" -derivedDataPath ios/build

# Runs the iOS unit tests on the simulator. Run `just ios-core` first. KTRLR_SIM picks the simulator (UDID or name).
[unix]
ios-test:
    {{nice}} xcodebuild test -project ios/Ktrlr.xcodeproj -scheme Ktrlr -destination "$(sh scripts/ios-sim destination)" -derivedDataPath ios/build

# Builds, signs and installs the app on a paired iPhone (scripts/ios-device). Needs your team ID in KTRLR_IOS_TEAM or ios/.team.
[unix]
ios-device:
    sh scripts/ios-device

# The poke build: builds the core and the app, then runs the app on the simulator against your local hub through a localhost
# bridge. Typing goes into the real terminal. ctrl-c stops the bridge (scripts/ios-poke).
[unix]
ios-poke:
    sh scripts/ios-poke

# A made-up ssh hub on 127.0.0.1 with scratch sessions, for trying Add a device in the simulator (scripts/ios-demo-hub). ctrl-c stops it.
[unix]
ios-demo-hub:
    sh scripts/ios-demo-hub

# Launches the built app on the iPhone 17 Pro simulator (KTRLR_SIM overrides) and saves a screenshot (default /var/tmp/ktrlr-ios-<screen>.png).
# The simulator stays booted; `xcrun simctl shutdown booted` stops it. Run `just ios-build` first.
[unix]
ios-shot screen="tabs" out="":
    scripts/ios-shot "{{screen}}" "{{out}}"
