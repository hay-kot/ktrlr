# Messaging

Status: working draft. The one-liner, the pillars and the herdr comparison stance are decided; other options are not. See `open-questions.md` for the choices that need Hayden.

Sources: `README.md`, `UPSTREAM.md`, `docs/`, `defaults/AGENTS.md` and `CHANGELOG.md` (through 0.1.281 and Unreleased) at `537be186`, plus `defaults/features.json`, `docs/security.md`, `docs/cloud-deploy.md` and the ktrlr design docs in Drive (`design-docs/ktrlr-architecture.md`).

## What ktrlr is, in facts

These are true today and safe to say anywhere.

- A desktop app for terminals and coding agents, built in Rust on GPUI. It is a hard fork of herdr-app (Apache-2.0) and runs stock herdr-core for every terminal.
- Terminals live in herdr-core, not the window. Close the window and they keep running. After a reboot or a core crash, kept panes come back in their last folders.
- An agents list shows every agent across your sessions as Working, Blocked, Done or Idle. Claude Code and Codex report that status themselves (OSC 7501), so there is no screen scraping.
- A coding session is a checkout plus its terminals: an agent and named shells. Sessions can start as git worktrees off one shared clone, so several sessions on one repo start fast. Recycle and delete refuse a checkout with uncommitted or unpushed work unless you confirm. The branch in the status bar opens a branch picker, and the bar names the next git step: Commit, Push, or Catch up with the default branch (a merge or a rebase, never a force).
- `ktrl session switch` (or Switch agent... in the row menu) moves a coding session between claude, codex and pi and keeps its conversation. Agents come back when herdr-core loses their terminals (a crash, a stop or a reboot): each one starts again in its tab on the conversation it had. Windows is not covered yet.
- Any agent can ask you a question with options and wait for the answer: the `ask_create` MCP tool or `ktrl ask create`. The ask raises a needs-you state on the agent.
- Other machines over SSH. Sessions on a remote machine run there and keep running when your laptop sleeps. Adding a Linux or Mac machine installs `ktrl` on it.
- The `ktrl` daemon keeps tasks (epics and subtasks), coding sessions, runs, agent workspaces, schedules and pins. One op catalog serves it three ways: a JSON-RPC socket, the `ktrl` CLI and MCP tools (`ktrl mcp`). It is a public, versioned surface for any client, not only the app.
- Agent workspaces and chats: a folder that pre-configures an agent with MCP servers and skills. Workspaces can run on a cron schedule.
- Workflows start work on their own: a `cron` node fires on a schedule, `chat` and `session` nodes start an unattended chat or a coding session for each new message (at most `max_live` at a time), a `task` node files a task for each new item, and a `notify` node raises a notification (info, needs, error or success). Run now starts a cron-fed node at once. A workflow tab is a graph editor: drag node types from a Nodes palette, wire ports, delete and undo. `ktrl workflow change` makes the same edits from the CLI.
- Drive holds each project's documents (plans, research, notes) and shows them in a reader with Mermaid diagrams and wikilinks. You comment on Markdown, HTML and regions of images, and Send gives the comments to an agent, also on another machine. The reader draws `ktrlr-chart` charts (line, bar, histogram, stat tiles), glossary terms, and CSV or TSV files of any size as tables that sort and filter on the machine that holds the file. A document opens in Zed, VS Code or a terminal editor, also on another machine. Drive is off by default: turn it on in Settings > Features.
- The Diff view shows everything a session changed. Agents leave reviews as line comments and a branch description with before and after Mermaid diagrams, comments are threads with replies, and Send returns your comments to the agent in one message. Post to GitHub PR (or `ktrl review publish`) posts your draft comments to the branch's pull request as one review.
- Memory: agents and people keep short lessons in scopes (a repository, a project, an agent workspace, global, or your own). Recall reads the scopes that apply, narrowest first. An approval shows who gave it, a person can mark a memory Accurate or Wrong, a memory whose cited text left its file shows as Stale, and each memory counts how often it was recalled.
- Plugins bundle agent workspaces, workflows, skills, MCP servers, mods and commands. Every agent workspace, workflow, mod and layout belongs to a plugin. Install one from a git repository (paste any https or ssh URL in Browse sources, at a branch, tag or commit) or a folder, check for updates, and roll back or forward to a tagged version. Settings has a Browse sources page, every file a plugin author writes has a JSON Schema, and the Ktrlr workspace has a `ktrlr-plugins` skill that helps an agent draft one. Plugins hold no secrets: ktrlr keeps none, and plugins read tokens from the environment you provide.
- Ktrlr Cloud, on a server you run: a self-hosted web app that shares Drive documents by link, takes comments on them and searches them. Comments come back to the Drive reader. Each release publishes its container image to `ghcr.io/hay-kot/ktrlr-cloud` (amd64 and arm64). There is no hosted service.
- `/setup` in a Ktrlr workspace chat walks you through a first run one step at a time and skips what already works.
- A status bar under each session shows its machine, branch, changed lines, uncommitted and unpushed work, and the pull request with its checks.
- `ktrl port forward <machine> <port>` forwards a port of another machine to this computer, so a dev server there opens in your browser here. A `localhost` link from another machine forwards and opens on a click, and the machine menu lists each machine's listening and forwarded ports.
- Tasks show as a sortable table or a board, grouped by status, epic, repo, machine, session or a tag namespace such as `tag:stage`. Dragging a card to another tag column retags it.
- Updates come on two channels: Stable (releases picked by hand after they ran on Dev) and Dev (every release). Settings > Updates lists the known issues of the stable version you run. `ktrl update` updates a server with no app.
- Settings > Look has 13 more themes from Neovim and the terminal, such as Gruvbox, Catppuccin, Tokyo Night and Solarized.
- The inbox: GitHub search and `exec` sources, JavaScript script nodes, items you hand to an agent as a new session or a message, and `actions.yml` actions. The app guide still calls the `inbox` feature experimental and off by default; Hayden (2026-12-11) does not treat it as experimental, so public copy shows it as a shipped feature. Experimental and off by default: the conversation view, which shows an agent as a conversation instead of its terminal. It covers claude, codex and pi, and gemini, copilot and opencode through ACP (the Agent Client Protocol). It has a Plan card to approve a claude plan, a context-window ring, and `!` to run a shell command.
- The window is files. Layouts arrange it and mods (JavaScript on QuickJS) draw its panels. Save a file and the window reloads. A broken edit keeps the last good version.
- `ktrlr --skill` prints a guide so an agent can change the window for you.
- Tasks are off by default too. Settings > Features turns on Tasks and Drive, and Experimental features such as the inbox and the conversation view.
- One anonymous count a day (since 0.1.231). An installed app posts one `App active` event a day to Hayden's self-hosted Plausible, with its version, OS, architecture and channel, so he knows how many installs are in use. No install id, no usage report (removed in 0.1.190), and nothing goes to herdr except the herdr-core download. It is on by default; Settings > Updates turns it off, and `DO_NOT_TRACK=1` turns it off for one run. Builds from source and the daemon never send it. The site, ktrlr.app, counts page views with the same self-hosted Plausible, with no cookies (`docs/security.md`, Usage data). Never say ktrlr sends nothing.

