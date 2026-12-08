---
name: multi-machine
description: ktrlr's multi-machine rule as a checklist, with ktrlr examples and the mistakes Hive made when it added remote machines late. Use before you add or change an op, a record or table, an event, a config key, a file path, a process spawn, a create flow or a view that shows domain data, and when you review a diff for the rule.
---

# Multi-machine checklist

Every feature is multi-machine from the start (AGENTS.md "Where code goes", `.hive/design-docs/ktrlr-architecture.md` Topology). Remote daemons arrive in step 8, but nothing waits for step 8: a feature built for one machine gets retrofitted later, one RPC at a time, and Hive shows how that ends (`.hive/research/hive-remote-machine-mistakes.md`). The current state of main is in `.hive/research/multi-machine-audit.md`.

The app is a view over its local daemon. The daemon owns the data and reaches the other machines. "Machine" means one thing: a computer that runs a daemon and a core. Do not call anything else a server or a host.

`tests/multi_machine.rs` checks the mechanical parts in the gate. The rest is on you and the reviewer.

## The checklist

### 1. Every record carries its machine

- A table or stored record has a `machine` column. A table whose rows belong to a parent row (`steps`, `log_lines`, comments) takes the parent's machine.
- Ids that leave the daemon are machine-qualified: `box/s-1a2b`, `box/t-9f3e`, `box/r-77aa`, and the hub's own records as `local/s-1a2b` (Hayden, approval #15). `qualify::reply` and `qualify::own_event` do it at the socket edge, and `every_op_that_answers_ids_is_qualified` fails when a new op answers ids without a branch there. Inside the daemon (stores, caches, pins, core labels) the hub's own ids stay bare.
- An id that comes in may be bare or `local/<id>`: both mean this machine (`machines::inputs::normalize`). A linked machine's answers lose their `local/` when the hub takes them in (`qualify::from_remote`), so the hub never builds `box/local/...` (Hive mistake 1 was a missing machine that silently read as here; a bare id is now a defined form, not a missing one).
- Links between records (a run's `session_id`, a task's `parent_id`, a blocker) carry the machine of the record they point at, which may differ from their own.
- Example to follow: `runs` has `machine TEXT NOT NULL` (`crates/runs/src/store.rs`). `sessions` and `task_items` got theirs late, through a migration with `DEFAULT 'local'`.

### 2. Every op that acts on a machine takes one, defaulting to local

- An op takes a `machine` input (default `local`), or its target is a machine-qualified id or address. `terminal.*` takes an address like `box/t7`, and core routes it. `session.create`, `run.exec` and `repo.list` take `machine`.
- A list merges every machine and labels each row. A filter by machine is fine, but it does not replace the merge.
- A create flow asks which machine, and defaults to local. Its options (repos, agents, rules, folders) come from that machine's daemon, never from this computer's config or PATH (Hive mistake 7: `--agent` checked against the client's config). Example to follow: the new-session dialog asks the chosen machine which agents are installed, and asks again when the machine changes (`machine_picked` in `src/new_session.rs`).
- A machine-free op says so in `tests/multi_machine.rs` with a reason.

### 3. No local paths, PIDs or ports in records meant for other machines

- Nothing on the wire is a client path. A path in a request is a path on the target machine, checked there (`session.create`'s `path`, `run.exec`'s `cwd`). Large payloads travel in the request, not as a temp-file reference.
- A stored path belongs to the record's machine and is only ever read there. Do not run git on `Session.path` from another machine's daemon (Hive mistake 3: read here, about there).
- PIDs, ports and sockets are local facts. Keep them out of records and events that another machine reads.

### 4. Config and secrets say which machine owns them

- Domain config (workspace roots, repos, worktree directories, agent profiles) lives in the owning machine's `daemon.json`, not in the app's `settings.json`. Example to avoid: a worktree mod read `worktrees.directory` from the app's settings and used it on another machine (hc-kmx34okl).
- Environment read by the daemon (`SHELL`, `PATH`, `HOME`) describes the daemon's machine. Resolve it on the machine where the process runs.
- Credentials stay on the machine that uses them, and the code says so where they are read.

### 5. Events name their machine

- Every event (or its payload) names the machine whose data changed, so a client can merge several machines' streams, and the hub machine-qualifies the ids in relayed events (`qualify::event_data`).
- A view of another machine's data gets that machine's events through the hub. It never polls, and never listens to the local event bus for data it does not own (Hive mistake 3: a 10 s poll because servers had no event stream).

### 6. The app touches domain data only through the daemon

- The app never opens a store, scans folders, runs git or reads domain config. It does not link the store crates. If a view needs something, add an op.
- Mods follow the same rule. `exec("git", …, { on })` reaches the right machine but is not an op: it polls and cannot be merged (hc-b988hobu). Do not add new ones.
- App state is the app's own: layouts, keys, settings, features, mods, window placement, update, telemetry, the local core binary. That may use the disk in `src/`, and `tests/multi_machine.rs` lists each file with its class.
- Caller identity is a token the owning daemon issues (`KTRLR_SESSION`), never a cwd, a path or a PID. It must name its machine (hc-vitci58d).

### 7. Home-only things are named as such

Some things really belong to one machine. Name them, with the reason, where they live and in `tests/multi_machine.rs`:

- the local core and its binary, the local socket, `daemon.json` of this daemon;
- notifications, link opening and pickers on the computer the user sits at;
- credentials, polling of this machine's folders, and schedules that must run once (guard them so two machines don't both run them).

