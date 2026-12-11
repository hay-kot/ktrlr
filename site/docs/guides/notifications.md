---
title: Notifications
description: See when an agent needs you or finishes, in the bell's history, toasts, desktop notifications and sounds, and choose what reaches you and when.
---

# Notifications

Every notification goes to the history under the bell. Settings decide which ones also show a toast, play a sound or raise a desktop notification.

![The notification history under the bell with 8 unread: All, Finished and Other filters, a search box, and today's rows, three of them needs rows with a coloured left edge, and a ci-cache row folded as x2.](../assets/shots/shot-notifications-history.webp)

## Read the history

Click the bell at the right end of the page bar.

- Repeats of one event on one session or terminal fold into one row with a count, such as `×3`.
- **All**, **Finished** and **Other** filter the list. **Other** holds what workflows, mods and `ktrl notify` raised.
- Click a row to go to its agent or session. The **×** marks it read and keeps it.

The popup lists the newest 200 rows. When an agent asks a question with options, **Answer** and **Skip** show on its row.

## Toasts

A toast is the one-line pop-up in the window's bottom-right corner. Its mark says what kind it is: an amber alert when something needs you, a red x for a failure, a green check for a success, and a grey dot for anything else. Click it to go to what it is about, or click the x to dismiss it.

- Toasts list one above another with the newest on top, none covering another. Pointing at a toast moves nothing: its tooltip shows the whole text, and Tab opens it in place. The bell lists every notification, including ones no longer shown as toasts.
- A toast fades out when it goes, and the toasts above it slide down into its place. Close one with its **x** while the pointer is on the list and its place stays empty until the pointer leaves, so the next **x** does not slide under the pointer.
- A toast that needs you has a terminal button that goes to the agent.
- At most 3 show at once. A newer one pushes the oldest off; it stays unread in the bell's list.
- A toast leaves after 8 seconds, or 16 if it needs you or something failed. While the pointer or keyboard is on the list, every toast's clock stops.
- A notification older than 60 seconds when it reaches the app goes to the history with no toast, sound or desktop notification.

Change the numbers under **Toasts** in **Settings > Notifications**: **At most**, **Stays for**, **Skip older than**.

## Choose what reaches you

These settings in **Settings > Notifications** only stop delivery. The history keeps every row.

| Setting | What it does | Default |
| --- | --- | --- |
| **Desktop notifications** | **In the back**: while Ktrlr is not active. **Always**: whenever you do not look at the agent. **Never**. | In the back |
| **Bounce the Dock** | One bounce when an agent needs you. macOS only. | On |
| **Unread count** | The count on the bell. | On |
| **Events** | **Needs you**, **Finished**, **Stopped**. A mod or `ktrl notify` always notifies. | All three |
| **Kinds** | **Code sessions**, **Chats**, **Terminals**, **Other machines**. | All four |
| **Do not disturb** | Toast only: no sound, desktop notification or bounce. | Off |
| **Quiet hours** | **Do not disturb** between two times, such as `22:00` to `08:00`. | Off |
| **Muted tags** | Items with one of these tags never notify. | None |

Desktop notifications need `notify-send` on Linux. Windows has none yet.

### One session or agent

Right-click a session's row, pick **Notify me**, then one of:

- **Default**: follows the settings above.
- **Always**: alerts for everything, whatever **Events**, **Kinds** and **Muted tags** say.
- **Mute**: never alerts. The history keeps its rows.

**Do not disturb** and **Quiet hours** still apply to **Always**. An agent's menu has the same three. An agent's setting wins over its session's.

## Pick a sound

Under **Sounds** in **Settings > Notifications**, set **Sound** to **Default**, **None** or **Custom**. A custom sound is a `.wav`, `.mp3`, `.m4a`, `.aiff` or `.caf` file. ktrlr copies it to `~/.config/ktrlr/sounds/`. **Preview** plays it. **Reset** restores the default.

A missing or broken file falls back to the default sound.

## Notifications from workflows

A workflow's `notify` node raises one for each new item (see [Workflows](workflows.md#notify-nodes)). It shows in the one app you used last, on any machine. The other apps list it in the history only.

## Raise one from a script or an agent

Use `--level needs` only when the person must act:

```sh
ktrl notify --title "Nightly build finished" --body "acme/api, 2 failures"
ktrl notification raise --title "Disk almost full" --level needs --source backup
```

`--level error` says something failed and `--level success` says something worked. Neither asks the person to act, and `info` (the default) has no colour.

`--session` ties it to a session. `ktrl notification raise` also takes `--terminal`, `--task`, `--kind` and `--machine`.

## From an agent or the CLI

| Command | What it does |
| --- | --- |
| `ktrl notify --title <title>` | Raise one with source `ktrl`. |
| `ktrl notification raise --title <title>` | Raise one with a source, kind and target. |
| `ktrl notification list` | History. `--unread`, `--kind`, `--machine`, `--before`. |
| `ktrl notification read --all` | Mark read. `--ids`, `--session`, `--terminal`, `--task` select. |

The input of each op is in the [protocol reference](../docs/ktrl-protocol.md#op-index).

## Settings and files

| Setting or file | What it does |
| --- | --- |
| `settings.json` `notifications` | `desktop`, `dock_bounce`, `badge`, `events`, `kinds`, `do_not_disturb`, `quiet_hours`, `mute_tags`, `toasts` (`limit`, `seconds`, `stale_seconds`). Applies live. |
| `settings.json` `sounds` | `enabled` and `file`. |
| `sounds/` in the config folder | Copy of a custom sound. |

## Related

- [Sessions](sessions.md)
- [Agents](agents.md)
- [Workflows](workflows.md)
- [Inbox](inbox.md)
