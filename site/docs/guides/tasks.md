---
title: Tasks
description: Plan work as epics and tasks that you and your agents share, then follow it on the Tasks page as a list or a board.
---

# Tasks

Tasks are a to-do list that you and your agents share. You use the Tasks page. Agents use `ktrl task`.

![The Tasks page as a board grouped by status: Open, In Progress, Done and Cancelled columns of task cards from the epics Launch the new login and Move billing to Stripe webhooks, one card marked Blocked and the epic card showing Epic 1/4.](../assets/shots/shot-tasks-board.webp)

## Turn it on

Open **Settings > Features** and turn on **Tasks**. To open the page, click **+** at the end of the page bar and pick **Tasks**. The `ktrl task` commands work without the feature.

## How tasks fit together

- An **epic** is a root item. Every other task has a parent: an epic or another task.
- A task's **status** is **Open**, **In Progress**, **Done** or **Cancelled**. An epic set to done or cancelled sets everything unfinished under it the same way.
- A **blocker** is a task that must finish first. A task with an unfinished blocker shows **Blocked**.
- A task can name a **repo** (`acme/api`) and carry **tags**. A task an agent creates in a session takes the session's repo.
- A task can be **assigned** to a session.
- A task lives on one machine, and its id names it: `box/t-1a2b`. Its parent, blockers and session are on the same machine.

## Add tasks

Press <kbd>N</kbd> on the Tasks page to put the cursor in the field above the list.

1. To start an epic, select no task. To add a task under an item, select the item.
2. Type a title.
3. Press <kbd>Enter</kbd>.

The title can set the repo and tags, such as `Fix login repo:acme/api tag:ui,security`. Without a typed repo, a task takes its parent's repo. With more than one machine, a select beside the field picks the machine. A child is always on its parent's machine.

From a terminal. Replace `<epic>` with the epic's id from the first command:

```sh
ktrl task create "Rate limit the login endpoint" --type epic --repo acme/api
ktrl task create "Add a token bucket" --parent-id <epic> --tag stage/doing
```

To make a tree in one call, pass JSON to `--input`. A child can carry a `ref` that other children name in `blockers`:

```json
{"title": "Ship CSV export", "type": "epic", "children": [{"ref": "writer", "title": "Write the CSV writer"}, {"title": "Add the export button", "blockers": ["writer"]}]}
```

```sh
ktrl task create --input tree.json
```

## Work on a task

Click a task to open the detail panel.

- Click the status to change it.
- Write in **Leave a comment** and press <kbd>Cmd</kbd>+<kbd>Enter</kbd> (<kbd>Ctrl</kbd>+<kbd>Enter</kbd> on Linux) to post.
- Click the session chip to show the session.
- Press <kbd>Esc</kbd> to close the panel.

The task's menu (right-click, or the **...** button) has the statuses, **Assign**, **Unassign**, **Open**, **Edit...** (title and tags), **Copy ID**, **Archive**, **Restore** and **Delete...**. Delete is refused while tasks are under the task.

Use a terminal for blockers, descriptions and moves between parents:

```sh
ktrl task update <task> --add-blocker <other>
ktrl task update <task> --desc "Use the same limits as the signup endpoint."
ktrl task update <task> --parent-id <epic>
ktrl task comment <task> "Bucket in crates/limits, tests pass"
```

`--parent-id` moves a task with everything under it. An epic stays a root. The new parent must be on the task's machine.

## Find tasks

The **Open**, **Active**, **Done** and **All** segments pick which statuses show. The search box narrows the list:

| Query | Matches |
| --- | --- |
| `repo:acme/api` | A repo. Commas for any of several. |
| `status:open,in_progress` | Those statuses. |
| `tag:ui,api` / `tag:ui+api` | Any / all of the tags. |
| `type:epic` | Epics, or `type:task`. |
| `is:blocked`, `is:assigned`, `is:unassigned` | That state. |
| `session:<id>` | Tasks of that session. |
| `machine:box,local` | Those machines. `local` is this computer. |
| `is:archived` | Archived tasks too. |
| `-` before any of these | Everything but. |

Other words match the title or the id. Click **Filter**, or press <kbd>F</kbd>, to build the query from a menu.

The list is a table: **ID**, **Title**, **Status**, **Tags**, **Parent**, **Session** and **Updated**. Click a column's header to sort by it: titles and names A to Z, **Updated** newest first. Click it again to reverse the order, and a third time to go back to the work order. Tasks stay under their parents, and each level sorts on its own. Drag the line between two headers to resize a column, and double-click it to go back to the default width. The Tasks page and a Tasks pane each keep their own widths. A narrow list drops **Tags** first, then **Parent**, **Session**, **ID** and **Status**. The tab keeps its sort across a restart.

## Use the board

Click the board button at the left of the toolbar. Click the list button to go back. Drag a card to another column to change the task:

