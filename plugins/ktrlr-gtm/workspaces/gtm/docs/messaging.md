# Messaging

Status: working draft. The one-liner and the stance are decided; other options are not. See `open-questions.md` for the choices that need Hayden.

Sources: `README.md`, `UPSTREAM.md`, `docs/`, `defaults/AGENTS.md` and `CHANGELOG.md` at `eb52209`, plus the ktrlr design docs in Drive (`design-docs/ktrlr-architecture.md`).

## What ktrlr is, in facts

These are true today and safe to say anywhere.

- A desktop app for terminals and coding agents, built in Rust on GPUI. It is a hard fork of herdr-app (Apache-2.0) and runs stock herdr-core for every terminal.
- Terminals live in herdr-core, not the window. Close the window and they keep running. After a reboot or a core crash, kept panes come back in their last folders.
- An agents list shows every agent across your sessions as Working, Blocked, Done or Idle. Claude Code and Codex report that status themselves (OSC 7501), so there is no screen scraping.
- A coding session is a checkout plus its terminals: an agent and named shells. Sessions can start as git worktrees off one shared clone, so several sessions on one repo start fast. Recycle and delete refuse a checkout with uncommitted or unpushed work unless you confirm.
- Other machines over SSH. Sessions on a remote machine run there and keep running when your laptop sleeps. Adding a Linux or Mac machine installs `ktrl` on it.
- The `ktrl` daemon keeps tasks (epics and subtasks), coding sessions, runs, agent workspaces, schedules and pins. One op catalog serves it three ways: a JSON-RPC socket, the `ktrl` CLI and MCP tools (`ktrl mcp`). It is a public, versioned surface for any client, not only the app.
- Agent workspaces and chats: a folder that pre-configures an agent with MCP servers and skills. Workspaces can run on a cron schedule.
- The window is files. Layouts arrange it and mods (JavaScript on QuickJS) draw its panels. Save a file and the window reloads. A broken edit keeps the last good version.
- `ktrlr --skill` prints a guide so an agent can change the window for you.
- One anonymous count a day, and nothing more. An installed app sends its version, OS, architecture and channel once a day so we know how many installs are in use. No install id, no usage report, one switch to turn it off.

Limits to state plainly, not hide:

- The install script covers Apple Silicon Macs only. Other platforms build from source. The `ktrl` daemon runs on macOS and Linux; on Windows it reports `unavailable`.
- Releases are signed ad hoc and not notarized.
- Mods are trusted code with your access, not sandboxed.
- It is young. The first release was 2026-12-04, and the changelog moves fast. Op catalog and mod API changes follow the versioning rules in `docs/ktrl-protocol.md`, but expect churn.
- One maintainer.

## One-liner

Option A (the README today): "Ktrlr is a desktop app for terminals and coding agents. Keep work in sessions, see which agents need you, and leave terminals running when you close the window."

- For: true, plain, already in use.
- Against: herdr-app could say the same sentence. It names nothing ktrlr adds.

Option B: "Ktrlr is a desktop app for running many coding agents across repos and machines. Each agent gets its own checkout, you see which ones need you, and the work keeps running when you close the window."

- For: names the job (many agents, many repos, many machines) and the thing herdr-app does not do (sessions as checkouts).
- Against: longer. "Many" invites the question "how many?"

Option C: "A desktop control plane for coding agents: sessions, tasks and terminals on every machine, driven from one window or from the `ktrl` CLI."

- For: matches the architecture doc's own framing and covers the daemon.
- Against: "control plane" is infra language. It reads as abstract to someone who just wants their agents in one place.

Decided (Hayden, 2026-12-05): C. Use it as the site's lead. The README still says A; changing it is a separate step.

## Landing headline

Decided (Hayden, 2026-12-05): **B, "One controller for every agent, on every machine."** "Take the controls." heads the closing call to action, around the logo's controller and the install command.

The options we weighed:

Hayden, 2026-12-05: the headline should bring in the controller idea. You are the developer, and ktrlr is your controller for the control plane and the software-factory parts. The one-liner (C) stays as the lede under the headline, so "control plane" is still said plainly.

