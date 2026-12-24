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

## Push to the iPhone app

The iPhone app shows a notification when something needs you, also while the app is closed. First [pair the app](remote-access.md#pair-the-iphone-app) with the computer that runs your hub.

1. In the app, open **Settings**. Under **Notifications**, turn on **Notifications**.
2. When iOS asks, tap **Allow**.
3. Optional: turn on **Show the question**. The text of the question then shows on the lock screen.

The app also offers **Turn on** in **Needs you** the first time a question waits.

- Tap a notification to open its session on the question.
- A notification covers this computer and the machines it links to.
- While you use a desktop app, the notification waits until 2 minutes pass with no input.
- Your computer encrypts the text. The relay and Apple cannot read it. [Security and privacy](../docs/security.md#push-notifications) lists what each one sees.

To check a phone, list the phones and send a test. Replace `<device>` with an id from the list:

```sh
ktrl push list
ktrl push test <device>
```

The relay is `push.relay` in `daemon.json`. Set it to `""` to turn push off for every phone of this hub. An app that you sign yourself needs a paid Apple developer team and [a relay with your own key](../docs/cloud-deploy.md#iphone-push).

## Push to your phone with ntfy

A copy of the toast mod can send each toast to [ntfy](https://ntfy.sh) with one `curl` call. Do this on the computer where the ktrlr app shows your toasts.

1. Copy the shipped toast mod and the layout you use:

    ```sh
    ktrlr do mod.clone '{"name":"toast","as":"ntfy-toast"}'
    ktrlr do layout.clone '{"name":"main","as":"my-layout"}'
    ```

2. In `~/.config/ktrlr/layouts/my-layout.json`, add `"toast": "ntfy-toast"` at the root.
3. Put your topic URL in `~/.config/ktrlr/mods/ntfy-toast/topic`, such as `https://ntfy.example.ts.net/ktrlr-7f3k`.
4. In `~/.config/ktrlr/mods/ntfy-toast/main.js`, add `exec` and `home` to the import from `"ktrlr"`. Then add the `push` function and its call:

    ```js
    const TOPIC_FILE = `${home()}/.config/ktrlr/mods/ntfy-toast/topic`;

    async function push(p) {
      if (p.level !== "needs" && p.level !== "error") return;
      const topic = (await exec("cat", [TOPIC_FILE])).stdout.trim();
      if (!topic) return;
      const priority = p.level === "needs" ? "high" : "default";
      await exec("curl", ["-fsS", "-H", `Title: ${p.title}`, "-H", `Priority: ${priority}`, "--data-binary", "@-", topic], { stdin: p.body ?? "", timeout: 10000 });
    }

    // First line of the Toast class's init(_props, cx):
    push(props()).catch(() => {});
    ```

The mod pushes only what needs you and what failed. A failed push never stops the toast. The mod sees only toasts that ktrlr shows, so your filters under [Choose what reaches you](#choose-what-reaches-you) apply to pushes too.

- Keep the topic in the file, not in the mod. On a public ntfy server, the topic name is the only lock.
- A self-hosted ntfy server on your tailnet keeps the messages off the internet. Android needs nothing more.
- iOS gets pushes only through ntfy.sh. Set `upstream-base-url: "https://ntfy.sh"` in the server's `server.yml`. ntfy.sh then gets only a message id and a topic hash.

!!! note
    Mods run in the app window. The mod sends nothing while the app is closed or the computer sleeps.

## From an agent or the CLI

| Command | What it does |
| --- | --- |
| `ktrl notify --title <title>` | Raise one with source `ktrl`. |
| `ktrl notification raise --title <title>` | Raise one with a source, kind and target. |
| `ktrl notification list` | History. `--unread`, `--kind`, `--machine`, `--before`. |
| `ktrl notification read --all` | Mark read. `--ids`, `--session`, `--terminal`, `--task` select. |
| `ktrl push list` | The relay and the phones that get pushes. |
| `ktrl push test <device>` | Send a test and show what the relay said. |
| `ktrl push unregister <device>` | Stop pushes until the app next connects. To stop for good, turn notifications off in the app. |

The input of each op is in the [protocol reference](../docs/ktrl-protocol.md#op-index).

## Settings and files

| Setting or file | What it does |
| --- | --- |
| `settings.json` `notifications` | `desktop`, `dock_bounce`, `badge`, `events`, `kinds`, `do_not_disturb`, `quiet_hours`, `mute_tags`, `toasts` (`limit`, `seconds`, `stale_seconds`). Applies live. |
| `settings.json` `sounds` | `enabled` and `file`. |
| `daemon.json` `push.relay` | The relay for the iPhone app. `""` turns push off. Applies live. |
| `sounds/` in the config folder | Copy of a custom sound. |

## Related

- [Sessions](sessions.md)
- [Agents](agents.md)
- [Workflows](workflows.md)
- [Inbox](inbox.md)
