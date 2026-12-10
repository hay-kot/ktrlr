---
title: Set up with an agent
description: Start a chat in the Ktrlr workspace and type /setup, so an agent checks your setup and walks you through the rest.
---

# Set up with an agent

Every machine with ktrlr has a **Ktrlr** agent workspace. Its agent has the `ktrl` tools and a guide to ktrlr's configuration.

## Start a chat in the Ktrlr workspace

The workspace runs Claude Code in its ask mode. Install Claude Code and log in first.

1. On the **Code** page, click the **+** in the **Chats** header of the sidebar.
2. In the **New chat** dialog, keep **Ktrlr** in **Workspace**.
3. Click **Start chat**.

## Run /setup

In the chat, type `/setup` and send it. The agent runs read-only `ktrl` commands, says what works, and lists the steps that are left. It skips what is done:

1. **Health**: the `ktrl doctor` checks that fail or warn, and the fix for each.
2. **Agents**: installed agent CLIs, their `ktrl` wiring, the default agent, and how much it may do unasked.
3. **Repo folders**: the folders that hold your repos.
4. **Other machines**: a computer or server you reach over ssh.
5. **Where things live**: your config folder, data folder, Drive and plugins.
6. **Features**: Tasks, Drive, Inbox and the Conversation view start off. It turns on the ones you want.
7. **Keys and look**: theme, font, zoom and keys.
8. **A first useful thing**: a coding session, an agent workspace or a plugin.

The agent asks before it writes. At the end it lists what it changed and how to undo it. Type `/setup` again later to do what is left.

To see the health checks yourself:

```sh
ktrl doctor
```

## Ask for what you want

After `/setup`, or instead of it, ask the Ktrlr agent in plain words:

- "Add `~/code` as a folder of repos."
- "Add my server `box` as a machine."
- "Use Codex for new sessions."
- "Turn on Tasks and Drive."
- "Make me an agent workspace for writing release notes."

At the end of `/setup` it offers to write notes about this machine into `AGENTS.local.md` in your config folder.

## Related

- [Your first session](first-session.md)
- [Install](install.md)
- [App and mod guide](../docs/guide.md): the guide the Ktrlr agent reads.
- [Commands](../docs/commands.md)
