---
title: Settings
description: What each page of the Settings window holds, which file each setting lives in, and how edits to those files apply while ktrlr runs.
---

# Settings

Each Settings page writes to a file in your config home. You can edit those files by hand.

![The Settings window on the Look page: the page list on the left grouped under App, Machines, Core features, System and Plugins, and on the right the Code options, the Appearance switch and the dark and light theme pickers.](../assets/shots/shot-settings-look.webp)

## Open Settings

Press <kbd>Cmd</kbd>+<kbd>,</kbd> (<kbd>Ctrl</kbd>+<kbd>,</kbd> on Linux), click the gear at the foot of the Code sidebar, or pick **Settings** in the command palette. Type in **Filter** to find a page.

## The pages

| Page | What it holds |
| --- | --- |
| **Setup** | What this computer and each machine lack, with fixes. **Run onboarding again** opens the welcome. |
| **Look** | Page options, theme, fonts, Markdown size. See [Layouts and themes](layouts.md). |
| **Keyboard** | macOS only: **Option key** as Alt or accents. |
| **Notifications** | Delivery, **Do not disturb**, **Quiet hours**, **Muted tags**, **Toasts**, **Sounds**. See [Notifications](notifications.md). |
| **Machines** | Your machines, with **Add a machine**, **Retry**, **Update**, **Rename**, **Remove**, **Ask to update machines**. See [Machines](machines.md). |
| **Paths** | Every file, folder, binary and database ktrlr uses on a machine. Read only. |
| **Features** | A switch per feature. Experimental ones carry a badge. |
| **Agents** | Per agent and machine: terminal or Conversation View. Needs the conversation feature. |
| **Drive** | Text size, spacing and line length of the Drive reader. Shows while Drive is on. |
| **Updates** | **Channel**, versions, release notes. See [Updates](updates.md). |
| **Plugins** | Installed plugins with a switch for the picked machine, what waits for you, and Add plugin.... |
| one page per plugin | Switch, version, inputs, jobs. See [Plugins](plugins.md). |

## Where settings live

Settings are files in `~/.config/ktrlr`. `ktrl daemon paths` and **Settings > Paths** show it.

| File | What it holds | Read by |
| --- | --- | --- |
| `settings.json` | Zoom, fonts, theme, sounds, notifications, saved views, launchers, editor, release channel, Look options. | The app |
| `features.json` | Which features are on: `sessions`, `tasks`, `chats`, `runs`, `drive`, `inbox`, `conversation`. | The app |
| `daemon.json` | Repo folders and repos, agent profiles and rules, machines, Drive, agent workspaces, `max_idle_clones`, the push relay. One per machine. | That machine's daemon |

`keys.json` holds your keys ([Keys and the palette](keys.md)). `layouts/` holds your layouts. The full list of keys is in the [App and mod guide](../docs/guide.md#the-person-settingsjson).

## Edits apply while ktrlr runs

When you save `settings.json`, `features.json`, `keys.json` or a layout, the window follows within a second. The daemon watches `daemon.json` the same way. A few keys, such as `core`, apply on the next start. The guide says which.

If an edit does not parse, ktrlr keeps the last good version and writes the reason to `settings.error`, `features.error`, `keys.error`, `layout.error` or `daemon.error`. Check for the file after a hand edit.

!!! note
    If an edit leaves the window unusable, press <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>Shift</kbd>+<kbd>Esc</kbd>. It sets the shown layout and `keys.json` aside (as `*.reset-<time>`) and returns to the default layout. Nothing can rebind it.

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
