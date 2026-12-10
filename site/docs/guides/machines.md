---
title: Machines
description: Add a server, a VM or another laptop over ssh, run sessions and chats on it, and keep it working and up to date.
---

# Machines

A machine is another computer ktrlr works on, reached over ssh: a server, a VM, a second laptop. Once you add one, its sessions, chats, tasks, Drive and memories show in the same window as this computer's, and new work can start there.

![Settings > Machines with This computer connected, the Ask to update machines switch on, and Add a machine under No other machines yet.](../assets/shots/shot-machines-settings.webp)

## Before you add a machine

ktrlr reaches a machine with your own ssh, so `ssh box` has to log in without asking for anything: use a key, and answer the host key prompt once in a terminal. A password or passphrase prompt stops the add.

The machine also needs herdr-core. If it has none, the add stops and tells you to run `hc machine add` in a terminal once: herdr-core asks there whether to copy itself over. Then add the machine again.

## Add a machine

1. Open **Settings > Machines**.
2. Click **Add a machine**.
3. Pick a host from **From your ssh config**, or type how ssh reaches it under **Or type how ssh reaches it**, such as `box`, `demo@10.0.0.5` or `demo@10.0.0.5:2222`.
4. Click **Add**.

   The row shows each step as it runs and then **Added**. **Log** opens the run with every step.

The sidebar's machine picker has **Add machine** too, and the welcome offers it on the first start.

From a terminal, `--name` sets the name ktrlr shows (default: the host), and `--wait` holds until the add ends:

```sh
ktrl machine add demo@10.0.0.5 --name box --wait
```

The add is a run with five steps: `Add to herdr-core`, `Check the core session`, `Install ktrl`, `Open the link` and `Remove older ktrl`. When one fails, `ktrl run show <run>` says which and why.

After the add, the dialog may show a card:

- On a Linux server that ends your programs when your last login closes, **Agents on box stop when you disconnect** gives the `sudo loginctl enable-linger -- <user>` command for the server's administrator to run once.
- On a Mac, **box is a Mac: allow its folders once** opens the Full Disk Access setting on that Mac, so macOS stops asking on its screen before an agent reads Desktop, Documents or Downloads.

### Machines that ssh does not reach

For WSL, a fly.io machine or anything else you reach with another command, add it in herdr-core with `--via` and the command, then let ktrlr install itself there. herdr-core gives the command a shell line as its last argument, like ssh, so the command has to pass bytes both ways and ask nothing:

```sh
hc machine add --via 'wsl.exe -d Ubuntu -e sh -c' --name wsl --session ktrlr
ktrl machine update wsl --wait
```

A `--via` machine works like any other, except that it cannot forward ports, and Zed and VS Code cannot open its files over ssh: files open in the terminal editor.

## What ktrlr puts on the machine

ktrlr keeps everything for the machine on the machine:

- `~/.local/share/ktrlr/bin` holds `ktrl-<version>` (this computer's build when the OS and CPU match, else the release build for that platform) and the links `hc` and `herdr-core` to the machine's core. An update removes older `ktrl-<version>` files that nothing runs.
- The machine's daemon starts when this computer's daemon links to it (`ssh box ktrl daemon stdio`). It reads its own `~/.config/ktrlr/daemon.json` and logs to `~/.local/share/ktrlr/daemon.log`.
- Nothing carries over from this computer: repo folders, rules, agents and workspaces on the machine come from its own `daemon.json` and its own plugins.

Removing a machine closes the link and forgets it. Its data and its terminals stay on the machine.

## Work on a machine

The machine picker at the foot of the Code sidebar scopes the shown Code tab: **All machines** (the default), **This computer** or one machine. It sets the tab's `machine:` filter, so Sessions, Terminals, Pinned and Agents list only that machine. New sessions, terminals and chats from that tab start on the machine it names, else on this computer.

The new-session dialog has a **Machine** select when you have linked a machine. It lists the repositories and agents of the machine you pick. A machine that is not connected stays in the list, faded, with the reason.

Every id names its machine: `box/s-1a2b` is a session on `box`, `box/t7` a terminal there. Pass such an id to any `ktrl` command and it runs on that machine. Create and list commands take `--machine`:

```sh
ktrl session create fix-login --machine box --remote git@github.com:acme/api.git
ktrl repo list --machine box
```

A session on `box` runs its checkout, terminals and agent on `box`, with `box`'s git and `gh` logins. When `box` goes offline, its rows stay in the lists, faded, from the last copy.

To check that a program a launcher needs is on the machine, look for it the way the launcher does:

```sh
ktrl machine which lazygit --machine box
```

## Check a machine

**Settings > Setup** runs the setup checks for this computer and each connected machine: the daemon, `daemon.json`, herdr-core, each agent, the `ktrl` wiring of each agent and the repo folders. Each check is ok, warn, fail or skip, with a fix button where one applies. **Check again** runs them again.

From a terminal, `ktrl doctor` runs the same checks and exits with 1 when one fails:

```sh
ktrl doctor
ktrl doctor --machine box
```

```text
local
  ok    ktrl daemon              0.1.216 on m-oipu5y35yiyylg55
  ok    daemon.json              loaded
  ok    herdr-core               hc 0.1.23, 1 terminals
  ok    ktrl in claude sessions  tools and skills; ktrl mcp serves 239 tools
  warn  Repo folders             none set: new sessions only offer repos you add by path (ktrl repo folder set)
  skip  Drive folder             default folder in the data home
```

**Settings > Paths** lists every file, folder and database a machine's daemon uses, with its size or **Missing**. `ktrl daemon paths --machine box` gives the same list.

## Keep machines up to date

A machine's `ktrl` should match this computer's. After the app updates, or when a machine connects with an older `ktrl`, ktrlr opens **Update your machines**: **Update** installs this computer's `ktrl` and herdr-core there, and its terminals keep running. **Later** closes it until another machine needs an update, and **Don't ask again** turns the dialog off (**Ask to update machines** in **Settings > Machines** turns it back on).

**Settings > Machines** shows each machine's link state, its target, its `ktrl` version (with "older" or "newer" when it differs from this computer's) and its herdr-core version, with these buttons:

