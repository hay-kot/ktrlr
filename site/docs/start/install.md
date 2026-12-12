---
title: Install
description: Install ktrlr on an Apple Silicon Mac, on Linux or on Windows, and pick a release channel.
---

# Install

ktrlr runs on Apple Silicon Macs, on Linux (x86_64 and aarch64, glibc 2.35 or newer) and on Windows (x64).

## Install on macOS or Linux

Run the install script in a terminal:

```sh
curl -fsSL https://github.com/hay-kot/ktrlr/releases/latest/download/install.sh | sh
```

The script installs the newest build of the Stable channel and checks its sha256. To install Dev, see [Pick a channel](#pick-a-channel).

- On macOS, it installs `Ktrlr.app` in `/Applications`. Releases are signed ad hoc, not notarized.
- On Linux, it installs the app in `~/.local/share/ktrlr/app` and adds a desktop entry. A reinstall keeps your data in `~/.local/share/ktrlr`.
- On both, it links `ktrlr` and `ktrl` in `~/.local/bin`. If that folder is not on your `PATH`, add it.

If `/Applications` is not writable, set `KTRLR_INSTALL_DIR`:

```sh
curl -fsSL https://github.com/hay-kot/ktrlr/releases/latest/download/install.sh | KTRLR_INSTALL_DIR=$HOME/Applications sh
```

!!! note
    Linux builds reach a release 10 to 15 minutes after the Mac build. If the script says `no build for linux-x86_64 yet`, try again later.

## Start it for the first time

1. Open **Ktrlr** from Applications or your launcher, or run `ktrlr`.
2. In the **Ktrlr needs herdr-core** window, click **Install it for me**.

ktrlr downloads its pinned [herdr-core](https://github.com/herdrdev/herdr-core) into `~/.local/share/ktrlr`. It never uses an `hc` from your `PATH`. Then the welcome opens: see [Your first session](first-session.md).

For updates and channels, see [Updates](../guides/updates.md).

## Install on Windows

Run the installer in PowerShell (x64 only):

```powershell
powershell -c "irm https://github.com/hay-kot/ktrlr/releases/latest/download/install.ps1 | iex"
```

It installs the app in `%LOCALAPPDATA%\Programs\ktrlr`, adds that folder to your `PATH` and adds **Ktrlr** to the Start menu. It needs no admin rights, and the app updates itself after that.

It installs the newest build of the Stable channel and never replaces a newer installed app. To install Dev, see [Pick a channel](#pick-a-channel).

The Windows build is unsigned, so SmartScreen can ask before the first start: click **More info**, then **Run anyway**.

!!! note
    The Windows build reaches a release after the Mac and Linux builds. If the script says `no build for windows-x86_64 yet`, try again later.

## Pick a channel

| Channel | What you get |
| --- | --- |
| **Stable** | The default. Releases picked by hand after they ran on Dev. |
| **Dev** | Every release, several a day. |

To install Dev on macOS or Linux:

```sh
curl -fsSL https://github.com/hay-kot/ktrlr/releases/latest/download/install.sh | sh -s -- --channel dev
```

To install Dev on Windows, set `KTRLR_CHANNEL` first:

```powershell
powershell -c "$env:KTRLR_CHANNEL='dev'; irm https://github.com/hay-kot/ktrlr/releases/latest/download/install.ps1 | iex"
```

A downloaded `install.ps1` takes the channel as a parameter:

```powershell
powershell -File install.ps1 -Channel dev
```

A picked channel goes into a new `settings.json` and `daemon.json` in `~/.config/ktrlr`, or `%USERPROFILE%\.config\ktrlr` on Windows. The script does not change a file that is already there. To change the channel later, use **Settings > Updates**. See [Updates](../guides/updates.md#pick-a-release-channel).

## Build from source

Follow [Build from source](https://github.com/hay-kot/ktrlr#build-from-source) in the README. You need [mise](https://mise.jdx.dev): `mise install` sets up Rust, Zig and the other tools.

## Related

- [Your first session](first-session.md)
- [Set up with an agent](setup-with-an-agent.md)
- [Release notes](../docs/releases.md)
- [Security and privacy](../docs/security.md)
