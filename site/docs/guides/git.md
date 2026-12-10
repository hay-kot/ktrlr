---
title: Git and the status bar
description: See a session's branch, changed lines, pull request and checks in its status bar, and commit, push, catch up and switch branches from the branch picker.
---

# Git and the status bar

Every coding session has a status bar under its panes with its branch, the lines it changed and its pull request. A click on the branch opens the branch picker, the one place for git in ktrlr: commit, push, catch up with the default branch, and switch or create a branch.

![The branch picker for feat/burst-limits: 0 uncommitted, 1 to push, 0 behind main, a commit field that shows the last commit's subject, Agent and Commit buttons, Push 1 commit selected, Catch up with main faded with Up to date, and the branch search with feat/burst-limits and main. Under it, the status bar shows feat/burst-limits with an up arrow and 1, and +22 -7.](../assets/shots/shot-git-branch-picker.webp)

## Read the status bar

From left to right, the bar shows:

- The machine, for a session on another machine.
- The branch. When a git step is due, an icon and a count follow it: a commit icon for uncommitted files, an up arrow for commits to push (over a dashed line when the branch is not on origin yet), and a down arrow for commits behind. Hover it for the words, such as "1 commit to push". Nothing shows when the branch is up to date.
- The lines added and removed since the branch left the default branch, such as **+22 -7**. Click them to open the [Diff pane](diff-and-reviews.md).
- The pull request for the branch, such as **#42**, with its state and its checks: a check when they pass, an X when they fail, a spinner while they run. Click it to open the pull request; the button beside it copies a Markdown link to it.
- The session's tags. Click them to edit the tags.
- At the right, the status bar actions of your `actions.yml`.

A chat has no checkout and gets no bar. ktrlr reads the pull request from GitHub with `gh`, or from Gitea and Forgejo with a `tea` login, on the session's machine.

## Open the branch picker

Click the branch in the status bar. The picker shows the branch and a line such as "0 uncommitted · 1 to push · 0 behind main", then the commit field, the **Push** and **Catch up** rows, and the branch list.

The step that is due holds the selection, so <kbd>Enter</kbd> takes it. A step that cannot run stays in its place, faded, with the reason on its right, such as **Commit first** or **Up to date**. <kbd>Up</kbd> and <kbd>Down</kbd> move over the rows, and <kbd>Tab</kbd> moves between the commit field and the search.

From a key binding or a script, `ktrlr do mod.open '{"name": "branch-picker"}'` opens it for the shown session.

## Commit

With uncommitted changes, the picker opens with the commit field focused. Its placeholder shows the branch's last commit subject, such as "Last: fix: reset the burst each window", as a hint of the repo's style.

1. Type the commit message.
2. Press <kbd>Enter</kbd>, or click **Commit**.

ktrlr stages every change (`git add -A`) and commits it on the session's machine. If git refuses, such as a hook that fails, the picker shows git's message.

To have the agent write the commit instead, click **Agent**. ktrlr asks the session's agent to commit the changes in the style of the recent commits. **Agent** fades when there are no changes or no agent.

## Push

Click **Push N commits**, or press <kbd>Enter</kbd> when it is selected. ktrlr pushes the branch to its upstream, or, when the branch is not on origin yet, to a branch of the same name on origin, which becomes its upstream. It uses the session machine's git credentials and never forces. If origin has commits the branch lacks, the push is refused: catch up first.

## Catch up with the default branch

When the branch is behind origin's default branch, **Catch up with main** (or your default branch) is the due step. It fetches the default branch and brings it in:

- A branch that has an upstream gets a merge, so its next push needs no force. The row says **merge**.
- A branch that has none is rebased. The row says **rebase**.

It never forces, and it needs a clean checkout. When the changes clash, ktrlr aborts the merge or rebase, so the checkout is as it was, and shows **Catching up with main clashed** with the files that differ on both sides. Click **Send to agent** to ask the session's agent to catch up and resolve them, or **Close**.

## Switch or create a branch

1. In the branch picker, type in **Find or create a branch**.

    The list shows the local and remote branches that match, current branch first.

2. Pick a branch to switch to it, or pick **Create &lt;name&gt;** to make a new branch from HEAD.

A new branch takes the prefix of your setup rules, unless you type a name with a `/`. With uncommitted changes you cannot switch to another branch: the picker says "Uncommitted changes: commit or stash them to switch, or create a branch that takes them along". Creating a branch takes the changes with it.

## See uncommitted files in the Changes panel

In the Main layout (`layouts/main.json`), the **Changes** button at the end of the tab row opens a panel with the checkout's uncommitted files. Pick a file to see its diff. The panel only lists changes: commit from the branch picker.

## From an agent or the CLI

The same steps run from a terminal on any machine. Each takes the session's id or name, and runs git in the session's checkout on its own machine:

```sh
ktrl branch list login-limit
ktrl branch switch login-limit feat/burst-reset --create
ktrl branch push login-limit
ktrl branch sync login-limit
```

`ktrl branch sync` is Catch up. When the changes clash, it fails with a conflict that lists the files.

`ktrl session show login-limit` reports the session's `git` state: uncommitted files, commits ahead and behind, lines changed, and `next`, the step that is due (`commit`, `catch_up`, `push` or `up_to_date`). The `pr` field has the pull request.

To read the changes themselves, use `ktrl diff`:

```sh
ktrl diff changes login-limit
ktrl diff changes login-limit --base uncommitted
ktrl diff branches login-limit
```

The full input of each op is in the [protocol reference](../docs/ktrl-protocol.md#sessions).

## Settings and files

| Setting or file | What it does |
| --- | --- |
| **Settings > Look > Session status bar** (the Code layout's `status_bar` option) | Shows the status bar under a session's panes. On by default. |
| `actions.yml` actions with `targets: [statusbar]` | Buttons at the right of the status bar. `statusbar: {label: false}` shows only the icon. |
| `daemon.json` `forges` | Which forge a git host is (`github` or `gitea`), for the pull request. |

## Related

- [Diff and reviews](diff-and-reviews.md)
- [Sessions](sessions.md)
- [Agents](agents.md)
- [The ktrl daemon protocol](../docs/ktrl-protocol.md#sessions)
