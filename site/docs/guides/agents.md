---
title: Agents
description: Pick which agent CLIs your sessions run, how much they may do without asking, give them ktrl's tools, and switch a session to another agent without losing its conversation.
---

# Agents

An agent is the coding CLI a session runs, such as Claude Code, Codex or pi. ktrlr runs the agent's own CLI under your own login, shows its status in the sidebar, and lets you set per machine which agents sessions start, with which permission level and which ktrl tools.

![The Switch agent menu over the Code page: Codex and Pi, each marked "keeps the conversation", for the login-limit session whose claude agent is working.](../assets/shots/shot-agents-switch-menu.webp)

## Find the agents on a machine

ktrlr knows how to start Claude, Codex, Pi, OpenCode, Cursor, Copilot, Amp, Gemini, Grok and a few more. The **Agent** select of the **New session** dialog lists the ones installed on the session's machine, as that machine's login shell finds them.

To see what a machine has, run `ktrl agent detect` with the programs to look for:

```sh
ktrl agent detect claude codex pi gemini
```

Each answer says where the program is (`found`, or null when it is missing), its permission levels with their flags, the profile `daemon.json` has for it, and which ktrl tools it can take. Add `--machine box` to ask another machine.

To start an agent that ktrlr does not list, give its command line to a session: `ktrl session create fix-it --path ~/code/api --agent "my-agent --flag"`.

## Set the default agent and its permission level

The welcome asks which agents you use. For each one you pick a permission level, and the circle beside an agent makes it the default for new sessions. To see the welcome again, pick **Help > Welcome to Ktrlr** on macOS, or pick **Welcome** in the command palette.

Claude and Codex have three levels:

| Level | In the welcome | Claude flags | Codex flags |
| --- | --- | --- | --- |
| `ask` | **Ask** | none: it asks before it edits a file or runs a command | none |
| `auto` | **Auto-edit** | `--permission-mode acceptEdits` | `--ask-for-approval on-request --sandbox workspace-write` |
| `full` | **Full access** | `--dangerously-skip-permissions` | `--dangerously-bypass-approvals-and-sandbox` |

Other agents have no levels: they run with their own defaults.

From a terminal, `ktrl agent set` writes the agent's profile into the machine's `daemon.json`. It replaces the profile's permission flags and keeps its other flags:

```sh
ktrl agent set codex --level auto
ktrl agent set claude --level ask --default
```

`--default` makes it the agent of sessions that name none. `--command` sets the program to run, and `--machine box` changes another machine's `daemon.json`. The change applies to sessions created after it. A running session keeps the command it started with.

A profile is a named launch in `daemon.json`, with its command, flags and environment. A session or a setup rule names it by its name:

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

ktrlr adds its own session flag to each launch and drops `--continue`, `-c` and `--resume` from a profile's command. `ktrl agent detect` warns about a profile that has them.

## Give agents ktrl's tools and skills

Wiring gives an agent in a session the `ktrl` MCP server (tools for its session, tasks, Drive and memories) and the `ktrl-*` skills. The welcome's **Let your agents drive Ktrlr** step turns them on. From a terminal:

```sh
ktrl agent wire claude --mcp true --skills true
ktrl agent wire codex --mcp true
ktrl agent wire pi --skills true
```

Claude takes both, Codex only the MCP server, and pi only the skills. Each session start adds flags to the agent's command line, such as Claude's `--plugin-dir`, and writes the files they name in ktrlr's own data folder. Nothing goes into `~/.claude`, `~/.codex` or `~/.pi`, so an agent you start outside a session has none of it. The wiring applies to the next start of every session, also of sessions created before it.

**Settings > Setup** flags an agent you use that has no wiring, with a button that adds it.

## Read an agent's status

Each agent row in the sidebar, and its tab, shows what the agent does:

| Status | Shows as | Means |
| --- | --- | --- |
| working | a spinner, **Working** | The agent is on a turn. |
| blocked | **Needs you** | It waits on you: a permission prompt, a question, or an error. |
| done | a check, **Done** | It finished its turn. |
| idle | **Idle** | It waits for a message. |

When an agent finishes or needs you, ktrlr shows a notification, such as "ci-cache finished". **Notify me** in a session's row menu sets whether that session alerts you.

Scripts and other agents read the same status with `ktrl session list`, and wait for one with `ktrl session wait <session> --until done,blocked`.

## Switch a session's agent

You can move a coding session from one agent to another and keep its conversation, for example when one agent is stuck or out of quota.

1. Right-click the session's row in the sidebar, or click its **...** button. In the Conversation View, right-click the conversation pane instead.
2. Click **Switch agent...**.

    A menu lists the agents installed on the session's machine that it can switch to. Each one says **keeps the conversation** or **sends a summary**.

3. Pick an agent.

    If the agent is working, ktrlr asks whether to stop it and switch, since its turn ends. A notice shows while the switch runs, then says how the conversation moved.

The new agent starts in the same place: the same tab, in the terminal or the Conversation View, on the same checkout. It starts on its own default mode, model and effort. The old agent's transcript stays where it is.

How the conversation moves depends on the two agents:

- Between Claude, Codex and pi, ktrlr writes the conversation into the new agent's own transcript and resumes the new agent on it. Your messages, its answers, and every tool call and result carry over. Thinking, images and a subagent's own steps do not. The notice says "Thinking did not carry over."
- To or from Gemini, Copilot or OpenCode, the new agent starts a new conversation whose first message is a summary of the old one: what was asked, what was done, the files touched, decisions, open questions and next steps, with the path of the old transcript. The old agent writes the summary when it can (Claude, Codex and pi, in up to about 40 seconds); otherwise ktrlr builds a digest from the conversation. The notice says "With a summary by Claude." or "With a digest of the conversation."

A chat and a stopped session cannot switch: the menu item is not there for a chat and is faded for a stopped session. A session whose agent has not started a conversation yet is refused with the reason.

From a terminal, `--to` takes the new agent's command line:

```sh
ktrl session switch login-limit --to codex
ktrl session switch login-limit --to "claude --model opus" --how handoff
```

`--how handoff` sends a summary between any two agents. `--force` switches a working agent and cuts its turn off. A switch that could not do all you asked says so in `fallback` in its answer.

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
| `daemon.json` `agent_wiring` | Which agents get the ktrl MCP server and skills, as `ktrl agent wire` sets it. |
| `daemon.json` `rules` | Per-repo setup rules; `agent` picks the agent for a matching repo. |
| `programs.json` | How programs show (name, icon), and which agents the app can start (`run`). |

## Related

- [Sessions](sessions.md)
- [Conversation View](conversation-view.md)
- [Your first session](../start/first-session.md)
- [The ktrl daemon protocol](../docs/ktrl-protocol.md#op-index)
