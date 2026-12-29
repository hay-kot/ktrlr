---
title: Machines
description: Add a server, a VM or another laptop over ssh, run sessions and chats on it, and keep it up to date.
---

# Machines

A machine is another computer that ktrlr reaches over ssh. Its sessions, chats, tasks, Drive and memories show in the same window as this computer's.

![Settings > Machines with This computer connected, the Ask to update machines switch on, and Add a machine under No other machines yet.](../assets/shots/shot-machines-settings.webp)

## Before you add a machine

- `ssh box` must log in without a prompt. Use a key, and answer the host key prompt once in a terminal.
- The machine needs herdr-core. If it has none, the add stops and tells you to run `hc machine add` in a terminal once. Then add the machine again.

## Add a machine

1. Open **Settings > Machines**.
2. Click **Add a machine**.
3. Pick a host from **From your ssh config**, or type how ssh reaches it, such as `box` or `demo@10.0.0.5:2222`.
4. Click **Add**.

   The row shows each step, then **Added**. **Log** opens the run.

From a terminal, `--name` sets the name ktrlr shows (default: the host). `--wait` waits until the add ends:

```sh
ktrl machine add demo@10.0.0.5 --name box --wait
```

The add is a run with five steps: `Add to herdr-core`, `Check the core session`, `Install ktrl`, `Open the link` and `Remove older ktrl`. When one fails, `ktrl run show <run>` says which and why.

After the add, the dialog can show a card:

- **Agents on box stop when you disconnect**: on a Linux server, the server's administrator runs the `sudo loginctl enable-linger -- <user>` command once.
- **box is a Mac: allow its folders once**: opens Full Disk Access on that Mac. Then macOS stops asking before an agent reads Desktop, Documents or Downloads.

### Machines that ssh does not reach

For WSL, a fly.io machine or anything else that needs another command, add it in herdr-core with `--via`. The command must pass bytes both ways and ask nothing. Then let ktrlr install itself:

```sh
hc machine add --via 'wsl.exe -d Ubuntu -e sh -c' --name wsl --session ktrlr
ktrl machine update wsl --wait
```

A `--via` machine cannot forward ports. Zed and VS Code cannot open its files over ssh.

## What ktrlr puts on the machine

- `~/.local/share/ktrlr/bin` holds `ktrl-<version>` and the links `hc` and `herdr-core`. An update removes older `ktrl-<version>` files that nothing runs.
- The machine's daemon starts over `ssh box ktrl daemon stdio`. It reads its own `~/.config/ktrlr/daemon.json` and logs to `~/.local/share/ktrlr/daemon.log`.
- Nothing carries over from this computer. Repo folders, rules, agents and workspaces come from the machine's own `daemon.json` and plugins.

Removing a machine closes the link. Its data and terminals stay on the machine.

## Work on a machine

The machine picker at the far right of the page bar sets the window's machine scope: **All machines** (the default), **This computer** or one machine. With All machines it is an icon alone; with one machine picked it shows that machine's name on an accent tint, so a window scoped to one machine stands out. <kbd>Cmd</kbd>+<kbd>Shift</kbd>+<kbd>M</kbd> (<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>M</kbd> on Linux) opens it, and <kbd>Cmd</kbd>+<kbd>Ctrl</kbd>+<kbd>M</kbd> (<kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>M</kbd>) switches between All machines and the last machine you picked. A remote machine shows a dot: green while connected. When it does not answer, a strip under the lists says **Couldn't connect to** the machine, with the error on hover. Every page tab lists only that machine's sessions, chats and terminals, and the choice stays across restarts. A tab's own `machine:` filter narrows further. The Tasks and Runs pages and Drive's project picker follow the scope too. New sessions, chats, terminals, tasks, workflows and inboxes start on the scoped machine. Notifications from other machines still toast when they need you or report an error, and the bell counts their needs-you rows. In the palette, places on other machines show under **Other machines** when nothing on the scoped machine matches. Going to one of them, or clicking a notification from another machine, switches back to All machines. The new-session dialog also has a **Machine** select. A machine that is not connected stays in the list, faded, with the reason.

