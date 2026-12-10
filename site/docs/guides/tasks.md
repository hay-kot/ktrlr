---
title: Tasks
description: Plan work as epics and tasks that you and your agents share, then follow it on the Tasks page as a list or a board.
---

# Tasks

Tasks are a to-do list you and your agents share: an epic holds the tasks of one piece of work, a task can hold tasks of its own, and each one has a status, tags, blockers, comments and maybe a session working on it. You plan and follow them on the Tasks page, and agents read and update the same tasks with `ktrl task`.

![The Tasks page as a board grouped by status: Open, In Progress, Done and Cancelled columns of task cards from the epics Launch the new login and Move billing to Stripe webhooks, one card marked Blocked and the epic card showing Epic 1/4.](../assets/shots/shot-tasks-board.webp)

## Turn it on

Tasks are off by default. Open **Settings > Features** and turn on **Tasks**. That adds the Tasks page, the Tasks view in sessions and the **Tasks** sidebar section. The `ktrl task` commands work without it.

To open the page, click **+** at the end of the page bar and pick **Tasks**.

## How tasks fit together

- An **epic** is a root item. Every other task has a parent: an epic or another task. A parent with tasks under it shows their progress, such as `2/5`.
- A task's **status** is **Open**, **In Progress**, **Done** or **Cancelled**. Setting an epic to done or cancelled does the same to everything unfinished under it.
- A **blocker** is another task that must finish first. A task with an unfinished blocker shows **Blocked**.
- A task can name a **repo** (`acme/api`) and carry **tags**. A task an agent creates in a session takes the session's repo.
- A task can be **assigned** to a session. Its row then shows the session's name and what its agent is doing, live.
- A task lives on one machine, and its id names it: `box/t-1a2b` lives on `box`. Its parent, blockers and session are on the same machine.

## Add tasks

On the Tasks page, the field above the list adds an item. Press <kbd>N</kbd> to put the cursor in it.

1. To start an epic, make sure no task is selected. The field reads **New epic**.
2. Type a title and press <kbd>Enter</kbd>.
3. To add a task under an item, select the item first. The field reads **New task under &lt;title&gt;**.
4. Type a title and press <kbd>Enter</kbd>.

The title can set the repo and tags anywhere in the text, such as `Fix login repo:acme/api tag:ui,security`. Without a typed repo, a new task takes its parent's repo, else the one repo the search narrows to. With more than one machine, a select beside the field picks the machine; a child is always on its parent's machine.

From a terminal:

```sh
ktrl task create "Rate limit the login endpoint" --type epic --repo acme/api
ktrl task create "Add a token bucket" --parent-id <epic> --tag stage/doing
```

Replace `<epic>` with the epic's id from the first command. To make a whole tree in one call, with blockers between the new tasks, pass JSON to `--input`. Each child can carry a `ref` that other children name in `blockers`:

```json
{"title": "Ship CSV export", "type": "epic", "repo": "acme/web", "children": [{"ref": "writer", "title": "Write the CSV writer"}, {"title": "Add the export button", "blockers": ["writer"]}]}
```

```sh
ktrl task create --input tree.json
```

## Work on a task

Click a task to open it in the detail panel on the right. It shows the repo and parent, the status, **Blocked** when it waits on another task, the **Description**, the **Sub-tasks** and the **Activity**.

- Click the status to change it.
- Write in **Leave a comment** and press <kbd>Cmd</kbd>+<kbd>Enter</kbd> (<kbd>Ctrl</kbd>+<kbd>Enter</kbd> on Linux) to post a progress note, a decision or a handoff.
- Click the session chip to show the session that works on it.

Right-click a task, or use its **...** button, for its menu: the statuses, **Assign** to a session on the task's machine, **Unassign**, **Open**, **Edit...** (title and tags), **Copy ID**, **Archive** or **Restore**, and **Delete...**. Delete asks first and is refused while tasks are under it.