Limits to state plainly, not hide:

- `install.sh` covers Apple Silicon Macs and Linux (x86_64 and aarch64, glibc 2.35 or newer, as on Ubuntu 22.04) since 0.1.80. Windows x64 has `install.ps1` since 0.1.221, and it updates itself like the others. Intel Macs and other platforms build from source.
- The `ktrl` daemon runs on Windows too: sessions, chats and setup commands run in PowerShell there. Windows has gaps: no desktop notifications yet, and agents do not come back after a core crash. `docs/ktrl-protocol.md` still says the daemon reports `unavailable` on Windows; that line is stale.
- Mac releases are signed ad hoc and not notarized. The Windows build is unsigned, so SmartScreen may ask before the first start.
- Mods are trusted code with your access, not sandboxed. A plugin's mods and commands run with your access too; a new plugin source waits for you to trust it.
- Ktrlr Cloud is self-hosted only. You need a server with Docker, two domains and an SMTP relay (`docs/cloud-deploy.md`).
- The conversation view is experimental.
- It is young. The first release was 2026-12-04, and things change fast. Op catalog and mod API changes follow the versioning rules in `docs/ktrl-protocol.md`, but expect churn.
- One maintainer.

## Start small

Decided (Hayden, 2026-12-11): say that nobody has to use every feature at once. ktrlr shows itself a piece at a time, so a new user is not overwhelmed. This is a product principle, and the app guide states it: "Ktrlr starts small and the person turns on features as they need them" (`defaults/AGENTS.md`, Features).

