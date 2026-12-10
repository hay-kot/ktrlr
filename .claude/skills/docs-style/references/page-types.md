# Page types

ktrlr.app uses four kinds of page, following Diátaxis (diataxis.fr). Most pages are feature pages. Keep each type's rules; do not mix a tutorial into a feature page or an explanation into reference.

| Type | Where | Answers | Rules |
| --- | --- | --- | --- |
| Feature page (how-to + reference) | `site/docs/guides/` | "How do I do X with this feature?" | Task sections titled with a verb. No teaching, no history. Reference table at the end. |
| Tutorial | `site/docs/start/` | "Show me ktrlr working, start to finish." | One path, no options. Every step has a visible result, and the page shows it. Explanation goes elsewhere. |
| Concept (explanation) | `site/docs/concepts/` | "Why does it work this way?" | Title reads after "About". Alternatives and trade-offs welcome. No steps. |
| Reference | `docs/` (synced) and `site/docs/agents/` | "What exactly does this flag, op or key do?" | Describe, only describe. Consistent entries, mirror the product's structure. Short examples fine. |

## Feature page template

````markdown
---
title: Memories
description: Save what agents learn about a repo or a project, and recall it in later sessions.
---

# Memories

A memory is a short note an agent or you save for later sessions: a convention, a hazard, a decision and its reason. ktrlr keeps memories per scope (a repo, a workspace, a project or global) on each machine, and agents recall the ones that apply when they start work.

![The Memories page lists memories for acme/api, with one open to show its body, score and history.](../assets/shots/memories.webp)

## Turn it on

Drive is off by default. Open **Settings > Features** and turn on **Drive**. <!-- only when a flag gates it -->

## Add a memory

To add a memory from the Memories page:

1. In Drive, pick the project, then click **Memories** at the top of its tree.
2. Click **New memory**.
3. ...

## Approve a memory

...

## From an agent or the CLI

Agents use the `ktrl memory` commands, also as MCP tools:

~~~sh
ktrl memory recall
ktrl memory add "Run cargo through just" --scope repo/acme/api --kind convention
~~~

The op reference: [memory ops](../docs/ktrl-protocol.md#memory).

## Settings and files

| Setting or file | What it does |
| --- | --- |
| `features.json` `drive` | Shows Drive and the Memories page. |

## Related

- [Drive](drive.md)
- [Agents](agents.md)
````

## Tutorial template (first session)

````markdown
---
title: Your first session
description: Start ktrlr, run an agent in one of your repos, and see its changes.
---

# Your first session

In this tutorial you start a coding session in a repo, give an agent a small job, and review what it changed. It takes one repo and one agent CLI (Claude Code, Codex or pi) that you can already log in to.

## Start ktrlr

1. Open **Ktrlr** from Applications.

   The welcome opens and asks which agents you use.

   ![...](...)

2. ...
````

Each step ends with what the reader sees now. No "you could also" branches; link alternatives at the end under "Next".

## Diagrams

The site has no mermaid fence configured, so a diagram is a plain text box drawing in a `text` block, or an image made with `docs-screenshots`. Keep it under 80 columns.

## Concept template

````markdown
---
title: How ktrlr works
description: The app, the ktrl daemon, herdr-core and your machines, and where your data lives.
---

# How ktrlr works

(Two sentences: the one idea to take away.)

## The app is a view

## Each machine runs a daemon

## Where your data lives
````

## Reference entry shape

For a list of commands, keys or settings, use a table or a definition per entry with the same fields in the same order: name, what it does, values and default, an example. Generated reference (`docs/commands.md`, `docs/ktrl-protocol.md`) is edited at its source, not on the site.
