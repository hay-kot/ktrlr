---
title: How ktrlr works
description: The app, the ktrl daemon, herdr-core and your machines, what each one owns, and where your data lives.
---

# How ktrlr works

ktrlr is three programs: the window (`ktrlr`), a daemon that keeps your work (`ktrl`), and herdr-core, which runs every terminal. Your work lives in a daemon on its machine, so it keeps going when the window closes.

## Three programs

```mermaid
flowchart TB
  app["ktrlr app (this computer)"]
  subgraph local["This computer"]
    core["herdr-core"]
    daemon["ktrl daemon"]
  end
  subgraph box["Machine: box"]
    boxcore["herdr-core"]
    boxdaemon["ktrl daemon"]
  end
  app -->|terminals| core
  app -->|ops and events| daemon
  core -->|ssh| boxcore
  daemon -->|ssh| boxdaemon
```

- **herdr-core** (`hc`) runs terminals and keeps them alive when the window closes or updates. It reports each agent's status. ktrlr runs stock [herdr-core](https://github.com/herdrdev/herdr-core) in its own core session, `ktrlr`.
- **The ktrl daemon** keeps everything else: sessions, chats, tasks, Drive, memories, reviews, runs, inboxes, workflows, agent workspaces, plugins and each machine's `daemon.json`. It runs as `ktrl daemon run`. It asks core to start terminals.
- **The app** (`ktrlr`) is the window. It draws what core and the daemon send, and sends your clicks back as commands and daemon ops.

The app starts the daemon and links its own `ktrl` at `~/.local/bin/ktrl`. Every `ktrl` command also starts a stopped daemon.

## The app is a view

The app holds no domain data. A session list, a task board or a Drive document is the answer to a daemon op. The app redraws when the daemon sends an event.

The app keeps only how this screen looks: settings, keys, layouts, mods, features, focus and page tabs. A session's tabs and splits live in each machine's core. So the window can close, crash or update without losing work.

## The daemon is the backend for any client

The daemon serves one catalog of ops (`task.create`, `session.send`, `drive.read` and about 240 more) in three ways:

- JSON-RPC on a local socket ([the ktrl daemon protocol](../docs/ktrl-protocol.md)).
- `ktrl <noun> <verb>` on the command line.
- MCP tools, with `ktrl mcp`.

An agent or a script can do all that the app does. See [Use ktrlr from an agent](../agents/ktrl.md).

## Each machine runs a daemon

A machine is a computer that ktrlr reaches over ssh. Each runs its own herdr-core and ktrl daemon. When you add one (**Settings > Machines**, or `ktrl machine add box`), ktrlr adds it to core and puts a matching `ktrl` on it.

The daemon on the computer with the window is the hub. It links to each machine's daemon with `ssh <machine> ktrl daemon stdio`, merges their lists and events, and sends each call to the machine it names. Machines never talk to each other.

Work belongs to the machine that runs it. A session on `box` has its checkout, terminals and agent on `box`, and uses `box`'s git and `gh` logins. Its tasks, Drive documents, memories and inboxes live in `box`'s daemon.

When a machine is offline, lists show its data from the hub's last copy, marked stale. A change to it fails with "nothing changed".

## Ids name their machine

Every id starts with the machine it lives on, as the hub names it:

| Id | What it is |
| --- | --- |
| `local/s-1a2b` | A session on this computer |
| `box/t-1a2b` | A task on the machine `box` |
| `box/mem-1a2b3c4d` | A memory on `box` |
| `box/t7` | Terminal 7 in `box`'s core |
| `box/drive/acme/api` | The Drive project for `acme/api` on `box` |

A command with a qualified id runs on that machine. A bare id (`t-1a2b`) means this machine. Create commands take `--machine` (default `local`).

## Where your data lives

Each machine has two folders:

| Folder | Default | Holds |
| --- | --- | --- |
| Config folder | `~/.config/ktrlr` | `settings.json`, `keys.json`, layouts, mods, `features.json`, `daemon.json`, the agent guide (`AGENTS.md`) and the app's own state. |
| Data folder | `~/.local/share/ktrlr` | The daemon's SQLite databases, `daemon.log`, session checkouts (`repos`), Drive (`drive`) and installed plugins. |

To see every path on a machine:

```sh
ktrl daemon paths
ktrl daemon paths --machine box
```

`KTRLR_APP_HOME` moves both (the data folder goes to `<app home>/data`). `KTRLR_DATA_HOME` moves the data folder alone. The data folder holds prompts, comments and task text in plain form. It is mode 0700 on macOS and Linux. See [Security and privacy](../docs/security.md#what-stays-on-disk).

## Plugins and mods

- A **mod** is a small JavaScript program, on gpui-kit, that draws part of the window. It runs in the app. The default window's bars, menus and toasts are shipped mods.
- A **plugin** is a folder that bundles agent workspaces, workflows, mods, layouts, skills and commands. You turn it on per machine, and that machine's daemon runs it.

Both run with your access, like a shell script. See [Layouts and mods](../docs/mods.md) and [Security and privacy](../docs/security.md).

## What talks to the network

The app sends nothing to herdr. It sends one anonymous count a day to ktrlr's own Plausible, and the website, ktrlr.app, counts page views there too. See [Security and privacy](../docs/security.md#usage-data). These reach the network:

- **Daily active count:** an installed app posts one event a day with its version, OS, architecture and channel. Turn it off in Settings > Updates.
- **herdr-core download:** the app fetches the pinned herdr-core from `releases.herdr.dev`. This is the only herdr server ktrlr contacts.
- **Updates:** an installed app checks ktrlr's GitHub releases. Adding a machine can download `ktrl` from them.
- **Your machines:** ssh, to the hosts you add.
- **Your tools:** `gh` (or `tea`) reads pull request status. Workflows poll GitHub with `gh`. Agents reach their own providers.
- **What you turn on:** plugin installs, Ktrlr Cloud (only what you push or share) and requests that mods make.

## Related

- [Glossary](glossary.md)
- [Use ktrlr from an agent](../agents/ktrl.md)
- [The ktrl daemon protocol](../docs/ktrl-protocol.md)
- [Security and privacy](../docs/security.md)
- [Install](../start/install.md)
