---
title: Conversation View
description: Show a session's agent as a conversation instead of its terminal, write to it with files and images, and answer its plans and questions in place.
---

# Conversation View

The Conversation View shows a session's agent as a conversation: your messages, the agent's answers as Markdown, tool calls you can open, and a box to write in. The agent is still its own CLI under your own login, so you can switch the pane back to the terminal at any time and keep the same conversation.

![A Conversation View for the login-store session: the message asking for a rate limit on POST /login, and the agent's question "Which store should the limiter use?" with In memory, Redis and Other, Decline and Answer, above the Reply box with the Opus 5 and Default chips.](../assets/shots/shot-conversation-view-question.webp)

## Turn it on

The Conversation View is experimental and off by default. Open **Settings > Features** and turn on **Conversation view**. It sets `conversation` in `features.json`.

## Switch a pane to the conversation

1. Right-click the pane that shows a session's agent.
2. Click **Conversation View**.

    The pane switches in place, on the same conversation.

To go back, click the terminal button in the conversation's header, or right-click it and pick **Terminal View**. The agent resumes in its terminal. If the agent is working, ktrlr asks before it stops the turn to switch.

From a key binding or a script, `ktrlr do conversation.switch` switches the shown session's agent, and `--view terminal` goes back. From a terminal, on any machine:

```sh
ktrl conversation switch login-limit conversation
ktrl conversation switch login-limit terminal
```

A working agent is refused unless you add `--force`, which stops its turn.

The session keeps the agent's permission mode, model and effort across a switch either way. A mode you picked with <kbd>Shift</kbd>+<kbd>Tab</kbd> in the terminal shows in the conversation, and the other way round.

## Open new agents in the conversation

By default every agent starts in its terminal. To start new sessions and new agent tabs of one agent in the Conversation View instead:

1. Open **Settings > Agents**.
2. Optional: pick the machine at the top.
3. Beside **Open new Claude agents in** (or the agent you want), click **Conversation**.

A new session's prompt then becomes the agent's first message in the conversation, and the agent never opens a terminal. An agent already running keeps the view it is in, also across a restart. A session started from a terminal opens its conversation tab when you click its agent in the sidebar.

From a terminal, per machine:

```sh
ktrl agent view claude conversation
ktrl agent view claude terminal --machine box
```

## Which agents it works with

| Agent | How ktrlr runs it | Differences |
| --- | --- | --- |
| Claude | `claude -p` in stream-json mode | Plans, questions, subagents, every permission mode. |
| Codex | `codex app-server` | Questions and plans. Keeps the session's approval and sandbox flags. |
| pi | `pi --mode rpc` | pi runs its tools without asking: no Allow and Decline, no mode chip, no questions. |
| Gemini, Copilot, OpenCode | ACP, the Agent Client Protocol | See below. |

The conversation runs the agent's own official CLI and reads only what that CLI prints and its own transcript. ktrlr never reads or passes on your login or subscription token, sets no API key, and calls no model provider itself. What the CLI does not print, such as usage limits, the view does not show.

## Use Gemini, Copilot or OpenCode

Gemini, Copilot and OpenCode run through ACP (`gemini --acp`, `copilot --acp`, `opencode acp`). Their conversation works the same, with these differences:

- A tool that asks shows the agent's own allow and reject options.
- The modes, models, effort levels and `/` commands are the ones the agent lists.
- The agent's plan shows as a checklist in the conversation.
- An agent that wants a login stops with an error: switch to its terminal, log in there with the agent's own command, then send the message again. ktrlr sends no credentials.
- An agent that cannot reload an old conversation starts a new one, with a note that the earlier turns are in its terminal.

Their CLIs take no MCP server from flags, so `agent_wiring.<agent>.mcp` in `daemon.json` gives them ktrl's tools in the Conversation View only.

## Write a message

Type in the **Reply** box at the bottom. <kbd>Enter</kbd> sends, <kbd>Shift</kbd>+<kbd>Enter</kbd> starts a new line, and <kbd>Esc</kbd> stops a working turn.

- Type `@` to list the session's files and folders, changed files first. Pick one to insert its path.
- Type `/` as the first word to list the agent's own commands and skills with their descriptions. Codex skills run as `$name`, which `$` also lists. Commands that only the terminal runs, such as `/login`, `/config` and `/mcp`, are tagged **Terminal**: picking one switches the pane to the terminal and runs it there.
- To attach files or images, click **+** at the left of the box, drop files anywhere on the conversation, or paste with <kbd>Cmd</kbd>+<kbd>V</kbd>. A pasted screenshot is saved to a file first. Each file shows as a chip above the text; click its x, or press <kbd>Backspace</kbd> in an empty box, to remove it. Files over 8 MiB and folders are refused.
- The model chip, such as **Opus 5**, picks the agent's model and then its effort level.
- The mode chip, such as **Default**, picks the agent's permission mode. <kbd>Shift</kbd>+<kbd>Tab</kbd> in the box steps through the everyday modes (Claude's default, accept edits and plan; Codex's read only and auto), never into one that skips approvals. Bypass and full access show in a warning colour.

While a turn runs, its last row says what the agent does now, such as "Running bun test", with the elapsed time and **Stop**. Tool calls and thoughts fold into one line, such as "Worked for 20s". Click it to open one card per call: commands with their output, edits as a diff, todos as a checklist. A tool that asks to run shows **Allow** and **Decline**.

The line under the box shows the repo, the machine (**Local** for this computer) and, when there are any, the subagents. The branch and its changes are in the session's status bar.

## Approve a plan

When Claude leaves plan mode, its plan shows as a **Plan** card in Markdown, with a note field and three buttons:

- **Approve** lets Claude start on the plan.
- **Approve, accept edits** starts it and also lets Claude edit files without asking.
- **Keep planning** declines, with your note, so Claude revises the plan.

Codex and the ACP agents show their plan as a checklist in the conversation instead.

## Answer an agent's question

When the agent asks you something with options (Claude's AskUserQuestion, Codex's request_user_input), the turn waits on a question card. The header shows **Needs you**.

1. Press a number key, or click an option. The last number is **Other**, where you type your own answer.
2. Press <kbd>Enter</kbd> or click **Answer**.

When the agent asks several questions at once, the card shows them one at a time, with **Back** and **Next**; <kbd>Shift</kbd>+<kbd>Tab</kbd> also goes back, and **Answer** on the last one sends them all. Three ways out stay apart: **Skip question** (<kbd>S</kbd>) leaves one question of several unanswered, **Decline** answers none and the turn goes on, and **Stop** ends the turn.

### Questions from any agent

Any agent, in a terminal or a conversation, can ask you a question with options through `ktrl ask create`, or the `ask_create` MCP tool. Use it from your own scripts too:

```sh
ktrl ask create "How should tags be stored?" --option "Join table::easy to filter" --option "JSON column" --header Storage
```

The ask shows as a card in the Conversation View, as a strip over the session's agent terminal, and in the notification bell. Pick an option or type one under **Other**, then click **Answer**, or click **Skip**. `ktrl ask create` waits until you answer and prints the answer; `--wait 0` answers at once with the ask still pending. Give 2 to 8 options, add `--multi` to allow several, and `--other false` to hide **Other**.

Other commands settle an ask from a script: `ktrl ask list` lists the pending ones on every machine, `ktrl ask answer <id> "JSON column"` answers one, and `ktrl ask cancel <id>` skips it. Asks live in the daemon's memory, so a daemon restart drops them.

## Follow subagents

A Claude subagent (its Task or Agent tool) is one card in its run. Open it to see the subagent's own steps and its report. While subagents work, the run line reads "Waiting on 2 subagents". The line under the box has a subagents chip. While any of them runs, the chip turns green with a spinner, for example "2 subagents running". A subagent that runs in the background keeps the chip green after its turn ends, until it finishes. If one fails, the chip turns red ("1 failed") until you send your next message. Click the chip for the list: each subagent with its status, its kind, how long it has run or ran, and the last thing it did. Pick one to jump to its card.

## From an agent or the CLI

Scripts and other agents drive a conversation with `ktrl conversation`:

| Command | What it does |
| --- | --- |
| `ktrl conversation show <session>` | The view, status, mode, model and items. |
| `ktrl conversation switch <session> conversation\|terminal` | Switch the agent's view. |
| `ktrl conversation send <session> "text"` | Send the next message. `--attach <path>` adds a file. |
| `ktrl conversation answer <session> <request> --allow` | Allow a tool that asks; without `--allow`, decline it. |
| `ktrl conversation interrupt <session>` | Stop the current turn. |
| `ktrl conversation mode <session> <mode>` | Set the permission mode. |
| `ktrl conversation model <session> --model <model> --effort <level>` | Set the model and effort. |
| `ktrl session read <session>` | The conversation's last lines and status, as text. |

A session's extra agent tabs each have their own conversation: add `--terminal <name>`, such as `--terminal claude-2`. The full input of each op is in the [protocol reference](../docs/ktrl-protocol.md#op-index).

## Settings and files

| Setting or file | What it does |
| --- | --- |
| **Settings > Features > Conversation view** (`features.json` `conversation`) | Turns the Conversation View on. Off by default. |
| **Settings > Agents** (`daemon.json` `agents.open_in`) | Per agent, the view new agents open in: `terminal` (default) or `conversation`. |
| **Settings > Look > Conversation > Line length** (`settings.json` `conversation.width`) | The widest the conversation's column gets, 400 to 1600 points. Default 760. |
| **Settings > Look > Markdown text size > Conversations** (`settings.json` `markdown.conversation`) | The text size of messages. Default 14. |

## Related

- [Agents](agents.md)
- [Sessions](sessions.md)
- [App and mod guide](../docs/guide.md)
