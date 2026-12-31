---
title: Use ktrlr from an agent
description: Drive sessions, tasks, Drive and the window from an agent or a script with the ktrl CLI and its MCP server.
---

# Use ktrlr from an agent

Everything the ktrlr window does goes through the ktrl daemon. Agents and scripts make the same calls.

## How agents reach ktrlr

| Way in | Use it from | Example |
| --- | --- | --- |
| `ktrl <noun> <verb>` | A shell, a script, an agent that runs commands | `ktrl task list` |
| `ktrl mcp` | An agent that takes MCP servers | the tool `task_list` |
| The daemon socket | Your own client, in JSON-RPC | the op `task.list` |

Every command answers one JSON line. An error goes to stderr as JSON with a `kind`, a `message` and often a `hint`. `ktrl` exits with 2 (bad input), 3 (not found), 4 (conflict) or 5 (unavailable).

`ktrl` is on every machine ktrlr runs on, at `~/.local/bin/ktrl`.
## Give your agents the tools and skills

ktrlr can start each session of an agent with the `ktrl` MCP server and ktrlr's skills. The welcome offers this (**ktrl tools** and **Skills**), and so does `/setup`. From a terminal:

```sh
ktrl agent wire claude --mcp true --skills true
ktrl agent wire codex --mcp true
ktrl agent wire pi --skills true
```

Claude Code takes both. Codex takes only the MCP server. pi takes only skills. The setting goes into `agent_wiring` in that machine's `daemon.json` (`--machine box` for another machine). A custom driver, or an agent that already has `agents.settings.<name>.wire`, gets it there instead, and that key wins. It applies at each session's next start.

ktrlr adds flags to the agent's command line and writes the files they name under `wiring/` in the data folder. It never writes to `~/.claude`, `~/.codex` or `~/.pi`, so an agent you start outside a ktrlr session gets nothing. To check an agent:

```sh
ktrl agent detect claude codex pi
```

### Use the MCP server elsewhere

`ktrl mcp` runs an MCP server on stdio. Add it to an agent's MCP config:

```json
{"mcpServers": {"ktrl": {"command": "ktrl", "args": ["mcp"]}}}
```

A tool is named for its op with `_` for `.`: `task.create` is `task_create`. Claude Code shows it as `mcp__ktrl__task_create`, or `mcp__plugin_ktrlr_ktrl__task_create` in a wired session.

### Pick the tools it lists

Without `--tools`, `ktrl mcp` lists the default set. It holds the tools a session agent uses on most turns:

| Job | Tools |
| --- | --- |
| Tasks | `task_show`, `task_list`, `task_next`, `task_create`, `task_update`, `task_comment` |
| Sessions | `session_list`, `session_show`, `session_read`, `session_send`, `session_wait` |
| Ask the person | `ask_create`, `ask_wait` |
| Memories and Drive | `memory_recall`, `drive_show` |
| Every other op | `op_search`, `op_call` |

The default set is about 6.5k tokens of tool definitions. All ops are about 76k. Claude Code keeps `ask_create`, `ask_wait` and `op_search` loaded when it defers other tools.

`op_search` finds an op from a few words or its name, such as `memory.add`, and gives its input schema. `op_call` calls that op with its input. The result and the errors are the same as for a listed tool. So an agent can use every op from any list.

To list other tools, name toolsets, layers, `default` or `all`:

```sh
ktrl mcp --tools all
ktrl mcp --tools default,memories
ktrl mcp --tools tasks,sessions
```

Every list also has `op_search` and `op_call`. The toolsets are `actions`, `ask`, `cloud`, `drive`, `glossary`, `inbox`, `kv`, `machines`, `memories`, `pieces`, `plugins`, `reviews`, `runs`, `sessions`, `tasks`, `terminals`, `workflow` and `workspaces`. `--tools` also takes a layer, `core` or `agent`, as `ktrl ops` gives it. `core` ops work for any client. `agent` ops are about coding agents.

## Skills

A wired session agent gets:

