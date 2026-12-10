---
title: Use ktrlr from an agent
description: Drive sessions, tasks, Drive and the window from an agent or a script with the ktrl CLI and its MCP server, and give your agents ktrlr's tools and skills.
---

# Use ktrlr from an agent

Everything the ktrlr window does goes through the ktrl daemon, and the daemon takes the same calls from agents and scripts. An agent uses the `ktrl` command line or the `ktrl` MCP server to start and steer other sessions, split work into tasks, keep notes in Drive and ask you questions.

## How agents reach ktrlr

The daemon serves one catalog of ops three ways, with the same inputs and answers:

| Way in | Use it from | Example |
| --- | --- | --- |
| `ktrl <noun> <verb>` | A shell, a script, an agent that runs commands | `ktrl task list` |
| `ktrl mcp` | An agent that takes MCP servers (Claude Code, Codex) | the tool `task_list` |
| The daemon socket | Your own client, in JSON-RPC | the op `task.list` |

Every command answers one JSON line. An error goes to stderr as JSON with a `kind`, a `message` and often a `hint`, and `ktrl` exits with 2 (bad input), 3 (not found), 4 (conflict) or 5 (unavailable).

`ktrl` is on every machine ktrlr runs on: the app links it at `~/.local/bin/ktrl`, and adding a machine installs it there. To see how the pieces fit, read [How ktrlr works](../concepts/how-ktrlr-works.md).

## Give your agents the tools and skills

ktrlr can wire an agent program so that each of its sessions starts with the `ktrl` MCP server and ktrlr's skills. The welcome offers this for each agent it finds (**ktrl tools** and **Skills**), and `/setup` in the Ktrlr workspace offers it too. From a terminal:

```sh
ktrl agent wire claude --mcp true --skills true
ktrl agent wire codex --mcp true
ktrl agent wire pi --skills true
```

Claude Code takes both, Codex takes only the MCP server and pi takes only skills. The setting goes into `agent_wiring` in that machine's `daemon.json` (`--machine box` for another machine), and applies at each session's next start.

ktrlr adds flags to the agent's command line when the session starts (`--plugin-dir` for claude, `-c mcp_servers.ktrl...` for codex, `--skill` for pi) and writes the files they name under `wiring/` in the data folder. It never writes to `~/.claude`, `~/.codex` or `~/.pi`, so an agent you start outside a ktrlr session does not get them. To check what an agent has:

```sh
ktrl agent detect claude codex pi
```

Each answer has a `wiring` field: what the agent can take, and what is set now.

### Use the MCP server elsewhere

`ktrl mcp` runs an MCP server on stdio. To give it to an agent outside a session, add it to the agent's MCP config the way ktrlr does:

```json
{"mcpServers": {"ktrl": {"command": "ktrl", "args": ["mcp"]}}}
```

Each op is a tool named for the op with `_` for `.`: `task.create` is `task_create`. Claude Code shows it as `mcp__ktrl__task_create`, or `mcp__plugin_ktrlr_ktrl__task_create` in a wired session. To serve fewer tools, name toolsets:

```sh
ktrl mcp --tools tasks,sessions
```

The toolsets are `actions`, `cloud`, `drive`, `glossary`, `inbox`, `kv`, `machines`, `memories`, `pieces`, `plugins`, `reviews`, `runs`, `sessions`, `tasks`, `terminals`, `workflow` and `workspaces`. `--tools` also takes a layer, `core` or `agent`, as `ktrl ops` gives it for each op: `core` ops work for any client, and `agent` ops are about coding agents (sessions, chats, workspaces, reviews).

## Skills

ktrlr writes its skills from the build itself, so they match the `ktrl` you run.

A wired session agent gets:

| Skill | What it covers |
| --- | --- |
| `ktrl-<toolset>` | One per toolset (`ktrl-tasks`, `ktrl-sessions`, `ktrl-drive`, `ktrl-memories` and the rest): every command in it, with its guidance. |
| `ktrlr-render` | The fences ktrlr draws in replies and Markdown: `ktrlr-chart`, `mermaid`, `ktrlr-tree`, `ktrlr-calls` and `ktrlr-forge`, with an example of each. |
| `ktrlr-mcp` | A map of the MCP tools by toolset. Only with the MCP server. |

