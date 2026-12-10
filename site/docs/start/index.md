---
title: Getting started
description: Install ktrlr, then set it up by talking to the Ktrlr workspace.
---

# Getting started

ktrlr changes quickly, so this page covers only two things: how to install it, and how to set it up with the agent that ships with it. The [README](https://github.com/hay-kot/ktrlr#readme) has the full tour.

## Install

On an Apple Silicon Mac:

```sh
curl -fsSL https://github.com/hay-kot/ktrlr/releases/latest/download/install.sh | sh
```

The script downloads the latest [release](https://github.com/hay-kot/ktrlr/releases), checks its sha256, puts Ktrlr.app in /Applications and links `ktrlr` and `ktrl` in `~/.local/bin`. Set `KTRLR_INSTALL_DIR=$HOME/Applications` if /Applications is not writable.

Releases are signed ad hoc, not notarized. On its first start the app installs its pinned herdr-core, and after that it updates itself.

Linux machines do not need an install. Add one from Settings > Machines and ktrlr installs `ktrl` on it over SSH (x86_64 or arm64).

## Set it up with the Ktrlr workspace

You do not need to learn the config files first. Every machine ships a **Ktrlr** agent workspace: its agent has the `ktrl` tools and a guide to how ktrlr is configured, so you can tell it what you want.

1. Open the **Chats** section of the **Code** sidebar.
2. Start a chat in the **Ktrlr** workspace with the **+** on its row.
3. Type `/setup`. The agent checks what already works, then goes through what is left one step at a time: the health checks, your agent CLIs, the folders that hold your repos, other machines, the features you want, keys and theme, and a first workspace or plugin. It skips what is done, and you can stop at any step and run `/setup` again later.
4. After that, ask for what you want, for example:
    - "Add `~/code` as a folder of repos."
    - "Add my server `box` as a machine."
    - "Use Codex for sessions in `acme/api`."
    - "Make me an agent workspace for writing release notes."

The Ktrlr agent asks before it changes a file or runs a tool that writes. It tells you what it changed and how to undo it.