| Skill | What it covers |
| --- | --- |
| `ktrl-<toolset>` | One per toolset, such as `ktrl-tasks`: every command in it. |
| `ktrlr-render` | The fences ktrlr draws: `ktrlr-chart`, `mermaid`, `ktrlr-tree`, `ktrlr-calls`, `ktrlr-forge`. |
| `ktrlr-mcp` | A map of the MCP tools. Only with the MCP server. |

The Ktrlr agent workspace gets the package `ktrlr:ktrlr`:

| Skill | What it covers |
| --- | --- |
| `setup` | `/setup`, the guided first run. See [Set up with an agent](../start/setup-with-an-agent.md). |
| `ktrlr-setup` | Config folder, `settings.json`, `features.json`, `programs.json`, herdr-core. |
| `ktrlr-layouts` | Spaces, tabs, layouts, themes, fonts, pane frames. |
| `ktrlr-keys` | `keys.json` and app commands. |
| `ktrlr-mods` | Writing and checking mods. |
| `ktrlr-plugins` | Collections, `plugin.yaml`, workspaces, workflows, jobs, installs. |
| `ktrlr-daemon` | `daemon.json`, machines, sessions, tasks, memories, Drive, inbox, `ktrl`. |
| `ktrlr-remote-access` | Terminals from a phone or another computer. |
| `ktrlr-mcp`, `ktrlr-render` | As above. |

Each `ktrlr-*` config skill is a section of the [App and mod guide](../docs/guide.md). `ktrl workspace library` lists the packages that any workspace can take.

## Run ktrl from a session

Every terminal of a session has these variables:

- `KTRLR_SESSION`: the session's id with its machine, such as `local/s-1a2b`. Commands that act for "me" use it: `task next --assign`, `ask create`, `drive init`, `drive show`, `review put`.
- `KTRLR_TOKEN`: proves the call comes from that session's terminal. `ktrl session end` needs it.
- `KTRLR_VIEW`: `terminal`. The agent the Conversation View starts gets `KTRLR_VIEW=conversation` instead, with the same `KTRLR_SESSION`.

`KTRLR_VIEW` lets your own hooks add context for one view. ktrlr only sets it. This claude SessionStart hook in `~/.claude/settings.json` prints a file into the conversation only in the Conversation View:

```json
{
  "hooks": {
    "SessionStart": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "[ \"$KTRLR_VIEW\" = conversation ] && cat ~/.claude/conversation-view.md || true"
          }
        ]
      }
    ]
  }
}
```

Ids name their machine: `box/t-1a2b` is a task on `box`. A qualified id runs the command on that machine. A bare id means this machine. Lists merge every machine. Create commands take `--machine`.

## Drive other sessions

```sh
ktrl session create api-auth --remote git@github.com:acme/api.git --prompt "Add rate limits to the login endpoint" --wait
ktrl session list
ktrl session read api-auth --lines 50
ktrl session send api-auth "Run the tests and fix what fails" --wait
ktrl session wait api-auth web-export --until ready --timeout 600
```

- `session list` gives each agent's status (`working`, `blocked`, `done`, `idle`), context use, git state and pull request.
- `session read` gives the screen and the lines above it. An agent that fills the whole screen gives its screen only, because reading further back would scroll it under the person who types there.
- `session send` types the text and presses Enter. It waits while a person has an unsent draft. It refuses a blocked agent unless you add `--force`.
- `--if idle` types only when the agent is idle. `--wait` returns when the agent finishes the turn.
- `session wait` waits until a session reaches a status. `ready` means idle or done. Use it instead of polling.
- `--key esc` sends keys instead of text.
- A session with several agents needs `--agent <name>`, such as `--agent pi`, for `session read`, `session send` and `ktrl hc`. Without it the command fails and lists the agents. An agent that calls `ktrl` on its own session means itself.

`ktrl terminal list`, `read`, `send` and `keys` do the same for any terminal. `ktrl hc --session <session> <hc command>` runs a herdr-core command on a session's machine.