The Ktrlr agent workspace gets the skill package `ktrlr:ktrlr`, the skills that set up and change ktrlr itself:

| Skill | What it covers |
| --- | --- |
| `setup` | `/setup`, the guided first run. See [Set up with an agent](../start/setup-with-an-agent.md). |
| `ktrlr-setup` | The config folder, `settings.json`, `features.json`, `programs.json` and herdr-core. |
| `ktrlr-layouts` | Spaces, tabs and terminals, layouts, themes, fonts and pane frames. |
| `ktrlr-keys` | `keys.json` and the app commands. |
| `ktrlr-mods` | Writing and checking mods. |
| `ktrlr-plugins` | Plugin collections, `plugin.yaml`, plugin workspaces, workflows, jobs and installs. |
| `ktrlr-daemon` | `daemon.json`, machines, sessions, tasks, memories, Drive, the inbox and the `ktrl` command line. |
| `ktrlr-remote-access` | Reaching ktrlr's terminals from a phone or another computer. |
| `ktrlr-mcp`, `ktrlr-render` | As above. |

Each `ktrlr-*` config skill is a section of the agent guide, `AGENTS.md` in the config folder (the [App and mod guide](../docs/guide.md) on this site). Any agent workspace can take the same packages: `ktrl workspace library` lists them.

## Run ktrl from a session

Every terminal of a session has two variables:

- `KTRLR_SESSION`: the session's id with its machine, such as `local/s-1a2b`. Commands that act for "me" use it: `task next --assign`, `ask create`, `drive init`, `drive show`, `review put`.
- `KTRLR_TOKEN`: a secret that proves the call comes from that session's own terminal. `ktrl session end` needs it.

Ids name their machine: `local/t-1a2b` is a task here, `box/t-1a2b` a task on `box`. Give a qualified id to any command and it runs on that machine; a bare id means this machine. Lists merge every machine, and create commands take `--machine`.

## Drive other sessions

An orchestrator agent starts sessions, reads them and talks to their agents:

```sh
ktrl session create api-auth --remote git@github.com:acme/api.git --prompt "Add rate limits to the login endpoint" --wait
ktrl session list
ktrl session read api-auth --lines 50
ktrl session send api-auth "Run the tests and fix what fails" --wait
ktrl session wait api-auth web-export --until ready --timeout 600
```

- `session list` gives each agent's status (`working`, `blocked`, `done`, `idle`), its context use, its input box, git state and pull request.
- `session send` types the text and presses Enter. It waits while a person has an unsent draft in the box and refuses a blocked agent unless you add `--force`. `--if idle` types only when the agent is idle, and `--wait` returns when the agent finishes the turn.
- `session wait` sleeps until one of the sessions reaches a status. `ready` means idle or done. Use it instead of polling `session list`.
- `--key esc` sends keys instead of text.

`ktrl terminal list`, `read`, `send` and `keys` do the same for any terminal, and `ktrl hc --session <session> <hc command>` runs any herdr-core command against a session's terminal on its machine.

## Split work with tasks

Tasks form a tree: an epic holds tasks, and a task can hold tasks. One agent plans the epic, and each worker takes the next task, does it and reports back:

```sh
ktrl task create "Ship CSV export" --type epic
ktrl task create "Write the CSV writer" --parent-id <epic>
ktrl task next <epic> --assign
ktrl task comment <task> "CSV writer done, tests in crates/export"
ktrl task update <task> --status done
```

Replace `<epic>` with the epic's id from the first command and `<task>` with the id `task next` answers. `task next` hands out the next leaf task that is open, with no unfinished children or blockers. With `--assign` it claims the task for the calling session (`KTRLR_SESSION`) and sets it in progress, or resumes one that session already has.

