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
- Ids that leave the daemon are machine-qualified: `box/session/s-1a2b`, `box/t-9f3e`, `box/r-77aa`. A bare id never means "here". A missing machine is an error, not an implicit `local` (Hive mistake 1: empty results and the wrong session, with no error).
- Links between records (a run's `session_id`, a task's `parent_id`, a blocker) carry the machine of the record they point at, which may differ from their own.
- Example to follow: `runs` has `machine TEXT NOT NULL` (`crates/runs/src/store.rs`). Example to avoid: `sessions` and `task_items` have none yet (hc-aceg60lv).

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

- Domain config (workspace roots, repos, worktree directories, agent profiles) lives in the owning machine's `daemon.json`, not in the app's `settings.json`. Example to avoid: the worktree mod reads `worktrees.directory` from the app's settings and uses it on another machine (hc-kmx34okl).
- Environment read by the daemon (`SHELL`, `PATH`, `HOME`) describes the daemon's machine. Resolve it on the machine where the process runs.
- Credentials stay on the machine that uses them, and the code says so where they are read.

### 5. Events name their machine

- Every event (or its payload) names the machine whose data changed, so a client can merge several machines' streams. `session.deleted {id}` and `run.log {run_id, lines}` do not yet (hc-suiicbnl).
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

## Reviewing a diff

For each new or changed op, table, event, config read, path, spawn, create flow or view, ask:

1. Does it name its machine (checklist 1, 2, 5)?
2. Does anything decide on this computer for another one: a path, the env, config, a list of options (3, 4)?
3. Does the app or a mod reach domain data without an op (6)?
4. Is anything machine-specific left unnamed or hidden (7)?

A finding goes on the hc item that owns the commit, with the file and line and the checklist number.

## Tests to write with the feature

- The mechanical checks in `tests/multi_machine.rs` must pass without new exceptions. An exception needs a reason, and for a violation an hc item.
- A test with two machines holding the same id, name and path, checking that the op touches only its target (Hive mistake 2: a lookup on one machine and a read on another returned a different session with the same id).
- Every write to an unreachable machine reports "nothing changed" within a deadline (Hive mistake 9).
