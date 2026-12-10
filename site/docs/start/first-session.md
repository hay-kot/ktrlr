---
title: Your first session
description: Go through the welcome, start a coding session in one of your repos, watch the agent work and review what it changed.
---

# Your first session

In this tutorial you go through ktrlr's welcome, start a coding session in one of your repos, give an agent a small job, and review what it changed. You need ktrlr [installed](install.md), a git repo in a folder such as `~/code`, and one agent CLI that you are already logged in to: Claude Code, Codex or pi.

## Go through the welcome

1. Open **Ktrlr**.

    The welcome opens on its first step, **Which agents do you use?** It lists the agents it found on this computer, each one ticked.

    ![The welcome's first step: a Your name field set to demo, and Claude, Codex and Pi ticked, each with Ask, Auto-edit and Full access, and Claude's circle filled as the default.](../assets/shots/shot-first-session-welcome.webp)

2. Check **Your name**. It starts as your login name, and memories you write carry it.

3. Leave ticked the agents you use, and click the circle beside the one new sessions should start. For each agent, keep **Ask**: the agent asks before it edits a file or runs a command.

4. Click **Next**.

    **Let your agents drive Ktrlr** shows **ktrl tools** and **Skills** for each agent you picked. With them, an agent in a session can see its session, tasks and Drive through `ktrl`. Your `~/.claude` and `~/.codex` stay as they are.

5. Leave both ticked and click **Next**.

    **Where are your repos?** lists the folders it found that hold git repos, with a count for each, and the repos it found under **Found:**.

6. Tick the folder that holds your repo. If it is not in the list, type it in **Add a folder, such as ~/work** and click **Add**.

7. Click **Next**.

    **What do you want to see?** lists the features you can turn on or off.

8. Leave **Coding sessions** on and click **Next**.

    **Ready** checks that the app, the ktrl daemon, herdr-core and your agents work together. Each check has a dot: green when it is fine.

9. Click **New session**.

    The welcome closes and the **New session** dialog opens.

## Start a coding session

1. In **Repository**, pick your repo. Type to search the list.

2. In **Prompt**, describe a small job, such as `Add a lint target to the Makefile and run it in CI.`

    **Session name** takes its name from the first line of the prompt when you leave it empty.

3. Check that **Agent** shows the agent you picked as the default.

4. Click **Create session**, or press <kbd>Cmd</kbd>+<kbd>Enter</kbd> (<kbd>Ctrl</kbd>+<kbd>Enter</kbd> on Linux).

    ktrlr makes a checkout of the repo for the session, so the copy in your repo folder stays as it is. Then it starts the agent there with your prompt and opens the session on the **Code** page.

## Watch the agent work

The session shows the agent's tab, where you see the agent read files, make changes and run commands. A shell tab in the same checkout sits beside it.

In the **Sessions** section of the sidebar, the session shows under its repo, with the agent as a row under it. That row shows what the agent is doing: working, needs you, or done (a check). Because you picked **Ask**, the agent stops to ask before it edits a file or runs a command. Answer it in its tab.

## See what changed

The bar under the session shows its branch, the next git step (such as a commit) and the lines changed against the default branch, such as `+9 -0`.

1. Click the line count in the bar.

    The **Diff** tab opens. It lists every changed file on the left and shows all of them in one stream on the right.

    ![The Diff tab of a session in acme/infra: ci.yml and Makefile in the file list, the added setup-go cache step and lint target in green, and the bar under it showing the branch ci/cache-go-build and +9 -0.](../assets/shots/shot-first-session-diff.webp)

2. Read each file. To fold a file you have read, tick **Viewed** in its header.

The Diff tab is for review: it does not stage or commit. To have the agent fix something, tell it in its tab. To commit, ask the agent or use the shell tab.

## Next

- [Set up with an agent](setup-with-an-agent.md): let the Ktrlr agent set up the rest, such as other machines and features.
- [Memories](../guides/memories.md): keep what agents learn about your repo for later sessions.
- [App and mod guide](../docs/guide.md): everything the app and `ktrl` can do.
