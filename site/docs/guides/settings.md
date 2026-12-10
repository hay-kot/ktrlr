---
title: Settings
description: What each page of the Settings window holds, which file each setting lives in, and how edits to those files apply while ktrlr runs.
---

# Settings

The Settings window holds every choice ktrlr offers in the window, from the theme to release channels to plugins. Each page writes to a file in your config home, and you can edit those files by hand too: ktrlr applies an edit while it runs.

![The Settings window on the Look page: the page list on the left grouped under App, Machines, Core features, System and Plugins, and on the right the Code options, the Appearance switch and the dark and light theme pickers.](../assets/shots/shot-settings-look.webp)

## Open Settings

Press <kbd>Cmd</kbd>+<kbd>,</kbd> (<kbd>Ctrl</kbd>+<kbd>,</kbd> on Linux), click the gear at the foot of the Code sidebar, or pick **Settings** in the command palette. The same key closes it.

The **Filter** field at the top of the page list keeps the pages whose title matches what you type. <kbd>Esc</kbd> clears it.

## The pages

**App**

| Page | What it holds |
| --- | --- |
| **Setup** | Whether this computer and each connected machine has what ktrlr needs, with a fix button where one applies. **Check again** runs the checks, and **Run onboarding again** opens the welcome. |
| **Look** | The shown page's own options (on Code: **Session status bar**, **Session marks**, **Helpers**), the theme (**Appearance**, a **Dark** and a **Light** theme), **Size and fonts** (zoom, terminal and interface fonts, weight, line height, cell width, scroll speed), and **Markdown text size** for each view that renders Markdown. |
| **Keyboard** | macOS only. Whether the **Option key** acts as Alt in terminals or types accents and special characters. |
| **Notifications** | Desktop notifications, the Dock bounce, the unread count on the bell, which events and kinds notify, **Do not disturb**, **Quiet hours** and **Muted tags**; then **Toasts** (how many, how long) and **Sounds**. |

**Machines**

| Page | What it holds |
| --- | --- |
| **Machines** | Your machines, with their link state and versions, and **Add a machine**, **Retry**, **Update**, **Rename** and **Remove**. **Ask to update machines** turns the update dialog on or off. See [Machines](machines.md). |
| **Paths** | Every file, folder, binary and database ktrlr uses on a machine, as its daemon reports them, with **Read again**. Read only. |

**Core features**

| Page | What it holds |
| --- | --- |
| **Features** | A switch for each feature: what it adds shows or goes at once. Experimental ones carry a badge. |
| **Agents** | Per agent and machine, whether new agents open in the terminal or in the Conversation View. Needs the conversation feature. |
| **Drive** | How the Drive reader shows a document: text size, line spacing, paragraph spacing and line length. Shows while the Drive feature is on. |

**System**

| Page | What it holds |
| --- | --- |
| **Updates** | The release **Channel**, the versions of ktrlr, herdr-core and the ktrl daemon, and every release's notes. See [Updates](updates.md). |

**Plugins**

| Page | What it holds |
| --- | --- |
| **All plugins** | Every plugin on every machine, what waits for you, collections and sources, and a page to browse a source and install from it. |
| one page per plugin | The plugin's switch, version, inputs, what it adds and its jobs. See [Plugins](plugins.md). |

## Where settings live

Settings are files in your config home, `~/.config/ktrlr` (`ktrl daemon paths` and **Settings > Paths** show it). Three files hold most of them:

| File | What it holds | Read by |
| --- | --- | --- |
| `settings.json` | You and the window: zoom, fonts, theme, sounds, notifications, saved views, launchers, the editor, the release channel, the Look options. | The app |
| `features.json` | Which features are on: `sessions`, `tasks`, `chats`, `runs`, `drive`, `inbox`, `conversation`. | The app |
| `daemon.json` | The machine: repo folders and repos, agent profiles and rules, machines and their links, Drive, agent workspaces, `max_idle_clones`. Each machine has its own. | That machine's daemon |

`keys.json` holds your keys (see [Keys and the palette](keys.md)) and `layouts/` your layouts (see [Layouts and themes](layouts.md)).

The Settings window writes these files for you. Agents edit them the same way you do; the full list of keys is in the [App and mod guide](../docs/guide.md#the-person-settingsjson).

## Edits apply while ktrlr runs

Save a change to `settings.json`, `features.json`, `keys.json` or a layout, and the window follows within a second. The daemon watches `daemon.json` the same way, with no restart. A few keys, such as `core`, apply on the next start, and their entry in the guide says so.

When an edit does not parse, ktrlr keeps the last good version and writes why to a file beside it: `settings.error`, `features.error`, `keys.error`, `layout.error` or `daemon.error`. A `daemon.json` edit the daemon refuses also raises a toast that opens **Setup**. Check for the file after a hand edit.

!!! note
    If an edit leaves the window unusable, press <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>Shift</kbd>+<kbd>Esc</kbd>. It sets the shown layout and `keys.json` aside (as `*.reset-<time>`) and goes back to the default layout. Nothing can rebind it.

## From an agent or the CLI

```sh
ktrlr do app.settings '{"section": "updates"}'
ktrlr do feature.set '{"id": "tasks", "enabled": true}'
ktrl daemon paths
```

`app.settings` takes a page id: `setup`, `look`, `keyboard`, `alerts` (Notifications), `machines`, `config` (Paths), `features`, `agents`, `drive`, `updates`, `plugins` or `plugin:<id>`.

## Related

- [Keys and the palette](keys.md)
- [Layouts and themes](layouts.md)
- [Updates](updates.md)
- [Machines](machines.md)
- [App and mod guide](../docs/guide.md)
