---
title: Inbox
description: Read what agents and workflows report as cards, in inboxes and folders on every machine, and choose which cards notify you.
---

# Inbox

An inbox is a feed of cards to read. A card is a note, a release, a pull request, an issue, a chart, an image or a question. Agents and scripts post cards, and [workflows](workflows.md) deliver them. Read them in the Inbox section of the Code sidebar or in an inbox tab.

## Turn it on

The inbox is on by default. If you used ktrlr before it was, your saved choice stays: open **Settings > Features** and turn on **Inbox**. This adds the **Inbox** section to the Code sidebar, and the **Workflows** section to the list of sections you can show. The `ktrl inbox` and `ktrl workflow` commands work without it.

To show or hide the sections, click **Sidebar sections** (the layers button) in the Code sidebar.

## How inboxes fit together

- An **inbox** lives on one machine and has a title, an id such as `box/in-3k9x0abq` and an optional folder.
- A **session** can have [an inbox of its own](#a-sessions-own-inbox), for its results and questions.
- A **workflow** delivers cards into inboxes. See [Workflows](workflows.md).
- A **card** is unread until you read it, and it has one read mark for every inbox it is in. It keeps a history of updates, merges, closes and reopens.
- A card of a merged or closed pull request or issue **archives** itself. A reopened one comes back. You can also archive by hand. The daemon deletes an archived item after 90 days.
- Every machine keeps its own inboxes, items and workflows.

## Make inboxes and folders

To make an inbox:

1. In the **Inbox** section header, click **+** (**New inbox**).
2. Type a name. When ktrlr knows other machines, pick the machine in the same dialog.
3. Press <kbd>Enter</kbd>.

The folder button beside **+** makes a folder the same way. Folders nest.

The section draws its folders as Drive draws files, and keeps the tree shallow. A folder that holds only one folder or one inbox shares that row: **Personal / scaffold** is the folder scaffold inside Personal. The row's menu, rename and fold act on the last name, here scaffold, and a drag moves the first one with what is in it. A drop in the middle of the row goes into the last folder. When a second inbox or folder goes into Personal, it gets its own row again. Each machine gets a heading only when more than one machine has inboxes, and a folded folder shows the unread count of everything in it.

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
- **Agents and scripts**: `ktrl inbox item post` posts one card.

## Post a card

```sh
ktrl inbox item post <inbox> "Two nightly builds failed" --level error --body "Both stop at the same test." --key nightly
```

The title is one line that says the outcome. `--body` takes Markdown, and `--url` an http or https link.

- `--level` says what happened: `info` (the default), `success` or `error`.
- `--urgent` says the card is worth interrupting you for.
- `--key` names the card. A post with a key that the inbox holds replaces the whole card and moves it to the top. Without a key, every post adds a card.

`--kind` picks what the card shows:

| Kind | What to pass |
| --- | --- |
| `note` | Nothing more. This is the default. |
| `release` | `--data '{"version": "v2.14.0", "highlights": ["Faster search"]}'`, with at most three highlights. The full notes go in `--body`. |
| `pr` | `--url` with the pull request. ktrlr reads its state, checks and size from GitHub. |
| `chart` | `--data` with the fields of a [`ktrlr-chart`](drive-markdown.md) block, as JSON. |
| An image | `--image <file>` in place of `--kind`: a PNG, JPEG, GIF or WebP file of at most 2 MiB. `--data '{"alt": "..."}'` describes it. |

Post what you want to read hours later: something shipped, broke or needs a decision. Leave out progress and plans.

## A session's own inbox

A session has an inbox of its own for its results and questions. The iPhone app does not show it yet.

To see it beside a session or chat, open the menu of a pane there and pick **Split right with** > **Inbox** > **This session's inbox** (**This chat's inbox** in a chat). It is empty until the first card. The sidebar does not list it.

To post a card there, leave out the inbox. Inside a session, run:

```sh
ktrl inbox item post "Nightly build fixed" --level success --key nightly
```

To post for another session, add `--session <session>`, where `<session>` is its id or name. To put the card in a named inbox too, give both:

```sh
ktrl inbox item post <inbox> "Release is blocked" --session <session> --key release
```

To read the inbox, find its id, then list its cards:

```sh
ktrl inbox list --session <session>
ktrl inbox item list <inbox>
```

- The inbox appears with its first card. A plain `ktrl inbox list` leaves it out.
- It never notifies, also for `--urgent` cards.
- You cannot rename, move, delete or tag it. Workflows and plugins cannot use it.
- A stopped session keeps it. It goes when the session is recycled or deleted. Cards that are also in another inbox stay there.
- A `--key` finds the card in the named inbox first, then in the session's inbox. When the session posts the same key to a second inbox, the card in the first one stays as it is. New words in a post that names no inbox do not change a card in another inbox either: the session's inbox gets a new card.
- Sessions that post the same key to the same inbox share its card. Each session's inbox then shows the last post.

