---
title: Agents
description: Pick the agent CLIs your sessions run, set their permission level, give them ktrl's tools, and switch a session's agent.
---

# Agents

An agent is the coding CLI of a session, such as Claude Code, Codex or pi. It runs under your login. Per machine, you set which agents start, their permission level and their ktrl tools.

![The Switch agent menu over the Code page: Codex and Pi, each marked "keeps the conversation", for the login-limit session whose claude agent is working.](../assets/shots/shot-agents-switch-menu.webp)

## Find the agents on a machine

The **Agent** select of the **New session** dialog lists the agents installed on the session's machine.

ktrlr starts Claude, Codex, Pi, OpenCode, Cursor, Copilot, Amp, Gemini, Grok and a few more.

To see what a machine has, run `ktrl agent detect` with the programs to look for:

```sh
ktrl agent detect claude codex pi gemini
```

Each answer gives `found` (null when missing), the permission levels with flags, the `daemon.json` profile and the ktrl tools. Add `--machine box` for another machine.

To start an agent that ktrlr does not list, give its command line to a session: `ktrl session create fix-it --path ~/code/api --agent "my-agent --flag"`.

## Define a custom driver

Put a YAML file under `agents/` in the daemon's config folder or an enabled plugin. A config-folder driver takes precedence over a plugin driver with the same name. For a CLI that is compatible with a built-in agent, inherit its driver and change the fields you need:

```yaml
version: 1
name: work-claude
inherit: claude
command: /opt/work/bin/claude
variants:
  fast:
    flags: [--model, sonnet]
```

For a terminal-only agent, give the driver its executable in `command` and set `integration: none` instead of inheriting. `command` names a single executable, not a shell command. Put extra arguments in `agents.settings.<name>.flags` in `daemon.json`, alongside optional `permission`, `open_in`, and `wire` settings. Driver and settings edits apply without restarting the daemon. A session already running keeps its launch.

```sh
ktrl agent check work-claude
ktrl agent render --agent work-claude:fast
ktrl session create fix-it --path ~/code/api --agent work-claude:fast
```

Use `--machine box` to check or render on another machine. Add `--workspace <key>` to `agent render` to include workspace permission and extra arguments.

## Run an agent inside a sandbox wrapper

A wrapper starts the agent inside another program, such as `srt` or a container. Ktrlr ships an `srt` wrapper. Put your own wrappers in `wrappers/<name>.yaml` in the daemon's config folder:

```yaml
name: docker-dev
argv: [docker, run, --rm, -it, -w, "{workdir}"]
env_arg: [-e, "{name}"]
mount_arg: [-v, "{path}:{path}:{mode}"]
image: [ghcr.io/me/agent-dev:latest]
allowed_domains: [registry.npmjs.org]
```

`pass: string` gives the wrapper the whole agent command as one argument. The default, `pass: argv`, adds the command's words after the wrapper. `allow_read` and `allow_write` list more paths the agent may read or write, absolute or starting with `~/`.

Pick a wrapper per session with `--wrap`, per repository with a rule's `wrap`, or per agent with `agents.settings.<name>.wrap`. `none` turns a configured wrapper off. A workspace with `agent.sandbox: incompatible` refuses a wrapped agent. If ktrlr cannot build the wrapped command, the agent does not start.

```sh
ktrl agent render --agent claude --wrap srt
ktrl session create fix-it --path ~/code/api --agent claude --wrap srt
```

`agent render` lists the paths, sockets, variables and domains the wrapper must allow. Wrappers are not available on Windows.

### What the srt wrapper allows

