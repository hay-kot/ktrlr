---
title: Notifications
description: See when an agent needs you or finishes, in the bell's history, toasts, desktop notifications and sounds, and choose what reaches you and when.
---

# Notifications

A notification tells you something happened: an agent needs you, finished or stopped, a workflow found a new item, or a script ran `ktrl notify`. Every notification lands in the history under the bell, and settings decide which ones also show a toast, play a sound or raise a desktop notification.

![The notification history under the bell with 8 unread: All, Finished and Other filters, a search box, and today's rows, three of them needs rows with a coloured left edge, and a ci-cache row folded as x2.](../assets/shots/shot-notifications-history.webp)

## Read the history

The bell at the right end of the page bar shows the unread count. Click it to open the history:

- Rows are newest first, grouped by day (**Today**, **Yesterday**, then the date). Repeats of one event on one session or terminal fold into one row with a count, such as `×3`.
- **All**, **Finished** and **Other** filter the list. A row that needs you shows in **All** with a coloured left edge (orange in the default theme). **Other** holds what workflows, mods and `ktrl notify` raised.
- **Unread** shows only unread rows, and **Search** matches the text.
- Click a row to go to the agent or session it is about and mark it read. The **×** over a row's time marks it read and keeps it in the list.
- **Mark all read** marks every row read.

The popup keeps its filter and **Unread** across opens and restarts. It lists the newest 200 rows; each machine's daemon keeps its newest 1000.

When an agent asks a question with options, its row shows them with **Answer** and **Skip**, so you can answer from the bell.

## Toasts

A toast is the pop-up in the window's corner. Click it to go to what it is about; a workflow's toast opens the item's link.

- At most 3 show at once. A new one pushes the oldest off, and a **+N more** row under the stack opens the history.
- A toast leaves after 8 seconds, twice that for one that needs you, a warning or an error. A pointer on it stops its clock.
- A notification older than 60 seconds when it reaches the app, such as unread ones from before Ktrlr opened or from a machine that just came back, goes to the history without a toast, sound or desktop notification.
- Toasts wait while Ktrlr is in the back and get their full time when it comes to the front.
- One agent has one toast: a repeat replaces it, and it goes away once you have seen the agent.

To change the three numbers, open **Settings > Notifications** and use **At most**, **Stays for** and **Skip older than** under **Toasts**.

## Choose what reaches you

Open **Settings > Notifications**. These settings only stop delivery; the history keeps every row.

| Setting | What it does | Default |
| --- | --- | --- |
| **Desktop notifications** | An OS notification. **In the back** sends one only while Ktrlr is not the active window, **Always** whenever you are not looking at the agent, **Never** none. | In the back |
| **Bounce the Dock** | The Dock icon bounces once when an agent needs you and Ktrlr is in the back. macOS only. | On |
| **Unread count** | The count on the bell. It counts only what the other filters let through. | On |
| **Events** | Which agent events notify: **Needs you**, **Finished**, **Stopped**. A mod or `ktrl notify` always does. | All three |
| **Kinds** | Where they come from: **Code sessions**, **Chats**, **Terminals**, **Other machines**. | All four |
| **Do not disturb** | Only a toast: no sound, desktop notification or Dock bounce. | Off |
| **Quiet hours** | The same as **Do not disturb** between two times on this computer's clock, such as `22:00` to `08:00`. It may cross midnight. | Off |
| **Muted tags** | Sessions, chats and terminals with one of these tags never notify. | None |

Desktop notifications need the macOS app to run from its bundle. On Linux they need `notify-send`. Windows does not show them yet.

### One session or agent

To change one session, right-click its row in the sidebar, pick **Notify me**, then one of:

- **Default** follows the settings above.
- **Always** alerts for everything it does, whatever **Events**, **Kinds** and **Muted tags** say. Do not disturb, quiet hours and **Desktop notifications** set to **Never** still apply.
- **Mute** never alerts. The history still keeps its rows.

An agent's menu has the same three as **Notify by default**, **Always notify** and **Mute**. An agent's own setting wins over its session's.

## Pick a sound

Ktrlr plays one sound for every notification it delivers, and its own two by default: one for needs you, one for finished. Under **Sounds** in **Settings > Notifications**, **Sound** picks **Default**, **None** or **Custom**. A custom sound takes a `.wav`, `.mp3`, `.m4a`, `.aiff` or `.caf` file. Ktrlr keeps a copy in `~/.config/ktrlr/sounds/`, so it still plays if the original moves. **Preview** plays it and **Reset** goes back to Ktrlr's own.

A file that is missing or does not play falls back to Ktrlr's own sound, and the settings say why. Do not disturb, quiet hours and muted items play no sound.

## Notifications from workflows

A workflow's `notify` node raises a notification for each new item it sees (see [Workflows](workflows.md#notify-nodes)). Its notification shows in one app only: the one you used most recently, on any machine, judged by keyboard and mouse input. The other apps list it in the history without a toast, sound or desktop notification. A workflow notification more than 10 minutes old when an app gets it does not show.

## Raise one from a script or an agent

`ktrl notify` raises a notification with source `ktrl`. Use `--level needs` only when the person has to act:

```sh
ktrl notify --title "Nightly build finished" --body "acme/api, 2 failures"
ktrl notification raise --title "Disk almost full" --level needs --source backup
```

`--session` ties it to a session, so a click goes there. `ktrl notification raise` also takes `--terminal`, `--task`, `--kind` and `--machine`.

## From an agent or the CLI

| Command | What it does |
| --- | --- |
| `ktrl notify --title <title>` | Raise a notification. |
| `ktrl notification raise --title <title>` | Raise one with a source, kind and target. |
| `ktrl notification list` | The history, newest first. `--unread`, `--kind` and `--machine` narrow it, `--before` pages. |
| `ktrl notification read --all` | Mark every row read. `--ids`, `--session`, `--terminal` or `--task` mark some. |

The full input of each op is in the [protocol reference](../docs/ktrl-protocol.md#op-index).

## Settings and files

| Setting or file | What it does |
| --- | --- |
| `settings.json` `notifications` | Everything in **Settings > Notifications**: `desktop`, `dock_bounce`, `badge`, `events`, `kinds`, `do_not_disturb`, `quiet_hours`, `mute_tags` and `toasts` (`limit`, `seconds`, `stale_seconds`). Edits apply live. |
| `settings.json` `sounds` | `enabled` and `file`, the sound for every notification. |
| `sounds/` in the config folder | The copy of a custom sound. |

## Related

- [Sessions](sessions.md)
- [Agents](agents.md)
- [Workflows](workflows.md)
- [Inbox](inbox.md)
