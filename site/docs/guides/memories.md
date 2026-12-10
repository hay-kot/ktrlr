---
title: Memories
description: Save what agents and people learn about a repo, a workspace or yourself, and recall it at the start of later work.
---

# Memories

A memory is a short note that outlives a session: a convention, a hazard, a fact or a decision with its reason. Agents and people add them, agents recall the ones that apply before they start work, and you review them on the Memories page in Drive.

![The Memories page for acme/api: five memories in a list, and the approved one open with its scope, buttons, feedback, uses and history.](../assets/shots/shot-memories-page.webp)

## How memories are scoped

Each memory has one scope, which says where it applies:

| Scope | Applies to | Example |
| --- | --- | --- |
| `repo/<owner>/<name>` | One repository, optionally some of its files (`--path` globs) | `repo/acme/api` |
| `workspace/<key>` | The chats of one agent workspace | `workspace/release-notes` |
| `project/<name>` | Every repo tagged `project/<name>` | `project/billing` |
| `user/<name>` | You, in no repo ("remember this about me") | `user/demo` |
| `global` | Everything on that machine | `global` |

A memory lives on one machine, and its id names it (`box/mem-1a2b3c4d`). Lists and searches merge every connected machine.

## Turn it on

The Memories page is part of Drive, which is off by default. Open **Settings > Features** and turn on **Drive**. The `ktrl memory` commands work without it.

## See a project's memories

1. Open the **Drive** page.
2. Pick a project in the picker at the top left: a repo, a workspace, **Shared** (global memories) or **Personal** (your own memories from every scope and machine).
3. Click **Memories** at the top of the project's tree.

The list shows each memory's title, scope, author, score and age. Retired memories stay in the list, faded. Select one to read it on the right.

To narrow the list, type in **Filter**. It takes `scope:`, `kind:`, `status:`, `author:agent` or `author:person`, `tag:`, `machine:` and `is:approved`, `is:private`, `is:stale` or `is:unused`. Put `-` in front to exclude, and any other words match the title. `is:unused` finds active memories that nothing returned in 60 days, each with a **Retire** button.

## Add a memory

1. On the Memories page, click **New memory**.
2. Write a title an agent can act on, in one line, and a short body in Markdown.
3. Optional: pick another project to change the scope. Only your own `user` scope can be **Private**.
4. Save. The page selects the new memory.

From a terminal, use `ktrl memory add`. In a session the scope defaults to the session's repo, and in a chat to its workspace:

```sh
ktrl memory add "Run cargo through just, never bare" --scope repo/acme/api --kind convention --path "crates/**" --body "The just recipes cap build jobs. A bare cargo build can lock up the shared build box."
```

`--kind` takes `lesson` (the default), `hazard`, `convention`, `fact`, `pr` or a word of your own. `--visibility private` keeps a memory out of other people's lists; it is a filter, not a lock, and anyone can read a memory by its id. ktrlr refuses a memory that looks like it holds a key, a token or a password.

## Review a memory

Select a memory to get these buttons under its title:

- **Edit** changes the title, kind, tags, paths and body in place. <kbd>Cmd</kbd>+<kbd>Enter</kbd> saves, <kbd>Esc</kbd> cancels.
- **Approve** marks it as checked. Recall ranks approved memories first. **Remove approval** takes it back. The memory records who approved it, a person or an agent.
- **Move or copy** moves it to another scope on its machine, or copies it to another machine with a link back to the original.
- **Retire** asks why and keeps the memory, faded, out of recalls. **Restore** brings it back.
- **Delete** removes it for good, with its feedback and history.

Under the body:

- **Feedback** shows the score. Click **Accurate** (+1) or **Wrong** (-2), with an optional note for the agents that recall it.
- **Uses** says how often a recall, search or show returned it, and lists the newest calls with a link to each session. Reading a memory on this page does not count as a use.
- **History** lists every change. **Restore before this** undoes a change and every later one.

A memory that cites lines of code (`--cite PATH:QUOTE`) shows **Stale** when a quote is gone from its file. Check it, then edit its cites or retire it.

## Have agents recall memories

An agent recalls memories with `ktrl memory recall`. From a session's terminal it needs no arguments: it reads the session's repo, the `project/` tags the repo carries and global memories, narrowest first, and ranks them against the files the branch changed.

```sh
ktrl memory recall
ktrl memory recall --repo acme/api --path crates/api/src/limits.rs
```

ktrlr does not make an agent recall on its own. Add a line to the repo's `AGENTS.md` or `CLAUDE.md`, such as "Run `ktrl memory recall` at the start of non-trivial work, and save a memory only when a future session would go wrong without it."

When a recalled memory helped, the agent can say so. Each recall row has a `use` id:

```sh
ktrl memory feedback <memory> used --use <use>
```

## From an agent or the CLI

Every action on this page has a `ktrl memory` command, and agents with the ktrl MCP tools get the same ops:

| Command | What it does |
| --- | --- |
| `ktrl memory add <title>` | Add a memory. |
| `ktrl memory recall` | The memories that matter for the current work. |
| `ktrl memory list [--scope repo/acme/api] [--mine]` | List memories, every machine merged. |
| `ktrl memory search <words>` | Search titles and bodies. |
| `ktrl memory show <id>` | Read one. `--quiet` records no use. |
| `ktrl memory edit <id>` | Change it. `--revert-to <rev>` undoes a change. |
| `ktrl memory approve <id> [--remove]` | Approve, or take an approval back. |
| `ktrl memory feedback <id> accurate\|wrong\|outdated\|used` | Record a verdict. |
| `ktrl memory retire <id> --reason <why>` | Retire. `ktrl memory restore <id>` undoes it. |
| `ktrl memory copy <id> --to <machine>` | Copy to another machine. |
| `ktrl memory uses <id>` | The recalls, searches and shows that returned it. |
| `ktrl memory graph --from <id>` | Walk its links to other memories, tasks and pull requests. |
| `ktrl memory delete <id>` | Delete for good. |

The full input of each op is in the [protocol reference](../docs/ktrl-protocol.md#memory).

## Settings and files

| Setting or file | What it does |
| --- | --- |
| **Settings > Features > Drive** (`features.json`) | Shows Drive and the Memories page. |
| `ktrl user set <name>` | The name your memories carry on a machine. The welcome asks for it; the default is your login name. |
| `memories.db` in the data folder | Where a machine keeps its memories (`ktrl daemon paths` shows the folder). |

## Related

- [Commands](../docs/commands.md): `drive.open` with `memories: true` opens the page from a key or a script.
- [The ktrl daemon protocol](../docs/ktrl-protocol.md#memory)
- [App and mod guide](../docs/guide.md)