<kbd>Esc</kbd> or the panel's close button closes the detail. The panel resizes from its left edge.

Blockers, descriptions and moves between parents come from a terminal:

```sh
ktrl task update <task> --add-blocker <other>
ktrl task update <task> --desc "Use the same limits as the signup endpoint."
ktrl task update <task> --parent-id <epic>
ktrl task comment <task> "Bucket in crates/limits, tests pass"
```

`--parent-id` moves a task and everything under it, with its ids and comments. An epic stays a root, and the new parent must be on the task's machine.

## Find tasks

The **Open**, **Active**, **Done** and **All** segments at the right of the toolbar pick which statuses show, with a count each. The search box narrows further. It takes:

| Query | Matches |
| --- | --- |
| `repo:acme/api` | Tasks of a repo. `repo:acme/api,acme/web` for any of several. |
| `status:open,in_progress` | Tasks in those statuses. |
| `tag:ui,api` / `tag:ui+api` | Tasks with any / all of the tags. |
| `type:epic` | Epics only, or `type:task`. |
| `is:blocked`, `is:assigned`, `is:unassigned` | Tasks in that state. |
| `session:<id>` | Tasks assigned to that session. |
| `machine:box,local` | Tasks on those machines. `local` is this computer. |
| `is:archived` | Archived tasks too, which the list leaves out otherwise. |
| `-` before any of these | Everything but. |

Other words match the title or the id. Click **Filter**, or press <kbd>F</kbd>, to build the same query from a menu.

## Use the board

Click the board button at the left of the toolbar to switch from the list to the board, and the list button to switch back. With no group, the board has a column per status, and the segments rest faded since the columns already split by status.

Drag a card to another column to change the task:

- In a status column, the card takes that status.
- In a `tag:<namespace>` column, the card loses the tag of the column it left and gets the new one. A drop on the namespace's **No** column, such as **No stage**, removes its tags of that namespace.
- In an epic column, the task moves under that epic.

Repo, machine and session columns take no drop; the column says why on hover. Assign a session from the task's menu instead.

## Group the list and the board

Click **Display** beside the search box to pick **Group by** and **Show empty groups**. The list shows a band per group with its count, a fold and a **+** that starts a task in it; the board shows a column per group.

| Group by | One section per | The section's **+** |
| --- | --- | --- |
| **Status** | **In Progress**, **Open**, **Done**, **Cancelled**. Done and Cancelled start folded. | Sets the status. |
| A tag namespace, such as `stage` | Value of the namespace: `stage/doing` is in **Doing**. Tasks with none are in **No stage**, last. | Adds the tag. |
| **Epic** | Epic, newest first. **No epic** last. | Adds the task under the epic. |
| **Repo** | Repo by name. **No repo** last. | Sets the repo. |
| **Machine** | Machine, this computer first. | Makes the task on that machine. |
| **Session** | Assigned session. **Unassigned** last. | Assigns the task to the session. |

A tag namespace is the part of a tag before its first `/`. **Group by** lists every namespace your tasks use, with how many values it has. A task with two values of one namespace shows in both sections. **Show empty groups** adds the status sections that have no tasks.

In the list, <kbd>Up</kbd> and <kbd>Down</kbd> walk bands and rows, <kbd>Left</kbd> folds a band and <kbd>Right</kbd> opens it. A tab keeps its grouping and folds, also across a restart.

### Set the order of a tag namespace

By default the sections of a namespace sort by name. To give them an order and labels, declare the namespace's values. Each value is `value` or `value:Label`:

```sh
ktrl task group set stage backlog:"To do" doing review done
```

The list and the board then show **To do**, **Doing**, **Review** and **Done** in that order, and keep a declared value with no tasks as a faded section. Values only tasks carry come after, by name. Each machine keeps its own record; `--machine box` sets another machine's. `ktrl task group list` shows the records and `ktrl task group delete stage` removes one.

