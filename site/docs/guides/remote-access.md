---
title: Remote access
description: Reach ktrlr's terminals and agents from a phone or another computer over ssh, through herdr-core's session ktrlr.
---

# Remote access

Any ssh client can attach to the terminals and agents that ktrlr runs on your computer. To work on another computer from ktrlr, add it as a [machine](machines.md) instead.

## Set up the computer

1. Put the computer and the client on one private network, such as Tailscale. Connect by the computer's name there. Do not open ssh to the internet.
2. Turn on ssh. On macOS, turn on **System Settings > General > Sharing > Remote Login**. On Linux, run `sshd`.
3. Add the client's whole public key line (`ssh-ed25519 AAAA... name`) to `~/.ssh/authorized_keys`. Do not add the `SHA256:...` fingerprint.
4. Keep the computer awake, or ssh drops. On macOS, run `caffeinate -s`, or turn on "Prevent automatic sleeping when the display is off" in Energy settings.

## Attach to a terminal

ktrlr's terminals live in herdr-core's session `ktrlr`. A plain `hc` uses the empty session `default`. Set `HC_SESSION` first:

```sh
HC_SESSION=ktrlr hc ls
HC_SESSION=ktrlr hc
HC_SESSION=ktrlr hc attach t7
HC_SESSION=ktrlr hc attach --observe t7
```

| Command | What it does |
| --- | --- |
| `hc ls` | Lists terminals. |
| `hc` | Opens a picker. |
| `hc attach <terminal>` | Attaches. <kbd>Ctrl</kbd>+<kbd>\\</kbd> detaches. |
| `hc attach --observe <terminal>` | Watches only. |

Typing into an agent's terminal drives that agent.

The picker names terminals by their `WHERE` label:

```text
t1g  zsh  login-limit / claude  running
t1h  zsh  login-limit / shell   running
t1n  zsh  login-store           running
t2   zsh  api / 1               running
```

A session's extra terminals follow a slash. A repo or workspace follows a dot when two sessions share a name (`review · acme/web`). Other terminals are `<space> / <tab>`.

## Clients that cannot set the session

Some clients, such as the Herdr phone app, cannot pass `HC_SESSION`. Set it in a file that your shell always reads.

For zsh, add this to `~/.zshenv`. Login-only files (`~/.zprofile`, `~/.zlogin`) do not apply to ssh commands:

```sh
[[ -n $SSH_CONNECTION && -z $HC_SESSION ]] && export HC_SESSION=ktrlr
```

For bash, add this near the top of `~/.bashrc`, before any early return for a non-interactive shell:

```sh
if [ -n "$SSH_CONNECTION" ] && [ -z "$HC_SESSION" ]; then export HC_SESSION=ktrlr; fi
```

## Pair the iPhone app

