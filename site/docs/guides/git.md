---
title: Git and the status bar
description: See a session's branch, changed lines, pull request and checks in its status bar, commit, push, catch up and switch branches from the branch picker, and open and watch the pull request.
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

## Ship the branch

Ship settings say whether ktrlr opens a session's pull request and what it does when the pull request needs work. They work on GitHub, through `gh` on the session's machine. Everything is off until you turn it on.

| Key | Values | What it does |
| --- | --- | --- |
| `open` | `off`, `ask`, `auto` | `ask` adds **Open pull request** to the branch picker and notifies you once when a pushed branch has no pull request. `auto` asks the agent for a title and description and opens the pull request as soon as they arrive. |
| `draft` | `true`, `false` | Opens pull requests as drafts. On by default. |
| `watch.checks` | `off`, `notify`, `agent` | When the checks turn failing, or fail again after a push. |
| `watch.reviews` | `off`, `notify`, `agent` | When a new review arrives. |
| `watch.conflicts` | `off`, `notify`, `catch_up`, `agent` | When the pull request conflicts with its base. `catch_up` runs Catch up and hands a clash to the agent. |
| `max_fix_rounds` | 0 to 20 | Messages to the agent per pull request. After that, ktrlr notifies you instead. Default 3. |

`notify` raises a notification that opens the pull request. `agent` types a request into the session's agent: what failed, the `gh` command that shows it, and to fix and push. The agent never replies on GitHub. A session with no running agent gets a notification instead.

Set them in three places. A later one wins, key by key:

1. `ship` in `daemon.json` on the session's machine, for every repo.
2. `ship` in a setup rule, for the repos the rule matches.
3. `ktrl session ship`, for one session.

```json
{
  "ship": { "open": "ask", "watch": { "checks": "notify", "reviews": "notify" } },
  "rules": [{ "pattern": "acme/*", "ship": { "open": "auto", "watch": { "checks": "agent" } } }]
}
```

```sh
ktrl session ship login-limit
ktrl session ship login-limit --open auto --conflicts catch_up
ktrl session ship login-limit --reset
```

Edits to `daemon.json` apply at once.

To change one session's settings in the app, right-click the session (or click its ⋮) and pick **Ship settings...**. Each change applies at once and marks the key **This session**. **Use defaults** drops the session's own keys.

### Open the pull request

With `open` on `ask` or `auto`, the branch picker shows **Open pull request** under Push and Catch up. It is faded, with the reason, until the branch is committed and pushed. Click it to open the dialog:

1. Check the title and description. They start from the agent's draft, if it wrote one. Click **Ask agent to draft** to have it write one; the fields fill when it is done.
2. Leave **Open as a draft** on, or turn it off.
3. Click **Open pull request**, or press <kbd>Cmd</kbd>+<kbd>Enter</kbd>.

When the pull request is open, the row shows its number. Click it to open it in the browser.

From an agent or the CLI:

```sh
ktrl pr draft login-limit --title "Limit login bursts" --body "What changed and why."
ktrl pr open login-limit
```

`ktrl pr open` takes the draft's title and body unless you give `--title` and `--body`. It refuses a branch with commits left to push and a branch that already has an open pull request.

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
| `daemon.json` `ship`, a rule's `ship`, `ktrl session ship` | [Ship settings](#ship-the-branch): opening and watching the pull request. |

## Related

- [Diff and reviews](diff-and-reviews.md)
- [Sessions](sessions.md)
- [Agents](agents.md)
- [The ktrl daemon protocol](../docs/ktrl-protocol.md#sessions)