The facts behind it (`defaults/features.json`):

- On at first: coding sessions, chats and runs.
- Off at first: tasks, Drive, the inbox and the conversation view. Settings > Features turns each on. The Workflows section of the sidebar comes with the inbox feature, so workflow tabs stay out of the window until the inbox is on; workflows in the daemon run either way.
- A feature that is off leaves nothing behind in the window: no panels, menu entries, palette entries or commands.
- Only the window hides things. `hc`, `ktrl` and agents can use every feature either way.
- `/setup` in the Ktrlr workspace chat walks a new user through what to turn on.

How to say it: lead with the small start, then name what you can add. "You don't need all of it on day one." Do not present the feature list as a wall that everyone gets at once. The landing page says it in the feature list's intro, and each card for a feature that starts off says so.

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

Decided (Hayden, 2026-12-05): ktrlr is a product for others. Pitch it to option 1, and be open that it is early with one maintainer. Option 2 gets its own docs page.

Option 2 also gets plugins as a strong point (Hayden, 2026-12-11): a tool builder can package an agent workspace, its workflows, skills, MCP servers, mods and commands as one plugin, publish it from a git repository, and others install, update and roll it back.

Option 3, revised (Hayden, 2026-12-11): we still do not court herdr's users, but the landing page now has a "herdr or ktrlr?" section that helps anyone choose, herdr users included. It says plainly where each one fits, and that herdr is the better pick for some people. See Differentiators. This reverses the 2026-12-05 stance of not inviting the comparison.

## Pitch pillars

From Hayden, 2026-12-05; pillar 3 rewritten and plugins added to pillar 5 on 2026-12-11. The landing page follows this order. Each pillar names what ships today and what is only planned.

1. **A control plane for coding agents.** The lead. One window and one daemon per machine for every agent you run.
2. **Bring any agent, any stack.** ktrlr ships presets for 22 agent CLIs, among them Claude, Codex, Pi, OpenCode, Cursor, Copilot, Amp and Gemini. Anything that runs in a terminal runs in ktrlr, because herdr-core runs it. Agents that speak OSC 7501 (Claude Code and Codex do) also report their status. Do not say every agent reports status: one that does not shows no status.
3. **Agents do the work, you stay in the loop.** The lead story for this pillar (Hayden, 2026-12-11). The site shows it as a live data-flow diagram. The loop, step by step:
    - Work comes in. Workflows start chats and sessions, or file tasks, on a cron schedule or for each new message. The inbox pulls in GitHub searches and the output of your own scripts.
    - Agents pick it up, in coding sessions and chats. Tasks coordinate an orchestrator agent and its workers: `task next --assign` hands out the next leaf task, and comments carry the results. Through the `ktrl` MCP tools one agent can start sessions (`session.create`), read another agent's screen (`session.read`) and send it a message (`session.send`).
    - Agents show you their work in four forms: plans and research in Drive (Markdown), the session's diff (with the agent's own line comments), HTML pages such as mockups, and images such as screenshots.
    - You comment where the problem is: a line of a document or of the diff, an element of an HTML page (the crosshair), or a region of an image. Send returns your comments to the agent, which answers in the thread or changes the work. Diff comments can also go to the branch's GitHub pull request as one review. An agent that needs a decision mid-task asks you a question with options and waits. Never present review as plans only (Hayden, 2026-12-11); the site's diagram plays one pass per form.
    - Memory keeps what the agents learned, scoped to the repository or workspace, so the next agent recalls it.
   This is the start of a software factory, with a person in it. Say "start" and mean it.
