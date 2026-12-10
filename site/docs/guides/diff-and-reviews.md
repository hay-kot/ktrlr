---
title: Diff and reviews
description: Read everything a session changed in one Diff pane, comment on lines and files, read an agent's review, and send your comments to the agent.
---

# Diff and reviews

The Diff pane shows every file a coding session changed, in one stream, with the agent's review comments under the lines they are about. You read the change there, leave your own comments, and send them all to the session's agent as one message.

![The Diff pane for login-limit on acme/api: Branch against the default branch, the file list with limits.rs, metrics.rs and server.rs, and in limits.rs a card from claude marked issue on line 17 with Reply with context for the agent under it. The Send pill in the toolbar counts 3.](../assets/shots/shot-diff-and-reviews-agent-review.webp)

## Open the diff

The Diff pane opens as a tab in the session's space. Any of these opens it, or shows the tab that has it already:

- In the session's status bar, click the line counts, such as **+22 -7**.
- Click **+** in the tab row and pick **Diff**.
- In the command palette (<kbd>Cmd</kbd>+<kbd>Shift</kbd>+<kbd>P</kbd>, <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>P</kbd> on Linux), pick **Open diff**.
- In the Conversation View, click **Open in diff view** under an edit.

The pane reads the checkout on the session's machine, so a session on another machine works the same way. It reads again when the checkout changes. The pane only shows: it does not stage or commit. To commit, use the branch picker (see [Git and the status bar](git.md)).

## Read the change

The file list on the left has an **Overview** row, then each file with its status letter and line counts. Click a file to scroll to it. The button beside **Hide viewed** at the bottom switches between folders and a flat list, and **b** hides the list. Drag its edge to resize it.

The stream on the right shows every file in the list's order. A file's header stays at the top while you read it; click it to fold the file. **Show N unchanged lines** between hunks opens the lines in between.

Keys, while the pane has the keyboard:

| Key | What it does |
| --- | --- |
| <kbd>j</kbd> / <kbd>k</kbd> | Next or previous file |
| <kbd>n</kbd> / <kbd>Shift</kbd>+<kbd>n</kbd> | Next or previous hunk |
| <kbd>[</kbd> / <kbd>]</kbd> | Older or newer commit, when you compare one commit |
| <kbd>f</kbd> | Show one file at a time |
| <kbd>o</kbd> | Fold the file |
| <kbd>b</kbd> | Hide or show the file list |
| <kbd>s</kbd> | One column or side by side |
| <kbd>/</kbd> | Search (also <kbd>Cmd</kbd>+<kbd>F</kbd> on macOS) |
| <kbd>v</kbd> / <kbd>Shift</kbd>+<kbd>v</kbd> | Mark the file viewed / hide viewed files |
| <kbd>r</kbd> | Open the Overview |

You can rebind them under `view:diff` in `keys.json`.

## Choose what to compare

The two pickers in the toolbar set what the pane compares. The tab keeps your choice.

| First picker | What it shows | Second picker |
| --- | --- | --- |
| **Branch** (default) | Everything the branch changed, committed or not | **Default branch**, or another branch to compare with |
| **Uncommitted** | The work tree against the last commit | |
| **Staged** | What is staged, against the last commit | |
| **Unstaged** | The work tree against what is staged | |
| **Last commit** | The last commit on its own | |
| **A commit** | One commit of the branch on its own | The commit |

On the default branch there is nothing to compare a branch with, so the pane shows uncommitted work and a chip says so.

## Show it side by side

Press <kbd>s</kbd>, or click the columns button in the toolbar, to show the old and new sides in two columns. Press it again for one column.

## Search the diff

Press <kbd>/</kbd> (or <kbd>Cmd</kbd>+<kbd>F</kbd> on macOS) and type. The search finds text in every file's rows and says how many matches it found. <kbd>Enter</kbd> and <kbd>Shift</kbd>+<kbd>Enter</kbd> go to the next and previous match, and <kbd>Esc</kbd> clears it. The search ignores case unless you type a capital. Folded and hidden files are not searched.

## Mark files as viewed

Tick **Viewed** on a file's header, or press <kbd>v</kbd> for the file at the top. The file folds, the next file you have not viewed comes up, and the file list shows a check. The bottom of the file list counts the viewed files, such as **1 of 3 viewed**. Turn on **Hide viewed** (<kbd>Shift</kbd>+<kbd>v</kbd>) to take them out of the list and the stream.

The marks belong to the session, so other windows see them. A mark stops counting when the file changes again.

## Open a file in your editor

- Click the pencil on a file's header, or pick **Open in editor** in its **⋮** menu.
- <kbd>Cmd</kbd>-click a line number (<kbd>Ctrl</kbd>-click on Linux and Windows) to open the file at that line. A removed line opens at the nearest new line below it.

By default a pane beside the diff runs `$VISUAL` or `$EDITOR` on the session's machine. Set `editor` in `settings.json` to `"zed"` or `"code"` to open the file there instead, over ssh for a session on another machine. A deleted file has nothing to open.

## Comment on lines

