# The ktrl daemon protocol

The ktrl daemon is a backend for any client, not only the ktrlr app. It keeps tasks and coding sessions and reaches this machine's terminals today, and Drive and machines later. It serves them in three ways:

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

`data` may also carry `detail`: structured facts a client can act on. It is left out when there are none. A `conflict` from `session.recycle` and `session.delete` has the session's risk (below). An `unavailable` for a write that may have applied has `{ "op_id": "...", "may_have_applied": true }` (see Idempotency keys).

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
{ "generation": 1, "version": "0.1.0", "machine_id": "m-4k2j9x0ab7c1d3ef", "features": ["events", "runs", "sessions", "tasks", "terminals"],
  "methods": ["daemon.status", "daemon.stop", "events.subscribe", "hello", "task.comment", "task.create", "..."] }
```

- `generation`: send the generation you were written for. A daemon that does not speak it fails with `unsupported_generation`, and the hint names the one it speaks. Leave it out to skip the check.
- `caller`: who this connection acts for. Ops that assign work (`assign` on `task.create`, `task.update` and `task.next`) use it. `ktrl` and `ktrl mcp` send `$KTRLR_SESSION`. A session's terminals get the token `<machine_id>/<session id>` there, where `machine_id` is the owning daemon's id from `hello`. A daemon reads its own token as the bare session id, and refuses assign for a token that names another machine, so an environment that reaches another machine (ssh, `exec --on`) cannot act there. Any other string is a free name the client chooses, stored as given; the daemon does not look it up.
- `machine_id`: a random id the daemon makes once and keeps in its data home. A hub stores the id it saw for each machine name, and refuses a link whose id changed until `machine.connect` is told to accept it (see Machines). A daemon from before this field sends no id, and the hub shows it as `incompatible`.
- `methods` and `features`: read them to see what this daemon offers. There is no negotiation round.

## Ops

Each op in the catalog is a method with the same name, for example `task.create`. Its params are the op's input object and its result is the op's output, both described by the JSON Schemas in `api/ktrl-ops.json`. Each op also has:

- **layer.** `core` ops are domain-agnostic: tasks and terminals today, Drive and machines later. `agent` ops are specific to coding agents: sessions as checkouts with their agents, later agent workspaces and chats. Core never depends on the agent layer, so a client can use core alone. The test for a core op: a client that has nothing to do with coding agents would want it.
- **toolset.** A group such as `tasks`. `ktrl mcp --tools` selects toolsets or whole layers.
- **effect.** `read` or `write`.

### Tasks

Items form a tree: an epic holds tasks, and a task can hold tasks. `repo` and `session_id` are optional, and nothing assumes the caller is a coding agent.

| Method | What it does |
| --- | --- |
| `task.create` | Create an epic, or a task under a parent. `children` creates a tree under it in the same transaction: each child has a `title`, an optional `ref` and `blockers` naming refs of the call, and its own `children`; the answer adds `refs`, each ref with its task's id |
| `task.archive` | Archive a finished item with everything under it (all done or cancelled, else `invalid`). Archived items keep their comments, drop out of `task.list` unless `archived: true`, and come back with `task.restore`, a reopen, or a new task under them. The daemon archives finished root trees untouched for `tasks.archive_after` in daemon.json (default `7d`, or `never`) |
| `task.restore` | Bring an archived item back, with everything under it and every archived item above it |
| `task.list` | List items. The default status filter is `open`, and `status: "all"` lists everything |
| `task.show` | One item with its comments, oldest first |
| `task.update` | Status, title, description, assignment, tags, blockers, parent, props: all in one transaction. `parent_id` moves a task and its subtree under another epic or task of the same machine, keeping ids and comments; `depth` and `epic_id` follow. An epic cannot move, a parent inside the task's own subtree is `conflict`, and a parent on another machine is `invalid` |
| `task.delete` | Delete an item, its comments and its blocker links. An item with tasks under it is `invalid`. Answers `{id}` |
| `task.prune` | Delete every item whose status is in `status` (`done` and `cancelled` by default) and that was not updated for `older_than` (`90s`, `30m`, `12h`, `7d`; default `7d`), with its comments. An epic or parent goes only when every item under it goes too, and then after them; one with an item that stays stays itself. `dry_run` answers the list and deletes nothing. `machine` (default `local`) prunes another machine's items. Answers `{deleted, dry_run}`, children before their parent, and sends `task.deleted` for each |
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

### Terminals

Core ops over this machine's [herdr-core](https://github.com/herdrdev/herdr-core). The daemon runs the core the ktrlr app installs (`~/.local/share/ktrlr/bin/hc`, or `$KTRLR_HC`) in the app's core session (`$KTRLR_HC_SESSION`, else `ktrlr`), so it sees the same terminals as the app. It connects on first use; a core that is not there is `unavailable`.

| Method | What it does |
| --- | --- |
| `terminal.list` | Live terminals with their labels and status report. `label: ["k=v", ...]` narrows; `all` includes kept terminals whose program ended |
| `terminal.read` | The screen plus `lines` (default 200) of history, as text |
| `terminal.send` | Paste text and press enter. A program that reports `blocked` gets nothing unless `force`; `if` types only on that status, else it is a `conflict` and nothing is typed: `idle` or `working` is the program's own word, which core checks with the send; `done` (a finished turn nobody has looked at, by `ktrlr.seen` in docs/labels.md) or `ready` (idle or done) is the status people see, which the daemon checks before it sends with core's `if: "idle"`; `if_input_empty` types only when the program's input box (see Input box) shows empty on a screen read right before the send, and a screen with no box refuses too (core's own wait for a person's unsent draft covers keys typed after that read), and the conflict's `data.detail` is the box when it holds text; `wait` answers when the turn ends (up to `timeout`, default 180 s) |
| `terminal.keys` | Press keys in order, in core's names (`enter`, `esc`, `ctrl+c`) |

`report` is the program's own OSC 7501 record (`state`, `app`, `kind`, `msg`), as it sent it. `turn` rises each time the program stops working.

### Sessions

Agent ops. A session is a folder on this machine plus the core terminals labeled `ktrlr.session=<id>` (or labeled `ktrlr.space=<id>` with no `ktrlr.session`, see `labels.md`): an agent (default `claude`) and named shells. The daemon stores the record; terminals and status are read live from core.

| Method | What it does |
| --- | --- |
| `session.create` | Clone `remote` into the daemon's data folder (reusing a recycled clone of the same repository after a pull), or with `clone: "worktree"` add a git worktree on a new branch `ktrlr/<slug>-<id>` from `origin/<default>` of one shared clone per repository (`repos/.base/<host>/<path>`, fetched on each create), or use the folder at `path` as it is. `clone` (`full` or `worktree`) defaults to the repository's `clone` in `daemon.json`, else `full`. Then start the agent (`agent`, `prompt`, or `no_agent`) and the shells (`terminal: [names]`, default `["shell"]`). The input is checked and the name taken first, and those errors answer at once. Then the call saves the session as `creating`, starts a `session.create` run and answers with the session: `state: "creating"` and its `run_id`. The checkout and the terminals follow as steps of the run (`Clone` or `Refresh clone`, or `Fetch` and `Add worktree`, then `Start terminals`; a folder given by `path` has only the last). The session becomes `active`, or `failed` with the error in the run. With `wait: true` (`--wait`) the call holds until the run ends and answers the active session, or the error that failed it (`unavailable` for git or a terminal that did not start), as a create did before it was async. `sessions` (instead of `name` and the other single-session fields) creates a list in one call, see Batch create below. `workspace` (a workspace id, `<machine>/workspace/<key>`) makes a chat instead: kind `chat`, no repository, no clone and no run. The hub routes it by the workspace's machine, and the call answers the active session with one agent terminal that runs the workspace's command in its folder. It is `invalid` with `remote`, `path`, `clone`, `agent`, `no_agent` or `terminal`, or with a `machine` that is not the workspace's |
| `session.list` | Sessions with their terminals and status. `state` (default: every state that holds a name, `active`, `stopped`, `creating` and `failed`; or one of those, `recycled`, `corrupted` or `all`), `repo`, `tags` and `machine` narrow it. It merges every linked machine and answers `{ sessions, machines }` (see Routing session ops). `tags` (`--tags a --tags b`, or `--tag`) keeps the sessions that carry every given tag, compared case-insensitively |
| `session.show` | One session. Without `session`: the caller's own session (its `hello` caller, no token needed for a read), else the active or stopped session whose checkout holds `cwd`, a folder on this machine (the deepest one when checkouts nest); `ktrl` sends its working directory as `cwd`. Neither, or no session there, is `invalid` |
| `session.update` | Rename a session, change its `props` (given keys merge, a `null` value removes the key, the rest stay) and its tags: `add_tags` join first, then `remove_tags` leave (`--add-tag`, `--remove-tag`). A tag already there keeps its spelling and one that is not there is ignored. A bad tag is `invalid` and nothing changes. Emits `session.updated` |
| `session.stop` | End an active session's terminals and mark it `stopped`. Its checkout and record stay and it keeps its name. Any other state, `creating` and `failed` included, is a `conflict`. Emits `session.updated` |
| `session.start` | Start a stopped session again: its agent and shells (what `session.create` was given, minus the prompt) in the same checkout, with the same labels and environment, and mark it `active`. A session that is not `stopped`, or whose checkout folder is gone, is a `conflict` (the hint says to delete it). Emits `session.updated` |
| `session.risk` | What a recycle or delete of the session's checkout would lose: the risk below, plus `session` and `owned`. `owned: false` is a folder given by `path`: nothing resets or deletes it, so the risk is only information. A chat has no checkout: it answers empty lists, `owned: false` and a `reason`, so a delete asks the same way for every kind |
| `session.open` | Start one terminal in an `active` or `stopped` session, in its checkout with its labels and `KTRLR_SESSION`, and mark a stopped session `active`. `terminal` is `agent` (the session's agent command, else `claude`; no prompt), `shell` (a new shell, named `shell`, then `shell-2`, `shell-3`: unique among its terminals) or the name of a terminal the session was created with (an unknown name is `not_found`). Any other state, or a stopped session whose checkout folder is gone, is a `conflict`. `argv` runs that command instead (`terminal` then only names the terminal, made unique the same way; `role` `agent` or `shell`, default `shell` with argv). `tab` sets the `ktrlr.tab` label (default `<session>:<name>`) and `size` (`{cols, rows}`) the first size. Answers when the terminal has started: `{ "session": <view>, "terminal": <core address, machine-qualified as the view's terminals are> }`. Emits `session.updated`. `session.start` starts every launch terminal at once |
| `session.recycle` | Allowed from `active` or `stopped`; `creating` and `failed` are a `conflict`. `force` (default false) goes on although the checkout has work at risk. Without it, a checkout the daemon made that has uncommitted or unpushed work fails with a `conflict` whose `data.detail` is the risk, and changes nothing: no run is started. Then the work runs as a `session.recycle` run linked to the session, and the call answers when it ends. The steps are `Stop terminals`, then `Reset clone` or `Remove worktree` (a `path` folder has only the first), and the session ends `recycled`. If the run fails the call answers its error and the run stays to read, with the git output in its log. A clone the daemon made is reset to the remote's default branch (`fetch`, `checkout -f`, `reset --hard`, `clean -fd`), and the next session of that repository reuses it. A last step, `Cap idle clones`, deletes the oldest recycled clones of that repository above `max_idle_clones` in daemon.json (default 5), as `session.delete` does; its failure shows on the step and the recycle still succeeds. A worktree session's worktree and branch are removed instead, unpushed commits included, and it is never reused. A `path` folder is never checked or reset |
| `session.delete` | Any state except `creating`, which is a `conflict` (cancel its run with `run.cancel`, or wait). A `failed` session is deleted with the partial checkout of its create. The same risk check and `force` as `session.recycle`; a partial checkout that is not a valid repository has no risk. Then end its terminals, remove the checkout the daemon made (a full clone's folder, or a worktree and its branch), forget the record, free the name, and emit `session.deleted` with `{id}`. A `path` folder is never touched, only forgotten. Answers `{id, removed}`: `removed` is true when a folder was removed |
| `session.prune` | `session.delete` without `force` for every session in one of `state` (`recycled` by default; `failed` and `corrupted` on request) that was not updated for `older_than` (default `7d`). `active` and `stopped` sessions are never pruned. A session the delete refuses (work at risk) stays and is listed in `skipped` as `{id, error}`. `dry_run` answers the list and deletes nothing. `machine` (default `local`) prunes another machine's sessions. Answers `{deleted, skipped, dry_run}` |
| `session.read` | `terminal.read` on the session's agent, or on `terminal` by name. For an agent it adds `input`, its input box on that screen (see Input box), else `null` |
| `repo.list` | Repositories a session can start in: the `repos` entries of `daemon.json`, the direct children of its `workspaces` folders that hold a `.git`, and the checkouts of stored sessions, one per remote (`remote`, `name` as owner/repo, `path`, `source` of `workspace`, `config` or `session`, `last_used`). A repository with no origin has an empty `remote`. Newest `last_used` first, then the rest by name. The folders are scanned on every call |
| `repo.info` | Reads with git, on `machine` (default `local`; the hub forwards it there), which repository a folder `path` is in, and answers `{ machine, path, status, top, branch, common_dir, origin, ahead, behind }`. `status` is `repo` (also for a repository without commits), `folder` (git says it is no repository) or `unknown` (git could not say: ask again later). `common_dir` is the same for a main checkout and its linked worktrees. `branch` is null on a detached HEAD. `ahead` and `behind` count the branch against its upstream and are null when it has none |
| `repo.status` | Reads with git, on `machine` (default `local`; the hub forwards it there), the changed files of the repository a folder `path` is in, without writing under `.git`. Answers `{ machine, path, state, root, has_head, entries, total, limited }`. `state` is `repo`, `folder` (git says it is no repository) or `unknown`, as for `repo.info`; `root` is the repository's top folder. `entries` hold `{ path, xy, add, del, binary }` for at most 5000 files (`total` counts all, `limited` says some were cut); `xy` is git's two status characters, and untracked files are listed one by one. `counts` (default false) fills `add` and `del` for every entry (0 for an entry with no diff row) and `binary`, against `HEAD`, or the index plus the work tree when `has_head` is false. A failing `git status` is an error with git's message |
| `repo.diff` | Reads, on `machine`, the diff of `file` (relative to `path`, the repository's top folder). `whole` (default false) shows an untracked file as added lines read by the daemon; a `file` that is absolute or holds `..` is `invalid`. Otherwise the diff is against `HEAD` when `has_head` is set, else against the index. Answers `{ machine, kind, lines, added }`: `kind` is `text` (`lines` start at the first `@@`, at most 1500), `binary`, `unreadable` or `none` (git printed no hunk). `added` is set for a whole text file |
| `diff.changes` | Reads, on the session's machine (a `box/s-...` session routes there), what the session's checkout changed against a target, without writing under `.git`: `base` is `branch` (default: the work tree against where the branch left the remote's default branch, or the full ref `against`), `uncommitted`, `staged`, `unstaged`, `last_commit` or `commit` (`commit`, default HEAD). Answers `{ machine, session, unavailable, resolved, fallback, branch, default_branch, branch_available, head, commits, files }`. `resolved` is the target the read used: `branch` reads as `uncommitted` on the default branch or with no merge base, and `fallback` says why. `files` hold `{ path, old_path, status, additions, deletions, binary, staged }`; `staged` is `none`, `partial` or `all` for reads of the work tree. A chat, a session without a checkout or a folder that is no repository answers `unavailable` with the reason and nothing else |
| `diff.files` | Reads the rows of up to 200 `paths` from `diff.changes`, for the same target. Answers `{ machine, session, files }`, one per path in order: `{ path, state, version, hunks, error }`. `state` is `text` (`hunks` of `{ header, rows }`, each row `{ kind, old_line, new_line, text }`), `binary`, `truncated` (over 20,000 changed lines), `unavailable`, `gone` (no longer changed) or `error` (git's message in `error`); one file never fails the rest. `version` changes whenever the file's diff does |
| `diff.context` | Reads one changed `path` with every line as context and answers `{ machine, session, rows }` for lines `from` to `to` of the newer side, so a reader can show what lies between hunks |
| `diff.branches` | Answers `{ machine, session, refs }`: the checkout's full branch refs, local and remote, most recently committed first, at most 1000, for `diff.changes`' `against` |
| `review.put` | Writes, on the session's machine (`session` is `box/s-...` for another machine's; default: the caller's own session, taken only from a caller whose `KTRLR_TOKEN` proved it), an agent's review of the session's branch diff: `summary`, `author`, `agent` and `comments`. A comment is `{ path, kind (lines default, file), start_side (additions default, deletions), start_line, end_side, end_line, text, severity (issue, suggestion default, note) }`. Every put adds a review and never replaces one. The daemon reads the branch diff, checks that each file is in it and each run of lines is rows of it, and quotes the rows. A bad put stores nothing and lists every comment to fix in one `invalid` error; a session on the default branch is `invalid`. Limits: 200 comments, 8000 characters in a text or the summary, 200 quoted rows. Answers the review `{ id, machine, session, repo, author_kind, author, agent, author_session, head, target, summary, status (open), created_at, comments }`; each comment has `id`, `review`, `kind`, `path`, the lines, `quote`, `version` (the file diff's hash), `text`, `severity` and `status` (open, sent, accepted, dismissed). `agent` and `author_session` come from a caller this daemon proved; a put the hub forwarded from another machine carries the `agent` input and no `author_session`. Review and comment ids are `rv-...` and `rc-...`, qualified as `box/rv-...` |
| `review.list` | Reads reviews, newest first, each with its comments: of one `session`, or of a `repo` (`owner/repo`, the session's repo when the review was written) on every machine, or on `machine`. Narrow with `status` (draft, open, sent, dismissed), `author` and `limit` (default 50, at most 500). Reviews are never deleted, so this is the history. Answers `{ reviews, machines }` |
| `review.state` | Reads, on the session's machine, `{ machine, session, draft, open, viewed, unseen }`: the agent reviews that are still open, oldest first; the files marked viewed; and whether an open agent review is newer than the last time the person looked |
| `review.clear` | Writes: dismisses the session's open agent reviews (only `author`'s when given) with their open comments, and answers `{ machine, session, cleared }`. Nothing is deleted |
| `review.seen` | Writes: records that the person looked at the session's reviews now, and answers the session's state. `unseen` is then false until a newer open agent review arrives; `review.changed` follows only when `unseen` was true |
| `review.dismiss` | Writes: dismisses one `comment` or one `review` of the session (exactly one), and answers the session's state. A review with comments ends when none is open. A comment or review id of another machine than the session's is `invalid` |
| `review.comment` | Writes, on the session's machine, a person's comment into the session's one draft (`status: draft`, `author_kind: human`), started by the first comment, and answers the session's state. `kind` is `lines` (default: `path`, `start_side`, `start_line`, `end_side`, `end_line`, as in `review.put`), `file` (`path`) or `review` (the changes as a whole). The lines count in the diff that `base`/`against`/`commit` name (as `diff.changes` takes them); the daemon quotes the rows and keeps the resolved target on the comment as `target`. `version` (from `diff.files`) refuses a file whose diff changed since with `conflict`. `parent` replies to an open comment of an open agent review in the session and takes its file and lines (`not_found` for another session's, `conflict` for one no longer open). `id` edits a draft comment's `text` only. Dismissing an agent comment or review deletes the unsent replies to it |
| `review.uncomment` | Writes: deletes the unsent draft `comment` of the session and answers the session's state. The draft goes with its last comment |
| `review.send` | Writes: formats the draft's comments, every open agent comment (led by `author (severity):`, with each reply under it as `My reply:`) and an optional `note` (first, not stored) as the `# Code Review Feedback` text, types it into the session's agent (or `terminal`, or the agent of `to`, a session on the same machine; another machine's is `invalid`) as `session.send` does, then marks the comments `sent`, ends agent reviews with none open and ends the draft as `sent`. A draft comment written while the text was typed stays in a new draft. Answers `{ machine, session, address, sent, text }`. An agent `blocked` on a prompt is a `conflict`. Nothing to send is `invalid`. When the text cannot be typed nothing changes and the error carries it in `data.detail.text` |
| `inbox.list` | Reads the inbox of the home machine: `{ machine, sheets, inboxes, sources }`. A sheet is `{ id, name, error }`, an inbox `{ id: "<sheet>/<node>", machine, sheet, node, title, folder, unread, open }`, a source `{ id, machine, sheet, node, kind, last_poll_at, error }`. Without `machine` the hub's `inbox.home` decides |
| `inbox_item.list` | Reads one `inbox`'s items, newest first by `last_event_at`: `limit` (default 100, at most 500) and `before`, the `next` of the last answer. Each item has its qualified `id`, `title`, `url`, `kind`, `state`, `unread` (newer than the inbox's mark) and `payload`. Answers `{ machine, inbox, items, next }` |
| `inbox_item.show` | Reads one `item` with `key_kind`, `key_scope`, `key_id`, its times, `payload` and `inboxes`. An id with a machine part (`box/i-1a2b3c4d`) picks the machine; naming another in `machine` is `invalid` |
| `inbox.seen` | Writes: moves an inbox's seen mark to `up_to` (ms, default now), sends `inbox.changed`, and answers `{ machine, inbox, seen_up_to, unread, open }` |
| `inbox.refresh` | Writes: tells the poller to read the sources of a `sheet`, or of the sources that feed an `inbox`, or every source, now. Answers `{ machine, sources }` before the poll runs |
| `repo.commit` | Writes, on `machine`: `git add -A` and `git commit -m message` in `path`, the repository's top folder. `message` must not be empty. Answers `{ machine, path }`. A failing git (nothing to commit, a hook) is a `conflict` carrying git's message. A write to an offline machine fails with "nothing changed" |
| `rules.resolve` | What the machine's setup rules (`rules` and `agents` in `daemon.json`) do for a repository. Takes `remote` (a git remote or `owner/repo`) or `path` (a folder on the machine; its origin is the remote) and `machine` (default `local`; another machine's own daemon answers). Answers `{ machine, repo, matched: [{index, pattern}], agent: {name, source, command, profile}, branch_template?, clone_strategy?, setup, copy, terminals? }`: the merged result of the matching rules, as `session.create` applies it. `repo` is the canonical `owner/repo`, empty for a remote that has none. `agent.source` is `rule`, `default` (`agents.default`) or `builtin` (claude). Setup commands are shown, not run (`session.create` runs them) |
| `session.send` | `text` (with the `terminal.send` options) or `key: [...]` to the session's agent, or to `terminal` |
| `session.wait` | Blocks until one of `sessions` (ids, names or slugs; up to 100, on any machines) has an agent status in `until` (`blocked`, `working`, `done`, `idle`, or `ready` for idle or done), or, with no `until`, until any of their statuses differs from the one at the call. A session that is not `active` or `creating` (stopped, recycled, deleted) counts as matched: it will not change. A session that matches already answers at once. Answers `{ matched, sessions, timed_out, offline }`: the matched ids, each watched session's view now (a deleted one is missing), `timed_out` true when `timeout` seconds (default 300, at most 86400, 0 checks once) passed first, and `offline`, the machines of watched sessions that cannot answer: one whose link went down during the wait, or that did not answer the first lookup. The wait answers at once then, because their copy can no longer change; a session of such a machine that was never looked up is missing from `sessions`. The daemon writes nothing on the connection until it answers, so a client reads a `session.wait`, or a send with `wait`, with that much more patience than other calls (`ktrlr_proto::held_reply`). The hub serves it for every machine and never forwards it: it asks another machine's daemon once for the session (`session.show`), then follows its own copy of that machine's sessions, which the machine's events keep current. An unknown session is `not_found` |
| `pin.add` | Pin a terminal or session. `machine` (default `local`) names the machine, `kind` is `terminal` or `session` (a chat is a session) and `target` is the address or id on that machine without the machine prefix (`t7`, `s-1a2b`; `box/t7` is `invalid`). `before` (`kind:target`, with the machine prefix for another machine: `terminal:box/t7`) puts the pin in front of that pin, default at the end; a `before` that is not pinned is `not_found`. Answers `{ pins }`, every pin after the change. A target that is pinned already stays where it is: a repeat changes nothing and sends no event. This daemon keeps pins for targets on any machine: a pin is what the person keeps in view, so it needs no link to that machine. A pin goes when its target goes, with one `pins` event: a local terminal pin when core removes the terminal (core reuses addresses; a kept terminal that exits keeps its pin, one labeled `ktrlr.keep=0` loses it when it exits; only a terminal the daemon saw live ends its pin, and a pin whose terminal is gone at start is dropped then), a session pin when the session is deleted or recycled (a stopped session keeps its pin). A pin of a terminal on another machine goes only with `pin.remove`. A session pin on another machine goes when that machine sends the delete or recycle; a machine that is offline, or a stale cache, drops nothing. Emits `pins` |
| `pin.remove` | Unpin a terminal or session, with the same `machine`, `kind` and `target`. Answers `{ pins }`. Unpinning a target that is not pinned changes nothing. Emits `pins` |
| `pin.move` | Move a pin in front of `before` (`kind:target`), or to the end. `not_found` when the pin or `before` is not pinned. Answers `{ pins }`; a move that leaves the order as it is sends no event. Emits `pins` |
| `pin.list` | `{ pins }`: every pin in list order, each `{ machine, kind, target, pinned_at }`. `machine` narrows the list |

Sessions take an id (`s-` and eight characters) or the name or slug of a session that holds its name (`active`, `stopped`, `creating` or `failed`). A session:

```json
{ "id": "s-k3j9x0ab", "name": "fix login", "slug": "fix-login", "remote": "git@github.com:acme/app.git",
  "repo": "acme/app", "path": "/home/u/.local/share/ktrlr/repos/app-x81kd0", "owned": true, "state": "active",
  "launch": { "agent": "claude", "terminals": ["shell"] },
  "props": {}, "created_at": "...", "updated_at": "...", "machine": "local", "branch": "main", "status": "blocked",
  "terminals": [
    { "name": "claude", "role": "agent", "address": "t4", "machine": "local", "status": "blocked", "turn": 3,
      "report": { "state": "blocked", "app": "claude", "kind": "permission", "msg": "Run rm?" },
      "context": { "used": 117000, "window": 1000000, "percent": 12, "source": "status-bar" },
      "input": { "text": "", "certain": true, "source": "claude-box" } },
    { "name": "shell", "role": "shell", "address": "t5", "machine": "local", "status": null, "turn": 0, "report": null, "context": null, "input": null } ] }
```

- **Git.** `git` is `{dirty, ahead, behind}` for the session's checkout: `dirty` counts changed, staged and untracked entries, and `ahead` and `behind` count the branch against its upstream. The daemon on the session's own machine refreshes it every 5 s and sends `session.updated` when it changes. It is `null` for a chat, for a folder outside git and before the first read, and `ahead` and `behind` are `null` without an upstream.
- **Pull request.** `pr` is `{number, url, state, draft, checks}` for the pull request of the session's branch. `state` is `open`, `merged` or `closed`, and `checks` is `passing`, `failing` or `pending`, or `null` when the pull request has no checks. The daemon on the session's own machine reads it every 60 s and sends `session.updated` when it changes. The host of the session's remote picks the forge: `github.com` is GitHub (read with `gh pr view` in the checkout), and `forges` in daemon.json maps any other host (`{"github.example.com": "github", "code.example.com": "gitea"}`). `gitea` covers Gitea and Forgejo: the daemon calls their API with `curl`, using the token of the `tea` login for that host in `~/.config/tea/config.yml` on the session's machine, and a draft is a pull request with a `WIP:` or `[WIP]` title. A host with no forge gets no lookup. `pr` is `null` without a branch, without a pull request, for a chat, when `gh` is missing or logged out, when `tea` has no login for a Gitea host, and before the first read.
- **Status.** A terminal's `status` is what a person should see, by the rules in `docs/labels.md`: `blocked` (also `error`) needs a person, `working` is working, and any other report is `done` until someone has looked at that turn (`ktrlr.seen`), then `idle`. `null` means the program has not reported. The session's `status` is the most urgent of its terminals: blocked, then done, working, idle.
- **Context use.** An agent terminal's `context` is how much of its context window it has used, or `null` when its screen shows none. Agents do not report it over OSC 7501, so the daemon reads the agent's screen (no history) each time its status word or turn moves, and parses its status line: `source` `status-bar` is `used/window` in a `·`-separated line (`117k/1m 12%`, as a Claude Code status line prints it) and gives `used`, `window` and `percent`; `context-left` is Codex's `73% context left` (or `Context 73% left`) and gives only `percent`. A new agent needs a new parser in `crates/sessions/src/context.rs`. A change sends `session.updated`.
- **Input box.** An agent terminal's `input` is what its input box holds, from the same screen reads as `context` (so as of its last status or turn change), or `null` when the screen shows no box (a dialog, a menu). `session.read` of an agent answers `input` too, from the screen it just read. `source` is `claude-box` (the lines between Claude Code's two `─` rules, after its `❯` or `>` prompt) or `prompt-line` (a `›` prompt, as Codex draws it). `text` joins the lines with `\n`. The daemon reads these screens styled: a watch-only `terminal.attach` (`observe`, so it never types or resizes) gives the screen as a viewer's paint, and the daemon drops dim cells before it looks for the box. So Claude Code's dim prompt suggestion and Codex's dim placeholder are not input, and `certain` is true. When the core gives no paint, the daemon falls back to `terminal.read`, which cannot tell typed text from a dim suggestion: then `certain` is true only for an empty box. `--if-input-empty` reads the same way.
- **States.** `creating` (a `session.create` run is checking it out and starting its terminals; it has none yet), `active` (its terminals run), `failed` (its create ended without finishing: the record, the name and any partial checkout stay), `stopped` (its terminals are ended, by `session.stop` or because the last one ended on its own: the daemon marks an `active` session `stopped` when its live terminals go from one or more to none, never while it is `creating` and never before its terminals have started; the checkout, record and name stay, and `session.start` or `session.open` brings it back), `recycled` (done; a clone the daemon made waits for reuse) and `corrupted` (its checkout failed a check; never reused). The states that hold a name, `creating`, `active`, `stopped` and `failed`, are the ones in the `sessions` snapshot and the default `session.list`.
- **Kinds.** A session's `kind` is `code` (a checkout) or `chat` (an agent in a workspace folder). `refuses` lists the commands its kind does not support, from one table (`KIND_ONLY` in `crates/sessions/src/model.rs`): a chat refuses `session.recycle`, `session.tasks` and `session.open:agent` (its agent is the workspace's command, which `session.start` starts). The daemon answers those ops `invalid` and changes nothing, and clients leave them out of menus. `command:arg` names a command whose argument decides.
- **Runs of a session.** `run_id` is the newest run linked to the session whose kind is `session.create` or `session.recycle`, or `null` (none, or pruned). A client opens it to follow a create or to read why it failed. A daemon that starts finds `creating` sessions left by the daemon before it and marks them `failed`; their runs are already failed with `the daemon restarted`.
- **Tags.** A session has `tags`, a list of strings, in the record and every view and `session.updated` event (`[]` for none). A tag is trimmed, at most 40 characters, with no comma, and tags compare case-insensitively: the first spelling is kept and a repeat is dropped. `session.create` takes `tags` (`--tag x --tag y`, and per entry of a list), `session.update` takes `add_tags` and `remove_tags`, and `session.list` takes `tags` to keep the sessions that carry all of them. They are a field of their own, not `props`.
- **Batch create.** `session.create` takes one session or a list, so an agent that starts many sessions makes one call. The list is `sessions: [entry]`, where an entry has every field of a single create (`name`, `remote` or `path`, `clone`, `agent`, `no_agent`, `prompt`, `terminal`, `props`, `tags`, `machine`); `name` and the other single-session fields must then be absent at the top, and `wait` stays there. Each entry has its own `tags`. `ktrl session create --input <file|->` reads a JSON object (one session, or `{"sessions": [...]}`) or a bare array, which `ktrl` sends as `{"sessions": [...]}`; flags still work for one session.
  - **Checked first.** Every entry is checked before anything is made: the checks of a single create (`remote` or `path`, a `path` that is a folder, agent and terminal names, a machine that is connected), a valid name that no session holds, and no two entries with the same slug. Any problem is `invalid`, nothing is created, and `detail` is `[{"index": 1, "error": "..."}]` for every bad entry. `ktrl` makes the shape checks itself and fails before it starts a daemon.
  - **Answer.** One session answers the session, as before. A list answers `{"batch_id": "r-...", "results": [...]}` once every session is accepted (saved as `creating`, each with its own `session.create` run). A result is `{index, name, status, session?, run_id?, error?}`, where `status` is the session's state when the answer goes out (`creating`, `active`, `failed`) or `skipped`. A session that could not be accepted (a name taken in the moment between the check and the save) is `failed` with `error` and has no `session`.
  - **The batch run.** `batch_id` is a run of kind `session.batch` titled `Create N sessions`. It has one step per session, in order (`Create <name>`), and the step logs the session id and run id. Each session also keeps its own `session.create` run, so `run_id`, its logs and `run.retry` work as for a single create; that run has `links.batch_id`, and `run.list` with `batch` lists them. The batch run itself has no `batch_id`.
  - **Order and failures.** A thread creates the sessions one after another. A step ends `succeeded` or `failed` with its create. After 3 failures in total the sessions not started are skipped: the session ends `failed`, its create run gets a `Skipped` step and ends `cancelled`, its batch step ends `skipped`, and the result is `skipped` with the error `skipped: the batch stopped after 3 failures`. The batch run ends `failed` if any session failed, else `succeeded`. `run.cancel` on a session's create run that has not started makes that create end `failed` when its turn comes, and it counts as a failure.
  - **Wait.** With `wait: true` the call holds until the batch run ends and the results carry final statuses (`active`, `failed`, `skipped`).
- **Setup rules.** `session.create` applies the daemon's `rules` and `agents` (`daemon.json`, see Config) to the repository: the remote's canonical `owner/repo`, or for a folder given by `path` the origin of that folder. Every rule whose `pattern` matches applies, in file order: `agent`, `branch_template` and `clone_strategy` come from the last match that sets them, `setup` and `copy` append, and `terminals` come from the last match that sets them. A repository with no remote matches only a catch-all pattern (`""` or `*/*`). Each machine applies its own config to the sessions it creates, so a create forwarded to `box` uses box's rules. `rules.resolve` shows the result without creating anything.
  - **Precedence.** The agent is `agent` of the call, else the rules', else `agents.default`, else `claude`; a name that is a key of `agents.profiles` expands to its `env`, command and `flags`, any other value is the command line as before. `clone` of the call wins over the repository's `clone` entry in `daemon.json`, which wins over `clone_strategy` of the rules. `terminal` of the call replaces the rules' terminals, which replace the default `shell`.
  - **Steps.** When a rule matched, the run starts with an `Apply rules` step that logs what matched and what it asks. After the checkout: `Create branch <name>` (a full clone runs `git checkout -B`; a worktree starts on the branch itself instead of `ktrlr/<slug>-<id>`), `Copy files` and `Setup commands`. An adopted folder (`path`) keeps its branch and gets no copies, and the step says so. `Copy files` reads from the repository's main folder: the `path` of its `repos` entry, else a checkout under `workspaces`; with neither the step is `skipped` and says so. It copies regular files that match the globs, never over a file the checkout has, never through a symlink, and never outside the checkout. `Setup commands` runs the commands in order in a terminal named `setup` in the session's space (the session's login shell runs them through `sh`), and waits for it, so the agent and the other terminals start after setup. The first failing command stops the rest. A failed setup fails only its step, with the command's exit code on the step: the run succeeds and the session goes `active`. The `setup` terminal stays listed after it ends, so its output can be read; it is not part of the session's launch, so `session.start` does not run setup again. `run.cancel` during setup ends the setup terminal, and the session ends `failed`.
  - **Branch names.** `branch_template` takes `{slug}`, `{name}` (the session name with characters a branch cannot hold turned into `-`), `{owner}` and `{repo}`. A template that gives no valid branch name (for example `{owner}/{slug}` for a repository with no owner) makes the create `invalid` before any session is saved.
- **Retry.** `run.retry` on a `session.create` run repeats the create on its session, and only when the session is still `failed`; any other state is a `conflict`. The session goes back to `creating` and a new run with `links.retry_of` starts. A complete checkout (a valid repository with a commit) is kept; a partial one under the repos folder is removed and made again. The prompt is not kept, so a retry starts the agent without it. `run.cancel` on a create run stops the running git command and ends the session `failed`; the run ends `cancelled`.
- **Launch.** `launch` is what `session.start` runs again: `agent` (the command, `null` for a session made with `no_agent`), `terminals` (the shell names) and `commands` (the command of each terminal a rule gave one, by name; absent when none did). The prompt is not kept.
- **Risk.** `{ "branch": "feat/x" | null, "dirty": ["?? new.txt", " M src/lib.rs"], "unpushed": ["fe4c6dc fix menu"] }`. `dirty` is the `git status --porcelain` lines, untracked files included. `unpushed` is `git log --oneline HEAD --not --remotes`. Both empty means nothing is at risk. A folder that is not a git checkout has no risk. `session.risk` answers it with `session` and `owned` added, and a refused recycle or delete puts that same object in `error.data.detail`.
- **Names.** Unique among sessions that hold a name (`active`, `stopped`, `creating`, `failed`) by slug. A name is at most 60 characters of letters, digits, spaces and `- _ : . /`.
- **Terminals.** Each gets `KTRLR_SESSION=<machine_id>/<id>` in its environment, so `ktrl` inside it acts for the session, and the labels `ktrlr.session`, `ktrlr.terminal` (its name), `ktrlr.role` (`agent` or `shell`), `ktrlr.space=<id>` and `ktrlr.tab=<id>:<name>`. The last two make the ktrlr app show the session as a space with one tab per terminal. The agent runs in the login shell, which stays open when it exits.
- **Props** work as on tasks; they are set at create.

### Runs

Core ops. A run is one piece of background work the daemon does: a command, a session create or a session recycle (kinds `command`, `session.create`, `session.recycle`, `session.batch`). It has steps, and every log line belongs to a step. The daemon keeps runs in `runs.db` beside the task database. Ids are `r-` and eight characters.

| Method | What it does |
| --- | --- |
| `run.list` | Runs, newest first. `session`, `batch`, `kind`, `status` and `machine` narrow it; `limit` (default 50, at most 500). It merges every linked machine and answers `{ runs, machines }` (see Routing session ops) |
| `run.show` | `{ run, steps }` for `run`. `run` can be another machine's: `box/r-77aa` |
| `run.logs` | `{ lines, next, finished }`: the lines after `after` (default from the start), at most `limit` (default 1000, at most 10000). Pass `next` as `after` to read on. `finished` is true once the run has ended and no line follows these. `ktrl run logs <run> --follow` repeats the call and prints each line as a JSON line until `finished`. For a run on another machine `next` and each line's `id` are that machine's own cursor, and each call goes over that machine's call stream |
| `run.cancel` | Stop a run that has not ended. It answers at once with the run; the status becomes `cancelled` within seconds. A run that has ended is a `conflict` |
| `run.retry` | Start a run that has ended again as a new run whose `links.retry_of` names the old one. The kind decides what repeats: a `command` runs the same argv in the same folder, and a `session.create` repeats the create on its session if that is still `failed` (see Sessions, Retry). A kind that nothing can start again is `invalid`; a run that has not ended is a `conflict` |
| `run.exec` | Start `argv` as a `command` run and answer at once with `{ run }`. `cwd`, `title` (default the command line) and `machine` (default `local`) are optional. With another `machine` the hub forwards the call, and `cwd` is a folder on that machine. The program runs directly, not through a shell |

```json
{ "id": "r-k3j9x0ab", "machine": "local", "kind": "command", "title": "git fetch", "status": "failed",
  "links": { "session_id": "s-k3j9x0ab", "retry_of": "r-0a1b2c3d" }, "error": "the command exited with code 3",
  "created_at": "...", "started_at": "...", "ended_at": "..." }
```

- **Status.** `queued`, `running`, `succeeded`, `failed` or `cancelled`. A step has the same set plus `skipped`. A step has `command` (argv; null for a step that runs no process), `cwd`, `env` (only the variables the producer named), `exit_code` (null for a signal or no process), `started_at` and `ended_at`.
- **Log lines.** `{ id, run_id, step, stream, text, at }`. `step` is the step's `idx`. `stream` is `stdout`, `stderr` or `system`, which the daemon writes: a step's outcome, a cut, a failure. Order between `stdout` and `stderr` follows when the daemon read each line, so lines written at the same instant can swap. A line over 64 KiB is split. `id` rises across all runs: use it as the `after` cursor.
- **Order.** The outcome line of a step and of a run is written before its final status, so a reader that sees a final status sees the whole log.
- **Cancel.** The daemon sends SIGTERM to the step's process group, and SIGKILL after 2 s. Windows has no process groups here: only the command itself stops.
- **Limits.** A run keeps 8 MiB of log; after that one `system` line says it was cut. The daemon keeps the newest 200 finished runs and deletes the rest with their steps and lines.
- **Restart.** A run still `queued` or `running` when the daemon starts is marked `failed` with the error `the daemon restarted`. Nothing is started again.

### Drive

Core ops, toolset `drive`. Drive is a folder of documents on each machine, laid out as Hive's vault: `shared`, `workspaces/<name>` and `<owner>/<repo>`. The daemon reads it from disk on every call, so a document an agent just wrote shows at once. Folders that start with a dot and `node_modules` are skipped, and so is any symlink: a path that goes through one is `invalid`. A project id names its machine: `<machine>/drive/<project>`, for example `local/drive/hay-kot/ktrlr`. A bare project name is `invalid`, and a machine that is not linked is `not_found`.

| Method | What it does |
| --- | --- |
| `drive.projects` | `{ projects, machines }`. Each project has `id`, `machine`, `kind` (`repo`, `shared`, `workspace`), `name` and `documents` (Markdown and HTML files at any depth). `machine` narrows the list |
| `drive.list` | `{ project, entries }` for `project`: every folder and file at any depth, folders first, then by path. An entry has `path` (relative to the project), `kind` (`dir`, `markdown`, `html`, `other`), `title`, `modified` (RFC 3339, UTC) and `size` |
| `drive.read` | `{ project, path, kind, title, front_matter, body, modified }` for the document at `path`. `front_matter` is the YAML block between a leading `---` line and the next one, as JSON; a block that does not parse stays in `body`. A file over 2 MiB or one that is not UTF-8 text is `invalid` |
| `drive.file` | `{ project, path, mime, size, modified, data }` for the file at `path`: `data` is its bytes as base64 (standard alphabet, padded) and `mime` comes from the extension (`application/octet-stream` when unknown). It is `drive.read` for images, styles and HTML that is not UTF-8. A file over 8 MiB, a folder, a symlink on the path or a hidden folder or file (a dot name, `node_modules`) is `invalid` |
| `file.read` | `{ machine, path, kind, title, front_matter, body, modified }` for the file at the absolute `path` on `machine` (default `local`), read as `drive.read` reads a document. The path may be anywhere the daemon's user can read, outside Drive too, and symlinks are followed. A relative path, a folder, a file over 2 MiB or one that is not UTF-8 text is `invalid`; a missing file is `not_found`. The hub reads it on the named machine |
| `file.bytes` | `{ machine, path, mime, size, modified, data }` for the file at the absolute `path` on `machine` (default `local`), as `drive.file` answers: `data` is its bytes as base64 and `mime` comes from the extension. It is `file.read` for images and other files a page beside a linked file uses. Symlinks are followed. A relative path, a folder or a file over 8 MiB is `invalid`; a missing file is `not_found`. The hub reads it on the named machine |
| `file.watch` | `{ machine, path, lease_secs }`: the daemon of `machine` (default `local`) sends `file.changed` for the file at the absolute `path` until `lease_secs` (600) after the last `file.watch` for it, so a client calls it again to keep the watch. The file's folder must exist; the file need not. A relative path or a folder is `invalid`; a missing folder is `not_found`. At most 256 files per machine |
| `drive.show` | Agent op in the `drive` toolset. `{ session, project, path, title }`: checks the document, then sends `drive.show` on the `drive` topic so ktrlr apps open it beside the session. `session` defaults to the caller's own (`KTRLR_SESSION`; a caller from another machine must name one, else `invalid`). `project` defaults to `<machine>/drive/<owner>/<repo>` for a session of a repo and `<machine>/drive/workspaces/<name>` for a chat, else `invalid`. A project on another machine than the session's is `invalid`. The path errors are those of `drive.read`. Nothing is saved: an app that is not running never sees it |

The `drive` events topic sends `drive.changed { machine, project, paths }` after files change under the root, about 200 ms after the last write of a burst. `project` is the project id, or null when a change above project level (the root, an owner folder, `workspaces`) can change the project list. `paths` are relative to the project; `["*"]` means read the whole project again, as after a project folder itself changes. A changed `drive.root` sends one event with a null project. Hidden folders and `node_modules` send nothing. The hub forwards each linked machine's `drive.changed` with the machine's name in `machine` and `project`. The same topic sends `file.changed { machine, path }` for a file under `file.watch`, about 200 ms after the last write of a burst, also when it is replaced or removed; the hub forwards it with the machine's name in `machine`.

The same topic sends `drive.show { machine, session, project, path, title }` after a successful `drive.show`: `session` is the session's id, `project` its project, `title` the document's title or null. The hub forwards a linked machine's with the machine's name in `machine`, `session` (`box/s-1`) and `project`.

The title is the front matter `title`, else the first `# ` heading outside a code block, else the file name without its extension (for HTML, the `<title>` text).

### Key/value records

Core ops, toolset `kv`. Small JSON records a machine's daemon keeps in `kv.db`, under a namespace (`ns`: lowercase letters, digits, `.`, `_`, `-`, up to 64 characters) and a key (1 to 256 bytes). Any client can use them: a script, an orchestrator, or a mod through `daemonCall`. Every op takes `machine` (default `local`); the hub forwards a call that names another machine to that machine's daemon, which keeps its own records. A record is `{ machine, ns, key, value, version, updated_at }`. A key never written answers `value: null`, `version: 0`. Each set or delete raises `version` by one, and a delete keeps the row with a null value, so a version is never used twice for one key.

| Method | What it does |
| --- | --- |
| `kv.get` | The record under `ns` and `key` |
| `kv.set` | Store `value` (any JSON but null, at most 1 MiB as JSON) and answer the record. With `version`, the write applies only when the record is at that version now (`0` for a key never written); otherwise it is a `conflict` whose `data.detail` is the current record, and nothing changes. On the command line `value` is JSON text: `ktrl kv set orc lane '"text"'` |
| `kv.delete` | Make the value null and answer the record. `version` works as for `kv.set`. Deleting a key with no value changes nothing |
| `kv.list` | `{ entries, more }`: the records of `ns` that hold a value, by key, with their values. `prefix` keeps keys that start with it (no wildcards). `limit` (default 500, at most 5000) caps the list; `more` says there were more |

`kv.set` and `kv.delete` take `op_id` like the other forwarded writes. There are no `kv` events yet.

### Machines

Core ops. herdr-core owns the list of machines (`hc machine ls`); the daemon keeps one link per non-temporary machine and does not store a second list. A link is two relays, a call stream and an events stream, each the command `ssh ... <remote ktrl> daemon stdio`, or for a machine core added with `--via`, core's transport command with `<remote ktrl> daemon stdio` as its last argument (`machines.<name>.argv` in `daemon.json` replaces either), each starting with `hello`. The events stream subscribes, and its traffic, including the 15 s heartbeat, is the liveness signal. A daemon serves only its own data: it never relays what another machine's daemon reaches through links of its own.

| Method | What it does |
| --- | --- |
| `machine.list` | `{ machines, core_error? }`: `local` first, then core's machines by name, each with `link`, `target`, `core_state`, `version`, `core_version`, `machine_id`, `last_seen`, `error` and `warning`. `warning` names a machine that core reaches in another herdr-core session than `ktrlr`, the one ktrl there runs its terminals in: the hub cannot see those terminals until `machine.update` fixes it |
| `machine.add` | `hc machine add --session ktrlr`, then installs `ktrl` at `~/.local/share/ktrlr/bin/ktrl-<version>` on the machine through core (`hc exec --on`): this build when `uname -sm` matches, otherwise that platform's ktrl from this version's release (`latest.json` key `ktrl`). No matching release fails with `install_failed` and the path to install by hand. Then it opens the link. A `machine.add` run does it, with the steps `Add to herdr-core`, `Check the core session`, `Install ktrl`, `Open the link` and `Remove older ktrl`. That last step removes the machine's `ktrl-<version>` files older than this build, except one a process runs (`ps`); newer ones stay, since they may serve another hub. It is skipped with a `machines.<name>.argv` override, and its failure leaves the run succeeded. Core keeps one entry per machine and session: when it already had the machine in another session, the new entry takes over the name (`hc machine rm` of the old one, then `hc machine rename`). When it already has the machine in session `ktrlr`, the add goes on with that entry. `Open the link` waits for a link attempt that starts after the install, since the link tries as soon as core lists the machine. Answers `{ name, run_id, machine? }` at once, or when the run ends with `wait` |
| `machine.update` | `Check the core session` first: an entry in another session is removed and added again with `--session ktrlr` (core has no command to change it; the machine's terminals keep running, and a failed add puts the old entry back). Then `hc machine update`, the same install, then a reconnect and `Remove older ktrl`, as a `machine.update` run |
| `machine.remove` | `hc machine rm`, then closes the link and forgets the machine's id |
| `machine.connect` | Reconnects now, skipping the backoff, and answers `{ machine }` when the attempt has ended. `accept` takes a changed `machine_id` |
| `machine.rename` | `hc machine rename`, then moves the link and the machine's id to the new name |
| `machine.which` | Runs `command -v <command>` in the person's login shell on `machine` (default `local`; the hub forwards it there) and answers `{ machine, command, found }`, where `found` is null when the program is missing. Launchers call it before they start on a machine |

- **Link states.** `connecting`, `connected`, `offline`, `incompatible` (another protocol generation, or no `machine_id`), `identity_changed`, and, from core's list or ssh's own message, `needs_login`, `host_key` and `not_installed`. `incompatible` and `identity_changed` wait for `machine.connect` (or an edit of `argv`); every other failure retries with a backoff of 1 s, 2 s, 5 s, then every 30 s.
- **Deadlines.** `daemon.json` `link`: `connect_ms` (5000: start the transport and receive `hello`), `read_ms` (10000: the reply to a read), `write_ms` (15000: one line), `list_ms` (3000: one machine's part of a merged list), `change_ms` (15000: the reply to a call that changes something), `silence_ms` (60000: no line from the events stream means offline) and `backoff_ms` (`[1000, 2000, 5000, 30000]`, the last repeats). `machines.<name>.argv` replaces the whole transport command and skips the install.
- **Noisy login shells.** Lines before the `hello` reply that are not that reply are skipped, up to 64 KiB. The link is then `connected` with a `warning` that quotes the first one.
#### Idempotency keys (`op_id`)

A write can carry `op_id` in its params: a string of 1 to 128 characters, a UUID by convention. It is not part of any op's input schema. The daemon removes it before the op reads its params, so it works on every write of `session.*`, `run.*` and `task.*` and the op schemas do not list it. A read ignores it.

- **Same key, same call.** The daemon that runs the write keeps the key and its reply for an hour, in `op_ids.db` in its data folder. A repeat with the same key, the same method and the same params gets the first reply and runs nothing. The key survives a daemon restart. Only a successful reply is kept: a write that failed changed nothing, so a repeat runs again.
- **A key names one call.** The same key with another method or other params is a `conflict` and runs nothing. A repeat that arrives while the first still runs waits for it and gets its reply.
- **The hub adds a key.** A write the hub forwards to another machine carries the caller's `op_id`, or one the hub makes (a UUID). The hub's call may reach the machine and lose the reply. Then the hub's `unavailable` says "box did not answer in N s; the change may have applied. Retrying with the same op_id is safe" (or "the link to box dropped during the call; ..."), and `data.detail` is `{ "op_id": "...", "may_have_applied": true }`. Repeat the call with that `op_id` and the machine answers with the first result.
- **"Nothing changed" is different.** "box is offline; nothing changed" means the call was never sent. It needs no key.
- **`ktrl`** takes `--op-id <UUID>` on every write. The app repeats the key on Retry for a create or a session stop, recycle or delete that the machine did not answer.

#### Routing session ops

The hub routes the `session.*`, `task.*`, `run.*`, `repo.list` and `rules.resolve` ops.

- **Qualified ids.** A session on another machine has an id that starts with the machine's name, `box/s-1a2b`, as a core address does (`box/t7`). Every id the hub sends out for a remote session is qualified: the session's `id` and `run_id`, a terminal's `address` (`box/t7`, which the hub's own core routes) and `machine`, `batch_id`, and the ids in events. The hub's own records go out the same way with `local` as their machine (Hayden, approval #15): `local/s-1a2b`, `local/t-9f3e`, `local/r-77aa`, in replies, snapshots and events, and in their links (`session_id`, `parent_id`, `blocker_ids`, `run_id`). Their `machine` stays `"local"`, a terminal `address` stays bare (`t7`, which core routes as its own), and core labels and `KTRLR_SESSION` keep the bare id. A linked machine sends its own records as `local/...` too; the hub drops that `local/` as it takes them in, so they come out as `box/...`. Runs follow the same rule (`box/r-77aa`): the run's `id`, `machine`, `links.session_id`, `links.retry_of`, `links.batch_id`, a step's `run_id`, a log line's `run_id` and the ids in `run.*` events. A run links only to records of its own machine.
- **Input ids.** A `session` or `id` input whose first part is `local` runs here. One whose first part names a linked machine goes to that machine's daemon over its call stream: the hub strips the machine part, sends the rest as `local/<id>` so that machine runs it on its own data, qualifies the reply, and returns the remote's own errors as they are. Any other value is a bare id or a name here: a bare id and `local/<id>` name the same record, so a script that kept an older bare id still reaches it. A session name may hold a slash (`fix/menu`), so a first part that names no machine stays part of the name.
- **`session.create`.** `machine` (or each entry's `machine`) other than `local` forwards the create with `machine: "local"`, so the remote checks `path`, `remote`, agents and rules itself. An entry list that names more than one machine is `invalid` and creates nothing. A machine that is not in core's list is `unavailable`.
- **`run.*`.** `run.show`, `run.logs`, `run.cancel` and `run.retry` go to the machine in the `run` id, by the same rule as session ids. A retry on `box` starts a `box` run. `run.exec` with `machine: box` forwards with `machine: "local"`. A change to a machine that is not `connected` fails as for sessions.
- **`run.list` and `repo.list`** fan out like `session.list`: every linked machine, in parallel, each within `list_ms`, this daemon's rows first, and a `machines` entry for each machine asked. `run.list` merges newest first and `limit` applies to the merge. It asks each remote for its whole list and applies `session`, `batch`, `kind` and `status` itself, so the copy below is complete. A `session` or `batch` filter that names a machine (`box/s-1a2b`) asks only that machine, and two filters that name different machines are `invalid`. `repo.list` answers `{ repos, machines }`, and each repo's `path` is a folder on its own `machine`.
- **`session.list`** asks every linked machine in parallel, each with the `list_ms` deadline, and merges: this daemon's rows first (oldest first), then each machine's by name. The reply gains `machines: [{ name, state, as_of?, error?, stale? }]`, one entry for `local` and for every machine asked, so a missing machine never looks like no rows. `state` is the link state. `machine` narrows the list to one machine (`local` or a name). The filters (`state`, `repo`, `tags`) reach every machine.
- **Offline.** A machine whose link is down, or that does not answer in time, is listed from the hub's last copy of its sessions: its rows are in the list and its entry in `machines` has `stale: true`, `as_of` (when the copy was true) and `error`. A machine that never connected and has no copy has an `error` and no rows. A call that changes something on a machine that is not `connected` fails at once with `unavailable`, "box is offline; nothing changed". A call whose deadline passes after it was sent says "box did not answer in N s; the change may have applied". A read of one session on an offline machine fails with `unavailable` too: only the list uses the copy.
- **The copy.** The hub keeps each machine's last sessions, runs and repos in its own `sessions.db` (`machine_snapshots`: machine, topic `sessions`, `runs` or `repos`, `as_of`, payload). Sessions are replaced whole when a snapshot arrives and after each session event. Runs and repos are replaced whole by each live list; run events and `runs` snapshots update single runs, and a machine that never listed gets the runs its snapshot carries. The copy survives a restart of the hub. `machine.remove`, or a machine that leaves core's list, drops it.
- **One hop.** The hub asks each machine for `machine: "local"` rows only and forwards ids as `local/<id>`, and it ignores any event or snapshot a machine sends that names another machine. A daemon that links other machines never passes them on to its hub.
- **Calls are serialized per machine.** A slow call (`session.send` with `wait`, `session.delete` of a large clone) holds the call stream; the next call to that machine waits its turn inside its own deadline.

## Events

`events.subscribe` turns a connection into a stream of notifications:

```jsonc
// params: empty or missing topics means every topic: tasks, sessions, config, runs, machines, pins, workspaces, drive, reviews, inbox
{ "topics": ["tasks"] }
// result: the state now, and the seq it is current at
{ "seq": 41, "snapshot": { "machine": "local", "tasks": [ /* every item, all statuses, oldest first */ ] } }
// with "sessions": "snapshot": { "sessions": [ /* every session that holds a name, as session.show has it */ ] }
// with "config": "snapshot": { "config": { "file": "daemon.json", "error": null /* or why the last edit was refused */ } }
// with "runs": "snapshot": { "runs": [ /* every run that has not ended, as run.show has it */ ] }
// with "machines": "snapshot": { "machines": [ /* every machine but local, as machine.list has it */ ] }
// with "pins": "snapshot": { "pins": [ /* every pin in order, as pin.list has it */ ] }
// with "reviews": "snapshot": { "reviews": [ /* { machine, session, open, unseen } of each live session with something waiting */ ] }
// with "inbox": "snapshot": { "inbox": [ /* { machine, inbox, unread, open } of each inbox of the sheets in force */ ] }
```

Every snapshot and event names its `machine`: `local` is the daemon's own machine, and a daemon that relays another machine's events names that machine. `seq` counts one machine's events, so a client that merges machines keeps a seq per machine.

After the reply, the connection carries only notifications. Lines you send are read and ignored. Close the connection to unsubscribe.

```jsonc
{"jsonrpc":"2.0","method":"event","params":{"seq":42,"machine":"local","type":"task.created","data":{ /* item */ }}}
{"jsonrpc":"2.0","method":"event","params":{"seq":43,"machine":"local","type":"task.updated","data":{ /* item */ }}}
{"jsonrpc":"2.0","method":"event","params":{"seq":44,"machine":"local","type":"task.deleted","data":{ "id": "t-k3j9x0ab" }}}
{"jsonrpc":"2.0","method":"event","params":{"seq":44,"machine":"local","type":"task.comment.created","data":{ /* comment */ }}}
{"jsonrpc":"2.0","method":"event","params":{"seq":45,"machine":"local","type":"session.created","data":{ /* session */ }}}
{"jsonrpc":"2.0","method":"event","params":{"seq":46,"machine":"local","type":"session.updated","data":{ /* session */ }}}
{"jsonrpc":"2.0","method":"event","params":{"seq":47,"machine":"local","type":"session.deleted","data":{ "id": "s-k3j9x0ab" }}}
{"jsonrpc":"2.0","method":"event","params":{"seq":47,"machine":"local","type":"config.changed","data":{"file":"daemon.json","error":null}}}
{"jsonrpc":"2.0","method":"event","params":{"seq":48,"machine":"local","type":"config.invalid","data":{"file":"daemon.json","error":"<why>"}}}
{"jsonrpc":"2.0","method":"event","params":{"seq":49,"machine":"local","type":"run.created","data":{ "run": { /* run */ }, "steps": [] }}}
{"jsonrpc":"2.0","method":"event","params":{"seq":50,"machine":"local","type":"run.updated","data":{ "run": { /* run */ }, "steps": [ /* step */ ] }}}
{"jsonrpc":"2.0","method":"event","params":{"seq":51,"machine":"local","type":"run.log","data":{ "run_id": "r-k3j9x0ab", "lines": [ /* log lines, each with its id */ ] }}}
{"jsonrpc":"2.0","method":"event","params":{"seq":52,"machine":"local","type":"machine.updated","data":{ /* machine, as machine.list has it */ }}}
{"jsonrpc":"2.0","method":"event","params":{"seq":53,"machine":"local","type":"machine.removed","data":{ "name": "box" }}}
{"jsonrpc":"2.0","method":"event","params":{"seq":54,"machine":"local","type":"pins","data":{ "pins": [ /* every pin */ ] }}}
{"jsonrpc":"2.0","method":"event","params":{"seq":55,"machine":"local","type":"review.changed","data":{ "machine": "local", "session": "s-k3j9x0ab", "review": "rv-1a2b3c4d", "open": 3, "unseen": true }}}
{"jsonrpc":"2.0","method":"heartbeat","params":{"seq":44}}
{"jsonrpc":"2.0","method":"missed","params":{"seq":57,"snapshot":{"machine":"local","tasks":[ /* ... */ ]}}}
```

- **Applying events.** Each event carries the whole item, comment or session. Replace the one with that id. A session is sent again whenever its view changes: a terminal starts or ends, an agent's status moves, or its state changes (stopped, recycled). A deleted task sends `task.deleted` with `{ "id": ... }` only, plus `task.updated` for each item whose `blocked` moved. A deleted session sends `session.deleted` with `{ "id": ... }` only: drop it. One write can send several events: an epic set to `done` updates every unfinished item under it, and a new child updates its parent's `blocked`.
- **Runs.** `run.created` and `run.updated` carry the whole run with its steps, as `run.show` has them: replace the one with that id. `run.updated` follows a status change and every step that starts or ends. `run.log` carries a batch of log lines, in order and with their ids; the daemon sends one about every 250 ms while a run writes, and again when a step or the run ends. Append the lines to that run's log, and drop any whose `id` you already have. To catch up on a run you did not watch, read `run.logs` with `after`.
- **Config.** `config.changed` follows an edit of `daemon.json` that the daemon applied. `config.invalid` follows one it refused; it keeps running on the last good config. Read the new values through the ops that use them (`repo.list` for `workspaces` and `repos`).
- **Other machines' events.** The hub subscribes to each linked machine's `sessions`, `runs`, `tasks`, `workspaces` and `drive` topics and republishes them to its own subscribers with `machine` set to the machine's name, ids qualified (`box/s-1a2b`) and `seq` the remote's own counter. When a link comes up, and for a subscriber that starts while it is up, the hub sends `{"method":"snapshot","params":{"seq":N,"snapshot":{"machine":"box","sessions":[...],"runs":[...]}}}`: replace that machine's sessions and runs with it. A `missed` the remote sends becomes a `missed` for that machine, and a subscriber that fell behind gets one `missed` per connected machine after its own. Only those topics cross machines; a machine that is offline sends nothing, and its rows come from `session.list` with `stale`.
- **Machines.** `machine.updated` carries the whole machine and follows a change of its link state, version, id, error or warning (not `last_seen`, which moves with every heartbeat). Its `machine` field is `local`: these events describe this daemon's links. `machine.removed` follows a machine that left core's list.
- **Reviews.** `review.changed` follows every write to a session's reviews (a put, a dismiss, a clear) and names the `session` and, for a put or a review dismiss, the `review`. `open` counts the comments of open agent reviews that wait for the person, and `unseen` says an open review is newer than the last time they looked: enough for a dot on the session row. Read `review.state` for the rows. A hub relays a linked machine's `review.changed` and its `reviews` snapshot with qualified ids, when that machine's `hello` lists the `reviews` feature.
- **Inbox.** `inbox.changed {machine, inbox, unread, open}` follows a poll or a seen mark that changes an inbox, `inbox.item {machine, item, inboxes}` an item that was made or changed, and `inbox.sheet {machine, sheet, error}` a sheet file that was read (`error` is null for a good one). A sheet file the daemon refuses also sends `config.invalid` on the `config` topic with `file` set to `inbox/<sheet>.yaml`. A hub relays a linked machine's inbox events and its `inbox` snapshot, when that machine's `hello` lists the `inbox` feature.
- **Pins.** `pins` carries the whole list after each change: replace your list with it; its order is the pin order. On the first start after an upgrade the daemon moves the old core label `ktrlr.pinned` of this machine's terminals into pins and clears the label. If core is unreachable then, it tries again at the next start.
- **seq.** It rises by one for each event across all topics. It starts again when the daemon restarts, so take a fresh snapshot after you reconnect.
- **heartbeat.** It comes every 15 s while nothing else is sent.
- **missed.** It replaces events a slow subscriber lost. Each subscriber has a queue of 1024 lines. When it fills, the daemon drops the queue and sends `missed` with a fresh snapshot. Replace your state with it, and drop any event whose `seq` is not above the snapshot's.
- **Write timeout.** A subscriber that does not read for 30 s is disconnected.

## Daemon methods

- `daemon.status` returns `{ version, machine_id, pid, socket, data_home, config_home, started_at }`.
- `daemon.stop` replies `{}`, then closes every connection and exits.

`ktrl` and the ktrlr app share one version with the daemon. Each stops and restarts a daemon that is older than itself, so a client never talks to a daemon that lacks its ops. A newer daemon is kept: it speaks the same generation, and other clients may need it. The app says so in its status.

## Config

`<config>/daemon.json` is optional. Keys: `log`, a [tracing filter](https://docs.rs/tracing-subscriber/latest/tracing_subscriber/filter/struct.EnvFilter.html) that defaults to `info`; `workspaces`, a list of folders whose direct children are repositories (`~` expands; default none); and `repos`, a list of `{ "remote": "...", "path": "...", "clone": "worktree" }` entries where `remote` is required, `path` is an optional local checkout of it, and `clone` (`full` or `worktree`) is how its sessions check it out when `session.create` gives none. `machines` is `{ "<name>": { "argv": [...] } }`, the transport command of that machine in core's list, `agents` is `{ "default": "claude", "profiles": { "<name>": { "command": "claude", "flags": [], "env": {} } } }`, and `rules` is a list of `{ "pattern": "owner/repo glob", "agent", "branch_template", "clone_strategy", "setup": [], "copy": [], "terminals": [{ "name", "command" }] }` (see Setup rules under Sessions; a bad template, copy glob, terminal name or profile is refused as a whole edit). `ktrl hive import` merges both keys from a Hive config. `drive` is `{ "root": "~/drive" }`, the folder that holds this machine's Drive (default `drive` in the data home; `~` expands; it must be absolute or start with `~`; the next call reads a changed value, and the watcher moves to it). `link` holds the link deadlines (see Machines: `connect_ms`, `read_ms`, `write_ms`, `list_ms`, `change_ms`, `silence_ms`, `backoff_ms`). A changed `argv` reconnects that machine's link at once. The daemon applies edits live, with no restart, and sends a `config` event (every key the daemon reads must reload live). A bad edit keeps the last good config and writes the reason to `<config>/daemon.error`, and the next good edit removes that file.

## MCP

`ktrl mcp [--tools tasks,sessions,core]` serves the catalog as MCP tools on stdio. MCP has no streams: an orchestrator calls `session_wait` to sleep until sessions change, and `session_send` with `wait`. `ktrl events [--topic sessions]` prints the event stream as JSON lines for scripts (topics `tasks`, `sessions`, `config`, `runs`, `machines`, `pins`, `workspaces`, `drive`, `tags`).

- **Tools.** Each tool is an op with `.` replaced by `_` (`task_create`). It has the op's input schema, and `annotations.readOnlyHint` for read ops. For protocol `2025-06-18` it also has `title`, `outputSchema` and `structuredContent`. Older versions (`2025-03-26`, `2024-11-05`) get the text result only.
- **Errors.** A daemon error comes back as a tool result with `isError: true` and the text `<kind>: <message>`, so the model can read it and correct its call.
- **Caller.** The MCP process's `KTRLR_SESSION` is the caller for every call.

Register it with an MCP client like any stdio server, for example `claude mcp add ktrl -- ktrl mcp --tools tasks`.

## Versioning

The protocol generation (`ktrlr_proto::GENERATION`, sent in `hello`) is the compatibility contract. Within a generation the surface only grows:

- **Keeps the generation:** new methods, new ops, new optional input fields, new output fields, new event types and new error kinds. Clients ignore what they do not know.
- **Moves the generation:** removing or renaming a method, an op, a field or an event type, making an optional input required, or changing the meaning or type of an existing field.

`api/ktrl-ops.json` locks the catalog. A test fails on any change to it until `just ops-update` writes the new copy, so every change shows in a diff and someone reviews it against these rules. The wire messages on this page change only with the generation.