The Ktrlr iPhone app is not in the App Store yet. To build it from source, follow [its README](https://github.com/hay-kot/ktrlr/blob/main/ios/README.md). A pairing code gives it the computer's address and ssh host key, so you do not type them.

1. In ktrlr on the computer, open **Settings > Machines** and click **Pair a phone**.
2. In the iPhone app, open **Add a device** and tap **Scan the code**. Point the camera at the code.
3. Check the host key that the iPhone app shows, then tap **Trust and connect**.
4. If the computer does not know the iPhone yet, the app shows **This iPhone's key**. Tap **Copy key** and add that key line to `~/.ssh/authorized_keys` on the computer.
5. In the iPhone app, tap **Try again**.

The code holds the ssh user, host name, port and host key. It holds no secret. The iPhone app trusts only the host key from the code. To see this iPhone's key again, open **Settings > This iPhone's key**.

When the computer runs Tailscale, the code also holds its Tailscale name. The iPhone app then keeps two addresses.

To send the code without a camera, click **Copy link** and open the link on the iPhone, or use **Paste the link** in **Add a device**. To type the address yourself, tap **Enter it by hand**.

Update the iPhone app together with ktrlr: an older iPhone app no longer follows a chat live.

To show the code of another machine, run `phone.pair` with the machine's name. This example uses the machine `box`:

```sh
ktrlr do phone.pair '{"machine": "box"}'
```

### Try the iPhone app without a computer

On the first page of the iPhone app, tap **Try the demo**. The app then shows two made-up computers with sessions, a chat, questions and terminals. You can answer the questions, send a message, start a session and type in a terminal. A terminal knows a few commands: type `help` to see them.

Nothing in the demo is real. It runs inside the app, uses no network and saves nothing. The line at the top of every page says so. Tap **Leave** there to end the demo. The app offers the demo only while you have no computer added.

### Find your way in the iPhone app

The iPhone app is one tree with the sections of the desktop sidebar: **Chats**, **Sessions** and **Terminals**. Each session's agents and terminals are under it.

- Tap a session to open the agent or terminal you used last in it. Tap an agent or terminal to open that one.
- Tap a section to fold it.
- Stopped sessions are behind a row such as **4 stopped**. Tap it to see them.
- The row at the top of a chat or terminal names it and its session. Tap the names to see the session's other agents and terminals, or swipe the row sideways to go to the next one.
- An amber mark means that something waits for your answer. The mark at the top of every page counts the questions that wait elsewhere. Tap it to go to the question, or to **Needs you** when several wait.
- Pull the tree down a little to show **Filter**. Type to search, or tap the funnel to pick a machine or a tag. **Cancel** puts it away. A longer pull refreshes.
- Touch and hold a session to fold it, or to stop, start, rename or recycle it.
- Touch and hold an agent or terminal to rename it, copy its name or close it. A swipe to the left on its row also closes it. The app asks first.
- Tap the sidebar button at the top left, or swipe from the left edge, for the places of the app: **Needs you**, **Inbox**, **Sessions**, **Machines** and **Settings**.
- Swipe from the left edge of any other page to go back.

A message that the agent never got stays in the chat as **Not sent**, with the reason. Tap **Send again** to send it with its files, or **Dismiss** to drop it. The app never sends it again on its own.

### Answer a question on the iPhone

Tap the amber mark, or the sidebar button and then **Needs you**. One tap on an answer sends it.

- An ask of several questions shows them one at a time. The tap on the last one sends every answer. **Back** returns to the one before, and **Skip question** leaves one out.
- To send words with your answer, tap **Add a note** first, type them, then tap the answer.
- **Reply** sends words back without an answer.
- An ask whose session is gone shows the session's name, and you can still answer it.

A question card in a feed takes the same answers.

### Read your feeds on the iPhone

Tap the sidebar button, then **Inbox**. The list has the [inboxes](inbox.md) of every machine, each with its count of unread cards.

- Tap a feed to read its cards, newest first, each with its whole text, chart or picture. **Show all** opens the rest of a very long note.
- A dot marks an unread card. A card is read when its last line has gone off the top, or when you open or archive it. For the last cards, tap **Mark as read** on their day.
- Tap a card for its updates. A pull request also lists its reviewers and checks.
- Swipe a card to the right to mark it read or unread, and to the left to archive it. **Undo** brings it back for a few seconds. Later, open **Archived** under the cards and swipe it again.
- Tap the gear at the top of a feed to show its cards in **Full** or **Short**, and to choose which of them notify you.

Without a connection, the feeds stay in the list. You can still read the cards that the app loaded since you opened it. A change you make then does not wait for the connection: the app says that it did not happen.

Make, rename and delete inboxes on the computer.

### Start a terminal from the iPhone

1. Tap **+** at the top of the tree, then **New terminal**.
2. With several machines, pick the **Machine**.
3. Tap **Folder** to start somewhere else than the home folder. Pick a repository's checkout, or type a path such as `~/code`.
4. Tap **Start terminal**.

The shell opens on the phone. On the desktop it is under **Terminals** in the sidebar.

### Add an agent or terminal from the iPhone

1. Open the session and tap the names at the top.
2. Tap **New agent or terminal**.
3. Pick an agent or a terminal. To go on with an earlier conversation, tap **Resume a past conversation** and pick it.

It starts in the session's checkout and opens on the phone.

### Rename from the iPhone

1. Touch and hold a session, agent or terminal, then tap **Rename**.
2. Type the name. Tap **Done**, or tap elsewhere, to save it. In the list, a swipe that puts the keyboard away keeps the old name.

The desktop shows the same name. An agent or terminal has no **Rename** until a ktrlr window on its computer has shown it.

### Resume a conversation from the iPhone

1. Tap **+** at the top of the tree, then **New session**.
2. Pick the repository and the agent, or pick **Chat** and a workspace.
3. Tap **Conversation** and pick a past conversation. Type to search.
4. Type a **Prompt** if you want to send a message at once. Tap **Create session**.

The new session continues the conversation. For Claude and pi, ktrlr copies it to the new checkout, and the old checkout keeps its own. A conversation that an agent runs now shows its session and cannot be picked.

Update ktrlr on the machine too. With an older ktrlr, the list asks you to update it.

## Troubleshoot

- An empty list means the wrong session. Run `echo $HC_SESSION` over ssh.
- `hc: command not found` means `PATH` is set only in a login file. Add `~/.local/share/ktrlr/bin` to `PATH` in `~/.zshenv` or `~/.bashrc`.

To check both from the client, put your computer's name in place of `<host>`:

```sh
ssh <host> 'which hc; hc --version; echo $HC_SESSION'
```

The `ktrlr-remote-access` skill has these steps. Ask an agent to set this up.

## Related

- [Terminals and panes](terminals.md)
- [Machines](machines.md)
- [Set up with an agent](../start/setup-with-an-agent.md)