A control that cannot work for another machine yet stays visible, faded, with a tooltip that says why, and an hc item (ui-design: no layout shift; Hive mistake 4: features hidden instead of routed).

### 8. Agent-facing data lives on the agent's machine

Anything written for an agent to read (review feedback, archives, logs, handoff notes) is written on the machine where the agent runs, or served by an op. Hive wrote sent and dismissed review feedback under the client's data dir, so an agent on a server never saw it (Hive mistake 8).

### 9. Remote calls fail fast and say nothing changed

- Every call to another machine has a deadline. A write that times out or fails reports that nothing changed, and leaves no half-made state (Hive mistake 9: a delete that waited 8 minutes, then removed the clone and kept the row).
- A failed call is not a reason to mark the machine offline, and a slow but healthy machine is not down after 5 s.
- Compatibility is checked once, at `hello` (`generation`, the catalog version), not per op (Hive mistake 10: an "older server answers Unimplemented" path per RPC).

### 10. One word, one surface

- "Machine" means one thing. Nothing else in the CLI, ops or UI is a server or host (Hive mistake 11: `--server` meant a remote hive host and a Drive server).
- The CLI, MCP, the app and mods all reach the daemon through the op catalog. `ktrl` serves MCP from the same catalog, so a `machine` input on an op reaches every surface at once. A new surface that calls a store or a service directly is a finding (Hive mistake 5: MCP and the desktop never reached servers).

### 11. An agent runs as its own CLI, under the person's own login

Hayden, 2026-12-07 (t-6wxnoz5v), following T3 Code: ktrlr drives an agent only through its official CLI, spawned on the session's machine under the login that machine's user already has, and reads only that CLI's own output. The full rule, with what each agent reads and writes, is in `.hive/design-docs/2026-12-07-rich-chat-view.md` ("Rule: the agent's own CLI, the person's own login").