### Cards in an inbox on another machine

When the named inbox is on another machine than the session, each machine keeps a copy with the same key. Each copy has its own read mark and archive.

- A later post with the key and the inbox updates both copies.
- A later post without the inbox updates only the session's copy.
- The machine that takes the post must be linked to both.

## Questions as cards

Each [question an agent asks](conversation-view.md#questions-from-any-agent) from a session is also a card in that session's inbox. `ktrl inbox item list` and `ktrl inbox item show` give the card with its `ask`: the question, its status and the answer.

In the app the card holds the question itself, and you answer it there. Click the question first to use its keys, and press <kbd>Esc</kbd> to go back to the list. When it is settled, the card says what was answered, by whom and when.

To read, open or archive the card answers nothing: the agent still waits. Once the question is settled (answered, replied to, cancelled, withdrawn or expired), the card shows how it ended for a moment and then moves to **Archived** by itself, on every device. It waits while the pointer is over the list, so nothing moves under it. In **Archived** it still says what was answered, by whom and when. It goes after 90 days, with the question.

## Choose what notifies you

Click **...** in the inbox's bar and pick one under **Notify me about**:

- **Every card**: each new card notifies.
- **Urgent only**: only urgent cards do. This is the default.
- **Muted**: none do. Cards still arrive and count as unread.

An update notifies only when the card turns urgent, turns into an error, or when what was urgent worked out. More than three cards from one poll become one notification. Click a notification to open its card. [Notifications](notifications.md) has the settings for sounds, toasts and quiet hours.

From a terminal, use `ktrl inbox update <inbox> --notify every` (or `urgent`, `muted`).

## Read an inbox

Click an inbox in the section to open it as a tab in its own space, beside your sessions. <kbd>Cmd</kbd>+<kbd>Shift</kbd>+<kbd>I</kbd> (<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>I</kbd> on Linux) goes to the inbox from any page.

The cards show in one column, newest first, under **Today**, **Yesterday**, **This week** and **Older**. A dot marks an unread one. The **Archived** group below them is closed until you open it.

You read a card where it is: the list shows its whole text, its chart or its picture. A very long note stops after its first lines and ends in **Show all**, which opens the rest in place. A pull request or an issue shows its state, repository, checks and size instead of its description.

Click a card, or select it with <kbd>J</kbd> and <kbd>K</kbd> and press <kbd>Enter</kbd>. It opens in the side panel, with its **Updates**. A GitHub pull request also lists its branch, labels, reviewers and checks there. Drag the panel's edge to resize it. In a narrow pane the card takes the whole pane. Click the back arrow or press <kbd>Esc</kbd> to return to the list.

Every open card shows **Archive** in its first line, and the panel's top line has it too. A card under the pointer also shows **Open in browser** and **Copy link**. After an archive the next card is selected.

When a machine cannot be reached, a line at the bottom says so and the cards you had stay, faded.

The iPhone app shows the same cards. See [Read your feeds on the iPhone](remote-access.md#read-your-feeds-on-the-iphone).

### Keep an inbox beside a session

Put an inbox next to a session or a chat to read it while an agent works. Show the session, then do one of these:

- Right-click an inbox in the section, or click its **⋮**, and pick **Open beside this session** (**Open beside this chat** in a chat).
- Right-click a pane, open **Split right with** and pick **Inbox**. With more than one inbox, a menu asks which one.
- Drag an inbox from the section onto an edge of a pane. The edge lights up where it will land.

Drag the divider to change the width. In a narrow pane, a card you open takes the place of the list. Press <kbd>J</kbd> and <kbd>K</kbd> to go to the next or previous card, and <kbd>Esc</kbd> or the back arrow to return to the list where you left it. In a wide pane the card opens beside the list. It stays open when you change the width.

For a long read, click **Open in a tab of its own** on the opened card.

The pane comes back with its inbox and the opened card after a restart.

From an agent or a script, use `ktrlr do pane.split '{"direction":"right","view":"inbox","props":{"inbox":"<inbox>"}}'`.

### Show cards in full or short

Click **...** in the inbox's bar and pick one under **Cards in the list**:

- **Full**: the whole card in the list. This is the default.
- **Short**: the title and two lines. The side panel shows the selected card, and <kbd>J</kbd> and <kbd>K</kbd> move it along.

A session's own inbox has this choice too, and no other. A change keeps the side panel as it was, open or closed. The choice belongs to the inbox, so your other devices show it the same way. From a terminal, use `ktrl inbox update <inbox> --cards short` (or `full`).

### What counts as read

Each card has its own mark. A card is read when its last line has gone off the top of the list, or when you select, open or archive it. A card that changes later is unread again.

Cards at the end of a feed cannot scroll away. Click **Mark as read** on their day, or press <kbd>Shift</kbd>+<kbd>A</kbd> for the whole inbox. To keep a card for later, press <kbd>U</kbd> or pick **Mark as unread** in its **⋮** menu.

To clear out what you have read, pick **Archive all read** in the inbox's **...** menu. Unread cards stay, and so does a question that still waits for its answer. A toast says how many cards went, with **Undo**.

### Keys

These keys work in an inbox tab when the search box does not have the keyboard:

| Key | What it does |
| --- | --- |
| <kbd>J</kbd> / <kbd>K</kbd>, <kbd>Down</kbd> / <kbd>Up</kbd> | Move to the next or previous card. |
| <kbd>Enter</kbd> | Open the card. |
| <kbd>O</kbd> | Open the card's link in the browser. |
| <kbd>U</kbd> | Mark the card read, or unread again. |
| <kbd>E</kbd> | Archive the card, or bring an archived one back. The next card is selected. |
| <kbd>S</kbd> | Start a session from the item. |
| <kbd>Shift</kbd>+<kbd>S</kbd> | Send the item to a running session or chat. |
| <kbd>R</kbd> | Poll the inbox's sources now. |
| <kbd>P</kbd> | Open or close the card in the side panel. |
| <kbd>Shift</kbd>+<kbd>A</kbd> | Mark every card of the inbox read. |
| <kbd>/</kbd> | Put the keyboard in the search box. |
| <kbd>Esc</kbd> | Close the opened card, then clear the search, then the selection. |

### Search and sort

Click the search button in the inbox's bar, or press <kbd>/</kbd>, to open the search box. It filters the loaded cards, open and archived, and stays in the bar while it holds a search. <kbd>Esc</kbd> clears and closes it. **All** and **Unread** beside the inbox's name are a short way to `is:unread`, and **Unread** says how many cards are unread. In a narrow list they move into the **...** menu.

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

Pick **Newest**, **Oldest** or **Unread first** under **Sort** in the **...** menu, which also has **Refresh**. The tab keeps its search, sort and side panel across restarts.

## Start a session from an item

Press <kbd>S</kbd>, or pick **Start session...** in the item's **⋮** menu. New Session opens on the item's machine. It fills in the repository, a pull request's head branch, a name from the title, and a first prompt. The prompt has the title, the link and a summary of the body. The session keeps the item, and the opened card lists its sessions.

To hand the item to a running agent, press <kbd>Shift</kbd>+<kbd>S</kbd> or pick **Send to session...**. Then pick a session or chat. ktrlr types the item's title, link and summary into its agent.

## Run an action on an item

The item's **⋮** menu also lists the actions in `actions.yml` that apply to its kind. See [Actions](actions.md).

## From an agent or the CLI

| Command | What it does |
| --- | --- |
| `ktrl inbox list` | Folders and inboxes of every machine, with `unread` and `open` counts. `--session <session>` shows only that session's inbox. |
| `ktrl inbox create <title>` | Make an inbox. `--folder` and `--machine` place it. |
| `ktrl inbox update <inbox>` | Rename it (`--title`), move it (`--folder`), reorder it (`--before`) choose what notifies (`--notify`) or how much of a card its list shows (`--cards`). |
| `ktrl inbox delete <inbox>` | Delete it. `--force` while a workflow still delivers to it. |
| `ktrl inbox folder create` / `update` / `delete` | Manage folders. `--parent` nests one. |
| `ktrl inbox seen <inbox>` | Mark every card of the inbox read. |
| `ktrl inbox item list <inbox>` | Open items, newest first. `--archived` for the archived ones. |
| `ktrl inbox item show <item>` | One item with its inboxes and its events. |
| `ktrl inbox item archive <item>` | Archive an item. `--archived false` brings it back. |
| `ktrl inbox archive_read <inbox>` | Archive every read card of the inbox. Unread cards and questions that still wait stay. |
| `ktrl inbox item mark <item>` | Mark a card read. `--read false` marks it unread. |
| `ktrl inbox item post [<inbox>] <title>` | Post a card to the session's inbox, and to `<inbox>` when given. `--key` updates one. |
| `ktrl inbox item image <item>` | The picture of an image card. |
| `ktrl inbox item pr <item>` | A pull request item's reviewers and checks. |

Every command takes `--machine`. An id with a machine part, such as `box/in-3k9x0abq`, picks that machine. The full input of each op is in the [protocol reference](../docs/ktrl-protocol.md#op-index).

## Settings and files

| Setting or file | What it does |
| --- | --- |
| **Settings > Features > Inbox** (`features.json` `inbox`) | Shows the Inbox and Workflows sections and their views. On by default. |
| **Settings > Look > Markdown text size > Inbox items** (`settings.json` `markdown.inbox`) | The text size of card bodies. Default 13. |
| `inbox.db` in the data folder | Where a machine keeps its inboxes, folders, items and read marks (`ktrl daemon paths` shows the folder). |

## Related

- [Workflows](workflows.md)
- [Actions](actions.md)
- [Notifications](notifications.md)
- [Sessions](sessions.md)
