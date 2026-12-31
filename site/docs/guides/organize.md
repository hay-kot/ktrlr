---
title: Organize your work
description: Find sessions, chats and terminals in the Code sidebar with pins, colours, sections, filters, saved views, tags and runs.
---

# Organize your work

The Code page's sidebar lists your sessions, chats and terminals from every machine. Pins, colours, a filter and saved views keep the part you need in front of you.

![The Code sidebar: two pins at the top, then sessions grouped under acme/api with a teal and an orange colour square, tag marks on the tagged sessions, and a stopped chat with a zzz at the bottom.](../assets/shots/shot-organize-sidebar.webp)

## The sidebar's sections

Click a section's header to fold it.

| Section | What it lists |
| --- | --- |
| **Pinned** | The sessions, chats and terminals you pinned. |
| **Agents** | Agents waiting on you: a question, an approval, or finished and not yet seen. |
| **Terminals** | Plain terminals that belong to no session (see [Terminals and panes](terminals.md)). |
| **Sessions** | Coding sessions, under their repo (see [Sessions](sessions.md)). |
| **Inbox**, **Workflows** | Inboxes and workflows, with the inbox feature on. |
| **Tasks** | Tasks still to do, with the tasks feature on. Hidden until you show it. |
| **Schedules** | Every workspace's schedules, with the chats feature on. Hidden until you show it. |
| **Runs** | The newest 50 runs (see [Runs](#runs)). Hidden until you show it. |
| **Drive** | Tagged Drive documents and folders, with the Drive feature on. Hidden until you show it. |
| **Chats** | Chats, under their agent workspace (see [Chats and workspaces](chats.md)). |

- To show or hide a section, click **Sidebar sections** (the layers button), or right-click a header, and tick it.
- To move one, drag its header, or pick **Move up** or **Move down** in its right-click menu.
- To size one, drag the line under it. It stops at three rows, or at the whole list when that is shorter. Double-click the line to reset.
- **Auto height** in the header's menu fits a section to its rows, up to 40% of the sidebar.

Each page tab keeps its own order, sizes, folds and shown sections.

## Pin what you use most

- Session or chat: right-click its row (or click **...**) and pick **Pin**.
- Terminal: pick **Pin** in the right-click menu of its tab or pane.

**Pinned** lists pins in the order you made them, from every machine. Drag a pinned row onto another to reorder. A stopped session stays in the list, dimmed, and a click starts it. A pin whose target is unreachable, such as one on an offline machine, stays dimmed with **Unpin**. A pin goes when its target ends.

## Mark sessions with colours

Right-click a session or chat and pick **Color** for one of 14 colours. To clear it, pick **No color**, the first swatch. On the `main` layout, **Settings > Look > main options > Session marks** shows a colour square (**Color**) or a square with the first letter (**Letter**).

## Read a session's row

- Drag a session or chat within its group to reorder it. Every window sees the same order.
- A stopped session or chat sinks to the bottom of its group and shows a dim zzz.
- A session at least 7 days old shows its age, such as `9d`. Set `session_age_days` in `settings.json`, or `0` for no badges.
- A tag mark means the session has tags.

To change how the Sessions section groups its rows, click its layers button. Pick one:

- **Priority**: one flat list, the session that needs you most first.
- **Grouped by repository** (default).
- **Grouped by machine**.
- **Grouped by tag**.

## Filter the sidebar

The **Filter** field narrows every section at once. With the sidebar focused, press <kbd>/</kbd> or <kbd>Cmd</kbd>+<kbd>F</kbd> (<kbd>Ctrl</kbd>+<kbd>F</kbd> on Linux). Click the filter icon to add terms, or type them:

| Term | Keeps |
| --- | --- |
| `tag:watched` | Items with that tag. A chat also matches its workspace's tags, an inbox its folder's. |
| `kind:session` | One kind: `session`, `chat`, `terminal`, `inbox`, `workflow`, `task`, `schedule`, `run` or `drive`. |
| `repo:acme/api` | Sessions, tasks and Drive items of that repo. Other kinds pass. |
| `status:stopped` | Sessions in that state: `active`, `stopped`, `creating` or `failed`. Other kinds pass. |
| `machine:box` | Items on that machine. `machine:local` is this computer. |
| other words | Items whose name has the words. |

A term takes a comma list (`tag:a,b` keeps either). A `-` in front excludes (`-status:stopped`). Every term must match. The X clears the filter. A pin keeps a pinned session when the session passes the filter.

## Pick a machine

The machine picker at the far right of the page bar picks one machine or all, for the whole window: every tab lists inside that choice, and a tab's own `machine:` term narrows further. New sessions and terminals go to the picked machine. An offline machine stays in the list, with its sessions faded.

## Saved views

A saved view is a named filter for a Code or Tasks tab.

1. On a Code tab, type a filter, such as `tag:project/login`.
2. Click the bookmark button beside the filter field.
3. Pick **Save as view...** and give it a name.

The tab takes the view's name. A Code view also keeps which sections show. A Tasks view keeps the search, list or board, and the grouping.

The bookmark menu switches the tab in place: pick a view, or **All sessions** for no filter. A dot marks a tab whose filter you changed. The menu then offers **Save to** (updates every tab on the old filter) and **Revert**. **Icon...** sets an icon for a view's tabs. To open a view as a new tab, pick it in the page menu (the **+** in the page bar).

You can also write views by hand in `settings.json`:

```json
"views": {
  "code": [{ "id": "watched", "name": "Watched Sessions", "query": "tag:watched", "sections": ["pinned", "sessions"] }],
  "tasks": [{ "id": "orch", "name": "Orchestrator lanes", "query": "tag:orchestrator", "mode": "board", "group": "tag:stage" }]
}
```

To show a view's tabs as an icon alone, add `"tab": "icon"` to it. The name moves to the tooltip, and a small filter mark stays on the icon while the tab's filter is not the view's:

```json
{ "id": "terminals", "name": "Terminals", "query": "kind:terminal", "icon": "terminal", "tab": "icon" }
```

**Show icon only** in a tab's right-click menu sets one tab, and wins over its view.

## Tags

Sessions, chats, terminals, tasks, inboxes, workflows, workspaces, schedules, runs, Drive items, repos and memories take tags. A Code tab filtered on `tag:x` shows everything tagged `x` from every machine. For a project page, tag work `project/<name>` and filter a tab on it.

To tag from the window:

| Item | Where |
| --- | --- |
| Session or chat | **Edit...** in its row menu, then **Tags**. |
| Terminal | **Edit...** in its pane menu. |
| Run or Drive item | **Edit tags...** in its row menu. |
| Workspace or schedule | **Edit...** in its row menu. |

From a terminal, `ktrl tag edit` adds and removes tags on any kind. Find ids with `ktrl session list`, `ktrl run list` or the list command of the kind:

```sh
ktrl tag edit session s-1a2b3c4d --add project/login --add watched
ktrl tag edit terminal box/t7 --remove draft
ktrl tag list
```

Tags compare without case. `ktrl tag set` replaces all of an item's tags. A terminal's tags end with the terminal.

## Runs

A run is one piece of background work the daemon does: a session's checkout, a command, a scheduled chat or a workflow's start. Each run has a status, steps and a log. The `runs` feature is on by default.

- The **Runs** page lists every run of every machine, newest first. **Status** and **Kind** filter the list. Select a run to read its steps and log, and **Cancel** or **Retry** it.
- The **Runs** sidebar section lists the newest 50 runs that the tab's filter lets through. A click opens one on the Runs page.
- `ktrlr do runs.open '{"session": "s-1a2b3c4d"}'` opens the page on one session's runs.

Replace `<run>` with an id from `ktrl run list`, such as `box/r-1a2b3c4d`:

```sh
ktrl run exec --title "Build web" --cwd ~/code/web -- npm run build
ktrl run list --status failed
ktrl run logs <run>
ktrl run retry <run>
```

The daemon keeps the newest 200 finished runs on each machine.

## From an agent or the CLI

| Command | What it does |
| --- | --- |
| `ktrl pin add session <id>` | Pin a session or chat. `ktrl pin add terminal t7` pins a terminal. |
| `ktrl pin list`, `ktrl pin move`, `ktrl pin remove` | List, reorder and remove pins. |
| `ktrl tag edit <kind> <id> --add <tag>` | Add or remove tags on any record. |
| `ktrl tag list` | List tags in use, with counts per kind. |
| `ktrl run list`, `ktrl run show <id>`, `ktrl run logs <id>` | Read runs. |
| `ktrl run exec <argv>` | Run a command in the background as a run. |
| `ktrlr do page.filter '{"filter": "tag:watched"}'` | Set the shown tab's filter. |
| `ktrlr do saved_view.open '{"kind": "code", "id": "watched"}'` | Open a saved view as a tab. |

See [runs](../docs/ktrl-protocol.md#runs) and the [op index](../docs/ktrl-protocol.md#op-index).

## Settings and files

| Setting or file | What it does |
| --- | --- |
| `settings.json` `views` | Saved views for Code and Tasks tabs. |
| `settings.json` `session_age_days` | Days before a session shows an age badge. Default `7`, `0` for none. |
| **Settings > Look > main options > Session marks** | Colour squares or letter marks for sessions, on the `main` layout. |
| `features.json` `runs` | The Runs page and section. On by default. |

## Related

- [Sessions](sessions.md)
- [Terminals and panes](terminals.md)
- [Tasks](tasks.md)
- [Machines](machines.md)