- **A. "You hold the controller. Your agents do the work."** Says the controller idea and who does what. A little long.
- **B. "One controller for every agent, on every machine."** Concrete and true today; ties to the many-machines pillar.
- **C. "Run your agents like a factory floor."** Leans on the software-factory direction. Risk: the factory is a direction, not a shipped thing.
- **D. "Take the controls."** Short and punchy. Says least on its own; leans on the lede.

Recommendation: B, because every word is true today and it names the controller. A is the best voice if you want the developer in the line.

## Audience

Option 1: developers who run several coding agents at once (Claude Code, Codex, pi) across a few repos, and sometimes a remote box. They live in terminals and want one place to see who is blocked.

Option 2: people who build their own agent tooling: orchestrators, conductors, custom UIs. They want a daemon with tasks, sessions and terminals behind a stable protocol and MCP.

Option 3: herdr-app users who want sessions, tasks and worktrees on top of what they have.

Decided (Hayden, 2026-12-05): ktrlr is a product for others. Pitch it to option 1, and be open that it is early with one maintainer. Option 2 gets its own docs page. Do not target option 3: courting herdr's users from a fork reads badly.

## Pitch pillars

From Hayden, 2026-12-05. The landing page follows this order. Each pillar names what ships today and what is only planned.

1. **A control plane for coding agents.** The lead. One window and one daemon per machine for every agent you run.
2. **Bring any agent, any stack.** ktrlr ships presets for 22 agent CLIs, among them Claude, Codex, Pi, OpenCode, Cursor, Copilot, Amp and Gemini. Anything that runs in a terminal runs in ktrlr, because herdr-core runs it. Agents that speak OSC 7501 (Claude Code and Codex do) also report their status. Do not say every agent reports status: one that does not shows no status.
3. **Agents work together.** Tasks coordinate an orchestrator agent and its workers: `task next --assign` hands out the next leaf task, and comments carry the results. Through the `ktrl` MCP tools, one agent can start sessions (`session.create`, one or many in a call), read another agent's screen (`session.read`) and send it a message (`session.send`). This is the start of a software factory. Say "start" and mean it: the factory's other parts are not built.
4. **Many machines, one view.** The desktop app talks to the local daemon. That daemon links the daemons on your other machines over SSH. Each daemon runs its own machine's sessions, chats, schedules and tasks, and keeps running when the laptop sleeps. The app shows them all in one tree. A diagram carries this pillar.
5. **Sessions and chats are different things.** A coding session is a checkout plus an agent, for work in a repo. A chat runs an agent in an agent workspace: a folder that scopes it with its own command, MCP servers, skills, context and schedules. Example: a GTM assistant has different tools and knowledge from a coding agent. The pitch is "build agents scoped to exactly the job". ktrlr ships a Ktrlr workspace whose chat has the `ktrl` tools, so it can create a new workspace for you (`workspace.create`).
6. **Built on herdr.** Credit, warmly and visibly, with herdr's mark and a link to herdr.dev. herdr-core runs every terminal and agent and keeps them alive. ktrlr is a fork of herdr-app, the desktop app herdr built. They built a great thing, and we say so.

Planned, not shipped. Hayden decided on 2026-12-05 to list them in the landing page's feature grid with an "in development" badge. Keep them out of every other section until they ship:

- The inbox: a workflow engine that pulls work in from other places, processes it and sends it to agent sessions.
- An embedded web UI that connects to any daemon and shows its work.
- Drive views and diff review.
- A sync server that keeps your machines in step (Hayden, 2026-12-05; scope not defined yet, so the site says only that much).

## Problems we solve

Each is a problem the audience has today, with the ktrlr feature that answers it.