Install [srt](https://github.com/anthropic-experimental/sandbox-runtime) with `npm install -g @anthropic-ai/sandbox-runtime`. Ktrlr writes its policy file for each start:

- Your home folder is closed, except for the checkout, the agent's program, `ktrl`, ktrlr's wiring files and the agent's own state folder (`~/.claude`, `~/.codex` or `~/.pi/agent`).
- In the state folder, the files the agent loads commands from are read-only: settings, hooks, plugins, extensions, skills and scripts. An agent outside the sandbox reads the same files. Login and transcripts stay writable.
- The network is closed, except for the agent's API domains. Pi gets Claude's and Codex's domains. Add others with `allowed_domains`.
- An agent in a terminal can also open your other terminals, because srt has one switch for all of them. An agent in the Conversation View cannot.

The agent can still call `ktrl`, and `ktrl` can start agents outside the sandbox. The wrapper guards against mistakes, not against an agent that tries to get out.

Some setups need more. Copy the built-in wrapper to `wrappers/srt.yaml` and add what yours needs:

```yaml
name: srt
argv: [srt, --settings, "{wrapper_config}", -c]
pass: string
policy: srt
allow_read:
  - ~/Library/Keychains
  - ~/code/dotfiles/.claude
```

- **Claude says "Not logged in" on macOS.** Its login is in the Keychain. `~/Library/Keychains` in `allow_read` fixes that, but a command in the sandbox can then ask for other Keychain items too, so it is off by default.
- **The agent's settings are links**, for example into a dotfiles repo. Ktrlr does not follow links in the state folder. Add the folder they point to.
- **The agent comes from a version manager.** For mise, add `~/.config/mise`, `~/.local/share/mise` and `~/.local/state/mise`.

Claude cannot save its answer to the folder trust question inside the sandbox, so it asks again at each start in a folder of your own. Ktrlr trusts the checkouts it makes.

We checked srt with Claude and Pi on macOS. We have not checked srt on Linux, Codex inside srt, or a container wrapper.

## Set the default agent and its permission level

In the welcome, pick a permission level for each agent. The circle beside an agent makes it the default for new sessions. To see the welcome again, pick **Help > Welcome to Ktrlr** on macOS, or **Welcome** in the command palette.

Claude and Codex have three levels:

| Level | In the welcome | Claude flags | Codex flags |
| --- | --- | --- | --- |
| `ask` | **Ask** | none: it asks before it edits a file or runs a command | none |
| `auto` | **Auto-edit** | `--permission-mode acceptEdits` | `--ask-for-approval on-request --sandbox workspace-write` |
| `full` | **Full access** | `--dangerously-skip-permissions` | `--dangerously-bypass-approvals-and-sandbox` |

Other agents have no levels. They run with their own defaults.

`ktrl agent set` writes the agent's profile into the machine's `daemon.json`. It replaces the profile's permission flags and keeps its other flags:

```sh
ktrl agent set codex --level auto
ktrl agent set claude --level ask --default
```

`--default` makes it the agent of sessions that name none. `--command` sets the program to run. `--machine box` changes another machine's `daemon.json`. The change applies to new sessions. A running session keeps its command.

A profile is a named launch in `daemon.json`. A session or a setup rule uses it by name:

```json
{
  "agents": {
    "default": "claude",
    "profiles": {
      "claude": { "command": "claude" },
      "codex": { "command": "codex", "flags": ["--ask-for-approval", "on-request", "--sandbox", "workspace-write"] }
    }
  }
}
```

ktrlr adds its own session flag to each launch. It drops `--continue`, `-c` and `--resume` from a profile's command, and `ktrl agent detect` warns about them.

## Give agents ktrl's tools and skills

Wiring gives an agent in a session the `ktrl` MCP server (tools for its session, tasks, Drive and memories) and the `ktrl-*` skills. The welcome's **Let your agents drive Ktrlr** step turns them on. You can also use a terminal:

```sh
ktrl agent wire claude --mcp true --skills true
ktrl agent wire codex --mcp true
ktrl agent wire pi --skills true
```

Claude takes both. Codex takes only the MCP server. Pi takes only the skills. Each session start adds flags to the agent's command line and writes the files they name in ktrlr's data folder. Nothing goes into `~/.claude`, `~/.codex` or `~/.pi`, so an agent that you start outside a session has none of it. The wiring applies to the next start of every session.

**Settings > Setup** flags an agent you use that has no wiring, with a button that adds it.

## Read an agent's status

Each agent row in the sidebar, and its tab, shows the agent's status:

| Status | Shows as | Means |
| --- | --- | --- |
| working | a spinner, **Working** | The agent is on a turn. |
| blocked | **Needs you** | It waits on you: a permission prompt, a question, or an error. |
| done | a check, **Done** | It finished its turn. |
| idle | **Idle** | It waits for a message. |

You get a notification when an agent finishes or needs you. **Notify me** in a session's row menu turns it on or off.

Scripts read the status with `ktrl session list`. To wait for one, use `ktrl session wait <session> --until done,blocked`.

## Act on an agent

Every agent has the same list of actions, wherever it shows. Right-click the agent's pane or tab, or its row in the sidebar. A code session's row lists them too, with one submenu per agent when there are several. A chat's row does not. The notify modes are in a **Notify** submenu. The Agents section and the palette also list them.

| Action | What it does |
| --- | --- |
| **Conversation View** or **Terminal View** | Moves the agent between its terminal and the Conversation View, in place. |
| **New conversation** | Starts the agent on a new conversation in the same pane. |
| **Resume past conversation...** | Opens the agent program's past conversations for this repo or chat folder. |
| **Switch agent...** | Moves the agent to another agent and keeps its conversation. |
| **Interrupt** | Stops the agent's turn, as Esc does where it runs. |
| **Close agent** | Ends this agent only. Open its program again to resume it. |
| **Notify by default**, **Always notify**, **Mute** | Sets how this agent notifies you. |

An action that cannot act now shows faded. Its tooltip says why, for example **Start the session first**.

From the CLI, `ktrlr do agent.interrupt --session <session> --agent pi` and `ktrlr do agent.history --session <session> --agent pi` do the same as the menu items.

## Switch a session's agent

Move one agent of a session or chat to another agent and keep its conversation, for example when one agent is stuck or out of quota. The session's other agents keep running.

1. Right-click the agent's row in the sidebar, or click its **...** button. You can also right-click the agent's pane or tab, in a terminal or in the Conversation View.
2. Click **Switch agent...**.

    The menu lists the agents on the session's machine that it can switch to. Each says **keeps the conversation** or **sends a summary**.

3. Pick an agent.

    If the agent is working, ktrlr asks whether to stop it and switch, because its turn ends. A notice shows how the conversation moved.

The new agent starts in the same tab and checkout, with its own default mode, model and effort.

The move depends on the two agents:

- Between Claude, Codex and pi, the conversation carries over: your messages, its answers, and every tool call and result. Thinking, images and a subagent's own steps do not. The notice says "Thinking did not carry over."
- To or from Gemini, Copilot or OpenCode, the new agent starts a new conversation. Its first message is a summary of the old one, with the path of the old transcript. The old agent writes the summary when it can (Claude, Codex and pi, in up to about 40 seconds). Otherwise ktrlr builds a digest. The notice says "With a summary by Claude." or "With a digest of the conversation."

In a terminal, ktrlr types the summary once the new agent is ready for it. If the summary cannot go, it is not lost. This happens when the terminal is not ready within 30 seconds, ends first, or refuses the text, or when ktrlr was off for more than an hour. The summary then waits in the agent's Conversation View as a message that was not sent, and a notification says why. Read or copy it there, or click **Send**. If core did not answer, the summary may already be in the terminal, so look there before you send it again.

A chat can switch too. A stopped session cannot: the menu item is faded for it. A session whose agent has not started a conversation is refused with the reason.

`/new` or `/resume` in a Codex terminal moves it to another conversation, and ktrlr does not see that. The same holds for a pi terminal that started before you updated to a version that follows pi. If the folder holds a later conversation that no agent has, the switch stops, names both conversations and gives the command that picks the right one.

In a terminal, `--to` takes the new agent's command line:

```sh
ktrl session switch login-limit --to codex
ktrl session switch login-limit --agent pi --to codex
ktrl session switch login-limit --to "claude --model opus" --how handoff
```

`--agent` names the agent to move when the session has several. `--how handoff` sends a summary between any two agents. `--force` switches a working agent and cuts its turn off. If a switch cannot do all you asked, `fallback` in its answer says so.

## From an agent or the CLI

| Command | What it does |
| --- | --- |
| `ktrl agent detect <program>...` | Which agent programs a machine has, with levels, profile and wiring. `--switch-from <agent>` adds how a switch to each would go. |
| `ktrl agent set <name>` | Add or change an agent profile: `--level`, `--command`, `--default`. |
| `ktrl agent wire <agent>` | Give its sessions the ktrl MCP server (`--mcp`) and skills (`--skills`). |
| `ktrl agent view <agent> conversation\|terminal` | The view new agents of that program open in (see [Conversation View](conversation-view.md)). |
| `ktrl session switch <session> --to <agent>` | Move a session to another agent with its conversation. |

Every command takes `--machine` for another machine. The full input of each op is in the [protocol reference](../docs/ktrl-protocol.md#op-index).

## Settings and files

| Setting or file | What it does |
| --- | --- |
| `daemon.json` `agents.default` | The agent of a session that names none. Default `claude`. |
| `daemon.json` `agents.profiles` | Named agent launches: `command`, `flags`, `env`. |
| `daemon.json` `agent_wiring` | Which agents get the ktrl MCP server and skills, as `ktrl agent wire` sets it. `agents.settings.<name>.wire` wins over it, and is where the command writes for your own drivers. |
| `daemon.json` `rules` | Per-repo setup rules; `agent` picks the agent for a matching repo. |
| `programs.json` | How programs show (name, icon). Which agents a machine can start comes from its agent drivers. |

## Related

- [Sessions](sessions.md)
- [Conversation View](conversation-view.md)
- [Your first session](../start/first-session.md)
- [The ktrl daemon protocol](../docs/ktrl-protocol.md#op-index)
