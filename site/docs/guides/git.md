---
title: Git and the status bar
description: See a session's branch, changed lines, pull request and checks in its status bar, and commit, push, catch up and switch branches from the branch picker.
---

# Git and the status bar

Click the branch in a session's status bar to open the branch picker, where you run every git step.

![The branch picker for feat/burst-limits: 0 uncommitted, 1 to push, 0 behind main, a commit field that shows the last commit's subject, Agent and Commit buttons, Push 1 commit selected, Catch up with main faded with Up to date, and the branch search with feat/burst-limits and main. Under it, the status bar shows feat/burst-limits with an up arrow and 1, and +22 -7.](../assets/shots/shot-git-branch-picker.webp)

## Read the status bar

- An icon and count after the branch mean a step is due: commit (uncommitted files), up arrow (to push), down arrow (behind).
- **+22 -7** are the lines changed since the branch left the default branch. Click them to open the [Diff pane](diff-and-reviews.md).
- **#42** is the pull request. Click it to open it. A check, an X or a spinner shows its checks.
- At the right are the status bar actions of your `actions.yml`.

A chat has no bar. ktrlr reads the pull request with `gh` (GitHub) or a `tea` login (Gitea, Forgejo) on the session's machine.

## Use the branch picker

The step that is due holds the selection: press <kbd>Enter</kbd> to run it. A step that cannot run is faded, with the reason, such as **Commit first** or **Up to date**. <kbd>Tab</kbd> moves between the commit field and the search.

A key binding or script opens it with `ktrlr do mod.open '{"name": "branch-picker"}'`.

## Commit

1. Type the commit message.
2. Press <kbd>Enter</kbd>, or click **Commit**.

ktrlr stages every change (`git add -A`) and commits on the session's machine. If git refuses, such as a failed hook, the picker shows git's message.

To have the session's agent write the commit, click **Agent**.

## Push

Click **Push N commits**. ktrlr pushes to the upstream, or creates a branch of the same name on origin. It never forces. If origin has commits that the branch lacks, the push is refused. Catch up first.

## Catch up with the default branch

When the branch is behind, click **Catch up with main** (or your default branch). It fetches the default branch and merges it, or rebases a branch that has no upstream. It never forces and needs a clean checkout.

If the changes clash, ktrlr aborts and leaves the checkout as it was. **Catching up with main clashed** lists the files. Click **Send to agent** to have the agent resolve them.

## Switch or create a branch

1. In the picker, type in **Find or create a branch**.
2. Pick a branch, or pick **Create &lt;name&gt;** to branch from HEAD.

A new branch takes the prefix of your setup rules, unless the name has a `/`.

With uncommitted changes you cannot switch to another branch. Commit or stash first, or create a new branch: it takes the changes along.

## See uncommitted files in the Changes panel

In the Main layout (`layouts/main.json`), click **Changes** at the end of the tab row. The panel lists the checkout's uncommitted files. Pick a file to see its diff. To commit, use the branch picker.

## From an agent or the CLI

Each command takes the session's id or name and runs git on the session's machine:

```sh
ktrl branch list login-limit
ktrl branch switch login-limit feat/burst-reset --create
ktrl branch push login-limit
ktrl branch sync login-limit
```

`ktrl branch sync` is Catch up. On a clash it fails with a conflict that lists the files.

`ktrl session show login-limit` reports the `git` state and `next`, the due step: `commit`, `catch_up`, `push` or `up_to_date`. The `pr` field has the pull request.

To read the changes:

```sh
ktrl diff changes login-limit
ktrl diff changes login-limit --base uncommitted
ktrl diff branches login-limit
```

The input of each op is in the [protocol reference](../docs/ktrl-protocol.md#sessions).

## Settings and files

| Setting or file | What it does |
| --- | --- |
| **Settings > Look > Session status bar** (`status_bar`) | Shows the status bar. On by default. |
| `actions.yml` actions with `targets: [statusbar]` | Buttons at the right. `statusbar: {label: false}` shows only the icon. |
| `daemon.json` `forges` | Forge of a git host (`github` or `gitea`), for the pull request. |

## Related

- [Diff and reviews](diff-and-reviews.md)
- [Sessions](sessions.md)
- [Agents](agents.md)
- [The ktrl daemon protocol](../docs/ktrl-protocol.md#sessions)
