---
title: Sessions
description: Start a coding session in a repo, with its own checkout, an agent and shells, then stop, recycle or delete it when the work is done.
---

# Sessions

A coding session is a checkout of a repo plus the terminals that work in it: an agent and one or more shells, on one machine. You start a session for each piece of work, so agents never share a working tree, and you end it when the work is pushed.

![The Code page: the Sessions section lists login-limit under acme/api with its claude agent working, ci-cache done and web-pricing working, and the login-limit agent's tab shows Claude running the tests, with the branch feat/burst-limits and +22 -7 in the bar under it.](../assets/shots/shot-sessions-code-page.webp)

## Start a session

1. On the **Code** page, click **+** in the **Sessions** section header, or press <kbd>Cmd</kbd>+<kbd>N</kbd> (<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>N</kbd> on Linux).

    The **New session** dialog opens on **Code**.

2. Optional: with more than one machine linked, pick one in **Machine**. The default is **This computer**.
3. In **Repository**, pick a repo. Type to search the list, or paste a git remote and pick its **Use** row.
4. Optional: type a **Session name**. Left empty, the session takes its name from the first line of the prompt, else from the repo.
5. Optional: in **Prompt**, describe the job. It becomes the agent's first message.
6. In **Agent**, pick one of the agents installed on that machine.
7. Click **Create session**, or press <kbd>Cmd</kbd>+<kbd>Enter</kbd> (<kbd>Ctrl</kbd>+<kbd>Enter</kbd> on Linux).

    The dialog shows **Creating...** until the daemon takes the session, then the session opens with the agent's tab and a shell tab beside it. If the create fails, the dialog keeps every field, shows why, and offers **Try again**.

The repo list holds the repos in your repo folders and the `repos` entries of `daemon.json`, plus repos you used before. The **Chats** segment at the top of the dialog starts a chat instead, which has no repo or checkout (see [Chats and workspaces](chats.md)).

From a terminal, `ktrl session create` does the same. `--remote` takes a git remote, `--prompt` the first message and `--agent` the agent's command line:

```sh
ktrl session create login-limit --remote git@github.com:acme/api.git --prompt "Rate limit POST /login" --agent codex
```

The call answers at once with the session in state `creating` and the id of the run that clones it. Add `--wait` to get the answer once the session is ready, or follow the run with `ktrl run logs <run_id> --follow`. Other flags: `--no-agent` starts only shells, `--terminal <name>` names a shell (repeat it for more), and `--tag` tags the session.

## Start on an existing branch

By default a session starts on a new branch from your setup rules, else on the repo's default branch. To work on a branch that already exists on the remote, such as a pull request's head, pass `--branch`:

```sh
ktrl session create review-dns --remote git@github.com:acme/infra.git --branch fix/dns
```

The checkout tracks `origin/fix/dns`.

## Choose a clone or a worktree

ktrlr checks out a repo in one of two ways:

| | Full clone (default) | Worktree |
| --- | --- | --- |
| What it makes | A clone of its own for the session | A git worktree off one shared clone of the repo |
| Branch | The default branch, or the one you asked for | A new branch `ktrlr/<name>-<id>`, or the one you asked for |
| Start time | A first clone of a big repo takes a while; later sessions reuse a recycled clone | Fast, since the shared clone is already there |
| Recycle | Resets the clone to the default branch and keeps it for the next session | Removes the worktree and its branch |

Pick per session with `--clone worktree` or `--clone full`. To make a repo always use worktrees, give its entry in `daemon.json` a `clone`:

```json
{ "repos": [ { "remote": "git@github.com:acme/api.git", "clone": "worktree" } ] }
```

`--path <folder>` uses a folder as it is, with no clone. ktrlr never resets or removes such a folder.

## Find your way in a session

In the **Sessions** section of the sidebar, sessions group under their repo. Each session lists its terminals under it, and an agent row shows the agent's status: working (a spinner), needs you, done (a check) or idle. Click a row to show that tab.

The bar under a session shows its branch, commits ahead of the remote and the lines changed against the default branch, such as `+22 -7`. Click the line count to open the **Diff** tab.

Right-click a session row, or click its **...** button, for its menu:

- **Edit...** renames the session and changes its tags.
- **Color** and **Notify me** change how the row looks and alerts.
- **Pin** or **Unpin** keeps it in the **Pinned** section.
- **Switch agent...** moves it to another agent with its conversation (see [Agents](agents.md#switch-a-sessions-agent)).
- The session actions of your `actions.yml`, if any.
- **Stop** or **Start**, **Recycle** and **Delete**.

## Stop and start a session

**Stop** ends the session's terminals and keeps its checkout and name. The row stays in the sidebar. **Start** runs its agent and shells again in the same checkout. The agent starts with no prompt, and one that was in the Conversation View comes back there on the same conversation.

A session whose tabs you close one by one stops on its own when the last one ends. It shows **Stopped: no terminals are running.** with **Start agent**, **New terminal**, **Tasks** and **Recycle**.

```sh
ktrl session stop login-limit
ktrl session start login-limit
```

## Recycle or delete a session

When the work is pushed, end the session:

- **Recycle** ends the terminals and keeps a full clone for the next session of that repo: it resets the clone to the default branch. A worktree session loses its worktree and its branch. The session leaves the list and frees its name.
- **Delete** ends the terminals, removes the checkout ktrlr made, and forgets the session.

Both open a dialog that checks for work you would lose. It shows **Checking for unsaved work...**, then either **No uncommitted or unpushed work.**, or the **Changed files** and **Unpushed commits** it found, with **Recycle anyway** or **Delete anyway** to go on. Push or save the work first, or confirm to drop it.

!!! warning
    Recycling a full clone runs `git reset --hard` and `git clean -fd` on it, and removing a worktree removes its branch. Uncommitted files and commits no remote has are gone after you confirm.

From a terminal, the same check runs before a recycle or delete, and the call refuses with the risk unless you pass `--force`:

```sh
ktrl session risk login-limit
ktrl session recycle login-limit
ktrl session delete login-limit --force
```

A recycle keeps at most `max_idle_clones` recycled clones of each repo (default 5) and deletes the oldest above it. `ktrl session prune --older-than 7d` deletes old recycled sessions in bulk; add `--dry-run` to see what it would delete first.

## Rename and tag a session

Pick **Edit...** in the row menu. Change **Name** or **Tags**, then click **Save**.

From a terminal, `ktrl session update` takes the session's id (from `ktrl session list`), not its name:

```sh
ktrl session update <id> --name login-burst --add-tag security --remove-tag draft
```

## Work on another machine

A session runs on one machine, and its id names it: `box/s-1a2b3c4d` lives on the machine `box`. With more than one machine linked, the **New session** dialog shows **Machine**, and its repo list shows only that machine's repos. The sidebar lists every machine's sessions, and **All machines** at the bottom of the sidebar narrows it to one.

From a terminal, pass `--machine`:

```sh
ktrl session create cache-go --machine box --remote git@github.com:acme/infra.git
```

Every other `ktrl session` command takes the machine in the id, such as `ktrl session stop box/s-1a2b3c4d`, and the daemon on that machine does the work.

## From an agent or the CLI

Agents in a session use the same commands, also as MCP tools:

| Command | What it does |
| --- | --- |
| `ktrl session create <name>` | Start a session, or many with `--input <file>`. |
| `ktrl session list` | Every session with its terminals, agent status, git state and pull request. |
| `ktrl session show <session>` | One session. |
| `ktrl session read <session>` | What its agent (or `--terminal <name>`) shows now. |
| `ktrl session send <session> "text"` | Type into its agent. `--if idle` types only when the agent is idle. |
| `ktrl session wait <session> --until done,blocked` | Wait until its agent reaches a status. |
| `ktrl session open <session> shell` | Start one more terminal in it. |
| `ktrl session stop <session>` / `start` | Stop it, or start it again. |
| `ktrl session risk <session>` | List the work a recycle or delete would lose. |
| `ktrl session recycle <session>` / `delete` | End it. `--force` drops work at risk. |
| `ktrl session update <id>` | Rename it, change its tags or props. |
| `ktrl session end` | End the calling agent's own session, from inside it. |

The full input of each op is in the [protocol reference](../docs/ktrl-protocol.md#sessions).

## Settings and files

| Setting or file | What it does |
| --- | --- |
| **Settings > Features > Coding sessions** (`features.json` `sessions`) | Shows the Code page, the Sessions section and the Diff view. On by default. |
| `daemon.json` `repos[].clone` | `full` or `worktree`: how sessions of that repo check it out. |
| `daemon.json` `workspaces` | The folders where ktrlr finds your repos. |
| `daemon.json` `max_idle_clones` | How many recycled clones of one repo a machine keeps. Default 5. |
| `daemon.json` `agents` | The agent profiles a session can run (see [Agents](agents.md)). |

## Related

- [Agents](agents.md)
- [Conversation View](conversation-view.md)
- [Your first session](../start/first-session.md)
- [The ktrl daemon protocol](../docs/ktrl-protocol.md#sessions)
