<p align="center">
  <img src="assets/icons/ktrlr.svg" width="160" alt="">
</p>

<h1 align="center">Ktrlr</h1>

Ktrlr is a desktop control plane for coding agents: sessions, tasks and terminals on every machine, driven from one window or from the `ktrl` CLI.
Keep work in sessions, see which agents need you, and leave terminals running when you close the window.

<!-- The GIF lives on the demo-media prerelease, so the repo carries no media. scripts/demo makes it. -->
![The Ktrlr Code page: three agents work in three sessions. pi and Claude finish, and Codex stops to ask a question.](https://github.com/hay-kot/ktrlr/releases/download/demo-media/code-page.gif)

## Install

On an Apple Silicon Mac or on Linux (x86_64 or aarch64, glibc 2.35 or newer, as on Ubuntu 22.04):

```sh
curl -fsSL https://github.com/hay-kot/ktrlr/releases/latest/download/install.sh | sh
```

It downloads the newest Stable [release](https://github.com/hay-kot/ktrlr/releases) (`sh -s -- --channel dev` picks Dev), checks its sha256, puts Ktrlr.app in /Applications and links `ktrlr` and `ktrl` in `~/.local/bin`. Set `KTRLR_INSTALL_DIR=$HOME/Applications` if /Applications is not writable. Releases are signed ad hoc, not notarized. On Linux it puts the app in `~/.local/share/ktrlr/app`, links `ktrlr` and `ktrl` in `~/.local/bin` and adds a desktop entry. The Linux builds reach a release some 10 to 15 minutes after the Mac build. On a server with no app, `ktrl update [--channel dev|stable]` brings ktrl to its channel's newest build. On first start the app asks to install its pinned herdr-core, and then updates itself. On Windows (x64), run this in PowerShell:

```powershell
powershell -c "irm https://github.com/hay-kot/ktrlr/releases/latest/download/install.ps1 | iex"
```

It puts the app in `%LOCALAPPDATA%\Programs\ktrlr`, adds it to your PATH and the Start menu, and needs no admin. It installs Stable; to install Dev, set `$env:KTRLR_CHANNEL='dev'` before `irm`, or run the file with `-Channel dev`. It never replaces a newer installed app. The Windows build is unsigned, so SmartScreen may ask before the first start. Other platforms: build from source (see below).

## Bring any agent

Ktrlr ships presets for 23 agent CLIs, among them Claude, Codex, Pi, OpenCode, Cursor, Copilot, Amp and Gemini.
Anything else that runs in a terminal runs here too: herdr-core runs it, so there is no list of supported tools to wait on.
Agents that report their status (Claude Code and Codex do) also show whether they are working, blocked or done.

## Find your work

A **session** holds work on one machine, usually in one repo. Each session has **tabs**. Split a tab into **panes** to put terminals or mod panels beside each other.

An unnamed session follows its first terminal's folder. Name a session or tab when you want a label that stays.
New tabs start in the focused terminal's folder.

The agents sidebar brings agents from your sessions into one list, including workers started by another agent.
Agents that report status show as:

- **Working:** still busy.
- **Blocked:** waiting for you.
- **Done:** finished while you were looking elsewhere.
- **Idle:** not working, or a finished agent you have looked at.

Click an agent to see it. A worker without a pane opens in **peek**, over your tab. Keep it as a tab if you want it beside your other work.
Ctrl-click a live terminal address in terminal text to peek at it; use Cmd-click on macOS.
An address such as `t7` means a terminal on the same machine as the terminal showing it. `vps/t7` names one on another machine.

The window arranges terminals. The core runs them.
Closing the window leaves them running; closing a pane or tab ends its terminals.
After a reboot or core crash, kept panes come back in their last folders.
A program that tells the terminal how to resume it ([OSC 7577](https://www.superlogical.com/rex/docs/build/program-resume), pi does) starts again there; other panes get a fresh shell.

## Work on another machine

Add an SSH machine from Settings → Machines or the sidebar's Add machine action.
Pick a host from your SSH config or type how SSH reaches it.
Sessions on that machine run their terminals there, not on your computer.

Each machine keeps its sessions, tabs and splits in its core. Connected screens share that structure and the live terminals, but keep their own focus and zoom.
Remote work keeps running when your local window closes or your laptop sleeps, as long as the remote machine and core stay up.

Each machine also runs a `ktrl` daemon. The app talks to the one on your computer, and that daemon links the daemons on your other machines over SSH.
Each daemon keeps its own machine's coding sessions, chats, schedules and tasks, and the app shows them all in one tree.

## Agents that work together

A **coding session** is a checkout plus its terminals: an agent and named shells.
It can start as a git worktree off one shared clone, so several agents work on one repo without sharing a working tree.
Recycle and delete check for uncommitted or unpushed work first.

**Tasks** live in the daemon as epics and the tasks under them.
An orchestrator agent can split the work into an epic, and each worker takes the next task with `ktrl task next <epic> --assign` and comments its result back.
Through the `ktrl` MCP tools (`ktrl mcp`), one agent can also start sessions, read another agent's screen and send it a message.
The [ktrl daemon protocol](docs/ktrl-protocol.md) describes every op; the CLI, MCP and the socket all serve the same catalog.

## Agent workspaces and chats

A coding session is for work in a repo. A **chat** runs an agent in an **agent workspace** instead: a folder that gives it its own command, MCP servers, skills, context and schedules.
Use one to build an agent scoped to one job, such as a GTM assistant with your positioning docs and a browser instead of your build tools.
Schedules start a workspace's chat on a cron, on the machine that holds it.

The Chats section of the Code sidebar lists workspaces and their chats on every machine.
Each daemon ships a **Ktrlr** workspace: its chat has the `ktrl` tools and knows how ktrlr is configured, so it can help you set things up and create new workspaces.

## Make it yours

Open the command palette to find an action by name, or open Settings to change fonts, colors, sounds and other preferences.
Settings > Look also adjusts terminal line height, cell width and scroll speed. All default to 100%; layouts can override them with `terminal_line_height` (0.8–2), `terminal_cell_width` (0.8–2) and `terminal_scroll_speed` (0.1–5).
The built-in layouts include Ktrlr, Terminals and Ktrlr 98.
A **layout** arranges the window. **Mods** are small JavaScript programs that draw its panels, menus and dialogs.

Duplicate a shipped layout or mod before changing its structure or code. Your copies stay yours; Ktrlr updates the shipped ones on start.
Save a personal layout, mod or key file and the window reloads it.
A broken edit keeps the last good version and reports the error.

Ctrl+Shift+P shows every command and its key (Cmd+Shift+P on macOS). Change any key in `keys.json`; see [the keys section](defaults/AGENTS.md#keys-keysjson) of the mod guide for the format, including JSON objects for named, typed command arguments.

On macOS, Cmd+A selects the terminal's whole screen and scrollback, ready for Cmd+C.
In vim and other alternate-screen apps, it selects only that screen.
Linux and Windows keep Ctrl+A for the shell; bind `terminal.select_all` in `keys.json` if desired.

[Layouts and mods](docs/mods.md) · [Commands](docs/commands.md)

## Updates and privacy

Installed releases check for updates in the background and download a new app beside the running one. It takes over when you quit and reopen, or choose the update action. Your terminals keep running in the core.
Settings → Updates shows what is available. What's New opens after an update; you can open it again from the command palette.
Builds from source do not update themselves.

An installed app sends one anonymous count a day (version, OS, architecture and channel) to ktrlr's own Plausible. [Security and privacy](docs/security.md#usage-data) says what is sent and how to turn it off. ktrlr sends nothing to herdr: the only herdr server it reaches is the herdr-core download.
Mods are trusted code, not sandboxed extensions. Read [security and privacy](docs/security.md) before installing someone else's mod.

## Community

Questions, ideas and show-and-tell: join the [ktrlr Discord](https://discord.gg/MbjyQj9fGa).

## Built on herdr

[herdr-core](https://github.com/herdrdev/herdr-core) runs every terminal and agent in Ktrlr and keeps them alive.
Ktrlr is a fork of [herdr-app](https://github.com/herdrdev/herdr-app), the desktop app herdr built: the window, the terminal engine, layouts and mods are theirs.
Ktrlr adds the layer above: sessions as checkouts, the `ktrl` daemon, tasks, machines and agent workspaces.
[UPSTREAM.md](UPSTREAM.md) records the fork point and how we track upstream.

## For agents

```sh
ktrlr --skill
```

This prints the agent guide for driving the window. The herdr-core skill points agents here.
Use herdr-core for running and coordinating programs; use the app to change what you see.

```sh
ktrlr ls
ktrlr status
ktrlr commands
```

The first two inspect the open window. The command list also works without one.
See the [command reference](docs/commands.md) for arguments.

## Build from source

For bugs, mod API requests and code contributions, see [Contributing](CONTRIBUTING.md).

Clone this repo with its submodules and install [mise](https://mise.jdx.dev). `mise install` sets up the tools `mise.toml` pins: Rust, Zig 0.16.0 (the only version `ghostty-sys` builds with), Bun and the rest. The code builds with Rust 1.95.0 or newer, the version [CI](.github/workflows/ci.yml) uses.
Linux needs the development packages listed in that workflow.

```sh
git clone --recurse-submodules https://github.com/hay-kot/ktrlr.git
cd ktrlr
mise install
mise run build
mise run test
mise run install
```

`mise tasks` lists every task.
On a Mac, `mise run test` ends with the experimental iOS app's tests, which need the pinned `hc` the app unpacks on its first run and, for the Swift part, Xcode: `KTRLR_MOBILE_TESTS=none mise run test` leaves them out ([ios/README.md](ios/README.md)).
The platform installer builds a release and adds the app to your desktop.
On Linux it links to this checkout, so keep the checkout in place.
Quit and reopen Ktrlr to use the new build.

## Release

`KTRLR_RELEASE_NOTES=<file> mise run release <version>` cuts a release from an Apple Silicon Mac with `gh` logged in. The file holds the release notes for people: plain sentences grouped under a `###` area (the areas `scripts/changelog.ts` lists: Sessions, Chats, Drive and so on) and then a `####` kind (Features, Improvements or Fixes, only those that apply), with no commit prefixes and no internal chores. The release stops on notes that read like commit subjects. It needs a clean `main`, sets the version, pushes the version commit, builds the app with update checks on, tags `v<version>` and uploads the tarball, `latest.json`, `changelog.md`, `install.sh` and `install.ps1` to a GitHub release. Publishing the release starts `.github/workflows/release-platforms.yml`, which builds the Linux app and static Linux `ktrl` for x86_64 and aarch64, uploads them and adds them to `latest.json`. Then it points the dev channel at the release: `scripts/channel-publish` writes `dev.json`, that `latest.json` with `"channel":"dev"`, to the rolling `channels` prerelease, and never moves a channel to an older version. `mise run promote <version>` points the stable channel (`stable.json`) at a released version by hand: it prints a report (time on dev, regressions, crate and core pin changes), checks every asset against `latest.json`, asks, then writes `stable.json`, `stable-history.json` and `stable-<version>.md` (the dev notes since the last stable, merged by area and kind, with the known issues first) and retitles the release. `--dry-run` writes nothing; `--withdraw <version> "<reason>"` points stable back at the last good stable and lists the version as withdrawn. Run that workflow by hand to build any ref without publishing. It never prompts, so another session can run it. Rerun it with the same version after a failed upload. The version commit goes on `main`'s head with no rebase, and the tag is that commit, so a tag always matches `main`. `mise run release <version> <sha>` releases only when `<sha>` is still `main`'s head, as the gate uses it: when `main` moved, or another push lands first, it exits 3 with nothing tagged, and the gate tests the new head before it releases.

Installed apps read `releases/latest/download/latest.json` and download the tarball it names. Set `KTRLR_RELEASES_URL` to a folder with the same layout (`latest/download/latest.json`, `download/v<version>/<file>`) to test against another server.

Documentation checks use Bun from `mise install`: `mise run docs-check` checks generated pages and CLI examples; `mise run docs-generate` refreshes the reference pages.

To compare drawing changes on Windows, Linux or macOS, run the same fixed workloads against each build:

```sh
python scripts/bench.py --bin <app executable> --set spinners --seconds 20
```

The runner requires `hc` on PATH and uses the Python executable running the script. It prints a unique artifact folder with the run settings, counters and results, then stops its private app, terminals and core. Every set uses Python fixture programs; the default set’s TUI workload replaces historical `btop` measurements. `--only spinners` measures just the quiet native spinner scenario. `--set titles` runs eight agents whose titles spin after a prefix (`π ⠹ task`) on the main layout. Keep the window visible and the display awake, and compare the same window activity and display settings; inactive windows may draw at a lower rate. Windows records visibility, foreground activity and display Hz at each measurement boundary; other platforms mark these observations unavailable. Visibility does not establish occlusion. Draws are window render calls. Render-to-paint elapsed time stops before scene finalization, backend drawing, uploads and presentation; it is separate from OS process CPU time. Neither measures physical presentation or the FPS HUD’s derived MAX FPS.

`python scripts/bench_compare.py ghostty --root <artifact folder>` reuses a run’s fake agent for the macOS comparison. Benchmark checks: `python -m unittest discover -s scripts -p test_bench.py`.
