---
title: Diff and reviews
description: Read everything a session changed in one Diff pane, comment on lines and files, and send your comments to the agent.
---

# Diff and reviews

The Diff pane shows every file a session changed, with the agent's review comments under their lines. You send your comments to the session's agent as one message.

![The Diff pane for login-limit on acme/api: Branch against the default branch, the file list with limits.rs, metrics.rs and server.rs, and in limits.rs a card from claude marked issue on line 17 with Reply with context for the agent under it. The Send pill in the toolbar counts 3.](../assets/shots/shot-diff-and-reviews-agent-review.webp)

## Open the diff

Use any of these:

- In the session's status bar, click the line counts, such as **+22 -7**.
- Click **+** in the tab row and pick **Diff**.
- In the command palette (<kbd>Cmd</kbd>+<kbd>Shift</kbd>+<kbd>P</kbd>, <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>P</kbd> on Linux), pick **Open diff**.
- In the Conversation View, click **Open in diff view** under an edit.

The pane does not stage or commit. To commit, use the branch picker (see [Git and the status bar](git.md)).

## Read the change

Click a file in the list to scroll to it. Click a file's header to fold it. A short gap between hunks has **Show N unchanged lines**. A longer one has **Expand down** and **Expand up**, which open 20 lines next to the hunk above or below, and **Show all N**. After the last hunk, **Show 20 more lines** opens the next 20. Drag the list's edge to resize it.

Long lines wrap by default. The wrap button in the toolbar (or the key below) keeps each line on one row instead, and a sideways scroll over the stream, or the wheel with <kbd>Shift</kbd>, moves all the code together while the line numbers stay. The choice holds for every diff pane.

Drag over the code to select text, within one line or across lines, and press <kbd>Cmd</kbd>-<kbd>C</kbd> (<kbd>Ctrl</kbd>-<kbd>C</kbd> on Linux and Windows) to copy it. The copy holds only the code, with no line numbers or `+` and `-` marks. In the split layout a selection stays on one side. <kbd>Esc</kbd> drops it.

Keys, while the pane has the keyboard:

