---
title: Install
description: Install ktrlr on an Apple Silicon Mac or on Linux, pick a release channel, and see what works on Windows.
---

# Install

ktrlr runs on Apple Silicon Macs and on Linux (x86_64 and aarch64, glibc 2.35 or newer, as on Ubuntu 22.04). One script installs it on both, and the app keeps itself up to date after that.

## Install on macOS or Linux

Run the install script in a terminal:

```sh
curl -fsSL https://github.com/hay-kot/ktrlr/releases/latest/download/install.sh | sh
```

The script reads the latest [release](https://github.com/hay-kot/ktrlr/releases), downloads the build for your computer, and checks its sha256 before it installs anything. Then:

- On macOS, it puts `Ktrlr.app` in `/Applications` and links `ktrlr` and `ktrl` in `~/.local/bin`. Releases are signed ad hoc, not notarized.
- On Linux, it puts the app in `~/.local/share/ktrlr/app`, links `ktrlr` and `ktrl` in `~/.local/bin`, and adds a desktop entry and an icon, so Ktrlr shows in your launcher and opens `ktrlr://` links. The rest of `~/.local/share/ktrlr` is your data, and a reinstall leaves it alone.

When it is done, it prints `Ktrlr <version> is installed.` If `~/.local/bin` is not on your `PATH`, it says so; add it to use `ktrlr` and `ktrl` from a terminal.

To install on a Mac where `/Applications` is not writable, set `KTRLR_INSTALL_DIR`:

```sh
curl -fsSL https://github.com/hay-kot/ktrlr/releases/latest/download/install.sh | KTRLR_INSTALL_DIR=$HOME/Applications sh
```

Run the script again at any time to reinstall the latest release.

!!! note
    The Linux builds reach a release some 30 to 60 minutes after the Mac build. If the script says `no build for linux-x86_64 yet`, try again later.

## Start it for the first time

Open **Ktrlr** from Applications or your launcher, or run `ktrlr`.

ktrlr runs your terminals and agents in [herdr-core](https://github.com/herdrdev/herdr-core), which it does not bundle. On the first start a small window says **Ktrlr needs herdr-core**. Click **Install it for me**: ktrlr downloads the herdr-core version it is pinned to into `~/.local/share/ktrlr`, for this app only. It never uses an `hc` from your `PATH`. Then the main window opens with the welcome, which [Your first session](first-session.md) walks through.

## Updates and release channels

An installed app checks for a new release a little after it starts and then every hour. It downloads the new build beside the running one and switches to it when you quit, or when you click **Restart to update** in **Settings > Updates**. Your terminals and agents keep running in herdr-core while the app restarts.

ktrlr has two release channels. Pick one under **Channel** in **Settings > Updates**:

| Channel | What you get |
| --- | --- |
| **Stable** | Releases picked by hand after they ran on Dev for a while. |
| **Dev** | Every release, several a day. |

A new install starts on Stable. ktrlr never installs an older version: if you switch to Stable while you run a newer Dev build, it stays on your build until Stable passes it. Until the first Stable release comes out, an install on Stable stays on the build it installed. The choice is `updates.channel` in `settings.json`.

A build from source has no channel and does not update itself.

## Windows

There is no Windows release yet. Each release carries a Windows installer, `install.ps1`, but no Windows build for it to install, so today it stops with `no build for windows-x86_64 yet`.

To try ktrlr on Windows (x64 only), build it from source.

## Build from source

To build ktrlr yourself, follow [Build from source](https://github.com/hay-kot/ktrlr#build-from-source) in the README. You need Rust 1.95.0 or newer, Zig 0.16.0 and `just`.

## Related

- [Your first session](first-session.md)
- [Set up with an agent](setup-with-an-agent.md)
- [Release notes](../docs/releases.md)
- [Security and privacy](../docs/security.md)