Every id names its machine: `box/s-1a2b` is a session on `box`. Pass such an id to any `ktrl` command and it runs there. Create and list commands take `--machine`:

```sh
ktrl session create fix-login --machine box --remote git@github.com:acme/api.git
ktrl repo list --machine box
```

A session on `box` uses `box`'s git and `gh` logins. When `box` goes offline, its rows stay in the lists, faded.

To check that a program is on the machine:

```sh
ktrl machine which lazygit --machine box
```

## Check a machine

**Settings > Setup** runs setup checks for this computer and each machine. Each check is ok, warn, fail or skip, with a fix button where one applies. **Check again** runs them again.

`ktrl doctor` runs the same checks and exits with 1 when one fails:

```sh
ktrl doctor
ktrl doctor --machine box
```

```text
local
  ok    ktrl daemon              0.1.216 on m-oipu5y35yiyylg55
  ok    daemon.json              loaded
  ok    herdr-core               hc 0.1.23, 1 terminals
  ok    ktrl in claude sessions  tools and skills; ktrl mcp serves 17 tools
  warn  Repo folders             none set: new sessions only offer repos you add by path (ktrl repo folder set)
  skip  Drive folder             default folder in the data home
```

**Settings > Paths** lists every file, folder and database a machine's daemon uses. `ktrl daemon paths --machine box` gives the same list.

## Keep machines up to date

A machine's `ktrl` should match this computer's. After the app updates, or when a machine connects with an older `ktrl`, ktrlr opens **Update your machines**. A machine with a newer `ktrl` than this computer's does not need an update, and the dialog never installs an older `ktrl` there.

- **Update** installs this computer's `ktrl` and herdr-core there. Its terminals keep running.
- **Later** closes the dialog until another machine needs an update.
- **Don't ask again** turns the dialog off. **Ask to update machines** in **Settings > Machines** turns it back on.

**Settings > Machines** shows each machine's link state and its `ktrl` and herdr-core versions. Beside the `ktrl` version, `(older)` or `(newer)` compares it with this computer's. These buttons act on a machine:

- **Retry** reconnects now. After a machine was rebuilt, it reads **Accept and connect**.
- **Update** installs this computer's versions there. It fades when the machine is current. On a machine with a newer `ktrl`, its tooltip says to update Ktrlr here.
- **Rename** and **Remove**.

A machine that needs a login shows `hc machine login box` with **Copy**. A machine with an untrusted host key shows the `ssh` command that asks about it.

```sh
ktrl machine list
ktrl machine update box --wait
ktrl machine connect box --accept
```

`ktrl machine list` gives each machine's:

- `link`: `connected`, `connecting`, `offline`, `incompatible`, `identity_changed`, `needs_login`, `host_key` or `not_installed`.
- `error`.
- `outdated`: `true` when **Update** would help. It is `true` for a missing or older `ktrl`, never for a newer one.
- `skew`: `same`, `older` or `newer` than this computer's `ktrl`. It is absent when the version is unknown.
- `surface`: a hash of the ops and fields that machine's `ktrl` accepts. It is absent until the machine has connected.

After Ktrlr updates, a machine stays connected. If the machine lacks this computer's new `ktrl`, ktrlr links to the newest `ktrl` it has and shows the machine as needing an update.

### Older machines

A call that an older machine does not support fails with `unsupported`, names `ktrl machine update`, and sends nothing. `ktrl machine surface` lists the ops and input fields that machine's `ktrl` accepts, also when it is older than this one:

```sh
ktrl machine surface box
```

Mods ask `supports(op, { on, field })` and fade what the machine cannot do. The tooltip says to update it. A reopened agent tab on a machine whose `ktrl` cannot resume a conversation starts the agent fresh.

### Machines that run their own ktrlr

A machine where the ktrlr app runs, such as a Linux desktop, updates itself from its own release channel. Its **Update** stays faded, and **Update your machines** skips it. To move it forward, update ktrlr on it (see [Updates](updates.md)).

## Forward a port

To open a dev server from a machine in your browser here, forward its port:

