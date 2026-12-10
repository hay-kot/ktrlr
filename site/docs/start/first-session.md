---
title: Your first session
description: Go through the welcome, start a coding session in one of your repos, watch the agent work and review what it changed.
---

# Your first session

Start a session in a repo, give an agent a small job, and review its changes.

You need ktrlr [installed](install.md), a git repo, and one agent CLI that you are logged in to: Claude Code, Codex or pi.

## Go through the welcome

1. Open **Ktrlr**.

    The welcome opens on **Which agents do you use?** It lists the agents on this computer.

    ![The welcome's first step: a Your name field set to demo, and Claude, Codex and Pi ticked, each with Ask, Auto-edit and Full access, and Claude's circle filled as the default.](../assets/shots/shot-first-session-welcome.webp)

2. Check **Your name**. Your memories show this name.
3. Tick the agents you use. Click the circle beside the default agent.
4. Keep **Ask** for each agent. The agent then asks before it edits a file or runs a command.
5. Click **Next**.
6. On **Let your agents drive Ktrlr**, keep **ktrl tools** and **Skills** ticked. Click **Next**.

    These let an agent use `ktrl`. Your `~/.claude` and `~/.codex` do not change.

7. On **Where are your repos?**, tick the folder with your repo. To add a folder, type it and click **Add**.
8. Click **Next**.
9. On **What do you want to see?**, keep **Coding sessions** on. Click **Next**.

    **Ready** checks the app, the ktrl daemon, herdr-core and your agents. A green dot is a pass.

10. Click **New session**.

## Start a coding session

1. In **Repository**, pick your repo.
2. In **Prompt**, type a small job, such as `Add a lint target to the Makefile and run it in CI.`
3. Check that **Agent** shows your default agent.
4. Press <kbd>Cmd</kbd>+<kbd>Enter</kbd> (<kbd>Ctrl</kbd>+<kbd>Enter</kbd> on Linux), or click **Create session**.

    ktrlr makes a new checkout of the repo and starts the agent in it. Your repo folder does not change.

## Watch the agent work

The agent's tab shows the agent at work. A shell tab in the same checkout is beside it.

In the sidebar, under **Sessions**, the agent's row shows its status: working, needs you, or done. With **Ask**, the agent stops before each edit or command. Answer it in its tab.

## Review the changes

The bar under the session shows the branch and the lines changed, such as `+9 -0`.

1. Click the line count.

    The **Diff** tab opens with every changed file.

    ![The Diff tab of a session in acme/infra: ci.yml and Makefile in the file list, the added setup-go cache step and lint target in green, and the bar under it showing the branch ci/cache-go-build and +9 -0.](../assets/shots/shot-first-session-diff.webp)

2. Read each file. Tick **Viewed** to fold a file.

The Diff tab does not stage or commit. To get a change, tell the agent in its tab. To commit, ask the agent or use the shell tab.

## Next

- [Set up with an agent](setup-with-an-agent.md): let an agent set up machines and features.
- [Memories](../guides/memories.md): keep what agents learn about a repo.
- [App and mod guide](../docs/guide.md): all that the app and `ktrl` can do.
