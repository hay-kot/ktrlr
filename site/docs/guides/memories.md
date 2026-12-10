---
title: Memories
description: Save what agents and people learn about a repo, a workspace or yourself, and recall it at the start of later work.
---

# Memories

A memory is a short note that agents recall in later sessions: a convention, a hazard, a fact or a decision.

![The Memories page for acme/api: five memories in a list, and the approved one open with its scope, buttons, feedback, uses and history.](../assets/shots/shot-memories-page.webp)

## Scopes

A memory has one scope:

| Scope | Applies to | Example |
| --- | --- | --- |
| `repo/<owner>/<name>` | One repo, or some of its files (`--path` globs) | `repo/acme/api` |
| `workspace/<key>` | The chats of one agent workspace | `workspace/release-notes` |
| `project/<name>` | Every repo with the tag `project/<name>` | `project/billing` |
| `user/<name>` | You, in all repos | `user/demo` |
| `global` | All work on that machine | `global` |

A memory lives on one machine, and its id names the machine (`box/mem-1a2b3c4d`). Lists and searches show all connected machines.

## Turn it on

Open **Settings > Features** and turn on **Drive**. The `ktrl memory` commands work without Drive.

## See a project's memories

1. Open the **Drive** page.
2. In the picker at the top left, pick a project.

    **Shared** holds global memories. **Personal** holds your memories from all scopes and machines.

3. At the top of the tree, click **Memories**.

Retired memories stay in the list, faded. Select a memory to read it.

To filter the list, type in **Filter**:

| Filter | Matches |
| --- | --- |
| `scope:`, `kind:`, `status:`, `tag:`, `machine:` | That field |
| `author:agent`, `author:person` | Who wrote it |
| `is:approved`, `is:private`, `is:stale` | That state |
| `is:unused` | Active memories that no call returned in 60 days |
| `-<filter>` | Everything but the match |
| Other words | The title |

## Add a memory

1. On the Memories page, click **New memory**.
2. Type a one-line title that an agent can act on.
3. Type a short body in Markdown.
4. Optional: pick a different project to change the scope.
5. Save.

From a terminal:

```sh
ktrl memory add "Run cargo through just, never bare" --scope repo/acme/api --kind convention --path "crates/**" --body "The just recipes cap build jobs."
```

In a session, the scope is the session's repo. In a chat, the scope is its workspace.

- `--kind` is `lesson` (default), `hazard`, `convention`, `fact`, `pr` or your own word.
- `--visibility private` hides a memory from the lists of other people. It is a filter, not a lock: anyone can read it by its id. On the Memories page, only your `user` scope can be private.
- ktrlr refuses a memory that looks like a key, a token or a password.

## Review a memory

Select a memory. Its tags, paths and cites sit in one box under the line of facts. These buttons show as icons beside its title. Hover one to see its name, or press <kbd>Tab</kbd> to reach it:

| Button (icon) | What it does |
| --- | --- |
| **Edit** (pencil) | Change it in place. <kbd>Cmd</kbd>+<kbd>Enter</kbd> saves, <kbd>Esc</kbd> cancels. |
| **Approve** (check) | Mark it as checked. Recall puts approved memories first. **Remove approval** undoes it. |
| **Move or copy** (copy) | Move it to another scope, or copy it to another machine. |
| **Retire** (archive) | Keep it, but out of recalls. **Restore** brings it back. |
| **Delete** (trash, in red) | Remove it, with its feedback and history. |

Under the body:

- **Feedback**: pick **Accurate** (+1) or **Wrong** (-2). A one-line note opens for a reason agents can read. <kbd>Enter</kbd> sends the verdict, <kbd>Esc</kbd> drops it.
- **Uses**: the recalls, searches and shows that returned it, with links to the sessions. Your reads on this page do not count.
- **History**: every change. **Restore before this** undoes a change and all later changes.

A memory with code cites (`--cite PATH:QUOTE`) shows **Stale** when a quote is no longer in its file. Edit its cites or retire it.

## Have agents recall memories

```sh
ktrl memory recall
ktrl memory recall --repo acme/api --path crates/api/src/limits.rs
```

In a session, `ktrl memory recall` needs no arguments. It reads the repo, its `project/` tags and global memories. It puts memories about the changed files first.

ktrlr does not make an agent recall. Add a line to the repo's `AGENTS.md` or `CLAUDE.md`:

```text
Run `ktrl memory recall` at the start of non-trivial work.
Save a memory only when a future session would go wrong without it.
```

When a memory helped, the agent records it with the `use` id from the recall:

```sh
ktrl memory feedback <memory> used --use <use>
```

## From an agent or the CLI

Agents with the ktrl MCP tools get the same ops.

| Command | What it does |
| --- | --- |
| `ktrl memory add <title>` | Add a memory. |
| `ktrl memory recall` | The memories for the current work. |
| `ktrl memory list [--scope repo/acme/api] [--mine]` | List memories from all machines. |
| `ktrl memory search <words>` | Search titles and bodies. |
| `ktrl memory show <id>` | Read one. `--quiet` records no use. |
| `ktrl memory edit <id>` | Change it. `--revert-to <rev>` undoes a change. |
| `ktrl memory approve <id> [--remove]` | Approve, or remove the approval. |
| `ktrl memory feedback <id> accurate\|wrong\|outdated\|used` | Record a verdict. |
| `ktrl memory retire <id> --reason <why>` | Retire. `ktrl memory restore <id>` undoes it. |
| `ktrl memory copy <id> --to <machine>` | Copy to another machine. |
| `ktrl memory uses <id>` | The calls that returned it. |
| `ktrl memory graph --from <id>` | Its links to memories, tasks and pull requests. |
| `ktrl memory delete <id>` | Delete it. |

Each op's input is in the [protocol reference](../docs/ktrl-protocol.md#memory).

## Settings and files

| Setting or file | What it does |
| --- | --- |
| **Settings > Features > Drive** (`features.json`) | Shows Drive and the Memories page. |
| `ktrl user set <name>` | The name on your memories on a machine. The default is your login name. |
| `memories.db` in the data folder | The machine's memories. `ktrl daemon paths` shows the folder. |

## Related

- [Commands](../docs/commands.md): `drive.open` with `memories: true` opens the page from a key or a script.
- [The ktrl daemon protocol](../docs/ktrl-protocol.md#memory)
- [App and mod guide](../docs/guide.md)