4. **Many machines, one view.** The desktop app talks to the local daemon. That daemon links the daemons on your other machines over SSH. Each daemon runs its own machine's sessions, chats, schedules and tasks, and keeps running when the laptop sleeps. The app shows them all in one tree. A diagram carries this pillar.
5. **Sessions and chats are different things.** A coding session is a checkout plus an agent, for work in a repo. A chat runs an agent in an agent workspace: a folder that scopes it with its own command, MCP servers, skills, context and schedules. Example: a GTM assistant has different tools and knowledge from a coding agent. The pitch is "build agents scoped to exactly the job". ktrlr ships a Ktrlr workspace whose chat has the `ktrl` tools, so it can create a new workspace for you (`workspace.create`). Build one, then share it as a plugin: a plugin bundles the workspace with its workflows, skills, MCP servers, mods and commands, and others install it from git. The Ktrlr workspace's `ktrlr-plugins` skill helps an agent draft one.
6. **Built on herdr.** Credit, warmly and visibly, with herdr's mark and a link to herdr.dev. herdr-core runs every terminal and agent and keeps them alive. ktrlr is a fork of herdr-app, the desktop app herdr built. They built a great thing, and we say so.

The landing page's feature grid carries an "experimental" badge (Hayden, 2026-12-11). Keep experimental features out of every other section.

Experimental, shipped but off by default:

- The conversation view: a Claude, Codex or Pi agent shown as a conversation instead of its terminal.

Nothing is listed as in development (2026-12-11). The sync server noted on 2026-12-05 had no defined scope, Hayden did not recall it, and it left the site. Add planned work back only with a scope.

Shipped since the last draft, so out of the planned list: Drive and its reader, diff review, workflows, and Ktrlr Cloud (on a server you run). Ktrlr Cloud is not the web UI planned on 2026-12-05: it shares, comments on and searches Drive documents, and it does not connect to a daemon or show its sessions. Do not describe it as a browser view of ktrlr.

## Problems we solve

Each is a problem the audience has today, with the ktrlr feature that answers it.

| Problem | What ktrlr does |
| --- | --- |
| Five agents in five terminal tabs, and you only learn one was blocked when you check it. | The agents list with Working, Blocked, Done and Idle, from the agents' own status reports. Optional OS notifications per agent or session. |
| Two agents on one repo step on each other's working tree. | Each coding session is its own checkout or worktree off a shared clone. |
| Closing the terminal app or rebooting kills long agent runs. | herdr-core keeps terminals alive outside the window and restores kept panes after a reboot. Agents start again on the conversation they had. |
| Agents on a remote box are a separate world from the ones on your laptop. | Remote machines over SSH, with their sessions in the same tree and agents list. |
| Agents have no shared place to track work. | Tasks in the daemon, reachable from the CLI and MCP, with `--assign` that knows which session is calling. |
| Agents finish work you then have to read in a terminal scrollback, and your feedback goes back as a pasted wall of text. | Agents write plans to Drive and reviews on the diff. You comment on the exact lines, and Send returns every comment to the agent in one message, or posts it to the GitHub pull request. |
| An agent guesses when it should ask, or waits on a question you never see. | Agents ask you a question with options (`ktrl ask create`), and the agent shows as needing you until you answer. |
| An agent hands you a data file too big to open. | Drive opens CSV and TSV files of any size as a table that sorts and filters on the machine that holds the file. |
| Every new agent session starts from zero and repeats the last one's mistakes. | Memory: scoped lessons that agents recall at the start of work, with approval, Accurate and Wrong marks, and Stale flags when the cited code moves. |
| A good agent setup lives on one laptop, and sharing it means a README of manual steps. | Plugins bundle an agent workspace with its workflows, skills, MCP servers, mods and commands. Others install it from git, update it and roll it back. |
| The tool does not fit how you work, and changing it means a fork. | Layouts, keys and mods as files that reload live, and an agent guide so an agent can make the change. |

## Differentiators

Decided (Hayden, 2026-12-11): the landing page has a "herdr or ktrlr?" section. This reverses the 2026-12-05 stance of not inviting the comparison. It is honest and warm, and it never attacks.

