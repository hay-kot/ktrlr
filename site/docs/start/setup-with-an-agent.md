---
title: Set up with an agent
description: Start a chat in the Ktrlr workspace and type /setup, so an agent checks your setup and walks you through the rest, one step at a time.
---

# Set up with an agent

Every machine with ktrlr has a **Ktrlr** agent workspace. Its agent has the `ktrl` tools and a guide to how ktrlr is configured, so you can tell it what you want instead of learning the config files first.

## Start a chat in the Ktrlr workspace

The Ktrlr workspace runs Claude Code in its ask mode, so you need Claude Code installed and logged in.

1. On the **Code** page, find the **Chats** section of the sidebar.
2. Click the **+** in the **Chats** header.

    The **New chat** dialog opens with **Ktrlr** in **Workspace**.

3. Click **Start chat**.

    The chat opens and the agent starts. The chat shows in the **Chats** section under **Ktrlr**.

## Run /setup

In the chat, type `/setup` and send it.

The agent first looks at your setup with read-only `ktrl` commands: the health checks, your agent CLIs, your repo folders, your other machines and where ktrlr keeps its files. It tells you what already works and lists the steps that are left. You can go through them in order or jump to one. It skips what is already done:

1. **Health**: the checks of `ktrl doctor` that fail or warn, and the fix for each.
2. **Agents**: which agent CLIs are installed, wiring them so their sessions get the `ktrl` tools and skills, the default agent for new sessions, and how much it may do without asking.
3. **Repo folders**: the folders that hold your repos.
4. **Other machines**: a computer or server you reach over ssh.
5. **Where things live**: your config folder, data folder, Drive and plugins.
6. **Features**: Tasks, Drive, Inbox and the Conversation view start off. It turns on the ones you want.
7. **Keys and look**: theme, font, zoom and keys.
8. **A first useful thing**: a coding session, an agent workspace for a job you do often, or a plugin.

The agent checks each step with a real command before it moves on. It asks before it changes a file or runs a command that writes, and at the end it tells you what it changed and how to undo each change. You can stop at any step. Type `/setup` again later, and it picks up what is left.

To see the health checks yourself, in any terminal:

```sh
ktrl doctor
```

## Ask for what you want

After `/setup`, or instead of it, ask the Ktrlr agent in plain words. For example:

- "Add `~/code` as a folder of repos."
- "Add my server `box` as a machine."
- "Use Codex for new sessions."
- "Turn on Tasks and Drive."
- "Make me an agent workspace for writing release notes."

It reads the matching part of its guide before it edits a file, and checks the file afterwards. At the end of `/setup` it offers to write a few lines about this machine into `AGENTS.local.md` in your config folder, so later chats know your setup.

## Related

- [Your first session](first-session.md)
- [Install](install.md)
- [App and mod guide](../docs/guide.md): the guide the Ktrlr agent reads.
- [Commands](../docs/commands.md)
