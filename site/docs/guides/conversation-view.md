---
title: Conversation View
description: Show a session's agent as a conversation instead of its terminal, and answer its plans and questions in place.
---

# Conversation View

The Conversation View shows a session's agent as a conversation, with a box to write in. The agent is still its own CLI under your login.

![A Conversation View for the login-store session: the message asking for a rate limit on POST /login, and the agent's question "Which store should the limiter use?" with In memory, Redis and Other, Decline and Answer, above the Reply box with the Opus 5 and Default chips.](../assets/shots/shot-conversation-view-question.webp)

## Turn it on

The Conversation View is experimental and off by default. Open **Settings > Features** and turn on **Conversation view** (`conversation` in `features.json`).

## Switch a pane to the conversation

1. Right-click the pane that shows a session's agent.
2. Click **Conversation View**.

To go back, click the terminal button in the conversation's header, or right-click it and pick **Terminal View**. The conversation and the session's permission mode, model and effort carry over. If the agent is working, ktrlr asks before it stops the turn.

From a script, `ktrlr do conversation.switch` switches the shown session's agent. `--view terminal` goes back. From a terminal, on any machine:

```sh
ktrl conversation switch login-limit conversation
ktrl conversation switch login-limit terminal
```

A working agent is refused unless you add `--force`, which stops its turn.

## Open new agents in the conversation

Every agent starts in its terminal by default. To change that for one agent:

1. Open **Settings > Agents**.
2. Optional: pick the machine at the top.
3. Beside **Open new Claude agents in** (or another agent), click **Conversation**.

New sessions and new chats of that agent then start in the conversation, and their prompt becomes the agent's first message. An agent that already runs keeps its view. From a terminal, per machine:

```sh
ktrl agent view claude conversation
ktrl agent view claude terminal --machine box
```

## Which agents it works with

| Agent | How ktrlr runs it | Differences |
| --- | --- | --- |
| Claude | `claude -p` in stream-json mode | Plans, questions, subagents, every permission mode. |
| Codex | `codex app-server` | Questions and plans. Keeps the session's approval and sandbox flags. |
| pi | `pi --mode rpc` | pi runs its tools without asking: no Allow and Decline, no mode chip. Shows the [questions](#answer-an-agents-question), notices and [status](#what-pi-extensions-show) of its extensions, and the subagents of [some of them](#pi-subagents). |
| Gemini, Copilot, OpenCode | ACP, the Agent Client Protocol | See [Use Gemini, Copilot or OpenCode](#use-gemini-copilot-or-opencode). |

The conversation runs the agent's own CLI. ktrlr never reads your login or token, sets no API key and calls no model provider. The view does not show what the CLI does not print, such as usage limits.

### Use Gemini, Copilot or OpenCode

Gemini, Copilot and OpenCode run as `gemini --acp`, `copilot --acp` and `opencode acp`. They differ in these ways:

- A tool that asks shows the agent's own allow and reject options.
- The modes, models, effort levels and `/` commands are the ones the agent lists. OpenCode's modes are its primary agents: **build**, **plan** and the ones you added.
- A mode, model or effort you change in OpenCode's own terminal carries over to the conversation once you send a message with it there. One you picked in the conversation and have not used in a message yet still wins.
- An agent that wants a login stops with an error. Log in in its terminal, then send the message again.
- An agent that refuses to open the conversation, for a login or another reason, ends and shows why. Your message shows as not sent, and your next message starts the agent again.
- An agent that cannot reload an old conversation starts a new one.
- Their CLIs take no MCP server from flags. `agent_wiring.<agent>.mcp` in `daemon.json` gives them ktrl's tools.

## Write a message

Type in the box at the bottom. Its placeholder names the agent and the marks below, such as **Message Claude. @ files, / commands, ! shell**. <kbd>Enter</kbd> sends, <kbd>Shift</kbd>+<kbd>Enter</kbd> starts a new line, and <kbd>Esc</kbd> stops a working turn. While the agent works and the box is empty, the send button is a stop button. With text in the box it sends, and what happens to the message mid-turn is in [Queue messages](#queue-messages). Start with `!` to [run a shell command](#run-a-shell-command).

What you type stays in the box until you send it, also when you quit Ktrlr or it crashes. Each conversation keeps its own unsent text and attached files on this computer, and they are back in the box the next time you open the conversation. A file you deleted in the meantime does not come back.

- Type `@` to insert the path of a file or folder of the session.
- Type `/` as the first word to list the agent's commands and skills. Codex skills run as `$name`. The agent starts when you open the conversation, so the list and the model chip work before your first message. A command tagged **Terminal**, such as `/login`, switches the pane to the terminal and runs there.
- <kbd>Up</kbd> brings back the last message you sent in this conversation, and each press goes one further back. <kbd>Down</kbd> goes forward again, and past the newest you get back what you were typing. The arrows recall only from the first or last line of the box, so they still move the cursor in a message of several lines, and an open list keeps them. Edit a recalled message and send it to send the edited text as a new message.
- In that list, <kbd>Enter</kbd> sends the highlighted command at once, as in the agent's terminal: `/cle` and <kbd>Enter</kbd> runs `/clear`. <kbd>Tab</kbd> completes it and leaves the cursor after a space, so you can type its arguments. <kbd>Esc</kbd> closes the list.
- To quote part of a reply, select it and click **Quote** where the selection ends. The text goes above the box as a card with a field for your comment. Quote as many parts as you like. When you send, the agent gets each quote with your comment under it, then what you typed. The x on a card removes it. To quote a terminal of the same session, select the text there, right-click and choose **Quote in conversation**.
- To attach files or images, click the paperclip, drop them on the conversation, or paste with <kbd>Cmd</kbd>+<kbd>V</kbd>. To remove one, click its x. A folder goes over as a whole, and a large file goes in parts. A session on another machine gets them on that machine. ktrlr refuses files over 1 GiB.
- The model chip beside the send button, such as **Opus 5**, picks the model and then the effort level. Claude's default model shows the model it runs, such as **Default (Opus 5.5)**.
- The ring under the box shows how much of the agent's context window the conversation uses. Hover it for the tokens, such as 117k of 1M. It shows once the agent reports its usage, after the first answer for Claude and Codex. It takes the warning colour from 80%.
- The mode chip under the box, such as **Default**, picks the permission mode. <kbd>Shift</kbd>+<kbd>Tab</kbd> steps through the everyday modes, never into one that skips approvals. A mode that skips approvals, such as **Bypass permissions**, shows a struck shield in the warning colour and sits last in the menu, under a divider.

### When a message is not sent

An agent can stop reading its messages. When a message gets stuck, Ktrlr waits three minutes, or 15 seconds for a large one, such as one with an image, when the agent has already started. Then **Working** ends and your message shows **Not sent** with the reason. Hover the reason to see what happened to the agent.

A short message you send while the agent works does not come back during that turn, because a busy agent can read it late. Codex can take a short message even while it hangs, and then it does not come back by itself either. On Windows, Ktrlr cannot tell at all that an agent did not read a short message. If the chat stays on **Working**, or you do not want to wait, press **Stop**: the message comes back as **Not sent**.

- **Send again** sends it with its files. If Ktrlr ended the agent, this starts it again where it left off.
- **Dismiss** removes it.

When you stop the session, close the agent or move it to the terminal right after you send a message, the agent may already have it. Once you open the conversation again, the message shows as sent, without an answer. Send a new message to go on.

Ktrlr never sends the message again on its own. It keeps the message across a restart of the agent or the app, until you send it, dismiss it, or recycle or delete the session.

If an agent does not react to **Stop** within about 10 seconds, Ktrlr ends it. Your next message starts it again.

### Run a shell command

Start the reply with `!` to run a shell command, such as `!git status`. It does not go to the agent.

- The command runs in the session's folder, on the session's machine, with your login shell. It gets no input, so a program that asks for keys does not work.
- While the reply starts with `!`, the box has an accent border, and the line under it says where the command runs.
- The command and its output show as one `!` row. The output grows while the command runs.
- <kbd>Esc</kbd> stops a running command. The agent's turn continues.
- The agent gets the command and its output with your next message, up to 30,000 characters. A command does not start a turn.

### Commands and dividers

A `/` command you type shows as a command row with its output, not as a chat bubble.

| You type | The conversation shows |
| --- | --- |
| `/clear` | A **Context cleared** divider with its time. The rows before it fold, dimmed, behind one row that opens them. The agent no longer sees them. |
| `/compact` | A **Compacted: earlier turns are a summary now** divider. A pi conversation shows it too when pi compacts by itself. Click it to read the summary. |
| A `/word` the agent has no command for | A note: "The agent has no /word command here, so it would read it as a message." Send it again to send it as text. |

While a turn runs, **Stop** ends it. A light moves through the words of what runs now, unless your system asks for reduced motion. Tool calls fold into one line, such as "Explored 2 files · ran 1 command · 20s". Click it to open one card per call. A tool that asks to run shows **Allow** and **Decline**. A Claude subagent is one card in its run.

A pi tool can run other tools. Open its card to see those calls under it, also the ones it makes after you send a message. They count in the run's line. A call that started subagents always has its own card in the open run.

When a model call fails, pi tries again. The line that names the current step then says which try it is, such as "Retrying 2 of 5".

## Queue messages

<!-- Screenshot still to add: the queue strip above the box with two queued messages during a working turn. Make it with the docs-screenshots skill and add it here. -->

While an agent works, <kbd>Enter</kbd> steers the turn when the agent can take the message. Otherwise the message goes after the turn ends.

| Agent | <kbd>Enter</kbd> during a turn |
| --- | --- |
| Claude, Codex, pi | Steers the turn. The agent reads the message at its next step, in the same turn. |
| Gemini, Copilot, OpenCode | Queues the message first. It goes when the turn ends. |

To queue a message, press <kbd>Cmd</kbd>+<kbd>Enter</kbd> while the agent works. On Linux and Windows, press <kbd>Ctrl</kbd>+<kbd>Enter</kbd>. While the agent is idle, the key sends the message at once.

Queued messages wait in a strip above the box, one row each, oldest first. The strip takes no room when the queue is empty. Each row has:

- **Edit** takes the message back into the box, after the text you typed. Its files come back too.
- **Send now** writes the message to the agent at once. The other messages keep their place. With Gemini, Copilot or OpenCode in a turn, it moves the message to the front, so it goes next.
- **Remove** deletes the message.

To change the order, drag a row. Or press <kbd>Tab</kbd> until a row has focus, then press <kbd>Option</kbd>+<kbd>Up</kbd> or <kbd>Option</kbd>+<kbd>Down</kbd>. On Linux and Windows, use <kbd>Alt</kbd>. On a focused row, <kbd>Enter</kbd> edits the message and <kbd>Delete</kbd> removes it.

Ktrlr writes one queued message each time a turn ends, in order. **Stop** keeps the queue. Ktrlr does not start the next message at once. The queue goes on when the next turn ends by itself, or press **Send now** to send a message. An answer to a question the agent did not wait for goes out after a Stop too, but its turn does not start the queue again.

A new effort for Claude, or a new mode for Codex, needs a new agent process. If messages are queued and you did not stop the queue, Ktrlr starts that process at once and the queue goes on. Otherwise your next message starts it.

A message you send while the agent starts goes behind the queued ones. If you stopped the queue, your message goes first.

With pi, a message that pi has not read yet when you press **Stop** goes to the front of the queue. Pi then also drops the notices its extensions had waiting, such as one about a finished subagent. **Stop** leaves those notices alone when none of your messages wait. Pi does not get your message until you send it again or the next turn ends by itself. If pi gives back a text that Ktrlr did not send, such as one from an extension, it shows as not sent.

The queue stays on the session's machine and survives a restart of Ktrlr. A queue you stopped stays stopped after the restart, for example after an update. A queue you did not stop goes on.

### From an agent or a script

| Op | What it does |
| --- | --- |
| `conversation.queue` | Adds a message to the end of the queue. Its `id` is yours: the same id again adds nothing, also for a day after the message went out. |
| `conversation.queue_move` | Sets the order. A message `ids` leaves out follows the listed ones, and an id that no longer waits is ignored. |
| `conversation.queue_remove` | Takes a waiting message out and returns its text and files. |
| `conversation.queue_send` | Sends a waiting message now. |

See the [protocol reference](../docs/ktrl-protocol.md#op-index) for the inputs.

## Find a message again

A strip of marks at the left of the conversation has one mark for each message you sent. The marks are faint until you point at them. The bright one is where you are.

- Point at a mark to see the message and the start of its answer. Click it to go there.
- Press **Tab** until the strip has the keyboard, then use the arrow keys, **Home** and **End** to choose a message. **Enter** goes there, **Esc** returns to the message box.
- In an empty message box, **Option+Up** and **Option+Down** (**Alt** on Linux and Windows) go to your message before or after.

The strip hides when you sent fewer than three messages, or when the pane has no room beside the conversation.

### Search the conversation

Press **Cmd+F** (**Ctrl+Shift+F** on Linux and Windows) in a conversation to search your messages and the agent's replies, also the ones you would have to scroll to. It searches the text as it shows, so `**cargo**` matches `cargo`. Tool calls and thinking are left out. Case doesn't matter unless you type a capital letter.

- The bar counts the matches and marks them in the text. The marks of the messages whose turn has a match light up on the strip.
- **Enter** goes to the older match and **Shift+Enter** to the newer one, and the conversation scrolls to it.
- **Esc** in the search field closes the bar and returns to the message box. It does not stop the agent. The bar's **×** closes it from anywhere.

## See what a turn changed

When a turn ends, a card lists the files that changed in the session's checkout during the turn, with their added and removed lines. The card sits under the turn's last line of tool calls, above the reply that ends the turn. A turn with no tool calls has its card at its end.

- Click a file to open the turn's diff at that file in the **Diff** tab.
- Click the card's header to open the diff of the whole turn.
- The card lists six files. A last row counts the rest.

The card compares the checkout when the turn ended with the checkout when it began. It includes changes from shell commands and from formatters. It also includes changes that you or another agent made in the same checkout during the turn. A folder outside git gets no card.

!!! note
    Git removes the snapshots of a turn after some time, usually two weeks. The card of an old turn still lists its files, but its diff is gone.

## Approve a plan

When Claude leaves plan mode, its plan shows as a **Plan** card with a note field and three buttons:

- **Approve** lets Claude start on the plan.
- **Approve, accept edits** starts it and lets Claude edit files without asking.
- **Keep planning** declines, with your note, so Claude revises the plan.

Codex and the ACP agents show their plan as a checklist.

## Answer an agent's question

When the agent asks a question with options, the turn waits on a question card with **Needs you** in the header.

1. Press a number key, or click an option. The last number is the field **Answer in your own words**.
2. Press <kbd>Enter</kbd> or click **Answer**.

For several questions, the card shows them one at a time, with **Back** and **Next**. **Answer** on the last one sends them all. Three ways out stay apart:

- **Skip** (<kbd>S</kbd>) leaves one of several questions unanswered.
- **Decline** answers none, and the turn goes on.
- **Stop** ends the turn.

Each agent asks in its own way, and each shows as this card: Claude's questions, Codex's, a form question from an ACP agent such as OpenCode, Gemini or Copilot, and a select, confirm or text prompt from a pi extension.

A pi extension can also ask you to edit a text of several lines. <kbd>Enter</kbd> answers with the whole text, and <kbd>Shift+Enter</kbd> starts a new line. Some extensions wait only for a while. When that time is over, the card closes and says **Expired**, and pi goes on without your answer.

### Questions from any agent

Any agent, in a terminal or a conversation, can ask you a question through `ktrl ask create` or the `ask_create` MCP tool:

```sh
ktrl ask create "How should tags be stored?" --option "Join table::easy to filter" --option "JSON column" --header Storage
```

The ask shows in the notification bell. While the agent waits, it also shows as the same question card in the Conversation View and in a strip over the agent's terminal. In the Conversation View the number keys and <kbd>Enter</kbd> answer it as above. Over the terminal, click an option and **Answer**. **Decline** answers none, and the agent goes on without it. [**Needs you**](#answer-every-open-question-in-one-place) lists the asks of every session.

- `ktrl ask create` waits until the ask settles and prints it. With `--wait 0` the agent goes on and gets your answer later. See [Answer an agent that did not wait](#answer-an-agent-that-did-not-wait).
- Give 2 to 8 options, each with a description of at most 4000 characters. `--multi` allows several. `--other false` hides **Answer in your own words**.
- Several questions go in one ask. See below.
- `ktrl ask list` lists pending asks on every machine.
- `ktrl ask answer <id> "JSON column"` answers one. `ktrl ask cancel <id>` skips it, and `ktrl ask withdraw <id>` takes it back.
- `--expires <seconds>` ends an ask that nobody answers, from 60 seconds to 7 days. An ask with no session expires after 24 hours. One with a session never expires without this flag.

The `status` of an ask says how it ended. Only `answered` is an answer. `replied`, `cancelled` (you skipped it, the session stopped or the agent closed), `expired` and `withdrawn` are never a yes. `settled_by` says who answered, replied to, skipped or withdrew it: a person, an agent or unknown, with a name and a device when known.

A pending ask stays over a daemon restart, and after `/clear`, `/new` or `/resume`. A settled ask is kept for 90 days. When the pending asks on a machine take 4 MiB together, a new one is refused until you answer or skip some. Each ask of a session is also a [card in the session's inbox](inbox.md#questions-as-cards).

### Answer every open question in one place

When something waits for you, the page bar shows the **Needs you** button with a count, left of the bell. Click it, press <kbd>Cmd+Shift+Y</kbd> (<kbd>Ctrl+Shift+Y</kbd> on Linux and Windows), or pick **Needs you** in the command palette. The list shows what waits on every machine, oldest first:

- A question, from `ktrl ask` or an agent's own question tool. One is open on its card. Click another to open it.
- A command that needs a yes, with **Decline** and **Allow**.
- A guest who asks to join a shared conversation, with their check words, **Deny** and **Allow**.
- An agent that waits on something in its terminal, with **Open**.

Questions that do not hold up their agent come last, under **Not blocking**.

- <kbd>Up</kbd> and <kbd>Down</kbd>, or <kbd>K</kbd> and <kbd>J</kbd>, move through the list. On the open question, a number picks an answer and <kbd>Enter</kbd> sends it. <kbd>S</kbd> skips one question of several.
- <kbd>Enter</kbd> on any other row goes to its session. No key allows a command from here.
- An ask whose session is gone still shows the session's name, and you can still answer it.

<kbd>Esc</kbd> or a click elsewhere closes the list and answers nothing. To keep the button when nothing waits, turn on **Always show Needs you** in **Settings > Notifications**.

### Reply and add context

The card of an ask shows what the agent added: text, links and **Recommended** on the option it would take.

- **Add a note** opens a field. Its words go with your answer.
- **Reply** sends words back without an answer. The agent reads that you chose nothing.

In **Needs you** and on a card in an inbox, <kbd>N</kbd> and <kbd>R</kbd> open them.

To reply from a script, run this, where `<id>` is the id of the ask:

```sh
ktrl ask reply <id> "Which database do you mean?"
```

The wait ends with `status` `replied`, and your words are in `note`. `--note <words>` also adds words to `ask answer`, `ask cancel` and `ask withdraw`.

An agent can give you more to decide with:

```sh
ktrl ask create "Ship the release?" --option Yes --option No --recommend Yes --body "All checks pass." --link "https://github.com/acme/api/pull/7::The change"
```

- `--recommend <label>` marks the option the agent would take. Repeat it only with `--multi`.
- `--body` takes Markdown, at most 16 KiB.
- `--link <url>` adds a link, up to 8 times. It is an http or https address, or an absolute path on the ask's machine. `::<title>` names it.
- `--outlives-session` keeps the ask open when the session or its agent ends. The ask needs a session.

### Answer an agent that did not wait

An agent that can go on without your answer asks with `--wait 0`:

```sh
ktrl ask create "Remove the old menu too?" --option Yes --option No --wait 0
```

The agent goes on or ends its turn, so its question does not take your keys. If the agent then waits for the answer with `ktrl ask wait`, the question opens on its card like [any other](#questions-from-any-agent), with what you already picked or typed. If you had it open, the conversation scrolls to the card and you can type on. Until then:

- In the Conversation View, a chip under the message box says **1 question** or **2 questions**. Click it to open the card over the conversation.
- Over a terminal, one line says **1 question for you, not blocking**. Click **Show** to open the card.

![A question chip that says 2 questions under the message box, with its card open over the conversation: "How should the rate limiter store its counters?" with three answers, and 1 of 2 waiting in the corner.](../assets/shots/shot-conversation-view-later-question.webp)

| Key | With the card open and the message box empty |
|---|---|
| A number, then <kbd>Enter</kbd> | Answers, as [above](#answer-an-agents-question) |
| <kbd>Left</kbd> and <kbd>Right</kbd> | Go to the question before or after, when more than one waits |
| <kbd>Esc</kbd> | Folds the card and answers nothing |

A second click on the chip also folds the card. While the message box has text, every key except <kbd>Esc</kbd> goes to your message. Over a terminal the keys stay with the terminal, so click the answer. If the agent stops for another question or a permission while the card is open, a line above the card says so. Click **Show** on it to fold the card and see what the agent waits for.

In the conversation, a dim row such as **Asked you: Remove the old menu too?** marks where the agent asked. When you answer or reply, ktrlr sends the question, your answer and your note to that agent as a message. The message shows as your answer, with the question under it.

- The message waits until the agent is idle. It never goes into a permission prompt, a menu or over text you type.
- An agent that stopped waiting for your answer and ended its turn gets the same message.
- After Stop, the message goes before the prompts that wait in the queue.
- An agent in a terminal that reports no status never gets the message. It can read the answer with `ktrl ask wait`.
- If the session is stopped, an ask the agent never waited on stays open. The agent gets the answer when the session starts again. A stop cancels an ask the agent waited on with `ktrl ask wait`.
- If the session is gone, ktrlr sends nothing. `ktrl ask wait <id> --wait 0` still shows the answer for 90 days.
- A skipped, expired or withdrawn ask sends nothing.

### Ask several questions at once

An agent that has several questions sends them in one ask. You get one card that steps through them, as above, and **Answer** on the last one sends every answer together. The agent gives the questions as JSON, in a file or on stdin:

```sh
ktrl ask create --input - <<'EOF'
{"questions": [
  {"question": "How should tags be stored?", "header": "Storage",
   "options": [{"label": "Join table", "description": "easy to filter"}, {"label": "JSON column"}]},
  {"question": "Which checks should run?", "multi": true,
   "options": [{"label": "Unit"}, {"label": "Integration"}]},
  {"question": "Add a migration?", "other": false,
   "options": [{"label": "Yes"}, {"label": "No"}]}
]}
EOF
```

- An ask takes 1 to 8 questions. Each has its own options, and may have a `header`, `multi` and `other`.
- The ask lists its questions in `questions`. The answered ask has `answers`, with the picked labels and any typed text of each question. A question you skipped has neither.
- `ktrl ask answer <id> --to q1="Join table" --to q2=Unit --to q3=Yes` answers one from a script. The questions are `q1`, `q2` and so on.
- The iPhone app steps through the questions in the same way.

## Follow subagents

A Claude subagent (its Task or Agent tool) is one card in its run. Open the card to see the subagent's steps and its report.

In a pi conversation, a call that starts subagents is one card too. It names every subagent the call started. See [pi subagents](#pi-subagents) for the extensions ktrlr reads and what it does not show.

The line under the box has a subagents chip:

| Chip | Meaning |
| --- | --- |
| Green, with a spinner ("2 subagents running") | A subagent runs. A background subagent keeps it green after the turn ends. |
| Red ("1 subagent failed") | A subagent failed. It stays red until your next message. |
| Gray ("2 subagents done") | Subagents finished since your last message. |

The chip shows only running subagents and the ones that ended since your last message or `/clear`. When none is left, the chip goes.

Click the chip to list each subagent with its status, kind, run time, last step and the tokens it used. A failed pi subagent shows why it failed in place of its last step, and one on another model than the conversation's shows that model. Pick one to go to its card. For a pi subagent this also [opens its transcript](#read-a-pi-subagents-transcript). A Claude background subagent that was still running when Ktrlr restarted shows as stopped, because nothing can tell Ktrlr how it ended.

### pi subagents

pi has no subagents of its own. They come from extensions, and ktrlr shows the ones it can read:

- Subagents of [pi-subagents](https://www.npmjs.com/package/pi-subagents) show in the chip, the list and the card. This is tested with version 0.90.0.
- So do subagents of the `subagent` example that comes with pi. This is tested with pi 1.8.0. A copy that you changed shows too, while its results keep their shape.
- So do subagents of any extension that reports them to ktrlr. See [Show a pi extension's subagents and shells](pi-extensions.md).
- When pi waits for several subagents of one call, `pi-subagents` does not report what each one does. The list then shows no last step for them, and their tokens only at the end.
- Subagents of any other extension show as ordinary tool calls.
- **Stop** ends the turn and every subagent pi waits for. It does not end one in the background. To stop only one, see [Stop a pi subagent](#stop-a-pi-subagent).
- A subagent runs its tools without asking, as pi does.
- After you start pi again, a call that another tool made shows no output and no subagents. pi does not save them.

`pi-subagents` starts a subagent in the background by default. Its call ends at once, and the subagent goes on:

- The run's line says "1 subagent in the background" until it ends. The iPhone app says it too.
- The end shows on the call that started the subagent, not as a new row.
- A subagent goes on when Ktrlr restarts, and also when pi ends. Ktrlr then reads its status file, a few seconds behind.
- When pi stops in the middle of a workflow, `pi-subagents` goes on with it as soon as pi runs again. The subagents stay on the same call.
- A subagent whose process is gone without a result shows as stopped.
- A subagent that you detach from its call with `/subagents-detach` goes on in the background too. It runs inside pi, so it ends when pi ends.
- A subagent that you start with a slash command, such as `/run`, has a row of its own.
- A workflow is not a subagent. Only the subagents that it starts count.

### Read a pi subagent's transcript

You can read what a subagent wrote and which tools it ran, while it works and after it ended:

1. Click the subagents chip.
2. Pick the subagent.

ktrlr opens the card of its call, with the subagent's messages and tool calls in it. You can also open the card yourself. A card with several subagents lists them, and a click on one opens it there. A pick from the chip's list shows only the subagent you picked and closes the others in that card. The report of the call stays below.

- While the subagent works and its transcript is on screen, ktrlr reads it again every 2 seconds. You see finished messages and the tool that runs, not text as it streams.
- You can only read a transcript. ktrlr reads the file that pi keeps of the subagent and sends pi nothing. So it also opens when pi does not run.
- ktrlr opens a transcript at its newest 100 messages and tool calls. It says so when there are older ones.
- Images in a transcript show as not available.
- A subagent that another subagent started has no transcript here. You see its call and result in the transcript of the one that started it.
- ktrlr opens only files in pi's sessions folder. When you give `pi-subagents` another `sessionDir`, you see an error in place of the transcript.
- Guests of a shared session cannot open a transcript. The iPhone app does not show them yet.
- This is tested with version 0.90.0 of `pi-subagents`. The `subagent` example that comes with pi keeps no transcripts. Another extension can [name its session files](pi-extensions.md#let-ktrlr-open-a-transcript).

An agent or a script can do the same:

```sh
ktrl conversation subagent_show <session> <call> <subagent>
```

### Stop a pi subagent

You can stop a subagent while the others, the turn and the queue go on:

1. Click the subagents chip.
2. Click **Stop** in the row of the subagent.

To stop all subagents that one call started, click **Stop all** on the card of the call. Subagents that cannot be stopped go on, and the tooltip says so. A call with one subagent has no **Stop all**.

- The row changes to stopped when the extension reports it. This can take a few seconds. If nothing changes, click **Stop** again after 15 seconds.
- pi tells its model that a background subagent stopped. This starts a turn when none runs.
- When you stop one subagent of a workflow, `pi-subagents` reports the workflow as failed. The other subagents still finish.
- **Stop** is faded when a subagent cannot be stopped alone. Hover it to read why. One reason is that pi waits for a single subagent. Use the **Stop** of the turn then.
- pi must run. A background subagent can go on after pi ends, but you cannot stop it until you start pi again.
- This is tested with version 0.90.0 of `pi-subagents`. An old version, such as 0.58.0, can refuse to stop one subagent of a workflow. Another extension must [name a stop command](pi-extensions.md#let-ktrlr-stop-a-subagent).

An agent or a script can do the same. Without `<subagent>`, this stops every open subagent of the call that can be stopped:

```sh
ktrl conversation subagent_stop <session> <call> <subagent>
```

`ktrl conversation show <session>` lists the ids: `<call>` is the `id` of an item, and `<subagent>` is an `id` in its `tool.subagents`.

## What pi extensions show

A pi extension can show more than its questions:

- **Notices** are rows in the conversation, such as "Warning: Command blocked". They also show on the iPhone.
- **Status texts** are in the line under the box. Hover them to read all of them.
- **Widgets**, such as a todo list, have a chip in that line with the widget's name, or "2 widgets". Click it to read them.

ktrlr leaves out terminal colours, and widgets that hold data for programs. It does not show an extension's own terminal screens, and an extension cannot change the text in your message box.

## Watch background shells

Claude can start a shell in the background, such as a preview server or a watcher. So can pi, with an extension that [reports its shells](pi-extensions.md#report-background-shells). Its call ends at once, and its row says **Running in the background**.

The line under the box then has a shells chip, such as "1 shell running". Click it, or the row's **Running in the background**, to list each shell:

- Its description, command, and run time or how it ended ("Failed with exit code 1 after 2s").
- The last lines of its output, read again every few seconds while it runs.
- The web addresses it printed. Click one to open it. An address on another machine opens through a forwarded port.
- **Stop** while it runs. **Dismiss** removes an ended shell from the list.

An ended shell stays in the list until your next message, as an ended subagent does.

Click the shell's description to go to its call. **Stop** needs an extension with a stop command in pi. Codex and ACP agents report no background shells.

## Start a new conversation

Right-click an agent's pane and pick **New conversation**. The agent starts again in the same tab and view, on a new conversation. This works in the terminal and in the conversation view. The old conversation stays saved in the agent's own records. If the agent is working, Ktrlr asks first, because its turn stops.

**Start** and **Start agent** continue the agent's conversation. Use **New conversation** when you want a clean start.

## From an agent or the CLI

| Command | What it does |
| --- | --- |
| `ktrl conversation show <session>` | Show the view, status, mode, model and items. |
| `ktrl conversation switch <session> conversation\|terminal` | Switch the agent's view. |
| `ktrl conversation new <session>` | Start a new conversation in the same place. The old one stays saved. |
| `ktrl conversation send <session> "text"` | Send a message. `--attach <path>` adds a file. |
| `ktrl conversation dismiss <session> <item>` | Remove a message that was not sent. `show` lists its id, and `send --replaces <item>` sends it again. |
| `ktrl conversation shell <session> "command"` | Run a shell command in the session's folder, as `!` in the reply does. |
| `ktrl conversation answer <session> <request> --allow` | Allow a tool that asks. Without `--allow`, decline it. |
| `ktrl conversation interrupt <session>` | Stop a running shell command, else the current turn. |
| `ktrl conversation mode <session> <mode>` | Set the permission mode. |
| `ktrl conversation model <session> --model <model> --effort <level>` | Set the model and effort. |
| `ktrl session read <session>` | Read the last lines and status as text. |
| `ktrlr do conversation.find --query "text"` | Search the focused conversation pane, as Cmd+F does. `--step older` or `--step newer` goes to the next match. |

Each agent of a session has its own conversation. A session with more than one agent needs `--agent <name>`, such as `--agent claude-2`: without it the command fails and lists the agents. Inside an agent's own terminal, the agent means itself. See the [protocol reference](../docs/ktrl-protocol.md#op-index).

## Settings and files

| Setting or file | What it does |
| --- | --- |
| **Settings > Features > Conversation view** (`features.json` `conversation`) | Turns it on. Off by default. |
| **Settings > Agents** (`daemon.json` `agents.open_in`) | Per agent: `terminal` (default) or `conversation`. `agents.settings.<name>.open_in` wins over it. |
| **Settings > Look > Conversation > Line length** (`settings.json` `conversation.width`) | Column width, 400 to 1600 points. Default 760. |
| **Settings > Look > Markdown text size > Conversations** (`settings.json` `markdown.conversation`) | Message text size. Default 14. |

## Related

- [Agents](agents.md)
- [Sessions](sessions.md)
