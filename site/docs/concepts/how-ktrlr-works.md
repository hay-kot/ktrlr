---
title: How ktrlr works
description: The app, the ktrl daemon, herdr-core and your machines, what each one owns, and where your data lives.
---

# How ktrlr works

ktrlr is three programs: the window (`ktrlr`), a daemon that keeps your work (`ktrl`), and herdr-core, which runs every terminal. The window only shows things. Your sessions, tasks and documents live in a daemon on the machine they belong to, so they keep going when the window closes, and an agent or a script can reach them as well as you can.

## Three programs

```text
              ktrlr app (this computer)
             /                         \
   herdr-core client                daemon socket
           |                             |
  herdr-core (local) --ssh--+     ktrl daemon (local) --ssh--+
                            |                                |
                  herdr-core on box              ktrl daemon on box
```

- **herdr-core** (`hc`) runs terminals and the programs in them: shells, agents, dev servers. It keeps them alive when the window closes or updates, and it reports each agent's status (working, blocked, done, idle). ktrlr runs stock [herdr-core](https://github.com/herdrdev/herdr-core) in its own core session, `ktrlr`, so it never mixes with another herdr client on the same computer.
- **The ktrl daemon** keeps everything else: coding sessions and chats, tasks, Drive, memories, reviews, runs, inboxes and workflows, agent workspaces and their schedules, plugins and each machine's `daemon.json`. It runs as `ktrl daemon run`, and it starts terminals by asking core, never by owning them.
- **The app** (`ktrlr`) is the window. It draws what core and the daemon tell it, and sends your clicks back as commands and daemon ops.

The app starts the daemon when it opens, replaces one older than itself, and links its own `ktrl` at `~/.local/bin/ktrl`. Every `ktrl` command also starts the daemon when it is not running.

## The app is a view

The app holds no domain data. A session list, a task board or a Drive document is an answer to a daemon op, and the app redraws when the daemon sends an event. If something needs data the app does not have, the fix is a new daemon op, not a file the app reads on its own.

What the app does keep is how this screen looks: your settings, keys, layouts, mods and which features are on, plus focus, zoom and the open page tabs. Those files live in the config folder, `~/.config/ktrlr`, on the computer with the window. A session's tabs and splits are not app state: each machine's core keeps them, so every screen connected to that machine shows the same tabs.

That split is why the window can close, crash or update without losing work. Terminals keep running in core, sessions and tasks stay in the daemon, and the window picks them up again when it opens.

## The daemon is the backend for any client

The daemon serves one catalog of ops (`task.create`, `session.send`, `drive.read` and about 240 more) three ways:

- on a local socket, as JSON-RPC, for the app and your own clients ([the ktrl daemon protocol](../docs/ktrl-protocol.md));
- on the command line, as `ktrl <noun> <verb>`;
- as MCP tools, with `ktrl mcp`.

All three are the same ops with the same inputs, so nothing the app does is out of reach for an agent or a script. [Use ktrlr from an agent](../agents/ktrl.md) covers the command line and the MCP server.

## Each machine runs a daemon

A machine is a computer ktrlr reaches over ssh: a server, a second laptop, a VM. Each one runs its own herdr-core and its own ktrl daemon. When you add one (**Settings > Machines**, or `ktrl machine add box`), ktrlr adds it to core and puts a matching `ktrl` on it, copied from this computer or downloaded from ktrlr's GitHub release for that platform.

The daemon on the computer with the window is the hub. It links to every other machine's daemon with `ssh <machine> ktrl daemon stdio`, merges their lists and events, and sends each call to the machine it names. Your local core does the same for terminals.

Work belongs to the machine that runs it. A session on `box` has its checkout, its terminals and its agent on `box`, and uses `box`'s git and `gh` logins. Tasks, Drive documents, memories and inboxes made on `box` live in `box`'s daemon. Machines never talk to each other: only the hub talks to each of them, so an agent on `box` sees `box`'s data and not your laptop's.

When a machine goes offline, lists show its sessions, tasks and memories from the hub's last copy, marked stale, and a change to it fails at once with "nothing changed".

## Ids name their machine

Every id the daemon answers starts with the machine it lives on, as the hub names it:

| Id | What it is |
| --- | --- |
| `local/s-1a2b` | A session on this computer |
| `box/t-1a2b` | A task on the machine `box` |
| `box/mem-1a2b3c4d` | A memory on `box` |
| `box/t7` | Terminal 7 in `box`'s core |
| `box/drive/acme/api` | The Drive project for `acme/api` on `box` |

Pass a qualified id to any command and it runs on that machine. A bare id (`t-1a2b`) means this machine. Lists merge every machine and give each row a `machine` field, and create commands take `--machine` to pick one (default `local`).

## Where your data lives

Each machine has two folders:

| Folder | Default | Holds |
| --- | --- | --- |
| Config folder | `~/.config/ktrlr` | `settings.json`, `keys.json`, layouts, mods, `features.json`, `daemon.json`, the agent guide (`AGENTS.md`) and the app's own state. |
| Data folder | `~/.local/share/ktrlr` | The daemon's SQLite databases (tasks, sessions, runs, memories, reviews, inbox, key/value records, the Drive index), `daemon.log`, session checkouts (`repos`), Drive (`drive`) and installed plugins. |

To see every path on a machine, with what exists and how big it is:

```sh
ktrl daemon paths
ktrl daemon paths --machine box
```

`KTRLR_APP_HOME` moves both (the data folder goes to `<app home>/data`), and `KTRLR_DATA_HOME` moves the data folder alone. The data folder holds prompts, comments and task text in plain form, so the daemon keeps it private to you (mode 0700 on macOS and Linux). [Security and privacy](../docs/security.md#what-stays-on-disk) lists every file.

## Plugins and mods

ktrlr changes through two layers, so you add to it without rebuilding it:

- A **mod** is a small JavaScript program, on gpui-kit, that draws part of the window: a pane, a sidebar section, a bar button, a dialog. The page bar, the tab bar, the status bar, menus and toasts of the default window are shipped mods. Mods run in the app on the computer with the window.
- A **plugin** is a folder that bundles agent workspaces, workflows, mods, layouts, skills and commands, so one idea lives in one place. You turn a plugin on per machine, and that machine's daemon runs what it brings.

Both run with your access, like a shell script. See [Layouts and mods](../docs/mods.md) and [Security and privacy](../docs/security.md).

## What talks to the network

The ktrlr app has no analytics or telemetry, and it sends nothing to herdr. (The website, ktrlr.app, counts page views with Plausible; see [Security and privacy](../docs/security.md#usage-data).) What does reach the network:

- **herdr-core download:** the app fetches the pinned herdr-core from `releases.herdr.dev`. That is the only herdr server ktrlr contacts.
- **Updates:** an installed app checks ktrlr's GitHub releases and downloads new versions from there. Adding a machine can download `ktrl` from the same releases.
- **Your machines:** ssh, to the hosts you add.
- **Your own tools:** sessions read pull request status with `gh` (or `tea` for Gitea and Forgejo) on the session's machine, workflows poll GitHub with `gh`, and agents talk to their own providers.
- **What you turn on:** a plugin install fetches from its git source, Ktrlr Cloud uploads only what you push or share, and mods can make their own requests.

## Related

- [Glossary](glossary.md)
- [Use ktrlr from an agent](../agents/ktrl.md)
- [The ktrl daemon protocol](../docs/ktrl-protocol.md)
- [Security and privacy](../docs/security.md)
- [Install](../start/install.md)
