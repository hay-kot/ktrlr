---
title: Inbox
description: Read the pull requests, issues and other items that workflows and agents collect, in inboxes and folders on every machine.
---

# Inbox

An inbox is a list of items to read. Items are pull requests and issues from a GitHub search, lines a command prints, or notes an agent posts. [Workflows](workflows.md) fill inboxes. Read items in the Inbox section of the Code sidebar or in an inbox tab.

![The Inbox section with the inboxes Incidents and Builds and a Team folder holding Pull requests and Releases. The Pull requests tab lists five items under Today, and the selected acme/api#412 shows its description and activity on the right.](../assets/shots/shot-inbox-view.webp)

## Turn it on

The inbox is experimental and off by default. Open **Settings > Features** and turn on **Inbox**. This adds the **Inbox** and **Workflows** sections to the Code sidebar. The `ktrl inbox` and `ktrl workflow` commands work without it.

To show or hide the sections, click **Sidebar sections** (the layers button) in the Code sidebar.

## How inboxes fit together

- An **inbox** lives on one machine and has a title, an id such as `box/in-3k9x0abq` and an optional folder.
- A **workflow** delivers items into inboxes. See [Workflows](workflows.md).
- An **item** is unread until you see it. It keeps a history of updates, merges, closes and reopens.
- A merged or closed item **archives** itself. A reopened one comes back. You can also archive by hand. The daemon deletes an archived item after 90 days.
- Every machine keeps its own inboxes, items and workflows.

## Make inboxes and folders

To make an inbox:

1. In the **Inbox** section header, click **+** (**New inbox**).
2. Type a name. When ktrlr knows other machines, pick the machine in the same dialog.
3. Press <kbd>Enter</kbd>.

The folder button beside **+** makes a folder the same way. Folders nest.

Right-click a row, or click its **⋮** button, for its menu:

- An inbox: **Edit...** (name and tags), **Move to folder...** and **Delete inbox**.
- A folder: **Edit...**, **New folder inside...**, **Move to folder...** and **Delete folder**. A deleted folder's inboxes and folders move up one level.

Drag a row before or after another row, or onto a folder. A drop never moves a row to another machine. Click a folder, or press <kbd>Left</kbd> or <kbd>Right</kbd> on it, to fold or open it.

If a workflow still delivers to an inbox, delete asks a second time and names the workflows.

From a terminal:

```sh
ktrl inbox create "Builds"
ktrl inbox folder create "Work"
ktrl inbox update <inbox> --folder <folder>
ktrl tag edit inbox <inbox> --add ci
```

Replace `<inbox>` and `<folder>` with the ids that the create commands print, such as `local/in-fs3l1iu0`. A folder's tags show on every inbox in it.

## Where items come from

- **Workflows**: a GitHub search, a command that prints JSON, or a schedule, through a workflow's `deliver` node. See [Workflows](workflows.md).
- **Agents and scripts**: `ktrl inbox item post` adds one item:

```sh
ktrl inbox item post <inbox> "Nightly summary" --body "Two builds failed overnight." --key nightly
```

The title is one line. `--url` takes an http or https link. `--body` takes Markdown. A post with a `--key` that the inbox already holds replaces that item's title, link and body. The item shows as unread when one of them changed. Without `--key`, every post adds an item.

## Read an inbox

Click an inbox in the section to open it as a tab in its own space, beside your sessions. <kbd>Cmd</kbd>+<kbd>Shift</kbd>+<kbd>I</kbd> (<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>I</kbd> on Linux) goes to the inbox from any page.

The list shows items newest first under **Today**, **Yesterday**, **This week** and **Older**. New items have an unread mark. The **Archived** group below the list is closed until you open it. An inbox counts as read after its tab is open for about two seconds.

Select an item to see its detail: source (**GitHub** or **Command**), kind, state, review and CI, author, branch, size, labels and description. A GitHub pull request also lists its reviewers and checks. **Activity** lists the item's history, newest first.

The detail's top line, and a row under the pointer, carry **Open in browser**, **Copy link** and Archive.

### Keys

These keys work in an inbox tab when the search box does not have the keyboard:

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

The search box filters the loaded items, open and archived:

| Query | Matches |
| --- | --- |
| `author:octo,mona` | Items by those authors. |
| `repo:acme/api` | Items of a repository, or of any repo named `api` with `repo:api`. |
| `kind:pr`, `kind:issue` | Pull requests or issues. |
| `state:open` | Items in that state. |
| `tag:work` | Items whose inbox, inbox folder or repository has the tag. Items have no tags of their own. |
| `is:unread` | Unread items. |
| `-` before any of these | Everything but. |

Other words match the title or `repo#num`. **Filter** beside the box lists the authors, repositories, kinds, states and tags of the loaded items with counts. Tick one to write its query.

The sort button cycles **Newest**, **Oldest** and **Unread first**. The tab keeps its search, sort and detail pane across restarts.

## Start a session from an item

Press <kbd>S</kbd>, or pick **Start session...** in the item's **⋮** menu. New Session opens on the item's machine. It fills in the repository, a pull request's head branch, a name from the title, and a first prompt. The prompt has the title, the link and a summary of the body. The session keeps the item, and the item's detail lists its sessions.

To hand the item to a running agent, press <kbd>Shift</kbd>+<kbd>S</kbd> or pick **Send to session...**. Then pick a session or chat. ktrlr types the item's title, link and summary into its agent.

## Run an action on an item

The item's **⋮** menu also lists the actions in `actions.yml` that apply to its kind. See [Actions](actions.md).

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

Every command takes `--machine`. An id with a machine part, such as `box/in-3k9x0abq`, picks that machine. The full input of each op is in the [protocol reference](../docs/ktrl-protocol.md#op-index).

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
