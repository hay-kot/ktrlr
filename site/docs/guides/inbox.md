---
title: Inbox
description: Read the pull requests, issues and other items your workflows and agents collect, in inboxes and folders on every machine.
---

# Inbox

An inbox is a list of items for you to read: pull requests and issues from a GitHub search, lines a command prints, or notes an agent posts. [Workflows](workflows.md) fill inboxes, and you read, archive and act on the items in the Inbox section of the Code sidebar and in an inbox tab.

![The Inbox section with the inboxes Incidents and Builds and a Team folder holding Pull requests and Releases. The Pull requests tab lists five items under Today, and the selected acme/api#412 shows its description and activity on the right.](../assets/shots/shot-inbox-view.webp)

## Turn it on

The inbox is experimental and off by default. Open **Settings > Features** and turn on **Inbox**. That adds the **Inbox** and **Workflows** sections to the Code sidebar and the inbox and workflow views. The `ktrl inbox` and `ktrl workflow` commands work without it.

To show or hide the sections, click **Sidebar sections** (the layers button) at the top of the Code sidebar. **Inbox** is under Planning and **Workflows** under Automation.

## How inboxes fit together

- An **inbox** is a destination on one machine, with a title, an id such as `box/in-3k9x0abq` and an optional folder. It exists with or without a workflow.
- A **workflow** delivers items into inboxes. One workflow can feed many inboxes, and many workflows can feed one inbox. See [Workflows](workflows.md).
- An **item** is unread until you have seen it. It keeps a history: when it showed up, updates, label changes, merges, closes and reopens.
- A merged or closed item **archives** itself, and a reopened one comes back. You can archive an item by hand too. The daemon deletes archived items 90 days after they were archived.
- Every machine keeps its own inboxes, items and workflows. The Inbox section lists every machine under its name.

## Make inboxes and folders

To make an inbox:

1. In the **Inbox** section header, click **+** (**New inbox**).
2. Type a name. When ktrlr knows other machines, pick the machine in the same dialog.
3. Press <kbd>Enter</kbd>.

The folder button beside **+** makes a folder the same way. Folders nest to any depth.

Right-click a row, or use its **⋮** button, for its menu:

- An inbox: **Edit...** (name and tags), **Move to folder...** and **Delete inbox**.
- A folder: **Edit...**, **New folder inside...**, **Move to folder...** and **Delete folder**. A deleted folder's inboxes and folders move up one level.

Drag an inbox or a folder to put it before or after another row, or onto a folder to put it last inside. A drop never moves a row to another machine. Click a folder with something inside, or press <kbd>Left</kbd> and <kbd>Right</kbd> on it, to fold and open it. Each machine remembers which folders are folded.

Deleting an inbox that a workflow still delivers to asks a second time, with the workflows named. Its items stay in the machine's store.

From a terminal:

```sh
ktrl inbox create "Builds"
ktrl inbox folder create "Work"
ktrl inbox update <inbox> --folder <folder>
ktrl tag edit inbox <inbox> --add ci
```

Replace `<inbox>` and `<folder>` with the ids the create commands print, such as `local/in-fs3l1iu0`. A folder's tags show on every inbox in it.

## Where items come from

- **Workflows**: a GitHub search, a command that prints JSON, or a schedule, delivered by a workflow's `deliver` node. See [Workflows](workflows.md).
- **Agents and scripts**: `ktrl inbox item post` adds one item, such as a summary an agent wrote:

```sh
ktrl inbox item post <inbox> "Nightly summary" --body "Two builds failed overnight." --key nightly
```

The title is one line, `--url` takes an http or https link and `--body` takes Markdown. A post with a `--key` the inbox already holds replaces that item's title, link and body instead of adding a second one, and the item shows as unread when one of them changed. Without `--key`, every post adds an item.

## Read an inbox

Click an inbox in the section to open it as a tab in its own space, beside your sessions. <kbd>Cmd</kbd>+<kbd>Shift</kbd>+<kbd>I</kbd> (<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>I</kbd> on Linux) goes to the inbox from any page.

The list shows items newest first under **Today**, **Yesterday**, **This week** and **Older**, with an unread mark on new ones. Each row has a pull request, issue or plain icon, tinted by its state. The **Archived** group below the list is closed until you open it; its rows say **Merged**, **Closed** or **Archived**. An inbox counts as read after its tab has been open for about two seconds.

Select an item to see it in the detail pane: where it came from (**GitHub**, or **Command** for an exec source), its kind, state, review and CI, author, branch, size, labels and description. For a GitHub pull request it also lists the reviewers and every check with its state. **Activity** at the bottom lists the item's history, newest first.

The detail's top line, and a row under the pointer, carry **Open in browser**, **Copy link** and Archive.

### Keys

These work in an inbox tab while the search box does not have the keyboard:

| Key | What it does |
| --- | --- |
| <kbd>J</kbd> / <kbd>K</kbd>, <kbd>Down</kbd> / <kbd>Up</kbd> | Move to the next or previous item. |
| <kbd>O</kbd> or <kbd>Enter</kbd> | Open the item's link in the browser. |
| <kbd>E</kbd> | Archive the item, or bring an archived one back. |
| <kbd>S</kbd> | Start a session from the item. |
| <kbd>Shift</kbd>+<kbd>S</kbd> | Send the item to a running session or chat. |
| <kbd>R</kbd> | Poll the inbox's sources now. |
| <kbd>P</kbd> | Hide or show the detail pane. |
| <kbd>Shift</kbd>+<kbd>A</kbd> | Mark the whole inbox seen. |
| <kbd>/</kbd> | Put the keyboard in the search box. |
| <kbd>Esc</kbd> | Clear the search, then the selection. |

### Search and sort

The search box at the top filters the loaded items, open and archived:

| Query | Matches |
| --- | --- |
| `author:octo,mona` | Items by those authors. |
| `repo:acme/api` | Items of a repository, or of any repo named `api` with `repo:api`. |
| `kind:pr`, `kind:issue` | Pull requests or issues. |
| `state:open` | Items in that state. |
| `tag:work` | Items whose inbox, inbox folder or repository has the tag. Items have no tags of their own. |
| `is:unread` | Unread items. |
| `-` before any of these | Everything but. |

Other words match the title or `repo#num`. **Filter** beside the box lists the authors, repositories, kinds, states and tags of the loaded items with counts, and ticking one writes its query.

The sort button beside the search box cycles **Newest**, **Oldest** and **Unread first**. The tab keeps its search, sort and detail pane across restarts.

## Start a session from an item

Press <kbd>S</kbd>, or pick **Start session...** in the item's **⋮** menu. New Session opens on the item's machine, filled in from the item: its repository, a pull request's head branch, a name from its title and a first prompt with its title, link and a summary of its body. The session remembers the item, and the item's detail lists the sessions started from it.

To hand the item to an agent that already runs, press <kbd>Shift</kbd>+<kbd>S</kbd> or pick **Send to session...**, then pick a session or chat. ktrlr types the item's title, link and summary into its agent.

## Run an action on an item

The item's **⋮** menu also lists the actions in `actions.yml` that apply to the item's kind, such as merging a pull request or starting a session with a fixed prompt. See [Actions](actions.md).

## From an agent or the CLI

| Command | What it does |
| --- | --- |
| `ktrl inbox list` | Folders and inboxes of every machine, with `unread` and `open` counts. |
| `ktrl inbox create <title>` | Make an inbox. `--folder` and `--machine` place it. |
| `ktrl inbox update <inbox>` | Rename it (`--title`), move it (`--folder`) or reorder it (`--before`). |
| `ktrl inbox delete <inbox>` | Delete it. `--force` while a workflow still delivers to it. |
| `ktrl inbox folder create` / `update` / `delete` | Manage folders. `--parent` nests one. |
| `ktrl inbox seen <inbox>` | Mark the inbox seen now. |
| `ktrl inbox item list <inbox>` | Open items, newest first. `--archived` for the archived ones. |
| `ktrl inbox item show <item>` | One item with its inboxes and its events. |
| `ktrl inbox item archive <item>` | Archive an item. `--archived false` brings it back. |
| `ktrl inbox item post <inbox> <title>` | Post an item. |
| `ktrl inbox item pr <item>` | A pull request item's reviewers and checks. |

Every one of them takes `--machine`; an id with a machine part, such as `box/in-3k9x0abq`, picks that machine. The full input of each op is in the [protocol reference](../docs/ktrl-protocol.md#op-index).

## Settings and files

| Setting or file | What it does |
| --- | --- |
| **Settings > Features > Inbox** (`features.json` `inbox`) | Shows the Inbox and Workflows sections and their views. Off by default. |
| **Settings > Look > Markdown text size > Inbox items** (`settings.json` `markdown.inbox`) | The text size of item descriptions. Default 13. |
| `inbox.db` in the data folder | Where a machine keeps its inboxes, folders, items and read marks (`ktrl daemon paths` shows the folder). |

## Related

- [Workflows](workflows.md)
- [Actions](actions.md)
- [Notifications](notifications.md)
- [Sessions](sessions.md)
