---
title: Updates
description: How ktrlr updates itself, how to pick the Stable or Dev channel, where to read release notes and known issues, and how linked machines keep up.
---

# Updates

An installed ktrlr updates itself. Your terminals and agents keep running during the restart.

## How an update arrives

The app checks for a release at start and then every hour. When a download is ready, a pill shows **Restart** and **What changed**. The app switches to the new build when you click **Restart** or **Restart to update** (in **Settings > Updates**), or quit.

After an update, ktrlr also updates herdr-core to the newest supported release. A core that a package manager installed stays with the package manager.

## Pick a release channel

| Channel | What you get |
| --- | --- |
| **Stable** | Releases picked by hand after they ran on Dev. |
| **Dev** | Every release, several a day. |

Pick one under **Channel** in **Settings > Updates**. A new install starts on Stable. The first Stable release is 0.1.224. The choice is `updates.channel` in `settings.json`. The install scripts also take a channel: see [Pick a channel](../start/install.md#pick-a-channel).

ktrlr never installs an older version. On a newer Dev build, Stable shows that you are ahead, and ktrlr keeps your build.

### Update a ktrl without the app

A machine with no Ktrlr app, such as a server you reach over ssh, updates its `ktrl` with `ktrl update`. It installs the newest build of the channel in `daemon.json` (`updates.channel`, default Stable) and never installs an older version:

```sh
ktrl update
ktrl update --channel dev
```

`--channel` keeps the channel in `daemon.json`. The next `ktrl` call restarts the daemon on the new build. On a machine that runs the app, `ktrl update` refuses: the app updates it.

## Known issues and withdrawn versions

The **Channel** card lists known issues under **Known issues**. If a Stable version is withdrawn, the card gives the reason. ktrlr stays on your version and takes the next Stable release.

## Read the release notes

**Settings > Updates** lists the notes of every release, newest first. **Installed** marks your version. **Newer** marks a release that waits to install. On Stable, **Show the N dev releases** opens each Dev release's notes.

To jump to the notes, pick **What's new** in the command palette. The notes are also under [Release notes](../docs/releases.md).

A build from source has no channel. To update it, pull and build again.

## Update your other machines

ktrlr asks to update a linked machine's `ktrl` and herdr-core after an app update. **Settings > Machines** has an **Update** button per machine. See [Keep machines up to date](machines.md#keep-machines-up-to-date). A machine that runs the app updates from its own channel.

## From an agent or the CLI

```sh
ktrlr do app.check_updates
ktrlr do app.whats_new
ktrlr do app.settings '{"section": "updates"}'
```

`app.update` restarts into a downloaded update. `app.update_core` installs a waiting herdr-core.

## Daily active count

An installed app sends one anonymous event a day, so the ktrlr author can count active installs. It carries the app's version, OS, architecture and channel, and nothing else. Builds from source never send it. Turn it off with the switch in Settings > Updates or `updates.daily_count` in `settings.json`. [Security and privacy](../docs/security.md#usage-data) has the details and the switches for one run.

## Settings and files

| Setting or file | What it does |
| --- | --- |
| `settings.json` `updates.channel` | `stable` or `dev`. |
| `settings.json` `updates.daily_count` | `false` stops the daily active count. On when unset. |
| `daily-count.json` | The last UTC day the count went out. Written by ktrlr. |
| `daemon.json` `updates.channel` | The channel `ktrl update` follows on a machine with no app. |
| `settings.json` `machine_update_prompt` | `false` stops the "Update your machines" dialog. |
| `update-notes.json` | Last started version and shown highlights. Written by ktrlr. |

## Related

- [Install](../start/install.md)
- [Machines](machines.md)
- [Settings](settings.md)
- [Release notes](../docs/releases.md)