## Split work with tasks

One agent plans an epic. Each worker takes the next task, does it and reports back. Replace `<epic>` with the epic's id, and `<task>` with the id that `task next` answers:

```sh
ktrl task create "Ship CSV export" --type epic
ktrl task create "Write the CSV writer" --parent-id <epic>
ktrl task next <epic> --assign
ktrl task comment <task> "CSV writer done, tests in crates/export"
ktrl task update <task> --status done
```

`task next` hands out the next open leaf task with no unfinished children or blockers. With `--assign`, it claims the task for the calling session (`KTRLR_SESSION`) and sets it in progress. For a tree in one call, see [Tasks](../guides/tasks.md#add-tasks).

## Keep shared records

`ktrl kv` stores small JSON records under a namespace and a key, on one machine.

```sh
ktrl kv set acme.deploy lock '{"by": "api-auth"}' --version 0
ktrl kv get acme.deploy lock
ktrl kv list acme.deploy
ktrl kv delete acme.deploy lock --version 1
```

`--version` writes only when the record is at that version now (0 for a new key). Otherwise the call fails with exit code 4 and changes nothing. So the second `set --version 0` of two agents fails.

Namespaces use lowercase letters, digits, `.`, `_` and `-`. Start them with a name of yours (`acme.`). `--machine box` uses another machine. Mods read records with `daemonCall("kv.get", {ns, key})`.

## Write documents to Drive

Link a checkout to its Drive project once. Files written under `.hive/` then land in Drive:

```sh
ktrl drive init
```

In a session, it links the session's checkout. Outside a session, it links the git checkout around the current folder. A second run changes nothing. To link every session, add it to a repo rule's `setup` in `daemon.json`.

```sh
ktrl drive path
ktrl drive show plans/export.md
ktrl drive projects
ktrl drive comments local/drive/acme/api plans/export.md
```

- `drive path` prints the project folder's path.
- `drive show` opens a document beside the calling session in every running ktrlr window.
- `drive comments` reads the comments a person left on a document.

A project's folder is a path on its own machine. From another machine, use `ktrl drive read` with the project id.

## Ask the person

To have the person pick before you go on, ask with 2 to 8 options:

```sh
ktrl ask create "How should tags be stored?" --option "Join table::easy to filter" --option "JSON column"
```

`ktrl ask create` waits until the ask settles and prints it. The MCP tool `ask_create` waits 50 seconds, then answers `pending`. Call `ask_wait` with the id to keep waiting. If you end your turn instead, ktrlr sends you the answer as a message, as for `--wait 0` below.

Read `status`. Only `answered` is an answer. `replied` means the person sent words back: read `note`, and ask again only if you still need an answer. `cancelled` (skipped, or your session stopped or your agent closed), `expired` (nobody answered in time) and `withdrawn` (taken back) are never a yes. `settled_by` says who answered, replied to, skipped or withdrew the ask, when known.

A pending ask stays over a daemon restart, and a waiting `ktrl` waits for the daemon to come back. `--expires 3600` ends an ask that nobody answers within an hour. An ask with a session never expires without it. `ktrl ask withdraw <id>` takes back a question you no longer need answered.

If you can go on without the answer, ask with `--wait 0`. Then go on, or end your turn. Do not poll: `ktrl ask wait <id>` on your own ask says that you wait after all, and the person sees the question as one that holds you up. When the person answers or replies and you are idle, ktrlr sends you a message that starts with `Late answer to <ask id>`. It has each question, its answer and the note. Its first line says whether the person or another agent answered. You get no message for an ask that is cancelled, expired or withdrawn, or when the reply to `ktrl ask create` has no `answer_follows`, as for an ask about another session. `ktrl ask wait <id> --wait 0` reads the ask for up to 90 days after it settles. `--outlives-session` keeps a request open after your session ends. See [Reply and add context](../guides/conversation-view.md#reply-and-add-context) for `--recommend`, `--body` and `--link`.

Put several questions in one ask, not one ask each. The person gets one card that steps through them and answers all at once:

```sh
ktrl ask create --input - <<'EOF'
{"questions": [
  {"question": "How should tags be stored?", "header": "Storage",
   "options": [{"label": "Join table", "description": "easy to filter"}, {"label": "JSON column"}]},
  {"question": "Add a migration?", "options": [{"label": "Yes"}, {"label": "No"}]}
]}
EOF
```

The answer has `answers`, one entry per question in the order asked, with the picked labels in `picked` and typed text in `other`. The MCP tool takes the same `questions`.

## Post a card

To leave a result for the person to read later, post a card to your session's inbox:

```sh
ktrl inbox item post "CSV export is ready for review" --key csv-export
```

Say the outcome in the title, and never post progress. Name an inbox before the title only when the card matters outside the session. The person can open that inbox beside your session. See [A session's own inbox](../guides/inbox.md#a-sessions-own-inbox).

## Notify the person

To tell the person something without a wait:

```sh
ktrl notify --title "CSV export is ready for review" --body "All tasks in the epic are done"
```

`--level needs` marks it as needing action. Use it only for that. `--level error` says something failed and `--level success` says something worked; neither asks the person to act.

## Drive the window

`ktrl` talks to the daemon. To change what the window shows, use `ktrlr`:

```sh
ktrlr --skill
ktrlr status
ktrlr commands
ktrlr do drive.open --project local/drive/acme/api --path plans/export.md
```

`ktrlr --skill` prints the agent manual for the window. `ktrlr commands` lists every command, and works without a window. `ktrlr do` runs one in the open window. See [Commands](../docs/commands.md).

## Relay herdr-core

```sh
ssh box ktrl core stdio
```

`ktrl core stdio` connects stdin and stdout to the machine's herdr-core, in ktrlr's core session. A client that reaches the machine over ssh uses it to show that machine's terminals. The iPhone app does this.

The relay speaks herdr-core's own framed protocol (`hc connect`). It adds no op, and the daemon does not take part. It ends when either side closes. `KTRLR_HC` sets the `hc` binary and `KTRLR_HC_SESSION` sets the core session. If herdr-core is not installed, start the ktrlr app on the machine once.

## Find the op you need

```sh
ktrl --help
ktrl task next --help
ktrl ops
ktrl events --topic sessions
```

`ktrl ops` prints the whole catalog as JSON. `ktrl events` prints the daemon's events as JSON lines. For your own client, see the [ktrl daemon protocol](../docs/ktrl-protocol.md).

## Commands on this page

| Command | What it does |
| --- | --- |
| `ktrl agent wire <agent>` | Give an agent's sessions the MCP server (`--mcp`) and skills (`--skills`). |
| `ktrl agent detect <agents...>` | Agents on a machine, and their wiring. |
| `ktrl mcp [--tools <toolsets>]` | Serve ops as MCP tools on stdio: the default set, or `all`, or the toolsets you name. |
| `ktrl session list\|read\|send\|wait` | Watch and steer sessions. |
| `ktrl task create\|next\|comment\|update` | Plan and hand out work. |
| `ktrl kv set\|get\|list\|delete` | Shared JSON records with versions. |
| `ktrl drive init\|path\|show\|comments` | Link a checkout to Drive, and use its documents. |
| `ktrl ask create\|wait` | Ask the person a question. |
| `ktrl inbox item post` | Post a card to your session's inbox or a named one. |
| `ktrl notify` | Raise a notification. |
| `ktrl core stdio` | Relay stdin and stdout to the machine's herdr-core, for a client over ssh. |
| `ktrl ops`, `ktrl events` | The op catalog and the event stream. |
| `ktrlr do`, `ktrlr --skill` | Drive the window. |

## Related

- [The ktrl daemon protocol](../docs/ktrl-protocol.md)
- [Commands](../docs/commands.md)
- [Set up with an agent](../start/setup-with-an-agent.md)
- [Memories](../guides/memories.md)