- **Retry** reconnects now instead of waiting. After a machine was rebuilt it reads **Accept and connect**.
- **Update** installs this computer's versions there. It fades when the machine is current.
- **Rename** and **Remove**.

A machine that needs a login shows `hc machine login box` with **Copy**, and one with an untrusted host key shows the `ssh` command that asks about it.

From a terminal:

```sh
ktrl machine list
ktrl machine update box --wait
ktrl machine connect box --accept
```

`ktrl machine list` gives each machine's `link` (`connected`, `connecting`, `offline`, `incompatible`, `identity_changed`, `needs_login`, `host_key` or `not_installed`), its `error`, and its `skew`: `same`, `older` or `newer` than this computer's `ktrl`. A call that an older machine does not support fails with `unsupported`, names the machine and its version, and sends nothing. The window fades what an older machine cannot do, with a tooltip that says to update it. `ktrl machine surface box` lists the ops and input fields that machine's `ktrl` accepts, also when it is older than this one.

### Machines that run their own ktrlr

A machine where the ktrlr app itself runs, such as a Linux desktop, updates itself from its own release channel. **Settings > Machines** shows its channel (Stable or Dev) and "Updates itself with its own Ktrlr.", its **Update** stays faded, and **Update your machines** skips it. So a Mac on Dev never puts a newer `ktrl` on a desktop that runs Stable. To move that machine forward, update ktrlr on it (see [Updates](updates.md)).

## Forward a port

To open a dev server that runs on a machine in your browser here, forward its port:

```sh
ktrl port forward box 3000
```

The answer has the `url` to open. It uses the same port here when it is free, else any free port (`--local-port` picks one). The forward runs `ssh -N -L` from this computer, so the machine needs an ssh target that logs in without asking.

```sh
ktrl port list
ktrl port close box 3000
```

Every forward ends when this computer's daemon stops.

In a terminal on another machine, <kbd>Cmd</kbd>-click (<kbd>Ctrl</kbd>-click on Linux and Windows) on a `localhost`, `127.0.0.1`, `0.0.0.0` or `[::1]` link forwards the port first, then opens the link here with its path. A failed forward shows a toast with ssh's reason.

Files and folders you drop from this computer onto a terminal on another machine are copied there, and the terminal gets their paths. A folder goes over as a tar and is unpacked under a free name. An image you paste with <kbd>Ctrl</kbd>+<kbd>V</kbd> is copied the same way.

## Troubleshoot a machine

Work through these in order:

1. `ktrl machine list`: the machine's `link` and `error`. `needs_login` and `host_key` come from ssh: run `ssh box` once in a terminal and answer it.
2. `ktrl machine connect box` retries now. Add `--accept` after the machine was rebuilt (`identity_changed`).
3. `ktrl repo list --machine box` shows the repositories that machine's daemon sees.
4. The machine's own log, `~/.local/share/ktrlr/daemon.log` on the machine.

A session that failed to start on the machine keeps its name and partial checkout. Fix the cause there (a missing tool, a repo, a rule's setup), then retry its run:

```sh
ktrl run list --machine box --status failed
ktrl run retry box/<run>
```

When a daemon, the app or herdr-core seems slow or heavy, read what it used before you guess. `ktrl debug stats` shows memory, CPU, threads and open files of a machine's daemon, the apps connected to it and its herdr-core, sampled every 10 seconds for the last hour:

```sh
ktrl debug stats --machine box --minutes 30
```

On macOS, `ktrl debug profile` captures where a process spends CPU (`--kind cpu`) or what memory it holds (`--kind heap`), without root. The answer is a summary of the busiest threads and functions, and `file` is the full capture on that machine. A heap capture pauses the process for about a second.

```sh
ktrl debug profile --process app --kind cpu --seconds 10
```

## Settings and files

| Setting or file | What it does |
| --- | --- |
| **Settings > Machines** | Lists every machine with its link state and versions; Retry, Update, Rename, Remove, Add a machine. |
| **Ask to update machines** (`machine_update_prompt` in `settings.json`) | Opens **Update your machines** when a machine has an older `ktrl`. Default on. |
| `machines.<name>.argv` in this computer's `daemon.json` | The command that reaches that machine's `ktrl daemon stdio`, in place of the ssh command. It also skips the `ktrl` install. |
| `link` in `daemon.json` | Link deadlines in milliseconds: `connect_ms`, `read_ms`, `write_ms`, `list_ms`, `change_ms`, `silence_ms`, `backoff_ms`. |
| `~/.local/share/ktrlr/daemon.log` | Each machine's daemon log, on that machine. |

The full input of each op is in the [protocol reference](../docs/ktrl-protocol.md#machines).

## Related

- [How ktrlr works](../concepts/how-ktrlr-works.md#each-machine-runs-a-daemon): the hub, the links and ids that name their machine.
- [Plugins](plugins.md): each machine switches its own plugins on and off.
- [Use ktrlr from an agent](../agents/ktrl.md)
- [Install](../start/install.md)