1. In the Branch comparison, drag over the line numbers of the rows you mean, on one side. Click one line number for a single row, or press <kbd>c</kbd> for the row at the top of the view.

    A box opens under the last row.

2. Write what the agent should do.
3. To keep the comment, press <kbd>Cmd</kbd>+<kbd>Enter</kbd> (<kbd>Ctrl</kbd>+<kbd>Enter</kbd> on Linux). <kbd>Esc</kbd> cancels it.

Your comments are the session's draft until you send them. Each one has **Edit** and **Delete**.

## Comment on a file

To comment on a whole file, including a binary, deleted or renamed one, click the comment button on its header, pick **Comment on file** in its **⋮** menu (also on a right-click on the header), or press <kbd>Shift</kbd>+<kbd>c</kbd> for the file at the top. The thread shows above the file's first hunk.

For the change as a whole, write a note when you send (see below).

## Read an agent's review

An agent can review a session's branch and leave comments on its lines. When it does, the session's row in the sidebar gets a dot, and opening the Diff pane clears it.

Each open comment is a card under its rows in the **Branch** comparison, with the agent, how much it matters (**issue**, **suggestion** or **note**) and the lines, such as **L17**. A card whose rows changed since the agent wrote it says it is outdated. The **X** on a card dismisses it.

The **Overview** row at the top of the file list (or <kbd>r</kbd>) opens the Overview in place of the diff. It reads like a pull request: the branch, each commit's message, each open review's summary with **Dismiss all**, then every comment with its file and lines, and yours after them. The column beside it has the counts, the reviewers and **Walk**. Click a comment to open it in the diff. <kbd>Esc</kbd> closes the Overview.

To step through the comments, press <kbd>w</kbd> or click **Walk**. A bar at the bottom shows where you are: <kbd>n</kbd> and <kbd>p</kbd> move, <kbd>d</kbd> dismisses, <kbd>r</kbd> replies and <kbd>Esc</kbd> stops.

## Reply to a comment

Click **Reply with context for the agent** under an agent's card, write your answer and save it. Your reply goes out with your next send. When the agent answers with `ktrl review reply`, its answer joins the thread and the comment opens again, so you see it as new.

## Send your comments to the agent

The **Send** pill in the toolbar counts your comments and the agent's open ones. Click it, or press <kbd>Cmd</kbd>+<kbd>Enter</kbd> (<kbd>Ctrl</kbd>+<kbd>Enter</kbd> on Linux), to type them all into the session's agent as one "Code Review Feedback" message. The window then shows the agent's terminal.

The arrow beside the pill has more ways to send:

- **Send with a note...** adds a note on the change as a whole, sent first.
- **Send to** another agent terminal of the session, or to a chat on the same machine.

Send fades and says why when there is nothing to send, or when the agent waits on a prompt (an Enter would answer it). If a send fails, a toast offers **Copy comments** so you keep the text.

## From an agent or the CLI

Agents review a branch with `ktrl review put`. Each comment names a file of the branch diff, the lines as the branch's file numbers them, a severity and the text. Give the review as JSON on stdin, with the session in it when you review another session:

```sh
ktrl review put --input - <<'EOF'
{"session": "login-limit", "summary": "Verdict: REQUEST CHANGES.", "comments": [{"path": "src/limits.rs", "start_line": 17, "severity": "issue", "text": "bursted never resets, so a client keeps the lower ceiling."}]}
EOF
```

Every put adds a review; a later one never replaces an earlier one. A session on the default branch has no branch diff, and its review is refused.

| Command | What it does |
| --- | --- |
| `ktrl review state <session>` | The open agent reviews, your draft and the viewed files. |
| `ktrl review comment <session> --path <file> --start-line <n> --text "..."` | Add a comment to your draft. `--kind file` comments on a whole file. |
| `ktrl review uncomment <session> --comment <id>` | Delete a draft comment. |
| `ktrl review reply <session> --comment <id> --text "..."` | An agent answers a comment in its thread. |
| `ktrl review send <session>` | Type the draft and the open comments into the agent. `--note` adds a note, `--to` sends to a chat. |
| `ktrl review dismiss <session>` / `clear` | Dismiss one comment or review, or every open agent review. |
| `ktrl review list --repo acme/api --status sent` | The history: reviews stay after a session is deleted. |
| `ktrl diff changes <session> --base uncommitted` | The changed files, as the pane reads them. |

The full input of each op is in the [protocol reference](../docs/ktrl-protocol.md#sessions).

## Settings and files

| Setting or file | What it does |
| --- | --- |
| **Settings > Features > Coding sessions** (`features.json` `sessions`) | Shows the Diff pane with the Code page. On by default. |
| `settings.json` `editor` | `terminal` (default), `zed` or `code`: where **Open in editor** opens a file. |
| `settings.json` `editor_line` | How the terminal editor takes a line: `auto` (default), `plus` or `colon`. |
| `keys.json` `view:diff` | The Diff pane's keys. |

## Related

- [Git and the status bar](git.md)
- [Sessions](sessions.md)
- [Agents](agents.md)
- [Conversation View](conversation-view.md)
- [The ktrl daemon protocol](../docs/ktrl-protocol.md#sessions)
