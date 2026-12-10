---
title: Updates
description: How ktrlr updates itself, how to pick the Stable or Dev channel, where to read release notes and known issues, and how linked machines keep up.
---

# Updates

An installed ktrlr updates itself in the background, and your terminals and agents keep running while it restarts. **Settings > Updates** picks the release channel, shows what runs, and holds every release's notes.

## How an update arrives

An installed app checks for a new release a little after it starts and then every hour. It downloads the new build beside the running one, and a pill in the corner says it is ready, with **Restart** and **What changed**. The app switches to the new build when you click **Restart**, click **Restart to update** in **Settings > Updates**, or quit. If the app crashes with a checked update waiting, the next launch installs it first.

Your terminals and agents run in herdr-core, not in the app, so they keep running through the restart. After the first start on a new version, the pill reads **Updated to** the version, and **What changed** opens its notes.

The first start after an app update also updates herdr-core to the newest release ktrlr supports, again without stopping your terminals. A core that a package manager installed stays with the package manager.

## Pick a release channel

| Channel | What you get |
| --- | --- |
| **Stable** | Releases picked by hand after they ran on Dev for a while. Calmer, less often. |
| **Dev** | Every release, several a day. The newest features and the newest bugs. |

To switch, open **Settings > Updates** and pick one under **Channel**. ktrlr checks again at once. A new install starts on Stable.

ktrlr never installs an older version. If you switch to Stable while you run a newer Dev build, the card says you are ahead of Stable, and ktrlr stays on your build until Stable passes it. The choice is `updates.channel` in `settings.json`.

## Known issues and withdrawn versions

When the version you run, or the one waiting, has known issues, the **Channel** card lists them under **Known issues**. When there are several, click **Show** to read them all.

A Stable version can be withdrawn after it ships. If yours was, the card says so with the reason, and **Updates** in the Settings page list gets a red dot. There is nothing to do: ktrlr stays on your version and takes the next Stable release when it ships.

## Read the release notes

**Settings > Updates** lists every release's notes under the versions, newest first. The version you run is marked **Installed**, and a release past it, one that waits to install, is marked **Newer**. On Stable, each entry merges everything since the last Stable release, with its known issues first, and **Show the N dev releases** opens each Dev release's own notes.

To jump to the notes, pick **What's new** in the command palette. A release with a highlight opens its own **What's new in Ktrlr** window once after the update.

The same notes are on this site under [Release notes](../docs/releases.md).

## Builds from source

A build from source never updates itself and has no channel. **Settings > Updates** says "A build from source: it updates with git, not here." Pull and build again to update it.

## Update your other machines

Each linked machine runs this computer's `ktrl` and herdr-core. After the app updates, or when a machine connects with an older `ktrl`, ktrlr asks to update it, and **Settings > Machines** has an **Update** button per machine. See [Keep machines up to date](machines.md#keep-machines-up-to-date).

A machine that runs the ktrlr app itself, such as a Linux desktop, updates from its own channel instead.

## From an agent or the CLI

```sh
ktrlr do app.check_updates
ktrlr do app.whats_new
ktrlr do app.settings '{"section": "updates"}'
```

`app.update` restarts into a downloaded update, and `app.update_core` installs a waiting herdr-core.

## Settings and files

| Setting or file | What it does |
| --- | --- |
| `settings.json` `updates.channel` | `stable` or `dev`. |
| `settings.json` `machine_update_prompt` | `false` stops the "Update your machines" dialog. |
| `update-notes.json` | The last version that started and the highlights already shown. Written by ktrlr. |

## Related

- [Install](../start/install.md)
- [Machines](machines.md)
- [Settings](settings.md)
- [Release notes](../docs/releases.md)
