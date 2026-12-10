---
title: Glossary
description: The words ktrlr uses for its parts, from agent to workflow, each with what it means here and where to read more.
---

# Glossary

ktrlr uses one word for each thing, and the docs, the app and the agent guide use the same words. This page lists the ones you meet first, in alphabetical order.

## Agent

A program that works in a terminal for you, such as Claude Code, Codex or pi. ktrlr ships presets for 22 agent CLIs, and anything else that runs in a terminal runs too. An agent that reports its status shows as **working**, **blocked** (waiting for you), **done** (finished while you looked elsewhere) or **idle**. See [Agents](../guides/agents.md).

## Agent workspace

A folder with an `agent-workspace.yaml` that sets up an agent for one job: its command, MCP servers, skills, context files and schedules. You talk to it in a [chat](#chat). Every workspace belongs to a [plugin](#plugin), and every machine has the built-in **Ktrlr** workspace. See [Chats and workspaces](../guides/chats.md) and [Set up with an agent](../start/setup-with-an-agent.md).

## Chat

A [session](#session) in an [agent workspace](#agent-workspace): one agent terminal in the workspace's folder, with no repo and no checkout. Chats list under their workspace in the **Chats** section of the Code page. See [Chats and workspaces](../guides/chats.md).

## Coding session

A [session](#session) in a repo: a checkout on one machine plus its terminals, usually an agent and some shells. The checkout is a clone, a git worktree off a shared clone, or a folder you name. See [Sessions](../guides/sessions.md) and [Your first session](../start/first-session.md).

## Collection

A list of [plugins](#plugin), in a `ktrlr-plugins.yaml`. A machine loads your own collection, collections other people share with you, and the copies of plugins you installed from git. See [Plugins](../guides/plugins.md#collections-and-sources).

## Conversation view

An experimental view that shows a claude, codex or pi session as a conversation instead of its terminal: messages, tool calls you allow or decline, and a box to write in. The agent is still the real CLI, and it keeps its conversation when you switch back to the terminal. Turn it on in **Settings > Features**. See [Conversation View](../guides/conversation-view.md).

## Daemon

The ktrl daemon, which runs on every machine as `ktrl daemon run`. It keeps sessions, chats, tasks, Drive, memories, reviews, runs, inboxes, workflows and the machine's `daemon.json`, and serves them to the app, the `ktrl` command line and the `ktrl` MCP server. The app starts it. See [How ktrlr works](how-ktrlr-works.md#the-daemon-is-the-backend-for-any-client).

## Drive

Where agents and you keep plans, research and notes, as Markdown and HTML files in [Drive projects](#drive-project) on each machine. The Drive page reads them, with search and comments. Drive is off until you turn it on in **Settings > Features**. See [Drive](../guides/drive.md).

## Drive project

One folder of Drive: one per repo (`acme/api`), one per agent workspace, `shared` and `personal`. Its id names its machine, as in `local/drive/acme/api`. `ktrl drive init` links a checkout's `.hive` folder to its repo's project. See [Drive](../guides/drive.md#projects) and [Write documents to Drive](../agents/ktrl.md#write-documents-to-drive).

## Epic

A [task](#task) at the root of a tree, which holds the tasks of one piece of work. `ktrl task next <epic>` hands out its tasks one at a time. See [Tasks](../guides/tasks.md).

## herdr-core

The program that runs every terminal and agent and keeps them alive when the window closes (`hc` on the command line). ktrlr runs stock [herdr-core](https://github.com/herdrdev/herdr-core), one pinned version, in its own core session `ktrlr`. See [How ktrlr works](how-ktrlr-works.md#three-programs).

## Inbox

An experimental list of items, such as pull requests and issues, that [workflows](#workflow) deliver for you to read. An inbox lives on one machine and can sit in a folder. The **Inbox** section of the Code sidebar lists the inboxes of every machine. See [Inbox](../guides/inbox.md).

## Layout

A JSON file in `layouts/` that arranges the window and sets its look: its blocks, theme, fonts and pane frames. Each [page](#page) draws from a layout. ktrlr ships the Ktrlr, Terminals and Ktrlr 98 layouts. See [Layouts and themes](../guides/layouts.md) and [Layouts and mods](../docs/mods.md).

## Machine

A computer ktrlr works on. `local` is the one the daemon runs on, and every other machine is one you added over ssh, by a name such as `box`. Each machine runs its own herdr-core and daemon, and every id names its machine (`box/t-1a2b`). See [Machines](../guides/machines.md) and [How ktrlr works](how-ktrlr-works.md#each-machine-runs-a-daemon).

## Memory

A short note that outlives a session: a convention, a hazard, a fact or a decision with its reason. Agents and people add them, and agents recall the ones that apply before they start work. See [Memories](../guides/memories.md).

## Mod

A small JavaScript program that draws part of the window: a pane, a sidebar section, a bar button, a menu. Mods run in the app with your access, like a shell script. See [Layouts and mods](../docs/mods.md).

## Page

A whole screen from a [layout](#layout): Code, Tasks, Drive, Runs, or one a plugin adds. Each open copy of a page is a page tab in the page bar at the top of the window, and the **+** after them opens the page menu. See [Layouts and themes](../guides/layouts.md#pages-and-layouts).

## Pane

One terminal, view or mod in a [tab](#tab)'s splits. A view is pane content that is not a terminal, such as Diff, Tasks or Drive. See [Terminals and panes](../guides/terminals.md).

## Plugin

A folder that bundles agent workspaces, workflows, mods, layouts, skills and commands, so one idea lives in one place. You turn a plugin on per machine. Plugins come in [collections](#collection). See [Plugins](../guides/plugins.md).

## Review

Comments on a session's changes. An agent puts a review of a branch's diff with `ktrl review put`, and it shows in the session's Diff pane. Your own comments on a diff, or on a Drive document, wait in a draft until you send them to the agent. See [Diff and reviews](../guides/diff-and-reviews.md).

## Run

One piece of background work the daemon does, such as a session's checkout, adding a machine or a scheduled chat, with its steps and a live log. The Runs page lists them. See [Runs](../guides/organize.md#runs).

## Schedule

A cron entry in an [agent workspace](#agent-workspace) that starts a chat with a prompt. The machine that holds the workspace fires it, when the schedule's job switch is on there. See [Run a prompt on a schedule](../guides/chats.md#run-a-prompt-on-a-schedule).

## Scope

Where a [memory](#memory) applies: one repo (`repo/acme/api`), one workspace (`workspace/<key>`), a project tag (`project/<name>`), one person (`user/<name>`) or everything on the machine (`global`). The text that narrows a page tab is its filter, not its scope. See [Memories](../guides/memories.md#how-memories-are-scoped).

## Session

What you work in on one machine: a [coding session](#coding-session) or a [chat](#chat), with its tabs and terminals. On the Code page, the **Sessions** section lists coding sessions by repo, and the **Chats** section lists chats by workspace. See [Sessions](../guides/sessions.md).

## Tab

A session's tab: a split tree of [panes](#pane), shown in the tab bar above them (see [Terminals and panes](../guides/terminals.md)). A page tab, in the page bar, is a different thing (see [Page](#page)).

## Task

A piece of work that you and your agents share: a title, a status (`open`, `in_progress`, `done` or `cancelled`), comments, blockers and tags. Tasks form a tree under an [epic](#epic), and live on one machine. See [Tasks](../guides/tasks.md) and [Split work with tasks](../agents/ktrl.md#split-work-with-tasks).

## Terminal

A terminal that [herdr-core](#herdr-core) runs: a shell, an agent or any program. Its address is `t7` on this machine or `box/t7` on another. Closing the window leaves it running; closing its pane ends it. See [Terminals and panes](../guides/terminals.md).

## Workflow

A YAML file of nodes that polls sources, such as GitHub searches or commands, and delivers what they find into [inboxes](#inbox). Nodes can also start a chat or a session on a cron. Every workflow belongs to a plugin, and runs on a machine only when its job switch is on there. See [Workflows](../guides/workflows.md).

## Related

- [How ktrlr works](how-ktrlr-works.md)
- [Use ktrlr from an agent](../agents/ktrl.md)
- [App and mod guide](../docs/guide.md)
