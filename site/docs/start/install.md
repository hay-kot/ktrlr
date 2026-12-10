---
title: Install
description: Install ktrlr on an Apple Silicon Mac or on Linux, pick a release channel, and see what works on Windows.
---

# Install

ktrlr runs on Apple Silicon Macs and on Linux (x86_64 and aarch64, glibc 2.35 or newer).

## Install on macOS or Linux

Run the install script in a terminal:

```sh
curl -fsSL https://github.com/hay-kot/ktrlr/releases/latest/download/install.sh | sh
```

The script installs the newest build of the Stable channel and checks its sha256. Until a first build is on Stable, it installs Dev. To install Dev, add `--channel dev`:

```sh
curl -fsSL https://github.com/hay-kot/ktrlr/releases/latest/download/install.sh | sh -s -- --channel dev
```

A picked channel goes into a new `settings.json` and `daemon.json` in `~/.config/ktrlr`. The script does not change a file that is already there.

- On macOS, it installs `Ktrlr.app` in `/Applications`. Releases are signed ad hoc, not notarized.
- On Linux, it installs the app in `~/.local/share/ktrlr/app` and adds a desktop entry. A reinstall keeps your data in `~/.local/share/ktrlr`.
- On both, it links `ktrlr` and `ktrl` in `~/.local/bin`. If that folder is not on your `PATH`, add it.

If `/Applications` is not writable, set `KTRLR_INSTALL_DIR`:

```sh
curl -fsSL https://github.com/hay-kot/ktrlr/releases/latest/download/install.sh | KTRLR_INSTALL_DIR=$HOME/Applications sh
```

!!! note
    Linux builds reach a release 30 to 60 minutes after the Mac build. If the script says `no build for linux-x86_64 yet`, try again later.

## Start it for the first time

1. Open **Ktrlr** from Applications or your launcher, or run `ktrlr`.
2. In the **Ktrlr needs herdr-core** window, click **Install it for me**.

ktrlr downloads its pinned [herdr-core](https://github.com/herdrdev/herdr-core) into `~/.local/share/ktrlr`. It never uses an `hc` from your `PATH`. Then the welcome opens: see [Your first session](first-session.md).

For updates and channels, see [Updates](../guides/updates.md).

## Windows

There is no Windows release yet. `install.ps1` stops with `no build for windows-x86_64 yet`. To try ktrlr on Windows (x64 only), build it from source.

## Build from source

Follow [Build from source](https://github.com/hay-kot/ktrlr#build-from-source) in the README. You need Rust 1.95.0 or newer, Zig 0.16.0 and `just`.

## Related

- [Your first session](first-session.md)
- [Set up with an agent](setup-with-an-agent.md)
- [Release notes](../docs/releases.md)
- [Security and privacy](../docs/security.md)
