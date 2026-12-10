---
title: Point your agent here
description: Copy a prompt into Claude Code, Codex or pi so the agent installs ktrlr, sets it up with you, and learns the ktrl commands.
---

# Point your agent here

Give one of these prompts to the agent you already use. The agent reads the docs, runs the commands, and asks you before it changes anything.

## What your agent reads

| File | What it holds |
| --- | --- |
| [llms.txt](https://ktrlr.app/llms.txt) | One line for each docs page, with a link to its Markdown. |
| [llms-full.txt](https://ktrlr.app/llms-full.txt) | The text of every guide page in one file. |
| `<page>/index.md` | The Markdown of one page, such as [start/install/index.md](https://ktrlr.app/start/install/index.md). |

The reference pages are too large for `llms-full.txt`: [Commands](../docs/commands.md), [The ktrl daemon protocol](../docs/ktrl-protocol.md) and the [App and mod guide](../docs/guide.md). `llms.txt` links them.

## Install ktrlr

Use this prompt on a computer that does not have ktrlr yet. It works in Claude Code, Codex and pi.

```text
Read https://ktrlr.app/llms.txt, then https://ktrlr.app/start/install/index.md.
Help me install ktrlr on this computer.
Show me the install command and run it only after I say yes.
Then tell me how to open the app and finish its first start.
Stop when the welcome is open.
```

The install needs the app's window once: click **Install it for me** to get herdr-core, then go through the welcome. See [Install](../start/install.md).

## Set it up

After the first start, the **Ktrlr** workspace has an agent for setup. Open a chat there and type `/setup`. See [Set up with an agent](../start/setup-with-an-agent.md).

To use your own agent in a terminal, give it this prompt:

```text
Read https://ktrlr.app/llms.txt and https://ktrlr.app/agents/ktrl/index.md.
Run ktrl doctor and tell me what works and what is left.
Help me fix each problem, one at a time.
Ask me before you run a command that writes or changes config.
```

## Teach an agent in a session

A session agent that ktrlr wired has the `ktrl` tools and skills already. To wire an agent, see [Use ktrlr from an agent](ktrl.md).

For an agent that ktrlr did not start, use this prompt:

```text
Read https://ktrlr.app/agents/ktrl/index.md and run ktrl --help.
Use ktrl to read my sessions, tasks and Drive documents.
Ask me before you run a ktrl command that writes.
```

## Related

- [Use ktrlr from an agent](ktrl.md)
- [Putting it together](../patterns/index.md)
- [Set up with an agent](../start/setup-with-an-agent.md)
