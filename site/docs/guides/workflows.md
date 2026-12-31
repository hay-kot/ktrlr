---
title: Workflows
description: Poll GitHub searches and commands, route what they find with scripts, and deliver it to inboxes, notifications, chats, sessions or tasks.
---

# Workflows

A workflow is a YAML file of nodes and wires. Sources poll a GitHub search, a command or a schedule. Other nodes deliver items to [inboxes](inbox.md), raise notifications, start chats and sessions or file tasks.

![The Failing builds workflow tab: a Command node named builds wired to an Inbox node and to a Script node that feeds a Notification node. The Workflows section lists Failing builds with two other workflows.](../assets/shots/shot-workflows-graph.webp)

## How workflows work

- A workflow and an inbox are separate. Deleting a workflow keeps the items it delivered.
- A workflow is a file in a [plugin](plugins.md)'s `workflows/` folder. Its id is `<plugin>:<file name>`, such as `personal:wf-3k9x0abq`.
- It runs on the machine whose daemon reads it, with that machine's `gh` login. It runs only when its job switch is on (see [Choose where it runs](#choose-where-it-runs)).
- Each poll replaces what a source put in its inboxes. When a search stops returning an item, ktrlr archives it if it is merged or closed. Otherwise it removes it from the inbox.

The **Workflows** section of the Code sidebar lists the workflows of every machine. It shows while the Inbox feature is on (see [Inbox](inbox.md#turn-it-on)).

## Make a workflow

1. In the **Workflows** section header, click **+**.
2. Type a name, and pick the machine and the plugin.
3. Click **Create**.

ktrlr makes an empty file, switches it on and opens it. To edit the file, click **Open in editor** in the tab or the row's menu. It opens in your editor (`settings.json` `editor`). Each save applies at once. A file that does not load leaves the last good version running, and the row shows the error.

From a terminal. Replace `<workflow>` with the id the first command prints:

```sh
ktrl workflow create "Failing builds" --plugin personal
ktrl workflow put <workflow> --text "$(cat failing-builds.yaml)"
```

## Write the file

This workflow runs a command every 5 minutes and delivers each object it prints to an inbox. Make the inbox with `ktrl inbox create "Builds"`. Put its id in place of `<inbox>`:

```yaml
name: Failing builds
nodes:
  - id: builds
    type: exec
    command: |
      echo '{"id": "b-101", "title": "acme/api main failed", "url": "https://ci.example.com/b/101"}'
    timeout: 30s
    interval: 5m
  - id: to-builds
    type: deliver
    inbox: <inbox>
wires:
  - { from: builds, to: to-builds }
```

- `name` is the title. `description` (on the workflow and on each node) says in Markdown what it is for.
- Each node has a unique `id` and a `type`.
- `wires` connect an output to an input. A script with several outputs names the port with `out`.

An unknown key or node type is an error. A shared plugin names its inboxes as `$inbox.<key>` (see [Write a plugin](write-a-plugin.md#add-a-workflow)).

## Node types

| Type | What it does | Main fields |
| --- | --- | --- |
| `github` | Polls a GitHub search. | `query`, `limit` (1 to 100, default 50), `interval` (60s or more, default 1m), `account` (default github.com) |
| `exec` | Runs a command, reads the items it prints. | `command`, `timeout` (required, at most 2m), `cwd`, `env`, `interval` (default 5m) |
| `cron` | One message per due time. | `schedule` (five fields), `missed` (`run` or `skip`) |
| `script` | Runs JavaScript on each message. | `code`, `outputs` (1 to 16), `timeout` (default 5s) |
| `deliver` | Puts messages in an inbox. | `inbox` |
| `notify` | Raises a notification for each new message. | `title`, `body`, `level` (`info`, `needs`, `error` or `success`), `cooldown` (default 5m) |
| `chat` | Starts an unattended chat per new message. | `workspace`, `prompt`, `machine`, `max_live` (default 1) |
| `session` | Starts a code session per new message. | `remote`, `prompt`, `agent`, `task`, `tags`, `machine`, `max_live` (default 3) |
| `task` | Files a task per new message. | `title`, `desc`, `repo`, `parent`, `tags`, `assignee`, `machine` |

`api/schemas/workflow.schema.json` describes every key. The built-in ktrlr plugin keeps a copy for your editor (see [Write a plugin](write-a-plugin.md#use-the-json-schemas)).

### GitHub sources

Nodes with the same `query`, `limit` and `account` share one search, in any workflow. When GitHub rate-limits the login, the machine sends nothing until the time GitHub gives. The source's error says `GitHub rate limit: paused until <time>`.

### Command sources

An `exec` node runs `command` with `sh -c` (`cmd /C` on Windows). The command prints a JSON array of objects, or one object per line. Each object needs a unique `id`. `title`, `url`, `kind`, `state` and `updatedAt` are read as for any item.

ktrlr archives an item that the command stops printing, or whose `state` is `resolved`, `closed` or `done`. These cases fail the run and change nothing: bad JSON, a non-zero exit, a timeout, or more than 1 MiB of output.

### Scripts

The `code` of a `script` node is the body of `function (msg, node, state, kv) { ... }`. It runs in QuickJS with no network or files. Return `null` to drop the message, the message to send it on, or an array to send to one output per index:

```yaml
  - id: main-only
    type: script
    code: |
      if (!msg.title.includes('main')) return null;
      return msg;
```

`kv` keeps values between calls and restarts (`kv.get`, `kv.set(key, value, { ttl })`, `kv.has`, `kv.delete`, `kv.keys`). `console.log` shows in Preview. A call that throws drops that message and shows the error on the node.

### Notify nodes

A `notify` node raises a notification for each new item, and for an item whose state or update time changed. Its first poll only records what is there.

- `title` and `body` are Jinja templates over the message, such as `"{{ title or id }}"`.
- Markdown in the `body` shows as plain words: `**212 GB**` shows as 212 GB. Tables and code blocks are left out.
- More than 3 at once become one notification.
- A click on the toast opens the item's `url`.
- The notification shows only in the app you used last. See [Notifications](notifications.md#notifications-from-workflows).

## Start work from a workflow

A `cron` source with a `chat`, `session` or `task` node runs work on a schedule. A `github` or `exec` source with one starts work for each new item.

```yaml
nodes:
  - id: morning
    type: cron
    schedule: "0 9 * * 1-5"
    missed: skip
  - id: triage
    type: chat
    workspace: personal:homelab
    prompt: "Read the overnight alerts and file tasks for anything that needs a person."
wires:
  - { from: morning, to: triage }
```

- A `cron` node reads its expression in the daemon's time zone and takes `@daily`-style aliases. With `missed: run` (the default), a due time the daemon slept through still runs, and `skip` drops it. A due time that came while the workflow was off starts nothing.
- A `chat` node starts an unattended chat on its machine, named after the message's `title`. `workspace` is the workspace key, the last part of its id, such as `personal:homelab`. The agent ends the chat when done.
- A `session` node clones `remote`, a template such as `"git@github.com:{{repo}}.git"`, and starts a code session. `task` assigns a task to it.
- A `task` node files a task for agents to pick up. `title`, `desc`, `repo` and `assignee` (a session id) are templates over the message. `parent` is the id of the epic to file it under; without one the task is filed as an epic. `tags` are plain tags.
- Each node starts once per message `id`, ever. At most `max_live` of its chats or sessions are live at once; a task node has no cap. A cron due time over the cap is skipped.

Every start is a run of kind `unattended.start`. `ktrl run list --kind unattended.start` lists them. For schedules in a workspace, see [Chats and workspaces](chats.md#run-a-prompt-on-a-schedule).

To test a node that a cron feeds, pick **Run now** in the row's menu, or run:

```sh
ktrl workflow run <workflow> triage
```

It starts one chat or session, or files one task, at once, even when the workflow is off or the node is at `max_live`.

## Read a workflow in its tab

Click a workflow in the section to open its graph. Drag to pan. Zoom with <kbd>Cmd</kbd> (<kbd>Ctrl</kbd> on Linux) and the scroll wheel. Click a node to see its settings and any problem. <kbd>Esc</kbd> goes back to the workflow. <kbd>B</kbd> hides the panel.

## Add nodes and wires

The **Nodes** palette sits on the left of the graph. It lists the node types the workflow's machine runs, in groups, with a filter at the top. Drag a type onto the graph to add a node where you drop it, or double-click it to add one in the middle of the view. Press <kbd>Enter</kbd> in the filter to add the first match. The new node gets its type's default settings and the next free id, such as `notify-1`. To wire two nodes, drag from a node's output port (the dot on its right edge) and let go on the other node. To remove a node or a wire, click it and press <kbd>Delete</kbd> or <kbd>Backspace</kbd>, or right-click it and pick **Remove**. A node goes with its wires. If another node still names the removed one in its settings, such as a script that checks for its id, a toast says so. <kbd>Cmd</kbd>+<kbd>Z</kbd> (<kbd>Ctrl</kbd>+<kbd>Z</kbd> on Linux) takes the last change back: an added node or wire, or a removal. The palette button in the header hides the palette, and its right edge resizes it.

The daemon writes the node into the workflow file and saves the file again from its parsed form, so comments in the YAML do not survive. Multi-line scripts stay as `|` blocks.

Click **Preview** to run the saved workflow without a save. Each node then shows how its run went: a check and its counts when it ran, a red cross and the error when it failed, a slashed circle when nothing reached it. The selected node's panel shows its logs, errors and sent messages. From a terminal, `--text` runs unsaved text:

```sh
ktrl workflow preview <workflow>
```

The row's menu has **Edit...** (name and tags), **Open in editor**, **Refresh** (poll now), **Run now**, **Move to plugin...**, **Copy to plugin...** and **Delete workflow**. A row with a problem shows an alert mark with the error on hover.

## Choose where it runs

Each workflow has a job switch per machine, and runs only where it is on. A workflow you make with **New workflow** or `ktrl workflow create` starts on. A file that arrives by a sync, a pull or a hand copy starts off. Switch jobs under **Jobs** on the plugin's page in **Settings > Plugins**, or run:

```sh
ktrl plugin job set workflow:<workflow> --on true
```

See [Plugins](plugins.md#turn-a-plugin-on-or-off).

## Tag a workflow

Pick **Edit...** in the row's menu, or run `ktrl tag edit workflow <workflow> --add ci`. The Workflows section follows the Code tab's filter: `tag:ci` lists tagged workflows, and `kind:workflow` keeps only workflows.

## From an agent or the CLI

Every command but `list` takes `--machine`. For the input of each op, see the [protocol reference](../docs/ktrl-protocol.md#op-index).

| Command | What it does |
| --- | --- |
| `ktrl workflow list` | Workflows of every machine, with errors. |
| `ktrl workflow create <title> --plugin <plugin>` | Make an empty workflow. |
| `ktrl workflow get <workflow>` | Text, path and graph. |
| `ktrl workflow put <workflow> --text <yaml>` | Check, write and apply. |
| `ktrl workflow change <workflow> --changes <json>` | Add, remove, wire or move nodes in one write. The file is written again from its graph: scripts and other text over several lines stay `|` blocks, and comments go. |
| `ktrl workflow node_types` | The node types a machine runs, with the fields a new node starts with. |
| `ktrl workflow preview <workflow>` | Run without a save. `--input` replaces a source's messages. |
| `ktrl workflow refresh --workflow <workflow>` | Poll now. `--inbox` polls the workflows of an inbox. |
| `ktrl workflow run <workflow> <node>` | Run a chat, session or task node that a cron feeds. |
| `ktrl workflow rename <workflow> <title>` | Change `name:`. |
| `ktrl workflow delete <workflow>` | Delete the file. The items stay. |

## Settings and files

| Setting or file | What it does |
| --- | --- |
| `workflows/<id>.yaml` in a plugin's folder | The workflow. |
| `workflows/<plugin>--<name>.error` in the data folder | Why the daemon refused the file. |
| `plugins.json` in the config folder | Job switches. |
| `inbox.db` in the data folder | Items, script `kv` values, notify records. |

## Related

- [Inbox](inbox.md)
- [Notifications](notifications.md)
- [Plugins](plugins.md)
- [Write a plugin](write-a-plugin.md#add-a-workflow)
- [Chats and workspaces](chats.md)