- Spawn the CLI (`claude -p --input-format stream-json ...`, `codex app-server`, `pi --mode rpc`) or its TUI in a core terminal. No agent SDK that takes a token from ktrlr.
- Read its stdout, its own transcript (`~/.claude/projects/<cwd>/<id>.jsonl` on the session's machine) or its own history request (codex's `thread/turns/list` pages, else `thread/read`; pi's `get_messages`). Nothing else.
- Never read, copy, store or forward an agent's credentials: `~/.claude/.credentials.json`, the macOS keychain entry, `~/.codex/auth.json`, pi's auth files. Never set `ANTHROPIC_API_KEY` or `OPENAI_API_KEY` for an agent.
- Never call a model provider's API from the daemon or the app. A feature that needs what the CLI does not print (usage, rate limits, a model list) shows what the CLI says, or nothing.
- Why: Anthropic's terms bar subscription OAuth in third-party products (February 2026), and OpenCode removed its Claude Pro/Max login for that reason.

## Hive's patterns, and where each one is checked

From `.hive/research/hive-remote-machine-mistakes.md`. The numbers in brackets are the checklist sections above.

| Pattern | What it looks like | Checked by |
|---|---|---|
| 1. Implicit local | a bare id, path or link means "here" when the machine is missing | [1] review; `tests/multi_machine.rs` ops and tables |
| 2. Read here, about there | a view or op reads the local store, path or terminal for a target elsewhere | [3], [6]; the git and disk lists in `tests/multi_machine.rs` |
| 3. Hidden instead of routed | a control hidden or refused for a remote target, with no item | [7] review; grep below |
| 4. Surface without routing | a new surface calls a local service, not the op catalog | [10]; `every_crate_links_only_the_workspace_crates_its_role_allows` and `the_app_and_mods_call_only_catalog_ops` (`tests/architecture.rs`) |
| 5. Path or env as identity | caller found by cwd, pid or env var | [6] review |
| 6. Client decides for the server | client options, config, paths or temp files decide on another machine | [2], [3], [4] review |
| 7. Agent data on the wrong machine | archives, reviews, notes written where the agent is not | [8] review |
| 8. Happy-path transport | no deadline, no "nothing changed", no hostile-machine harness | [9] review; step 8 harness |
| 9. Per-feature compatibility | a version check per op | [9]: `hello` only |
| 10. Vocabulary drift | more than one meaning for machine or server | [10] review |
| 11. Tests lag features | no two-machine test per op | tests section below |

## Audit checks

Run these for a full audit (the last one is `.hive/research/multi-machine-audit.md`). The gate runs the mechanical ones on every commit.

1. Every op, CLI command, MCP tool, mod API call and UI action takes a machine, from an input or its target's address, or is classified machine-free with a reason. Gate: `every_op_takes_a_machine_or_a_machine_qualified_target`.
2. Every stored record has a machine, and every id or absolute path column that is shown, linked or sent elsewhere carries one. Gate: `every_persisted_record_has_a_machine`.
3. A fixture of two machines with the same ids, names and paths shows each op touches only its target. Fixture: `common::Machines`.
4. Grep views and mods for `this machine`, `this computer`, `here only`, `local only`, `not here`, `remote` guards and `unwrap_or(LOCAL)`. Each hit is home-only with a reason, or links an hc item.
5. Caller identity is a machine-issued token. Grep for `current_dir`, `env::var` and `KTRLR_SESSION` where a caller is resolved.
6. Forms take their options from the target machine's daemon. Grep op inputs for paths that the client fills in.
7. Agent-facing outputs are written on the agent's machine or served by an op.
8. Every remote call has a deadline, failed writes report no change, and the step 8 harness covers slow, frozen, noisy-login, old-version and unknown-TERM machines.
9. One handshake (`hello`) gates compatibility.
10. "Machine" means one thing everywhere.
11. Every catalog op has a two-machine test, listed from the catalog so a new op fails until it has one. Gate: `every_op_has_a_two_machine_test_or_is_pending` in `crates/ktrl/tests/two_machines.rs`; the ops without one yet are in its `PENDING` list, each with its reason.
12. A view of another machine's data gets that machine's events through the hub, never a poll or the local event bus. Gate: the git list in `tests/multi_machine.rs` stops new polling mods.

## Reviewing a diff

For each new or changed op, table, event, config read, path, spawn, create flow or view, ask:

1. Does it name its machine (checklist 1, 2, 5)?
2. Does anything decide on this computer for another one: a path, the env, config, a list of options (3, 4)?
3. Does the app, a mod or a new surface reach domain data without an op (6, 10)?
4. Is anything machine-specific left unnamed or hidden (7)?
5. Is agent-facing data written where the agent runs (8)?
6. Does a call to another machine have a deadline, and does a failure leave nothing half-made (9)?
7. Does it reach an agent other than through its own CLI and output, or touch an agent's credentials or a model provider's API (11)?

A finding goes on the hc item that owns the commit, with the file and line and the checklist number.

## Tests to write with the feature

- The mechanical checks in `tests/multi_machine.rs` must pass without new exceptions. An exception needs a reason, and for a violation an hc item.
- A test with two machines holding the same id, name and path, checking that the op touches only its target (Hive mistake 2: a lookup on one machine and a read on another returned a different session with the same id). Use `common::Machines` in `crates/ktrl/tests`: a second daemon with its own home, reached through `Scratch::stdio_argv()` (`ktrl daemon stdio`, the relay a real machine runs over ssh), so the test runs in CI without ssh.
- A two-machine test per op, named `two_machines_<op>` in `crates/ktrl/tests/two_machines.rs`. The file checks the catalog: a new op fails until it has its test or a `PENDING` entry with its item.
- Every write to an unreachable machine reports "nothing changed" within a deadline (Hive mistake 9).