| Problem | What ktrlr does |
| --- | --- |
| Five agents in five terminal tabs, and you only learn one was blocked when you check it. | The agents list with Working, Blocked, Done and Idle, from the agents' own status reports. Optional OS notifications per agent or session. |
| Two agents on one repo step on each other's working tree. | Each coding session is its own checkout or worktree off a shared clone. |
| Closing the terminal app or rebooting kills long agent runs. | herdr-core keeps terminals alive outside the window and restores kept panes after a reboot. |
| Agents on a remote box are a separate world from the ones on your laptop. | Remote machines over SSH, with their sessions in the same tree and agents list. |
| Agents have no shared place to track work. | Tasks in the daemon, reachable from the CLI and MCP, with `--assign` that knows which session is calling. |
| The tool does not fit how you work, and changing it means a fork. | Layouts, keys and mods as files that reload live, and an agent guide so an agent can make the change. |

## Differentiators

Against herdr-app (checked on herdr.dev 2026-12-05; check again at each upstream review):

- Coding sessions as checkouts and worktrees, with risk checks before recycle or delete.
- The `ktrl` daemon: tasks, runs, workspaces, schedules and pins, with CLI and MCP from one op catalog.
- Pages (Code, Chats, Tasks, Runs) and saved views.
- Agent workspaces and chats.
- What each sends: herdr-app releases send a daily usage report with an install id by default; ktrlr sends one anonymous count a day. State our fact; do not attack theirs.

Shared with herdr-app, so not differentiators: the agents list and its four states, SSH machines, terminals that outlive the window, layouts and mods, the agent guide. Say "ktrlr has", never "only ktrlr has".

Where herdr-app is ahead, so do not invite the comparison: installers for Linux and Windows, Homebrew, a phone app, a large mod and layout gallery, a team behind it. The Herdr phone app does not see ktrlr's terminals today, because ktrlr runs its own core session.

Against a plain terminal plus tmux:

- Agent status from the agent itself, not from guessing at screen text.
- Terminals that outlive the window without a multiplexer in between. (Claude reports status only when nothing sits between it and core.)

Do not claim:

- That ktrlr replaces herdr-core. It runs stock core and depends on it.
- Anything about the Approvals mod as shipped. It is an example in `examples/mods/approvals`, not a default mod.
- Drive, diff review, the inbox or a web UI. They are planned, not shipped. Drive ops exist in the daemon; the views do not.
- Windows or Linux installs. Linux and Windows build from source only.

## Proof points

- `docs/ktrl-protocol.md`: a full public protocol with error kinds, idempotency keys and versioning.
- `api/ktrl-ops.json`: the checked-in op catalog.
- `defaults/AGENTS.md`: the 2,300-line guide the app writes for agents on every start.
- The changelog: 38 releases between 2026-12-04 and 2026-12-05. That shows pace, but it also shows youth. Use with care.
- Data stance: one anonymous daily count (version, OS, architecture, channel), on by default, with a switch in Settings > Updates. `docs/security.md` says exactly what is sent.

## Words

Voice: first person singular. Hayden builds ktrlr on his own, so public copy says "I", never "we" (decided 2026-12-05).

Use:

- session, tab, pane, terminal, machine, task, run, workspace, chat (the app's own nouns, as the README uses them)
- agent, coding agent
- control plane (from the one-liner; explain it with the concrete nouns after it, never on its own)
- software factory (only as a direction: "the start of a software factory", tied to tasks and agent-to-agent tools that ship today)
- "keeps running", "needs you", "blocked"
- herdr-core, herdr-app (exact names, with links)

Avoid:

- hype: "supercharge", "seamless", "blazing", "next-gen", "AI-powered", "10x"
- "orchestrator" for ktrlr itself. Orchestration stays outside ktrlr by design (`ktrlr-architecture.md`); ktrlr gives the primitives. "Your orchestrator agent" is fine: that is an agent role, not ktrlr.
- "replaces herdr", "better herdr", "herdr killer"
- "platform", "ecosystem"
- "space" for anything other than a group of terminals. herdr's meaning stands.
- Bare "workspace". Say "agent workspace" the first time on a page. "Chats" and "agent workspace" are still working names in the app guide; if they change, the site changes with them.
