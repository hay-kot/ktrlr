# Upstream

ktrlr is a hard fork of [herdr-app](https://github.com/herdrdev/herdr-app). After the rename commit, `git merge` from upstream no longer works. Port upstream fixes by hand, then record them here and move the last reviewed commit forward.

Add the remote once: `git remote add upstream https://github.com/herdrdev/herdr-app.git`.

## Last reviewed upstream commit

`a5b0c75000d0c23e2afbc55d096daf085b7a4982` (fix: fit panes from streamed size control, 2026-12-04). This is the fork point.

To see what upstream changed since: `git fetch upstream && git log --oneline a5b0c75..upstream/master`.

## Name mapping

Most identifiers were renamed mechanically (`herdr` to `ktrlr`, `Herdr` to `Ktrlr`, `HERDR` to `KTRLR`). When you port a patch, translate it with this table.

| herdr-app | ktrlr |
| --- | --- |
| package and binary `herdr-app`, crate `herdr_app` | `ktrlr` |
| crate `herdr-shell` (`crates/herdr-shell`), `herdr_shell` | `ktrlr-shell` (`crates/ktrlr-shell`), `ktrlr_shell` |
| `defaults/herdr.d.ts`, `api/herdr.d.ts`, `api/released/herdr.d.ts` | `defaults/ktrlr.d.ts`, `api/ktrlr.d.ts`, `api/released/ktrlr.d.ts` |
| mod API global `herdr` | `ktrlr` |
| config home `~/.config/herdr-app`, `HERDR_APP_HOME` | `~/.config/ktrlr`, `KTRLR_APP_HOME` |
| Linux install dir `~/.local/share/herdr-app` | `~/.local/share/ktrlr` (core goes in its `bin/`) |
| other env `HERDR_*`, `HERDR_APP_*` | `KTRLR_*`, `KTRLR_APP_*` |
| macOS bundle `Herdr.app`, id `dev.herdr.app` | `Ktrlr.app`, `dev.ktrlr.app` |
| icons `Herdr.icns`, `herdr-app.ico`, `herdr-ui-icon-clean.*` | `Ktrlr.icns`, `ktrlr.ico`, `ktrlr.svg`, `ktrlr.png`: new art, not herdr's ram (`just icons` regenerates them) |
| terminal labels `herdr.space`, `herdr.tab`, `herdr.seen`, `herdr.pinned` | `ktrlr.space`, `ktrlr.tab`, `ktrlr.seen`, `ktrlr.pinned` |
| worktree default `~/.herdr/worktrees` | `~/.ktrlr/worktrees` |

## Names kept on purpose

These names belong to herdr-core, herdr infrastructure or upstream history, so the rename left them alone:

- `herdr-core`, `hc`, `Herdr Core.app`, `dev.herdr.core`, every `HC_*` variable and the OSC protocols (7501, 7577 and others).
- `HERDR_RELEASES_URL`: core's installer reads it.
- Every `herdr.dev` URL (`releases.`, `telemetry.`, `media.`) and every `github.com/herdrdev/*` link.
- `HERDR:` markers in `vendor/` and in `crates/ktrlr-shell`: they label patches against gpui and gpui-kit, as `vendor/PATCHES.md` describes.
- `vendor/` as a whole.
- `CHANGELOG.md`: it is upstream's release history.
- `scripts/bench_compare.py`: it measures the separate herdr 1.x TUI.

The self-updater (`src/update.rs`) and telemetry (`src/telemetry.rs`) still point at herdr.dev. They only act when the build sets `KTRLR_APP_RELEASE` at compile time (or `HERDR_RELEASES_URL` / `KTRLR_TELEMETRY_URL` at run time). No ktrlr build sets it, so a ktrlr build never downloads herdr-app releases or sends telemetry.

## herdr-core

ktrlr runs stock herdr-core, pinned to the version in `distribution/core-pin` (`distribution/core-version` stays the oldest core it accepts, for a `core` path set in settings.json). The app looks for core only at the `core` path in settings.json and at `~/.local/share/ktrlr/bin/hc`, never on PATH, and runs it with `HC_SESSION=ktrlr` (`KTRLR_HC_SESSION` overrides it for tests and the sandbox).

On macOS and Linux, ktrlr installs core itself instead of running core's `install.sh`: it reads `releases.herdr.dev/core/<pin>/manifest.json`, checks the download's sha256 (and, on macOS, the `dev.herdr.core` code signature), unpacks it into `~/.local/share/ktrlr/core/<pin>/` and links `herdr-core` and `hc` in `~/.local/share/ktrlr/bin` to it. Core's installer always puts its macOS app bundle in the shared `~/.local/share/herdr-core`, so herdr-app and ktrlr would share one core version. Windows and WSL still use core's installer with `HC_INSTALL_DIR` and `HC_VERSION`.

## Ported changes

None yet.
