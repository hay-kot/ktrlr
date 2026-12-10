---
title: Putting it together
description: How coding sessions, chats, tasks, memories, the inbox, workflows and plugins connect, and two patterns that combine them.
---

# Putting it together

Each ktrlr part works alone. This section shows how they connect, so one agent can run the others or run work on a schedule.

## The building blocks

Every block is a set of ops on the ktrl daemon. The window, the `ktrl` CLI and the MCP tools call the same ops.

```mermaid
flowchart LR
  person[Person] -->|answers| inbox[Inbox and asks]
  agents[Agents in sessions and chats] -->|call| ktrl[ktrl CLI and MCP tools]
  ktrl -->|run ops on| daemon[ktrl daemon]
  daemon -->|keeps| records[Tasks and memories]
  daemon -->|writes| drive[Drive]
  daemon -->|runs| flows[Workflows and schedules]
  flows -->|start| agents
  flows -->|deliver to| inbox
  daemon -->|streams| events[Events]
  plugins[Plugins and agent workspaces] -->|define| flows
  plugins -->|configure| agents
  daemon -->|reaches| other[Daemon on another machine]
```

Each machine runs its own daemon. A call with an id that names a machine, such as `box/t-1a2b`, runs on that machine.

## What each block does

| Block | What it is for | Page |
| --- | --- | --- |
| Coding session | An agent and shells in a checkout of a repo. | [Sessions](../guides/sessions.md) |
| Chat | An agent in an agent workspace, with no repo. | [Chats and workspaces](../guides/chats.md) |
| `ktrl` CLI and MCP tools | How an agent calls the daemon. | [Use ktrlr from an agent](../agents/ktrl.md) |
| ktrl daemon | Runs the ops on each machine and keeps the data. | [How ktrlr works](../concepts/how-ktrlr-works.md) |
| Tasks | A shared list of epics and tasks, with comments. | [Tasks](../guides/tasks.md) |
| Memories | Notes that agents recall in later sessions. | [Memories](../guides/memories.md) |
| Inbox and asks | Items for the person, and questions to the person. | [Inbox](../guides/inbox.md) |
| Workflows and schedules | Sources, scripts and nodes that route items and start work. | [Workflows](../guides/workflows.md) |
| Drive | Plans, research and notes as documents. | [Drive](../guides/drive.md) |
| Plugins and agent workspaces | Packages that add workspaces, workflows and mods. | [Plugins](../guides/plugins.md) |
| Events | One JSON line for each change, from `ktrl events`. | [Use ktrlr from an agent](../agents/ktrl.md) |

## Patterns

- [Orchestrator loop](orchestrator.md): one chat starts coding sessions, tracks them in tasks and asks you when it needs a decision.
- [Workflow agent](workflow-agent.md): a chat in its own workspace runs on schedules and workflows, beside your coding sessions.
