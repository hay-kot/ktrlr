---
title: Workflows
description: Poll GitHub searches and commands, route what they find with scripts, and deliver it to inboxes, raise notifications or start chats and sessions.
---

# Workflows

A workflow is a YAML file of nodes and wires: sources that poll a GitHub search, a command or a schedule, scripts that decide where each item goes, and nodes that deliver items to [inboxes](inbox.md), raise notifications or start chats and sessions. You write the file, and the daemon of its machine runs it on every save.

![The Failing builds workflow tab: an exec source named builds wired to a deliver node and to a script that feeds a notify node. The Workflows section lists Failing builds under This computer.](../assets/shots/shot-workflows-graph.webp)

## How workflows work

- A workflow and an inbox are separate. One workflow feeds many inboxes, and many workflows feed one inbox. Deleting a workflow keeps the items it delivered.
- Every workflow belongs to a [plugin](plugins.md). It is a file in the plugin's `workflows/` folder, and its id is `<plugin>:<file name>`, such as `personal:wf-3k9x0abq`.
- A workflow runs on the machine whose daemon reads it, with that machine's `gh` login and programs. Its job switch says whether it runs there (see [Choose where it runs](#choose-where-it-runs)).
- Each poll replaces what a source put in its inboxes. An item a GitHub search stops returning is looked up: a merged or closed one is archived, an open one leaves the inbox.