The stance, for that section and anywhere else we compare:

- ktrlr is opinionated. It builds a way of working on top of herdr: coding sessions as a first-class object with checks before delete, tasks, the review loop (comments on plans, diffs, HTML pages and images sent back to agents), memory, workflows and plugins. If you want that way of working, ktrlr fits.
- herdr is a funded company (Herdr, Inc.: Y Combinator F26, a $6M seed led by Bessemer). ktrlr is a smaller project, built by one developer in the open. Say both plainly, without making a point of it (Hayden, 2026-12-11: no "Claude subscription" line).
- herdr is ahead in places, and we say so: a Homebrew cask and a DMG, a phone app for iOS, iPad and Android, a large mod and layout gallery, a team behind it, and Herdr Cloud, a planned relay to link machines (waitlist, no price). If you want a polished terminal and session manager with a team behind it, herdr is the better pick.
- ktrlr runs on herdr-core. Picking ktrlr still means using herdr's work.

What ktrlr adds over herdr-app (checked against herdr.dev and the herdr-app repo on 2026-12-11; check again before publishing):

- Coding sessions as a first-class object in the daemon, with risk checks before recycle or delete. Worktrees alone are not the difference: herdr-app ships a worktree mod that nests spaces under a repo.
- The `ktrl` daemon: tasks, runs, workspaces, workflows, schedules and pins, with CLI and MCP from one op catalog.
- First-party MCP tools and tasks for agent-to-agent work. Messaging alone is not the difference: herdr-core already lets agents steer each other with `hc run --bg`, `hc send` and `hc wait`, and `hc schema` describes its API.
- The review loop: plans, diffs, HTML pages and images you comment on, with Send to return the comments to an agent.
- Memory that agents recall and people check.
- Agent workspaces and chats, shared as plugins.
- What each sends: herdr-app releases send a daily usage report with an install id by default; ktrlr sends one anonymous count a day. State our fact; do not attack theirs.

Shared with herdr-app, so not differentiators: the agents list and its four states, SSH machines, terminals that outlive the window, layouts and mods, git worktrees, agents messaging each other through herdr-core, the agent guide. Say "ktrlr has", never "only ktrlr has".

The Herdr phone app can reach ktrlr's terminals (since 0.1.43): ktrlr runs its own core session, so set `HC_SESSION=ktrlr` for ssh commands in the shell's always-read file (`defaults/AGENTS.md`, "Reaching ktrlr's terminals from a phone or another computer"). It takes that one setup step; do not call it built-in support.

### Feature comparison table

| Row | herdr-app | ktrlr |
| --- | --- | --- |
| Agent status: working, blocked, done, idle | yes | yes, from the same core |
| Terminals that outlive the window | yes | yes, from the same core |
| SSH machines | yes | yes, with a daemon on each one |
| Layouts and mods | yes, with a large gallery | yes, no gallery yet |
| Git worktrees | yes, with the worktree mod | yes, as coding sessions, with checks before delete |
| Tasks agents can read and write | community mods | built in, from the CLI and MCP |
| MCP tools for agents | third-party servers | built in: <code>ktrl mcp</code> |
| Agent workspaces and chats | - | yes |
| Schedules and workflows | - | cron, GitHub searches and scripts start chats and sessions, and file tasks |
| Review an agent's plan, send comments back | - | yes, in Drive |
| Agent comments on a diff | a Changes panel | yes, with reply threads |
| Agent memory | your notes in <code>AGENTS.local.md</code> | scoped memories you approve |
| Plugins that bundle a setup | mods and layouts | workspaces, workflows, skills, MCP servers and mods |
| Installers | macOS, Linux, Windows, Homebrew | macOS (Apple Silicon), Linux, Windows (x64) |
| Phone app | yes | use herdr's: it reaches ktrlr's terminals with one setting |
| Usage data | a daily report, on by default, with an off switch | one anonymous count a day, on by default, with an off switch |
| Who builds it | Herdr, Inc.: YC F26, $6M seed | one developer, in the open |
| Price and license | free, Apache-2.0 | free, Apache-2.0 |