```sh
ktrl port forward box 3000
```

The answer has the `url` to open. It uses the same port here when it is free, else any free port (`--local-port` picks one). The forward runs `ssh -N -L`, so the machine needs an ssh target that logs in without a prompt. Every forward ends when this computer's daemon stops.

A forward opened for a session closes when that session stops, recycles or is deleted. Add `--session box/s-1` to name the session. When an agent runs `ktrl port forward` in its session, the forward is for that session. If two sessions use the same forward, it closes when the last one ends. A forward you open by hand, with no session, stays until you close it.

```sh
ktrl port list
ktrl port close box 3000
```

In a terminal on another machine, <kbd>Cmd</kbd>-click a `localhost`, `127.0.0.1`, `0.0.0.0` or `[::1]` link (<kbd>Ctrl</kbd>-click on Linux and Windows). ktrlr forwards the port first, for the terminal's session, so the forward closes with that session. Then it opens the link here. A click on such a link in a conversation on that machine, a Drive document of a project on it or a diff does the same.

The machine menu at the right of the page bar lists your live forwards under **Forwarded ports**. Pick one to stop it.

A dev server that prints no link shows up in the same menu. When the menu opens, it asks each connected machine which ports its sessions listen on, and lists them under **Listening** with the session's name. Pick one to forward it and open it in your browser. That forward closes with its session. Ports below 1024 and processes outside a session stay out of the menu. To see every port a machine listens on, run:

```sh
ktrl port listening --machine box
```

Files you drop or paste onto a terminal on another machine are copied there, and the terminal gets their paths. A folder goes over as a tar. Files and folders you drop on a conversation on another machine go to that machine too, and the agent gets their paths there. You can also drop them on the session's row in the sidebar: the session opens and its pane takes them.

## Troubleshoot a machine

1. Run `ktrl machine list` and read the machine's `link` and `error`. For `needs_login` and `host_key`, run `ssh box` once in a terminal and answer it.
2. Run `ktrl machine connect box` to retry. Add `--accept` after a rebuild (`identity_changed`).
3. Run `ktrl repo list --machine box` to see the repositories that machine's daemon sees.
4. Read `~/.local/share/ktrlr/daemon.log` on the machine.

A session that failed to start keeps its name and partial checkout. Fix the cause there, then retry its run:

```sh
ktrl run list --machine box --status failed
ktrl run retry box/<run>
```

For a slow daemon, app or herdr-core, `ktrl debug stats` shows memory, CPU, threads and open files, sampled every 10 seconds for the last hour:

```sh
ktrl debug stats --machine box --minutes 30
```

When a terminal shows your typing late, `ktrl debug terminal_cpu` measures the CPU time of the program in front of it. A `cpu_ms` close to `window_ms` means that the program itself is busy.

```sh
ktrl debug terminal_cpu t3
```

On macOS, `ktrl debug profile` captures where a process spends CPU (`--kind cpu`) or what memory it holds (`--kind heap`), without root. `file` in the answer is the full capture on that machine. A heap capture pauses the process for about a second.

```sh
ktrl debug profile --process app --kind cpu --seconds 10
```

## Settings and files

| Setting or file | What it does |
| --- | --- |
| **Settings > Machines** | Lists machines with link state and versions. Retry, Update, Rename, Remove, Add a machine. |
| **Ask to update machines** (`machine_update_prompt` in `settings.json`) | Opens **Update your machines** when a machine has an older `ktrl`. Default on. |
| `machines.<name>.argv` in this computer's `daemon.json` | The command that reaches that machine's `ktrl daemon stdio`, in place of ssh. It also skips the `ktrl` install. |
| `link` in `daemon.json` | Link deadlines in milliseconds: `connect_ms`, `read_ms`, `write_ms`, `list_ms`, `change_ms`, `silence_ms`, `backoff_ms`. |
| `~/.local/share/ktrlr/daemon.log` | Each machine's daemon log, on that machine. |

See the [protocol reference](../docs/ktrl-protocol.md#machines).

## Related

- [Plugins](plugins.md)
- [Install](../start/install.md)
