# The ktrl daemon protocol

The ktrl daemon is a backend for any client, not only the ktrlr app. It keeps tasks today, and Drive and machines later. It serves them in three ways:

- A JSON-RPC wire protocol on a local socket, described here.
- The `ktrl` command line: one subcommand per op.
- MCP tools through `ktrl mcp`.

All three come from one op catalog. `ktrl ops` prints it, and [`api/ktrl-ops.json`](../api/ktrl-ops.json) is the checked-in copy. This page and that file are the public surface. Versioning (below) says what may change.

The wire format is a subset of [herdr-core's](https://github.com/herdrdev/herdr-core) plain mode (`schema/README.md` there). A client that speaks to herdr-core already knows its shape.

## Connecting

The daemon listens on a Unix socket:

| What | Where |
| --- | --- |
| Socket | `$KTRLR_SOCKET`, else `$XDG_RUNTIME_DIR/ktrlr/daemon.sock`, else `<state>/run/daemon.sock` |
| State | `$KTRLR_DATA_HOME`, else `$KTRLR_APP_HOME/data`, else `$XDG_DATA_HOME/ktrlr`, else `~/.local/share/ktrlr` |
| Config | `$KTRLR_APP_HOME`, else `$XDG_CONFIG_HOME/ktrlr`, else `~/.config/ktrlr` |

With `KTRLR_DATA_HOME` or `KTRLR_APP_HOME` set, the socket defaults to `<state>/run/daemon.sock` even when `XDG_RUNTIME_DIR` is set. That keeps a test or experiment daemon, and a scratch app's, apart from the real one.

There are two other ways in:

- Every `ktrl` op starts the daemon when none answers. `ktrl daemon status` and `ktrl daemon stop` do not. A socket client that finds no daemon can run `ktrl daemon run` detached, or any `ktrl` op once.
- `ktrl daemon stdio` relays stdin and stdout to the socket and starts the daemon when needed. That gives the same protocol over a pipe or `ssh host ktrl daemon stdio`.

The daemon runs on macOS and Linux. On Windows `ktrl` builds, but the daemon reports `unavailable`.

## Messages

- **Framing.** JSON-RPC 2.0, one UTF-8 JSON object per line, with no length header and no batches. A line may be at most 16 MiB; a longer one is a `parse_error` and closes the connection.
- **Requests and notifications.** Params go by name. Missing or `null` params count as `{}`. An object with `method` and an `id` key is a request, even when the id is `null`, and gets one reply. `method` without `id` is a notification and gets no reply.
- **One at a time.** A connection handles one request at a time, in order. Open more connections for parallel calls.

Errors use herdr-core's shape. `hint` is always present, and empty when there is none:

```json
{"jsonrpc":"2.0","id":7,"error":{"code":-32000,"message":"no task t-abc12345","data":{"kind":"not_found","hint":""}}}
```

| code | `kind` | when |
| --- | --- | --- |
| -32700 | `parse_error` | the line is not JSON, or is too long |
| -32600 | `invalid_request` | not a JSON-RPC object, or a call before `hello` |
| -32601 | `unknown_method` | no such method |
| -32602 | `invalid_params` | params do not fit the method's input schema |
| -32603 | `internal` | the daemon failed; its log has the cause |
| -32000 | `invalid` | the input fits the schema but breaks a rule, for example an empty title |
| -32000 | `not_found` | an id names nothing |
| -32000 | `conflict` | the change would break an invariant, for example a blocker cycle |
| -32000 | `unavailable` | the daemon or a resource it needs is not there |
| -32000 | `unsupported_generation` | `hello` asked for another protocol generation |

Branch on `kind`, not on `code` or `message`. `ktrl` turns kinds into exit codes:

| Kind | Exit code |
| --- | --- |
| `invalid`, `invalid_params` | 2 |
| `not_found` | 3 |
| `conflict` | 4 |
| `unavailable` | 5 |
| anything else | 1 |

## `hello`

The first call on every connection. Any other call before it fails with `invalid_request`.

```jsonc
// params, all optional
{ "generation": 1, "client": "acme-board 0.3", "caller": "sess-42" }
// result
{ "generation": 1, "version": "0.1.0", "features": ["events", "tasks"],
  "methods": ["daemon.status", "daemon.stop", "events.subscribe", "hello", "task.comment", "task.create", "..."] }
```

- `generation`: send the generation you were written for. A daemon that does not speak it fails with `unsupported_generation`, and the hint names the one it speaks. Leave it out to skip the check.
- `caller`: who this connection acts for. Ops that assign work (`assign` on `task.create`, `task.update` and `task.next`) use it. `ktrl` and `ktrl mcp` send `$KTRLR_SESSION`. It is any string the client chooses. The daemon does not look it up.
- `methods` and `features`: read them to see what this daemon offers. There is no negotiation round.

## Ops

Each op in the catalog is a method with the same name, for example `task.create`. Its params are the op's input object and its result is the op's output, both described by the JSON Schemas in `api/ktrl-ops.json`. Each op also has:

- **layer.** `core` ops are domain-agnostic: tasks today, Drive and machines later. `agent` ops, still to come, are specific to coding agents: sessions as checkouts, agent workspaces and status. Core never depends on the agent layer, so a client can use core alone.
- **toolset.** A group such as `tasks`. `ktrl mcp --tools` selects toolsets or whole layers.
- **effect.** `read` or `write`.

### Tasks

Items form a tree: an epic holds tasks, and a task can hold tasks. `repo` and `session_id` are optional, and nothing assumes the caller is a coding agent.

| Method | What it does |
| --- | --- |
| `task.create` | Create an epic, or a task under a parent |
| `task.list` | List items. The default status filter is `open`, and `status: "all"` lists everything |
| `task.show` | One item with its comments, oldest first |
| `task.update` | Status, title, description, assignment, tags, blockers, props: all in one transaction |
| `task.comment` | Add a comment |
| `task.next` | The next leaf task that is ready. With `assign`, claim it for the caller |

An item:

```json
{ "id": "t-k3j9x0ab", "type": "task", "status": "open", "title": "Write the parser", "desc": "",
  "epic_id": "t-8d0xk2la", "parent_id": "t-8d0xk2la", "session_id": "", "repo": "",
  "tags": [], "props": {}, "blocked": false, "blocker_ids": [], "depth": 1,
  "created_at": "2026-12-04T21:00:00.123456789Z", "updated_at": "2026-12-04T21:00:00.123456789Z" }
```

- **Derived fields.** `blocked` is true while the item has an unfinished child or an unfinished blocker. `blocker_ids` lists the unfinished blockers. The daemon computes both, so clients never walk the tree themselves.
- **Comments** look like `{ "id": "tc-...", "item_id": "t-...", "message": "...", "props": {}, "created_at": "..." }`.
- **Timestamps** are RFC 3339 in UTC with nanoseconds.

### Props

Items and comments carry `props`, a JSON object for your own data. The daemon stores it, returns it and sends it on events, and never reads it.

- Namespace your keys, for example `"acme.priority": 2`, so clients don't collide.
- `task.create` and `task.comment` store the object you give.
- `task.update` merges top-level keys: a key with a value replaces the stored value, and a key set to `null` is removed. Nested objects are replaced whole.
- There is no filtering on props yet.

## Events

`events.subscribe` turns a connection into a stream of notifications:

```jsonc
// params: empty or missing topics means every topic
{ "topics": ["tasks"] }
// result: the state now, and the seq it is current at
{ "seq": 41, "snapshot": { "tasks": [ /* every item, all statuses, oldest first */ ] } }
```

After the reply, the connection carries only notifications. Lines you send are read and ignored. Close the connection to unsubscribe.

```jsonc
{"jsonrpc":"2.0","method":"event","params":{"seq":42,"type":"task.created","data":{ /* item */ }}}
{"jsonrpc":"2.0","method":"event","params":{"seq":43,"type":"task.updated","data":{ /* item */ }}}
{"jsonrpc":"2.0","method":"event","params":{"seq":44,"type":"task.comment.created","data":{ /* comment */ }}}
{"jsonrpc":"2.0","method":"heartbeat","params":{"seq":44}}
{"jsonrpc":"2.0","method":"missed","params":{"seq":57,"snapshot":{"tasks":[ /* ... */ ]}}}
```

- **Applying events.** Each event carries the whole item or comment. Replace the item with that id. One write can send several events: an epic set to `done` updates every unfinished item under it, and a new child updates its parent's `blocked`.
- **seq.** It rises by one for each event across all topics. It starts again when the daemon restarts, so take a fresh snapshot after you reconnect.
- **heartbeat.** It comes every 15 s while nothing else is sent.
- **missed.** It replaces events a slow subscriber lost. Each subscriber has a queue of 1024 lines. When it fills, the daemon drops the queue and sends `missed` with a fresh snapshot. Replace your state with it, and drop any event whose `seq` is not above the snapshot's.
- **Write timeout.** A subscriber that does not read for 30 s is disconnected.

## Daemon methods

- `daemon.status` returns `{ version, pid, socket, data_home, config_home, started_at }`.
- `daemon.stop` replies `{}`, then closes every connection and exits.

`ktrl` and the ktrlr app share one version with the daemon. Each stops and restarts a daemon that is older than itself, so a client never talks to a daemon that lacks its ops. A newer daemon is kept: it speaks the same generation, and other clients may need it. The app says so in its status.

## Config

`<config>/daemon.json` is optional. Today it has one key: `log`, a [tracing filter](https://docs.rs/tracing-subscriber/latest/tracing_subscriber/filter/struct.EnvFilter.html) that defaults to `info`. The daemon applies edits live. A bad edit keeps the last good config and writes the reason to `<config>/daemon.error`, and the next good edit removes that file.

## MCP

`ktrl mcp [--tools tasks,core]` serves the catalog as MCP tools on stdio.

- **Tools.** Each tool is an op with `.` replaced by `_` (`task_create`). It has the op's input schema, and `annotations.readOnlyHint` for read ops. For protocol `2025-06-18` it also has `title`, `outputSchema` and `structuredContent`. Older versions (`2025-03-26`, `2024-11-05`) get the text result only.
- **Errors.** A daemon error comes back as a tool result with `isError: true` and the text `<kind>: <message>`, so the model can read it and correct its call.
- **Caller.** The MCP process's `KTRLR_SESSION` is the caller for every call.

Register it with an MCP client like any stdio server, for example `claude mcp add ktrl -- ktrl mcp --tools tasks`.

## Versioning

The protocol generation (`ktrlr_proto::GENERATION`, sent in `hello`) is the compatibility contract. Within a generation the surface only grows:

- **Keeps the generation:** new methods, new ops, new optional input fields, new output fields, new event types and new error kinds. Clients ignore what they do not know.
- **Moves the generation:** removing or renaming a method, an op, a field or an event type, making an optional input required, or changing the meaning or type of an existing field.

`api/ktrl-ops.json` locks the catalog. A test fails on any change to it until `just ops-update` writes the new copy, so every change shows in a diff and someone reviews it against these rules. The wire messages on this page change only with the generation.