To build a whole tree in one call, pass JSON with `children` to `ktrl task create --input tree.json`. See the [Tasks ops](../docs/ktrl-protocol.md#tasks) for every field.

## Keep shared records

`ktrl kv` stores small JSON records under a namespace and a key, on one machine. Agents and mods use it for shared state: a lock, a lease, a setting a script reads.

```sh
ktrl kv set acme.deploy lock '{"by": "api-auth"}' --version 0
ktrl kv get acme.deploy lock
ktrl kv list acme.deploy
ktrl kv delete acme.deploy lock --version 1
```

Each record has a version. `--version` writes only when the record is at that version now (0 for a key never written), else the call fails as a conflict and changes nothing. That makes a claim safe between two agents: the second `set --version 0` gets exit code 4. Namespaces use lowercase letters, digits, `.`, `_` and `-`, and should start with something of yours (`acme.`). `--machine box` keeps the record on another machine. Mods read the same records with `daemonCall("kv.get", {ns, key})`.

## Write documents to Drive

Drive is where agents keep plans, research and notes as Markdown or HTML files, one project per repo. Link a checkout to its Drive project once, and files written under `.hive/` land in Drive:

```sh
ktrl drive init
```

From a session, it links the session's checkout; outside a session, the git checkout around the current folder, for the `<owner>/<repo>` of its `origin` remote. A second run changes nothing. Add `ktrl drive init` to a repo rule's `setup` in `daemon.json` to give every session the link.

Other Drive commands an agent uses:

```sh
ktrl drive path
ktrl drive show plans/export.md
ktrl drive projects
ktrl drive comments local/drive/acme/api plans/export.md
```

- `drive path` prints the project folder's path, for `cd "$(ktrl drive path)"`.
- `drive show` opens a document beside the calling session in every running ktrlr window, as a background tab marked unseen.
- `drive comments` reads the comments a person left on a document.

A project's folder is a path on its own machine. Do not open it from another machine: use `ktrl drive read` with the project id instead.

## Ask the person

To have the person pick before you go on, ask with 2 to 8 options:

```sh
ktrl ask create "How should tags be stored?" --option "Join table::easy to filter" --option "JSON column"
```

The person sees the question as a card in the Conversation view, a strip over your terminal and a row in the bell, and can answer from any of them. `ktrl ask create` waits until they answer and prints the picked labels and any text they typed. The MCP tool `ask_create` waits 50 seconds and then answers `pending`: call `ask_wait` with the id to keep waiting.

To tell the person something without waiting for an answer:

```sh
ktrl notify --title "CSV export is ready for review" --body "All tasks in the epic are done"
```

`--level needs` marks it as needing them to act. Use it only for that.

## Drive the window

`ktrl` talks to the daemon. To change what the window shows, use `ktrlr`:

```sh
ktrlr --skill
ktrlr status
ktrlr commands
ktrlr do drive.open --project local/drive/acme/api --path plans/export.md
```

`ktrlr --skill` prints the agent manual for the window, `ktrlr commands` lists every command with its arguments (it works without a window), and `ktrlr do` runs one in the open window. The [Commands](../docs/commands.md) reference lists them all.

## Find the op you need

```sh
ktrl --help
ktrl task next --help
ktrl ops
ktrl events --topic sessions
```

`ktrl <noun> <verb> --help` describes a command and every flag. `ktrl ops` prints the whole catalog as JSON: each op's name, summary, guidance, toolset, layer and input and output schemas. `ktrl events` prints the daemon's events as JSON lines, for a script that reacts to changes. The [ktrl daemon protocol](../docs/ktrl-protocol.md) documents the socket, the ops and the events for your own client.

## Commands on this page

| Command | What it does |
| --- | --- |
| `ktrl agent wire <agent>` | Give an agent's sessions the MCP server (`--mcp`) and skills (`--skills`). |
| `ktrl agent detect <agents...>` | Which agents a machine has, and their wiring. |
| `ktrl mcp [--tools <toolsets>]` | Serve ops as MCP tools on stdio. |
| `ktrl session list\|read\|send\|wait` | Watch and steer sessions and their agents. |
| `ktrl task create\|next\|comment\|update` | Plan work and hand it out. |
| `ktrl kv set\|get\|list\|delete` | Shared JSON records with versions. |
| `ktrl drive init\|path\|show\|comments` | Link a checkout to Drive and work with its documents. |
| `ktrl ask create\|wait` | Ask the person a question with options. |
| `ktrl notify` | Raise a notification. |
| `ktrl ops`, `ktrl events` | The op catalog and the event stream. |
| `ktrlr do`, `ktrlr --skill` | Drive the window. |

## Related

- [How ktrlr works](../concepts/how-ktrlr-works.md)
- [The ktrl daemon protocol](../docs/ktrl-protocol.md)
- [Commands](../docs/commands.md)
- [Set up with an agent](../start/setup-with-an-agent.md)
- [Memories](../guides/memories.md)
