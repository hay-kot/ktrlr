---
title: Organize your work
description: Find sessions, chats and terminals in the Code sidebar with pins, colours, sections, filters, saved views, tags and runs.
---

# Organize your work

The Code page's sidebar lists everything you work on, from every machine: sessions, chats, plain terminals, and with their features on, inboxes, workflows, tasks and runs. Pins, colours, a filter and saved views keep the part you care about in front of you.

![The Code sidebar: two pins at the top, then sessions grouped under acme/api with a teal and an orange colour square, tag marks on the tagged sessions, and a stopped chat with a zzz at the bottom.](../assets/shots/shot-organize-sidebar.webp)

## The sidebar's sections

The sidebar is a stack of sections, each with a header you can fold:

| Section | What it lists |
| --- | --- |
| **Pinned** | The sessions, chats and terminals you pinned. |
| **Agents** | Agents waiting on you: a question, an approval, or finished and not yet seen. It shows only while one waits. |
| **Terminals** | Plain terminals that belong to no session (see [Terminals and panes](terminals.md)). |
| **Sessions** | Coding sessions, under their repo (see [Sessions](sessions.md)). |
| **Inbox**, **Workflows** | Inboxes and workflows, with the inbox feature on. |
| **Tasks** | Tasks still to do, in progress first, with the tasks feature on. Hidden until you show it. |
| **Schedules** | Every workspace's schedules, with the chats feature on. Hidden until you show it. |
| **Runs** | The newest 50 runs (see [Runs](#runs)). Hidden until you show it. |
| **Drive** | Tagged Drive documents and folders, with the Drive feature on. Hidden until you show it. |
| **Chats** | Chats, under their agent workspace (see [Chats and workspaces](chats.md)). |

To arrange the sections:

- To show or hide a section, click the layers button at the top of the sidebar (**Sidebar sections**), or right-click a section header, and tick it.
- To move a section, drag its header, or pick **Move up** or **Move down** in the header's right-click menu.
- To fold a section to its header, click the header.
- To size a section, drag the line under it. **Auto height** in the header's menu makes it as tall as its rows, up to 40% of the sidebar, then it scrolls. Double-click the line to go back to the layout's sizes.

The last open section takes the space that is left. Each page tab keeps its own order, sizes, folds and shown sections.

## Pin what you use most

To pin a session or chat, right-click its row (or click its **...**) and pick **Pin**. To pin a terminal, pick **Pin** in the right-click menu of its tab or pane, or click the pin button on its row in the Agents section.

**Pinned** lists every pin in the order you made them, from every machine. A pinned session starts folded and opens to its terminals, and a pinned terminal shows as `session · terminal`. Drag a pinned row onto another to reorder the pins. A stopped session stays in the list, dimmed, and a click starts it again. A pin whose target the app cannot reach, such as one on an offline machine, stays dimmed with **Unpin**. A pin goes when you unpin it or its target ends.

Pins live in the daemon of the machine that holds the target, so every window on that machine sees them.

## Mark sessions with colours

Right-click a session or chat and pick **Color** for one of 14 colours. The colour shows as a square at the end of its row and on its tabs. To clear it, pick **No color**, the first swatch.

Under **Settings > Look > Code options**, **Session marks** shows a session as a colour square (**Color**) or as a coloured square with its first letter (**Letter**).

## Read a session's row

- Sessions sit under their repo, and chats under their workspace. Drag a session or chat within its group to reorder it. The order is kept on the group's machine, so every window sees the same order.
- A stopped session or chat sinks to the bottom of its group and shows a dim zzz at the end of its row.
- A session at least 7 days old shows its age, such as `9d`. Set the threshold with `session_age_days` in `settings.json`, or `0` for no badges.
- A tag mark beside the name means the session has tags.
- An agent row shows its status: working, needs you, done or idle.

To change how the Sessions section groups its rows, click its layers button: **Priority** (the session that needs you most first, one flat list), **Grouped by repository** (the default), **Grouped by machine** or **Grouped by tag**.

## Filter the sidebar

The **Filter** field at the top of the sidebar narrows every section at once. With the sidebar focused, press <kbd>/</kbd> or <kbd>Cmd</kbd>+<kbd>F</kbd> (<kbd>Ctrl</kbd>+<kbd>F</kbd> on Linux) to put the cursor in it. Click the filter icon beside it to tick machines, repos, tags, statuses and kinds into the text, or type them:

| Term | Keeps |
| --- | --- |
| `tag:watched` | Items with that tag. A chat also matches its workspace's tags, an inbox its folder's. |
| `kind:session` | One kind of item: `session`, `chat`, `terminal`, `inbox`, `workflow`, `task`, `schedule`, `run` or `drive`. |
| `repo:acme/api` | Sessions, tasks and Drive items of that repo. Other kinds pass. |
| `status:stopped` | Sessions in that state: `active`, `stopped`, `creating` or `failed`. Other kinds pass. |
| `machine:box` | Items on that machine. `machine:local` is this computer. |
| other words | Items whose name has the words. |

A term takes a comma list (`tag:a,b` keeps either), and `-` in front excludes (`-status:stopped`). Every term must match. The X clears the filter. A filtered tab shows a filter mark in the page bar.

A pin has no tags of its own: Pinned keeps a pinned session when the session passes, so a tab on `tag:project/billing` shows only that project's pins.

## Pick a machine

**All machines** at the foot of the sidebar picks one machine or all of them. It writes the tab's `machine:` term and keeps the rest of the filter. New sessions, terminals and chats you start from that tab go to the machine it names. An offline machine stays in the list, and its sessions show faded with the reason.

## Saved views

A saved view is a named filter for a Code or Tasks tab. Use it for a project page, a review queue or a lane of agents.

To save one:

1. On a Code tab, type a filter, such as `tag:project/login`.
2. Click the bookmark button beside the filter field.
3. Pick **Save as view...** and give it a name.

The tab takes the view's name. On a Code tab the view also keeps which sections show; on a Tasks tab it keeps the search, list or board, and the grouping.

The bookmark menu also switches the tab in place: pick a view, or **All sessions** for no filter. When you change a tab's filter, a dot marks it as edited. The menu then offers **Save to** the view, which updates every tab still on the old filter, and **Revert**. To give a view's tabs their own icon in the page bar, pick **Icon...** in the menu or in the tab's right-click menu.

To open a view as a new tab, pick it in the page menu (the **+** in the page bar), where views list under their page.

Views live in `settings.json` under `views`, so you can also write them by hand:

```json
"views": {
  "code": [{ "id": "watched", "name": "Watched Sessions", "query": "tag:watched", "sections": ["pinned", "sessions"] }],
  "tasks": [{ "id": "orch", "name": "Orchestrator lanes", "query": "tag:orchestrator", "mode": "board", "group": "tag:stage" }]
}
```

## Tags

Every record takes tags: sessions, chats, plain terminals, tasks, inboxes and their folders, workflows, agent workspaces, schedules, runs, Drive documents and folders, repos and memories. A Code tab filtered on `tag:x` shows everything tagged `x`, from every machine. That is how a project page works: tag what belongs to the project `project/<name>` and filter a tab on it.

To tag from the window:

- A session or chat: **Edit...** in its row menu, then **Tags**. A click on the tags in the session status bar does the same.
- A terminal: **Edit...** in its pane menu, which edits its name and tags.
- A run or a Drive item: **Edit tags...** in its row menu in the sidebar.
- A workspace or schedule: **Edit...** in its row menu.

From a terminal, `ktrl tag edit` adds and removes tags on any kind. To find the ids, use `ktrl session list`, `ktrl run list` or the list command of the kind:

```sh
ktrl tag edit session s-1a2b3c4d --add project/login --add watched
ktrl tag edit terminal box/t7 --remove draft
ktrl tag list
```

Tags compare without case, and two agents that each add a tag keep both. `ktrl tag set` replaces all of an item's tags. A terminal's tags end with the terminal.

## Runs

A run is one piece of background work the daemon does: a session's checkout, a command, a scheduled chat or a workflow's start. Each run has a status, its steps and a log. Runs are on by default (the `runs` feature).

- The **Runs** page lists every run of every machine, newest first, with its status, kind, machine, duration and age. **Status** and **Kind** filter the list. Select a run to read its steps and log, and **Cancel** or **Retry** it.
- The **Runs** section of the Code sidebar lists the newest 50 runs that the tab's filter lets through (`kind:run`, `status:failed`, `tag:`). A run also counts its session's tags. A click opens it on the Runs page.
- `ktrlr do runs.open '{"session": "s-1a2b3c4d"}'` opens the page on one session's runs.

From a terminal:

```sh
ktrl run exec --title "Build web" --cwd ~/code/web -- npm run build
ktrl run list --status failed
ktrl run logs <run>
ktrl run retry <run>
```

Replace `<run>` with an id from `ktrl run list`, such as `r-1a2b3c4d` or `box/r-1a2b3c4d`. The daemon keeps the newest 200 finished runs on each machine.

## From an agent or the CLI

| Command | What it does |
| --- | --- |
| `ktrl pin add session <id>` | Pin a session or chat. `ktrl pin add terminal t7` pins a terminal. |
| `ktrl pin list`, `ktrl pin move`, `ktrl pin remove` | List, reorder and remove pins. |
| `ktrl tag edit <kind> <id> --add <tag>` | Add or remove tags on any record. |
| `ktrl tag list` | Every tag in use, with counts per kind. |
| `ktrl run list`, `ktrl run show <id>`, `ktrl run logs <id>` | Read runs. |
| `ktrl run exec <argv>` | Run a command in the background as a run. |
| `ktrlr do page.filter '{"filter": "tag:watched"}'` | Set the shown tab's filter. |
| `ktrlr do saved_view.open '{"kind": "code", "id": "watched"}'` | Open a saved view as a tab. |

The op reference: [runs](../docs/ktrl-protocol.md#runs) and the [op index](../docs/ktrl-protocol.md#op-index).

## Settings and files

| Setting or file | What it does |
| --- | --- |
| `settings.json` `views` | Saved views for Code and Tasks tabs. |
| `settings.json` `session_age_days` | How old a session is before it shows an age badge (default `7`, `0` for none). |
| **Settings > Look > Code options > Session marks** | Colour squares or letter marks for sessions. |
| `features.json` `runs` | The Runs page and section (on by default). |

## Related

- [Sessions](sessions.md)
- [Terminals and panes](terminals.md)
- [Tasks](tasks.md)
- [Chats and workspaces](chats.md)
- [Machines](machines.md)