The **Workflows** section of the Code sidebar lists the workflows of every machine. It shows while the Inbox feature is on (see [Inbox](inbox.md#turn-it-on)).

## Make a workflow

1. In the **Workflows** section header, click **+** (**New workflow**).
2. Type a name, and pick the machine and the plugin.
3. Click **Create**.

ktrlr makes an empty file, switches it on for that machine and opens it. A workflow has no editor of its own: you and your agents change it by editing its file. Click **Open in editor** in the workflow tab, or in the row's menu, to open the file in your editor (`settings.json` `editor`). Each save applies at once.

From a terminal, `ktrl workflow create` makes the file and `ktrl workflow put` writes it after a full check:

```sh
ktrl workflow create "Failing builds" --plugin personal
ktrl workflow put <workflow> --text "$(cat failing-builds.yaml)"
```

Replace `<workflow>` with the id the first command prints, such as `personal:wf-bgo25oa3`. A file that does not load leaves the last good version running and shows its error on the workflow's row and in its tab.

## Write the file

This workflow runs a command every 5 minutes and delivers each object it prints to an inbox. Make the inbox first with `ktrl inbox create "Builds"`, and put its id in place of `<inbox>`:

```yaml
name: Failing builds
description: |
  Builds that failed on CI, one item each, next to my pull requests.
nodes:
  - id: builds
    type: exec
    description: Asks the CI for the failing builds.
    command: |
      echo '{"id": "b-101", "title": "acme/api main failed", "url": "https://ci.example.com/b/101"}'
      echo '{"id": "b-102", "title": "acme/web deploy failed", "url": "https://ci.example.com/b/102"}'
    timeout: 30s
    interval: 5m
  - id: to-builds
    type: deliver
    inbox: <inbox>
wires:
  - { from: builds, to: to-builds }
```

- `name` is the title people see, and `description` says in Markdown what the workflow is for. Each node takes a `description` too. The workflow tab shows both.
- `nodes` lists the nodes, each with a unique `id` and a `type`.
- `wires` connect a node's output to another node's input. A script with several outputs names the port with `out`.

An unknown key or node type is an error. A plugin you share names its inboxes as `$inbox.<key>` instead of ids; see [Write a plugin](write-a-plugin.md#add-a-workflow).

## Node types

| Type | What it does | Main fields |
| --- | --- | --- |
| `github` | Polls a GitHub search through `gh` on the workflow's machine. | `query`, `limit` (1 to 100, default 50), `interval` (60s or more, default 1m), `account` (the gh host, default github.com) |
| `exec` | Runs a shell command and reads the items it prints. | `command`, `timeout` (required, at most 2m), `cwd`, `env`, `interval` (default 5m) |
| `cron` | Emits one message per due time of a five-field cron expression. | `schedule`, `missed` (`run` or `skip`) |
| `script` | Runs JavaScript on each message to drop it, change it or pick an output. | `code`, `outputs` (1 to 16), `timeout` (default 5s) |
| `deliver` | Puts each message it gets into an inbox on the workflow's machine. | `inbox` |
| `notify` | Raises a notification for each new message. | `title`, `body`, `level` (`info` or `needs`), `cooldown` (default 5m) |
| `chat` | Starts an unattended chat in an agent workspace for each new message. | `workspace`, `prompt`, `machine`, `max_live` (default 1) |
| `session` | Starts a code session for each new message. | `remote`, `prompt`, `agent`, `task`, `tags`, `machine`, `max_live` (default 3) |

`api/schemas/workflow.schema.json` in the repo describes every key. The built-in ktrlr plugin keeps a copy on each machine for your editor (see [Write a plugin](write-a-plugin.md#use-the-json-schemas)).

### GitHub sources

A `github` node uses the login `gh` has on the workflow's machine. Nodes with the same `query`, `limit` and `account` share one search, in any workflow, so a second one costs nothing. When GitHub rate-limits the login, or less than a twentieth of its hourly budget is left, the machine sends GitHub nothing until the time GitHub gives, and the source's error says `GitHub rate limit: paused until <time>`.

### Command sources

An `exec` node runs `command` with `sh -c` (`cmd /C` on Windows) on the workflow's machine. The command prints a JSON array of objects or one object per line. Each object needs a unique `id`; `title`, `url`, `kind`, `state` and `updatedAt` are read as for any item. An item the command stops printing, or whose `state` is `resolved`, `closed` or `done`, is archived. Bad JSON, a non-zero exit, a timeout or more than 1 MiB of output fails the run, shows the error on the source and changes nothing.

### Scripts

A `script` node's `code` is the body of `function (msg, node, state, kv) { ... }`, run in QuickJS with no network or files. Return `null` to drop the message, the message to send it on, or an array to send to one output per index:

```yaml
  - id: main-only
    type: script
    code: |
      if (!msg.title.includes('main')) return null;
      console.log('keeping', msg.id);
      return msg;
```

`kv` keeps values between calls and restarts (`kv.get`, `kv.set(key, value, { ttl })`, `kv.has`, `kv.delete`, `kv.keys`), so a script can drop items it has seen. `console.log` shows in Preview. A call that throws drops that message and shows the error on the node.

### Notify nodes

A `notify` node raises a notification for each new occurrence of an item: a new item, or one whose state or update time changed. Its first poll only records what is there, so adding one to a busy workflow stays quiet. `title` and `body` are templates over the message in Jinja syntax, such as `"{{ title or id }}"` and `"{{ repo }} #{{ num }}"`. More than 3 at once become one notification, such as `5 new in Failing builds`. A click on the toast opens the item's `url`. The notification shows only in the app you used last; see [Notifications](notifications.md#notifications-from-workflows).

## Start work from a workflow

A `cron` source with a `chat` or `session` node runs work on a schedule, and a `github` or `exec` source with one starts work for each new item.

```yaml
nodes:
  - id: morning
    type: cron
    schedule: "0 9 * * 1-5"
    missed: skip
  - id: triage
    type: chat
    workspace: homelab
    prompt: "Read the overnight alerts and file tasks for anything that needs a person."
    max_live: 1
wires:
  - { from: morning, to: triage }
```

- A `cron` node reads its expression in the daemon's time zone and takes `@daily`-style aliases. A due time the daemon slept through still runs with `missed: run` (the default); `missed: skip` drops it. A due time that came while the workflow was switched off starts nothing.
- A `chat` node starts an unattended chat in the workspace (`workspace` is the last part of its id) on its machine, named after the message's `title`. The agent ends the chat itself when done.
- A `session` node clones `remote`, a template such as `"git@github.com:{{repo}}.git"`, and starts a code session with the optional `agent`, `prompt` and `tags`. `task` assigns a task to the new session.
- Each node starts once per message `id`, ever, and its first poll only records what it sees. At most `max_live` of its chats or sessions are live at once; a cron due time over the cap is skipped.

Every start is a run of kind `unattended.start`, which `ktrl run list --kind unattended.start` lists with the starts of workspace schedules. For schedules that live in a workspace instead, see [Chats and workspaces](chats.md#run-a-prompt-on-a-schedule).

To test a `chat` or `session` node that a cron feeds, pick **Run now** in the workflow row's menu, or run:

```sh
ktrl workflow run <workflow> triage
```

It starts one chat or session at once, even when the workflow is off or the node is at `max_live`.

## Read a workflow in its tab

Click a workflow in the section to open it as a tab: a graph of its nodes and wires, each node a card with its id and type. Drag the canvas to pan, and zoom with <kbd>Cmd</kbd> (<kbd>Ctrl</kbd> on Linux) and the scroll wheel or the zoom buttons. The view is read-only and follows each save of the file.

The panel on the right shows the workflow's description and file path. Click a node to see its description, its settings as the file has them and any problem, such as a missing inbox. <kbd>Esc</kbd> goes back to the workflow. <kbd>B</kbd> or the panel button hides the panel for every workflow tab.

Click **Preview** to run the saved workflow without saving anything: each card gets a count line, such as `2 in · 1 out · 1 dropped` for a script, and the selected node's panel shows its logs, errors and the messages it sent on. From a terminal, `ktrl workflow preview` does the same and also runs unsaved text with `--text`:

```sh
ktrl workflow preview <workflow>
```

The row's menu in the Workflows section has **Edit...** (name and tags), **Open in editor**, **Refresh** (poll its sources now), **Run now** when a cron feeds a chat or session node, **Move to plugin...**, **Copy to plugin...** and **Delete workflow**. A row with a problem shows an alert mark with the error on hover; otherwise the hover says when it last polled.

## Choose where it runs

Each workflow has a switch per machine, called a job, and runs only where it is on. A workflow you make with **New workflow** or `ktrl workflow create` starts on for its machine. A file that arrives by a sync, a pull or a hand copy starts off. Switch jobs under **Jobs** on the plugin's page in **Settings > All plugins**, or:

```sh
ktrl plugin job set workflow:<workflow> --on true
```

See [Plugins](plugins.md#turn-a-plugin-on-or-off).

## Tag a workflow

Pick **Edit...** in the row's menu and add tags, or run `ktrl tag edit workflow <workflow> --add ci`. The Workflows section follows the Code tab's filter: `tag:ci` lists the tagged workflows, and `kind:workflow` keeps only workflows.

## From an agent or the CLI

| Command | What it does |
| --- | --- |
| `ktrl workflow list` | Workflows of every machine, with their errors, and each node's last poll and error. |
| `ktrl workflow create <title> --plugin <plugin>` | Make an empty workflow. |
| `ktrl workflow get <workflow>` | The file's text, its path and the graph. |
| `ktrl workflow put <workflow> --text <yaml>` | Check and write the file, and apply it. |
| `ktrl workflow preview <workflow>` | Run it without saving anything. `--input` replaces a source's messages. |
| `ktrl workflow refresh --workflow <workflow>` | Poll its sources now. `--inbox` polls the workflows that deliver to an inbox. |
| `ktrl workflow run <workflow> <node>` | Run now for a chat or session node that a cron feeds. |
| `ktrl workflow rename <workflow> <title>` | Change its `name:` and keep the rest of the file. |
| `ktrl workflow delete <workflow>` | Delete the file. The items stay. |

Every one but `list` takes `--machine`. The full input of each op is in the [protocol reference](../docs/ktrl-protocol.md#op-index).

## Settings and files

| Setting or file | What it does |
| --- | --- |
| `workflows/<id>.yaml` in a plugin's folder | The workflow. |
| `workflows/<plugin>--<name>.error` in the data folder | Why the daemon refused a workflow's file, while it does. |
| `plugins.json` in the config folder | Each machine's job switches. |
| `inbox.db` in the data folder | Items, script `kv` values and notify records. |

## Related

- [Inbox](inbox.md)
- [Notifications](notifications.md)
- [Plugins](plugins.md)
- [Write a plugin](write-a-plugin.md#add-a-workflow)
- [Chats and workspaces](chats.md)