| Key | What it does |
| --- | --- |
| <kbd>j</kbd> / <kbd>k</kbd> | Next or previous file |
| <kbd>n</kbd> / <kbd>Shift</kbd>+<kbd>n</kbd> | Next or previous hunk |
| <kbd>[</kbd> / <kbd>]</kbd> | Older or newer commit (see [Step through the commits](#step-through-the-commits)) |
| <kbd>f</kbd> | Show one file at a time |
| <kbd>o</kbd> | Fold the file |
| <kbd>b</kbd> | Hide or show the file list |
| <kbd>s</kbd> | One column or side by side |
| <kbd>Alt</kbd>+<kbd>Z</kbd> (<kbd>Option</kbd>+<kbd>Z</kbd> on a Mac) | Wrap long lines, or keep each on one line |
| <kbd>/</kbd> | Search (also <kbd>Cmd</kbd>+<kbd>F</kbd> on macOS) |
| <kbd>v</kbd> / <kbd>Shift</kbd>+<kbd>v</kbd> | Mark the file viewed / hide viewed files |
| <kbd>r</kbd> | Open the Overview |

Rebind them under `view:diff` in `keys.json`.

## Choose what to compare

Two pickers in the toolbar set what the pane compares. The tab keeps your choice.

| First picker | What it shows | Second picker |
| --- | --- | --- |
| **Branch** (default) | Everything the branch changed, committed or not | **Default branch**, or another branch |
| **Uncommitted** | The work tree against the last commit | |
| **Staged** | What is staged, against the last commit | |
| **Unstaged** | The work tree against what is staged | |
| **Last commit** | The last commit on its own | |
| **A commit** | One commit of the branch | The commit |

On the default branch, the pane shows uncommitted work, and a chip says so.

## Step through the commits

To review a branch one commit at a time, click the commits button in the toolbar or press <kbd>]</kbd>. The pane shows the branch's first commit on its own, against the commit before it.

A bar under the toolbar says where you are, such as **Commit 3 of 12**, with the commit's subject, id and author. The arrows there, or <kbd>[</kbd> and <kbd>]</kbd>, go to the older and the newer commit. **Whole branch** goes back to the full diff.

- The file list shows the files of that commit.
- A comment you write on a commit belongs to that commit. The Overview lists it while you look at another one. An agent's review comments show on the whole branch.
- A merge is one step, marked **Merge**. It shows what the merge brought into the branch.
- If you compare with another branch than the default one, the steps cover the commits since that branch.

In the Overview, click a commit's id to open its diff.

## Search the diff

Press <kbd>/</kbd> and type. <kbd>Enter</kbd> and <kbd>Shift</kbd>+<kbd>Enter</kbd> go to the next and previous match. <kbd>Esc</kbd> clears it. The search ignores case unless you type a capital. It skips folded and hidden files.

## Mark files as viewed

Tick **Viewed** on a file's header, or press <kbd>v</kbd>. The file folds and the next unviewed file comes up. The list counts the viewed files, such as **1 of 3 viewed**. **Hide viewed** (<kbd>Shift</kbd>+<kbd>v</kbd>) removes them from view. The marks belong to the session. A mark stops counting when the file changes again.

## Open a file in your editor

- Click the pencil on a file's header, or pick **Open in editor** in its **⋮** menu.
- <kbd>Cmd</kbd>-click a line number (<kbd>Ctrl</kbd>-click on Linux and Windows) to open the file at that line.

By default, a pane beside the diff runs `$VISUAL` or `$EDITOR` on the session's machine. Set `editor` in `settings.json` to `"zed"` or `"code"` to use that editor, over ssh for a remote session.

## Copy a file's name or path

Open the **⋮** menu on a file's header, or right-click the header or the file in the changed-files list:

- **Copy file name**: the name alone, like `mod.rs`.
- **Copy relative path**: the path from the root of the repository, like `src/diff_view/mod.rs`.
- **Copy path**: the absolute path, with `<machine>:` in front for another machine. It is faded when that machine runs a ktrlr too old to say where the repository is: update ktrlr there.

A renamed file copies its new name. A deleted file copies the path it had.

## Comment on lines

1. In the Branch comparison, drag over the line numbers of the rows you mean, on one side. Click one line number for a single row.
2. Write what the agent should do.
3. Press <kbd>Cmd</kbd>+<kbd>Enter</kbd> (<kbd>Ctrl</kbd>+<kbd>Enter</kbd> on Linux) to keep the comment. <kbd>Esc</kbd> cancels it.

Your comments are the session's draft until you send them. Each has **Edit** and **Delete**. Press <kbd>c</kbd> to comment on the row at the top of the view.

## Comment on a file

To comment on a whole file, also a binary, deleted or renamed one, do one of these:

- Click the comment button on its header.
- Pick **Comment on file** in its **⋮** menu.
- Press <kbd>Shift</kbd>+<kbd>c</kbd> for the file at the top.

The box opens under the file's header, and the diff scrolls to it. Save or cancel takes you back to the line you were reading.

## Read an agent's review

When an agent reviews a session's branch, the session's row in the sidebar gets a dot. Opening the Diff pane clears it.

In the **Branch** comparison, each open comment is a card under its rows. It shows the agent, its weight (**issue**, **suggestion** or **note**) and the lines, such as **L17**. A card whose rows changed since the agent wrote it says it is outdated. The **X** dismisses it.

The **Overview** row (or <kbd>r</kbd>) opens a pull-request-style page. A diff with a review, a description or comments opens on it, until you move to a file. The page shows:

- **Description**: what the branch changes and why, with before and after diagrams, as the newest review on the current branch wrote it. A line under it says when it is out of date: "Written for 7a42892, 3 commits behind", or that its commit is not in the branch's history (written on another branch, or before a rebase). **Clear** hides it until a review writes a new one; `ktrl review clear_description <session>` does the same.
- **Commits**: one row per commit, oldest first. Click a row to read its message, its id to see its diff, or the heading to fold the section.
- Each review: the agent, when it reviewed, its verdict and summary, and an **X** that dismisses the whole review. Each comment is a thread, as on GitHub: the file, the lines ("Comment on lines +5 to +7"), the code it is about, the comment and its replies. **Reply** answers it and **Resolve** dismisses it, so it is not sent. A resolved thread folds to one line.

Click a thread's file or lines to open it in the diff. The facts column beside the page has the counts, the reviewers and **Walk**; in a narrow pane it sits above the description. <kbd>Esc</kbd> closes the Overview.

When the same agent reviews the branch again, its new review replaces the open comments of its earlier one, so **Send** carries only the latest round. The replaced comments stay readable under **Earlier rounds** at the foot of the Overview, folded until you click it. A comment you already drafted a reply to stays open, and other agents' reviews are not touched.

To step through the comments, press <kbd>w</kbd> or click **Walk**. <kbd>n</kbd> and <kbd>p</kbd> move, <kbd>d</kbd> dismisses, <kbd>r</kbd> replies and <kbd>Esc</kbd> stops.

## Reply to a comment

Click **Reply with context for the agent** under a card, write your answer and save it. Your reply goes out with your next send. When the agent answers with `ktrl review reply`, the comment opens again.

## Send your comments to the agent

The **Send** pill in the toolbar counts your comments and the agent's open ones. Click it, or press <kbd>Cmd</kbd>+<kbd>Enter</kbd> (<kbd>Ctrl</kbd>+<kbd>Enter</kbd> on Linux). ktrlr types them into the session's agent as one "Code Review Feedback" message.

The arrow beside the pill has more ways to send:

- **Send with a note...** adds a note on the change as a whole, sent first.
- **Send to** another agent terminal of the session, or a chat on the same machine.
- **Post to GitHub PR #n...** posts your comments to the branch's pull request as one review. It shows only when the branch has an open GitHub pull request.

Send fades when there is nothing to send, or when the agent waits on a prompt. If a send fails, a toast offers **Copy comments**.

### Post to GitHub

The **Post to GitHub** dialog lists your comments ticked, and the agent's open comments unticked under their own heading. Tick the ones to post, pick the verdict (Comment, Approve, Request changes, or Pending to finish the review on GitHub), add a summary if you like, and press **Post** or <kbd>Cmd</kbd>+<kbd>Enter</kbd> (<kbd>Ctrl</kbd>+<kbd>Enter</kbd> on Linux). Tab and Shift-Tab move through the comments, the verdict and the summary, Space ticks the comment that has focus, and Left and Right change the verdict. A comment already on the pull request shows "on #n" and has no box, and Tab skips it. The dialog warns when a comment is on lines the pull request's diff does not have (it goes into the review summary) or when commits are not pushed. A failed post keeps the dialog open and says why.

## From an agent or the CLI

Agents review a branch with `ktrl review put`. Each comment names a file of the branch diff, the lines, a severity and the text. Give the review as JSON on stdin, with the session in it when you review another session:

```sh
ktrl review put --input - <<'EOF'
{"session": "login-limit", "summary": "Verdict: REQUEST CHANGES.", "comments": [{"path": "src/limits.rs", "start_line": 17, "severity": "issue", "text": "bursted never resets, so a client keeps the lower ceiling."}]}
EOF
```

Add `"description"` to give the branch a description for the Overview: a few lines on what changed and why, `mermaid` diagrams of the behavior before and after, then risks. The newest description written on the session's current branch wins.

A comment is on lines, or on a whole file with `"kind": "file"`. A remark on the change as a whole goes in `"summary"`. A put refuses `"kind": "review"`, which is for your own draft comments.

Every put adds a review. A session on the default branch has no branch diff, and its review is refused.

| Command | What it does |
| --- | --- |
| `ktrl review state <session>` | Show open agent reviews, your draft and viewed files. |
| `ktrl review comment <session> --path <file> --start-line <n> --text "..."` | Add a draft comment. `--kind file` comments on a whole file, `--kind review` on the changes as a whole. |
| `ktrl review uncomment <session> --comment <id>` | Delete a draft comment. |
| `ktrl review reply <session> --comment <id> --text "..."` | Answer a comment in its thread. |
| `ktrl review send <session>` | Type the draft and open comments into the agent. `--note` adds a note, `--to` sends to a chat. |
| `ktrl review publish <session>` | Post your draft to the branch's GitHub pull request as one review. `--comment <id>` picks comments, `--event comment\|approve\|request-changes\|pending` sets the verdict, `--body` adds a summary, `--dry-run` prints the requests and posts nothing. |
| `ktrl review dismiss <session>` / `clear` | Dismiss one comment or review, or every open agent review. |
| `ktrl review list --repo acme/api --status sent` | List the history. Reviews stay after a session is deleted. |
| `ktrl diff changes <session> --base uncommitted` | List the changed files. |

See the [protocol reference](../docs/ktrl-protocol.md#sessions).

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
- [Conversation View](conversation-view.md)