## Archive finished work

Finished work is archived, never deleted on its own. An epic or root task whose items are all done or cancelled, and untouched for 7 days, is archived by its machine's daemon. To archive one sooner, pick **Archive** in a finished task's menu. It archives everything under it.

Archived tasks leave the list, the board and the counts. To see them, add `is:archived` to the search, or pick **Archived** in **Filter**. **Restore** in an archived task's menu brings it back with the items above it. Reopening an archived task, or adding a task under it, restores it too.

```sh
ktrl task archive <task>
ktrl task restore <task>
ktrl task list --archived
```

`ktrl task prune --older-than 30d --dry-run` lists finished items that a prune would delete for good; run it again without `--dry-run` to delete them.

## See tasks next to your work

- **In the Code sidebar**: show the **Tasks** section from the Sections menu (the layers button at the top of the sidebar). It lists the tasks still to do that the tab's filter lets through, in progress first, under their machines. Click one to open it on the Tasks page.
- **In a session**: open **Tasks** from the new-tab menu, or split a pane with it. In a coding session it lists the tasks of the session's repo.
- **In a chat**: the same Tasks view lists the tasks assigned to that chat, so an agent that hands out work sees its backlog.

## Hand out work to agents

An agent in a session takes the next task of an epic with `ktrl task next --assign`. That claims the next open leaf task with no unfinished children or blockers for the calling session and sets it in progress. The agent then comments and closes it:

```sh
ktrl task next <epic> --assign
ktrl task comment <task> "Token bucket in crates/limits, tests pass"
ktrl task update <task> --status done
```

Your Tasks page shows each claimed task with the session's chip and its agent's status. To hand a task to a session yourself, pick it under **Assign** in the task's menu, or run `ktrl task update <task> --assign-session <session>`. See [Use ktrlr from an agent](../agents/ktrl.md#split-work-with-tasks) for the pattern.

## From an agent or the CLI

| Command | What it does |
| --- | --- |
| `ktrl task create <title>` | Create a task (`--parent-id`) or an epic (`--type epic`), or a tree with `--input`. |
| `ktrl task list [<epic>]` | Open items of every machine. `--status all`, `--repo`, `--tag`, `--session-id`, `--archived` narrow or widen it. |
| `ktrl task show <task>` | One item with its comments. |
| `ktrl task update <task>` | Change status, title, description, assignment, tags, blockers or parent. |
| `ktrl task comment <task> "note"` | Comment. |
| `ktrl task next [<epic>] --assign` | Claim the next actionable task. |
| `ktrl task archive <task>` / `restore` | Archive finished work, or bring it back. |
| `ktrl task delete <task>` | Delete a task with its comments. Refused while tasks are under it. |
| `ktrl task prune` | Delete finished items not updated for a while. |
| `ktrl task group set` / `list` / `delete` | The order and labels of a tag namespace. |

The full input of each op is in the [protocol reference](../docs/ktrl-protocol.md#tasks).

## Settings and files

| Setting or file | What it does |
| --- | --- |
| **Settings > Features > Tasks** (`features.json` `tasks`) | Shows the Tasks page, the Tasks view and the Tasks sidebar section. Off by default. |
| `daemon.json` `tasks.archive_after` | How long a finished tree stays untouched before the daemon archives it: `90s`, `30m`, `12h`, `7d` or `never`. Default `7d`. |
| `settings.json` `views` | Saved views of the Tasks page, with their query, list or board, grouping and empty groups. |
| `ktrlr.db` in the data folder | Where a machine keeps its tasks (`ktrl daemon paths` shows the folder). |

## Related

- [Use ktrlr from an agent](../agents/ktrl.md#split-work-with-tasks)
- [Sessions](sessions.md)
- [Chats and workspaces](chats.md)
- [The ktrl daemon protocol](../docs/ktrl-protocol.md#tasks)