Kept in step with the landing page's table (2026-12-11; the Phone app row re-synced to the page's wording on 2026-12-11). Change both together. Notes for readers of this doc: the GitHub-search source in "Schedules and workflows" is the inbox; and since 0.1.177 agents can approve memories too, so "you approve" means approval is yours to give, not only yours.

Sources for the herdr column, checked 2026-12-11 (herdr-app 0.1.21 of 2026-12-08, herdr-core 0.1.23):

- https://herdr.dev
- https://github.com/herdrdev/herdr-app (README, CHANGELOG, docs/security.md, defaults/AGENTS.md)
- https://herdr.dev/mobile
- https://herdr.dev/blog/herdr-raised-a-seed
- https://herdr.dev/blog/connecting-the-machines

Against a plain terminal plus tmux:

- Agent status from the agent itself, not from guessing at screen text.
- Terminals that outlive the window without a multiplexer in between. (Claude reports status only when nothing sits between it and core.)

Do not claim:

- That ktrlr replaces herdr-core. It runs stock core and depends on it.
- Anything about the Approvals mod as shipped. It is an example in `examples/mods/approvals`, not a default mod.
- A hosted Ktrlr Cloud. It runs only on a server you run. Its container image is published (`ghcr.io/hay-kot/ktrlr-cloud`), but you still host it.
- That Ktrlr Cloud is a web UI for ktrlr. It does not connect to a daemon or show sessions.
- A sync server. Nothing like it is planned with a scope.
- The conversation view as finished. It is experimental and off by default.
- That every feature is on at first. Tasks, Drive, the inbox and the conversation view are off until you turn them on in Settings > Features.
- Homebrew, a DMG, notarized Mac builds or a signed Windows build. Mac builds are signed ad hoc, the Windows build is unsigned, and Intel Macs build from source.
- Full Windows parity. The app, the daemon and `install.ps1` work there, but desktop notifications and agents that come back after a core crash do not yet.
- The conversation view for every agent. It covers claude, codex, pi, gemini, copilot and opencode; other presets run in their terminal only.
- The conversation view's side rail (Plan, Changes, Subagents). It shipped in 0.1.197 and was removed.
- Summarize in diff review or a Hive import. Both shipped and were removed (Summarize in 0.1.86, in favor of the agent's own review skills and the Send note; the Hive import in 0.1.124).
- Plugin secrets. They were removed on purpose: ktrlr keeps no secrets.
- That only people approve memories. Since 0.1.177 agents can approve too, and the approval names who gave it.

## Proof points

Decided (Hayden, 2026-12-11): no release count. The changelog count is out of every page.

- `docs/ktrl-protocol.md`: a full public protocol with error kinds, idempotency keys and versioning.
- `api/ktrl-ops.json`: the checked-in op catalog.
- `defaults/AGENTS.md`: the guide of about 5,700 lines the app writes for agents on every start.
- JSON Schemas for every file a plugin author writes, generated from the types ktrlr reads.
- `docs/cloud-deploy.md`: a full self-hosting guide for Ktrlr Cloud, with a published image for each release and its security choices (a sandboxed second domain for shared HTML, sign-in rate limits, quotas).
- Data stance: one anonymous daily count (version, OS, architecture, channel) to a self-hosted Plausible, on by default, with a switch in Settings > Updates. `docs/security.md` says exactly what is sent, and that the site uses the same Plausible.

## Words

Voice: first person singular. Hayden builds ktrlr on his own, so public copy says "I", never "we" (decided 2026-12-05).

Use:

- session, tab, pane, terminal, machine, task, run, workspace, chat (the app's own nouns, as the README uses them)
- Drive (the app's name for project documents and their reader; capitalized)
- Ktrlr Cloud, always paired with "on a server you run" (or "self-hosted") the first time on a page. Never "the cloud" or "ktrlr's cloud" alone.
- plugin (a bundle of agent workspaces, workflows, skills, MCP servers, mods and commands)
- workflow (what starts work on a schedule or for each new message)
- memory, memories (scoped lessons agents recall; not "knowledge base")
- agent, coding agent
- "start small", "turn it on when you want it", "off at first" (for progressive disclosure)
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
