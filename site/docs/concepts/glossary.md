---
title: Glossary
description: The words ktrlr uses for its parts, from agent to workflow, each with what it means here and where to read more.
---

# Glossary

The docs, the app and the agent guide use one word for each thing.

## Agent

A coding program that works in a terminal for you, such as Claude Code, Codex or pi. See [Agents](../guides/agents.md).

## Agent workspace

A folder with an `agent-workspace.yaml` that sets up an agent for one job. See [Chats and workspaces](../guides/chats.md).

## Chat

A [session](#session) in an [agent workspace](#agent-workspace): one agent terminal, with no repo and no checkout. See [Chats and workspaces](../guides/chats.md).

## Coding session

A [session](#session) in a repo: a checkout on one machine plus its terminals. See [Sessions](../guides/sessions.md).

## Collection

A list of [plugins](#plugin), in a `ktrlr-plugins.yaml`. See [Plugins](../guides/plugins.md#collections-and-sources).

## Conversation view

An experimental view that shows a claude, codex or pi session as a conversation, not a terminal. See [Conversation View](../guides/conversation-view.md).

## Daemon

The `ktrl daemon run` process on each machine. It keeps your sessions, tasks, Drive, memories and more. See [How ktrlr works](how-ktrlr-works.md#the-daemon-is-the-backend-for-any-client).

## Drive

The place for plans, research and notes, as Markdown and HTML files in [Drive projects](#drive-project). See [Drive](../guides/drive.md).

## Drive project

One folder of Drive, such as `local/drive/acme/api`: one per repo or agent workspace, plus `shared` and `personal`. See [Drive](../guides/drive.md#projects).

## Epic

A [task](#task) at the root of a tree of tasks. See [Tasks](../guides/tasks.md).

## herdr-core

The program that runs every terminal and agent and keeps them alive when the window closes. See [How ktrlr works](how-ktrlr-works.md#three-programs).

## Inbox

An experimental list of items, such as pull requests, that [workflows](#workflow) deliver. See [Inbox](../guides/inbox.md).

## Layout

A JSON file in `layouts/` that arranges the window and sets its look. See [Layouts and themes](../guides/layouts.md).

## Machine

A computer ktrlr works on: `local`, or one you added over ssh. See [Machines](../guides/machines.md).

## Memory

A short note that outlives a session: a convention, a hazard, a fact or a decision. See [Memories](../guides/memories.md).

## Mod

A small JavaScript program that draws part of the window. See [Layouts and mods](../docs/mods.md).

## Page

A whole screen from a [layout](#layout), such as Code or Tasks. See [Layouts and themes](../guides/layouts.md#pages-and-layouts).

## Pane

One terminal, view or mod in a [tab](#tab)'s splits. See [Terminals and panes](../guides/terminals.md).

## Plugin

A folder that bundles agent workspaces, workflows, mods, layouts, skills and commands. See [Plugins](../guides/plugins.md).

## Review

Comments on a session's changes or on a Drive document. See [Diff and reviews](../guides/diff-and-reviews.md).

## Run

One piece of background work that the daemon does, listed on the Runs page. See [Runs](../guides/organize.md#runs).

## Schedule

A cron entry in an [agent workspace](#agent-workspace) that starts a chat with a prompt. See [Run a prompt on a schedule](../guides/chats.md#run-a-prompt-on-a-schedule).

## Scope

Where a [memory](#memory) applies, such as `repo/acme/api` or `global`. See [Memories](../guides/memories.md#scopes).

## Session

What you work in on one machine: a [coding session](#coding-session) or a [chat](#chat). See [Sessions](../guides/sessions.md).

## Tab

A session's split tree of [panes](#pane). A page tab in the page bar is different: see [Page](#page).

## Task

A piece of work that you and your agents share, with a status, comments and blockers. See [Tasks](../guides/tasks.md).

## Terminal

A shell, agent or program that [herdr-core](#herdr-core) runs, with an address such as `t7` or `box/t7`. See [Terminals and panes](../guides/terminals.md).

## Workflow

A YAML file of nodes that polls sources and delivers what they find into [inboxes](#inbox). See [Workflows](../guides/workflows.md).

## Related

- [How ktrlr works](how-ktrlr-works.md)
- [Use ktrlr from an agent](../agents/ktrl.md)
- [App and mod guide](../docs/guide.md)
