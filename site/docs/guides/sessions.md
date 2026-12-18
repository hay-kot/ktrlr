---
title: Sessions
description: Start a coding session with its own checkout, an agent and shells, then stop, recycle or delete it.
---

# Sessions

A coding session is a checkout of a repo plus its terminals (an agent and shells) on one machine.

![The Code page: the Sessions section lists login-limit under acme/api with its claude agent working, ci-cache done and web-pricing working, and the login-limit agent's tab shows Claude running the tests, with the branch feat/burst-limits and +22 -7 in the bar under it.](../assets/shots/shot-sessions-code-page.webp)

## Start a session

1. On the **Code** page, click **+** in the **Sessions** header, or press <kbd>Cmd</kbd>+<kbd>N</kbd> (<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>N</kbd> on Linux).
2. Optional: with more than one machine linked, pick one in **Machine**. The default is **This computer**.
3. In **Repository**, pick a repo. Type to search, or paste a git remote and pick its **Use** row.
4. Optional: type a **Session name**. If empty, the name comes from the prompt, else from the repo.
5. Optional: in **Prompt**, describe the job. It becomes the agent's first message.
6. In **Agent**, pick an agent installed on that machine.
7. Click **Create session**, or press <kbd>Cmd</kbd>+<kbd>Enter</kbd> (<kbd>Ctrl</kbd>+<kbd>Enter</kbd> on Linux).

If the create fails, the dialog keeps every field, shows why, and offers **Try again**. The **Chats** segment starts a chat instead (see [Chats and workspaces](chats.md)).

From a terminal:

```sh
ktrl session create login-limit --remote git@github.com:acme/api.git --prompt "Rate limit POST /login" --agent codex
```

The call answers at once with the session in state `creating` and the id of the run that clones it. Add `--wait` to wait until the session is ready. Or run `ktrl run logs <run_id> --follow`.

| Flag | What it does |
| --- | --- |
| `--no-agent` | Start only shells. |
| `--terminal <name>` | Name a shell. Repeat it for more. |
| `--tag` | Tag the session. |
| `--branch <name>` | Use a branch that exists on the remote, such as `fix/dns`. The default is a new branch. |
| `--clone worktree\|full` | Choose a clone or a worktree. |
| `--path <folder>` | Use a folder as it is, with no clone. ktrlr never resets or removes it. |

## Choose a clone or a worktree

| | Full clone (default) | Worktree |
| --- | --- | --- |
| Makes | A clone of its own | A git worktree off one shared clone |
| Branch | The default branch, or the one you ask for | A new branch `ktrlr/<name>-<id>`, or the one you ask for |
| Start time | A first clone of a big repo is slow | Fast |
| Recycle | Resets the clone and keeps it | Removes the worktree and its branch |

To make a repo always use worktrees, set `clone` in its `daemon.json` entry:

```json
{ "repos": [ { "remote": "git@github.com:acme/api.git", "clone": "worktree" } ] }
```

Or right-click the repo's group in the **Sessions** section and pick **Checkout settings...**.

## Copy large repos on write

On a Mac, a big repo can start in seconds instead of minutes. Turn on copy-on-write for full clones, worktrees or both. ktrlr then keeps a cache of the repo, fetches it before each new session, and copies it with APFS `clonefile`. The copy shares the cache's disk blocks until a file changes.

Both are off by default. Turn them on in **Checkout settings...** of the repo's group, or in its `daemon.json` entry:

```json
{ "repos": [ { "remote": "git@github.com:acme/api.git", "copy_on_write": { "full": true, "worktree": true } } ] }
```

Or from a terminal: `ktrl repo checkout set acme/api --copy-on-write-full true`.

On kubernetes (32,119 files), with the cache in place:

| | Plain | Copy on write |
| --- | --- | --- |
| Full clone | 52.1 s | 3.0 s |
| Worktree | 4.3 s | 3.0 s |

Both times include the fetch. The first copy of a repo makes its cache first, which takes as long as a full clone.

Some things to know:

- It needs macOS and an APFS disk. Anywhere else the session gets a plain checkout, and its create run says why.
- A recycled full-clone copy is deleted, not kept, because a new copy is quick.
- `du` and Finder count each copy at full size. The real space used grows only as files change.
- The caches live in `.cow` in ktrlr's repos folder. You can delete them at any time; the next session makes them again.

## Work in a session

In the **Sessions** section, sessions group under their repo, with their terminals below. An agent row shows its status: working, needs you, done or idle. The bar under a session shows the branch, the commits ahead and the lines changed, such as `+22 -7`. Click the line count to open the **Diff** tab.

Right-click a session row, or click **...**, for its menu:

- **Edit...**: rename the session and change its tags.
- **Color**, **Notify me**, **Pin** and **Unpin**.
- **Switch agent...** (see [Agents](agents.md#switch-a-sessions-agent)).
- **Stop** or **Start**, **Recycle** and **Delete**.

From a terminal, `ktrl session update` takes the session's id (from `ktrl session list`), not its name:

```sh
ktrl session update <id> --name login-burst --add-tag security --remove-tag draft
```

## Stop and start a session

**Stop** ends the session's terminals and keeps its checkout and name. **Start** runs its agent and shells again in the same checkout, with no prompt. The agent continues the conversation it had, in its terminal or in the Conversation View. **Start agent** after the agent exits continues it too. A second agent beside a running one starts a new conversation, and Start brings it back too, on its own conversation. A second agent you closed or that exited before the stop stays closed.

The **x** on an agent's row under the session in the sidebar ends that agent only: its tab or conversation closes, and the session's other agents and shells keep running. A chat stops when its last agent ends. If the agent is working or waiting on you, the row asks **Stop the agent?** first: **Stop** (or Enter) ends it, **Keep** (or Esc) leaves it running. Opening the same program again brings the agent back on its own conversation. Click a session row that shows no tab to open the agent that changed last. A stopped session dims and moves to the bottom of its group. Click it to read its conversation; that does not start it. Send a message or click **Start** to continue.

Hover an agent's tab to see which conversation it has: its first message and when it was last used.

After `/clear` or `/resume` in a Claude terminal, or `/new`, `/resume` or `/fork` in a pi terminal, the next Start continues the conversation the terminal moved to, not the one it left. Ktrlr adds a small plugin to the Claude terminals it starts and a small extension to the pi ones, and they report each conversation the agent starts on. Your Claude and pi settings stay as they are.

Claude and pi continue from their first start: ktrlr gives each session's agent a conversation id. Codex and agents such as OpenCode pick their own id, so ktrlr can continue them once they have reported it.

## Resume a past conversation

Click **+** on a session's tab bar or its row. Each agent in the menu has a clock icon: click it, or press → on the agent's row, to list that agent's past conversations in this repo. The list shows Claude, Codex and pi conversations, and those of agents that speak ACP and can list and load their sessions (Gemini, Copilot and OpenCode, when the installed version can), from every checkout of the repo on the session's machine, newest first, also ones from sessions you already recycled. Each row shows the title or first message, the branch, how many messages you sent and when it was last used. ACP agents give a title and a time only, so their rows have no branch or message count. The first time you open one, ktrlr starts the agent for a moment to ask it, so the clock can take a few seconds to turn on. Type to search. Click a row, or press Enter, to open it in a new tab, in the view the agent opens in, and keep going.

You can pick a conversation from another checkout too. For Claude and pi, ktrlr copies it to this session's folder, and the agent continues the copy here. The other checkout keeps its own, so the two go on separately. After that, the list shows this session's copy.

A conversation that an agent of the session runs now says "Open in" and the name of the agent that runs it. Picking it switches to the tab that already runs it, in a terminal or a Conversation View, instead of starting it twice. While the list loads, the picker shows a spinner and placeholder rows, and if it can't read the conversations it says so with a Try again button. An agent that can't list its past conversations shows its clock faded with the reason.

```sh
ktrl conversation history login-limit --agent codex
ktrl session open login-limit agent --agent codex --resume <id>
```

To start a new session on a past conversation, list the conversations of a repo, a folder or a workspace, then pass the id to `session create`:

```sh
ktrl conversation past --remote git@example.com:acme/api.git
ktrl session create login-again --remote git@example.com:acme/api.git --resume <id>
```

ktrlr refuses an id the agent does not have, and a Codex or ACP conversation that another session runs now.

A session whose last tab you close stops, and shows **Start agent**, **New terminal**, **Tasks** and **Recycle**.

```sh
ktrl session stop login-limit
ktrl session start login-limit
```

## Get agents back after a crash or restart

When herdr-core loses its terminals, ktrlr starts each agent again in its tab. This happens when herdr-core stops or crashes, and when the computer restarts. The agent continues the conversation its tab had, also after `/clear` or `/resume`.

| Before the loss | After it |
| --- | --- |
| An agent that ran, in a session or a chat | The same agent, on the same conversation |
| An agent that you exited | A shell |
| A stopped session | Nothing: the session stays stopped |

After a computer restart, open Ktrlr. Terminal agents come back when Ktrlr starts herdr-core. Conversation View agents come back when Ktrlr starts the ktrl daemon. On Windows, agent terminals come back as shells.

## Recycle or delete a session

- **Recycle** ends the terminals and keeps a full clone for the next session of that repo. A worktree session loses its worktree and branch. The session frees its name.
- **Delete** ends the terminals, removes the checkout ktrlr made, and forgets the session.

Both check for work you would lose. The dialog lists the **Changed files** and **Unpushed commits** it finds. Unpushed commits include the ones on other local branches, marked with their branch, and stash entries, since removing a checkout loses those too. Click **Recycle anyway** or **Delete anyway** to go on.

!!! warning
    Recycling a full clone runs `git reset --hard` and `git clean -fd`. Removing a worktree removes its branch. After you confirm, uncommitted files and commits that no remote has are gone.

From a terminal, the call refuses with the risk unless you pass `--force`:

```sh
ktrl session risk login-limit
ktrl session recycle login-limit
ktrl session delete login-limit --force
```

A recycle keeps at most `max_idle_clones` recycled clones of each repo (default 5) and deletes the oldest above it. `ktrl session prune --older-than 7d` deletes old recycled sessions. Add `--dry-run` to preview.

## Work on another machine

A session id names its machine: `box/s-1a2b3c4d` lives on `box`. The sidebar lists every machine's sessions. The machine picker at the far right of the page bar narrows it to one. From a terminal, pass `--machine`:

```sh
ktrl session create cache-go --machine box --remote git@github.com:acme/infra.git
```

Other `ktrl session` commands take the machine in the id, such as `ktrl session stop box/s-1a2b3c4d`.

## From an agent or the CLI

Agents in a session use the same commands, also as MCP tools:

| Command | What it does |
| --- | --- |
| `ktrl session create <name>` | Start a session, or many with `--input <file>`. |
| `ktrl session list` | List sessions with terminals, agent status, git state and pull request. |
| `ktrl session show <session>` | Show one session. |
| `ktrl session read <session>` | Read what its agent (or `--terminal <name>`) shows. |
| `ktrl session send <session> "text"` | Type into its agent. `--if idle` waits for idle. |
| `ktrl session wait <session> --until done,blocked` | Wait for an agent status. |
| `ktrl session open <session> shell` | Start one more terminal. |
| `ktrl conversation history <session>` | List an agent's past conversations in the repo. `--agent codex` picks the agent. |
| `ktrl session stop <session>` / `start` | Stop or start it. |
| `ktrl session risk <session>` | List work a recycle or delete would lose. |
| `ktrl session recycle <session>` / `delete` | End it. `--force` drops work at risk. |
| `ktrl session update <id>` | Rename it, change its tags or props. |
| `ktrl session end` | End the calling agent's own session. |

See the [protocol reference](../docs/ktrl-protocol.md#sessions).

## Settings and files

| Setting or file | What it does |
| --- | --- |
| **Settings > Features > Coding sessions** (`features.json` `sessions`) | Shows the Code page, the Sessions section and the Diff view. On by default. |
| `daemon.json` `repos[].clone` | `full` or `worktree`. |
| `daemon.json` `repos[].copy_on_write` | `{ "full": true, "worktree": true }`: copy new checkouts on write. Off by default. A rule's `copy_on_write` applies when the entry sets none. |
| `daemon.json` `workspaces` | The folders where ktrlr finds your repos. |
| `daemon.json` `max_idle_clones` | Recycled clones kept per repo. Default 5. |
| `daemon.json` `agents` | The agent profiles a session can run (see [Agents](agents.md)). |

## Related

- [Agents](agents.md)
- [Conversation View](conversation-view.md)
- [Your first session](../start/first-session.md)