- In a status column, the card takes that status.
- In a `tag:<namespace>` column, the card loses the tag of its old column and gets the new one. A drop on the **No** column, such as **No stage**, removes the namespace's tags.
- In an epic column, the task moves under that epic.

Repo, machine and session columns take no drop. To assign a session, use the task's menu.

A column with no cards shrinks to its header, so the columns with cards get the room. It still takes a drop: hover it to see what a drop does.

## Group the list and the board

Click **Display** to pick **Group by** and **Show empty groups**. The **+** of a section starts a task in it.

| Group by | Sections | The section's **+** |
| --- | --- | --- |
| **Status** | **In Progress**, **Open**, **Done**, **Cancelled**. Done and Cancelled start folded. | Sets the status. |
| A tag namespace, such as `stage` | One per value: `stage/doing` is **Doing**. **No stage** is last. | Adds the tag. |
| **Epic** | Newest first. **No epic** last. | Adds the task under the epic. |
| **Repo** | By name. **No repo** last. | Sets the repo. |
| **Machine** | This computer first. | Makes the task on that machine. |
| **Session** | **Unassigned** last. | Assigns the session. |

A namespace is the part of a tag before its first `/`. A task with two values of one namespace shows in both sections. A tab keeps its grouping and folds across a restart.

### Set the order of a tag namespace

By default, sections sort by name. To set an order and labels, declare the values as `value` or `value:Label`:

```sh
ktrl task group set stage backlog:"To do" doing review done
```

A declared value with no tasks shows as a faded section. Each machine keeps its own record (`--machine box` for another). `ktrl task group list` shows the records. `ktrl task group delete stage` removes one.

## Archive finished work

The daemon archives an epic or root task when all its items are done or cancelled and untouched for 7 days. To archive sooner, pick **Archive** in a finished task's menu.

Archived tasks leave the list, the board and the counts. To see them, add `is:archived` to the search. **Restore** brings a task back with the items above it. Reopening an archived task, or adding a task under it, restores it too.

```sh
ktrl task archive <task>
ktrl task restore <task>
ktrl task list --archived
```

`ktrl task prune --older-than 30d --dry-run` lists the finished items that a prune deletes for good. Run it without `--dry-run` to delete them.

## See tasks next to your work

- **Code sidebar**: show the **Tasks** section from the Sections menu (the layers button at the top of the sidebar). Click a task to open it on the Tasks page.
- **Session**: open **Tasks** from the new-tab menu, or split a pane with it. It lists the tasks of the session's repo.
- **Chat**: the Tasks view lists the tasks assigned to that chat.

## Hand out work to agents

An agent takes the next task of an epic with `ktrl task next --assign`. That claims the next open leaf task with no unfinished children or blockers, and sets it in progress:

```sh
ktrl task next <epic> --assign
ktrl task comment <task> "Token bucket in crates/limits, tests pass"
ktrl task update <task> --status done
```

To hand a task to a session yourself, pick it under **Assign** in the task's menu. Or run `ktrl task update <task> --assign-session <session>`. For the pattern, see [Use ktrlr from an agent](../agents/ktrl.md#split-work-with-tasks).

## From an agent or the CLI

For the input of each op, see the [protocol reference](../docs/ktrl-protocol.md#tasks).

| Command | What it does |
| --- | --- |
| `ktrl task create <title>` | Create a task (`--parent-id`), an epic (`--type epic`) or a tree (`--input`). |
| `ktrl task list [<epic>]` | Open items of every machine. `--status all`, `--repo`, `--tag`, `--session-id`, `--archived` change it. |
| `ktrl task show <task>` | One item with its comments. |
| `ktrl task update <task>` | Change status, title, description, assignment, tags, blockers or parent. |
| `ktrl task comment <task> "note"` | Comment. |
| `ktrl task next [<epic>] --assign` | Claim the next actionable task. |
| `ktrl task archive <task>` / `restore` | Archive, or bring back. |
| `ktrl task delete <task>` | Delete with comments. Refused while tasks are under it. |
| `ktrl task prune` | Delete old finished items. |
| `ktrl task group set` / `list` / `delete` | Order and labels of a tag namespace. |

## Settings and files

| Setting or file | What it does |
| --- | --- |
| **Settings > Features > Tasks** (`features.json` `tasks`) | Shows the Tasks page, view and sidebar section. Off by default. |
| `daemon.json` `tasks.archive_after` | Time before the daemon archives a finished tree: `90s`, `30m`, `12h`, `7d` or `never`. Default `7d`. |
| `settings.json` `views` | Saved views of the Tasks page. |
| `ktrlr.db` in the data folder | A machine's tasks (`ktrl daemon paths` shows the folder). |

## Related

- [Use ktrlr from an agent](../agents/ktrl.md#split-work-with-tasks)
- [Sessions](sessions.md)
- [Chats and workspaces](chats.md)
- [The ktrl daemon protocol](../docs/ktrl-protocol.md#tasks)
