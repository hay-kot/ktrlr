---
title: Drive
description: Read the plans, research and notes agents write, on every machine, in one tree with search, tags and comments.
---

# Drive

Drive holds the documents you and agents write: plans, research, reports, screenshots and notes, from every machine in one tree.

![The Drive page for acme/api: the project picker, Search documents, Memories, Recent and the Files tree on the left, and the plan rate-limit-bursts.md open on the right with its properties table and a bar chart.](../assets/shots/shot-drive-page.webp)

## Turn it on

Open **Settings > Features** and turn on **Drive**. It is off by default. The `ktrl drive` commands work without it.

## Projects

Every machine has these projects:

- One per repo (`<owner>/<repo>`, such as `acme/api`).
- One per agent workspace.
- **Shared**, for documents that belong to no repo.
- **Personal**, for your notes.

The picker at the top left groups them. A project id names its machine, such as `local/drive/acme/api` or `box/drive/acme/api`. Every command on this page takes that id.

A project is a folder under the Drive root (`drive` in the daemon's data folder, or `drive.root` in `daemon.json`). Print it with:

```sh
ktrl drive path --project local/drive/acme/api
```

## Find a document

- **Search documents**: finds documents of the project by their text. <kbd>Up</kbd>, <kbd>Down</kbd> and <kbd>Enter</kbd> open a hit. <kbd>Esc</kbd> clears the field.
- **Memories**: the project's memories (see [Memories](memories.md)).
- **Recent**: the 8 newest documents.
- **Files**: every folder and document. Click a folder to fold it.

Without `--project`, a terminal search covers every machine:

```sh
ktrl drive search "token bucket" --project local/drive/acme/api
```

To open Drive in a pane, click **+** in a session's tab row and pick **Drive**.

## Fold the tree

The **Files** heading's menu (right-click it, or click **...**) has **Collapse all**, **Expand all** and **Collapse to open document**. With the tree focused, <kbd>Cmd</kbd>+<kbd>Left</kbd> collapses all and <kbd>Cmd</kbd>+<kbd>Right</kbd> expands all (<kbd>Ctrl</kbd> on Linux and Windows).

To find the open document in the tree, pick **Show in tree** in the reader's **More actions** menu, or press <kbd>Cmd</kbd>+<kbd>Alt</kbd>+<kbd>L</kbd> (<kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>L</kbd> on Linux and Windows). The folders above it open, and the tree takes the keyboard on its row.

## Organize files

Right-click a row of the tree or of **Recent**, or click **...**. The reader's **More actions** menu has the same items. The items:

- **New folder here...**, **Rename** (<kbd>F2</kbd>), **Move to...**, **Edit tags...**
- **Open in editor**, for a document: your editor, on any machine (see [Open files from links and terminals](#file-links)).
- **Reveal in Finder** (**Show in folder** on Linux and Windows), for a project on this computer. For a project on another machine, **Open in terminal** takes its place: a terminal on that machine, in the item's folder (a document's own folder).
- **Copy path**: the absolute path, with `<machine>:` in front for another machine.
- **Copy relative path**: the path inside the project, like `plans/a.md`.
- **Open in terminal**, for a folder or the **Files** heading: a new space whose terminal starts in that folder, on the project's machine.
- **Copy as Markdown** and **Save as Markdown...**, for a Markdown document.
- **Copy share link**, for a Markdown or HTML document (see [Ktrlr Cloud](cloud.md)).
- **Send to agent...**
- **Delete** or **Delete folder**.

**Delete** is permanent: Drive has no trash. **Delete folder** works only on an empty folder. With the tree focused, <kbd>Cmd</kbd>+<kbd>Delete</kbd> (<kbd>Delete</kbd> on Linux and Windows) deletes the row under the cursor, after the same question.

To move a file or folder, drag its row onto a folder, or onto the **Files** heading for the project's top. The toast's **Undo** moves it back.

To copy a document out, drag its row to Finder, the desktop or another app. A document on another machine comes over as a copy. Folders drag out only from projects on this computer.

To add files, drag them from Finder or the desktop onto a folder. Or copy files or an image and press <kbd>Cmd</kbd>+<kbd>V</kbd> (<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>V</kbd> on Linux and Windows). A pasted image becomes `screenshot-<UTC time>.png`. Files over 8 MB and hidden files stay behind.

Tags from **Edit tags...** show in the Drive section of the Code sidebar. Right-click an item there for **Copy path**: it copies the item's absolute path on its machine (with `<machine>:` in front when that is another one), so you can hand the document to an agent as context.

## Read Markdown

A Markdown document opens rendered, with its front matter as a **Properties** table. [Markdown in Drive](drive-markdown.md) lists what the reader draws. The reader reloads when the file changes. To comment and send comments to an agent, see [Comment and annotate](annotate.md).

## HTML documents

On macOS, an HTML document renders in a sandboxed web view. Its scripts run, but it has no local files and no storage. It can load https resources and files of its own project, up to 8 MiB each. Links to http, https and mailto open your browser. A link to another document of the project opens in the same pane. Every other navigation is refused.

For an HTML document on this computer, **More actions** has **Open in browser**. It opens the original file in your default browser, so relative files next to it still load. For a document on another machine, the item stays faded and says which machine has it.

On Linux and Windows, an HTML document shows as source, with **Open in browser**. That opens a copy without the sandbox, and files next to it do not come along.

## Images

A PNG, JPEG, GIF or WebP image opens fitted to the reader's width.

- Zoom: pinch, or hold <kbd>Cmd</kbd> and scroll (<kbd>Ctrl</kbd> on Linux and Windows). <kbd>Cmd</kbd>+<kbd>+</kbd> and <kbd>Cmd</kbd>+<kbd>-</kbd> also step it.
- With the reader focused, <kbd>0</kbd> fits and <kbd>1</kbd> shows 100%.
- Pan: hold <kbd>Space</kbd> and drag.

A plain drag draws a box to comment on (see [Comment on an image](annotate.md#annotate-image)).

## Tables { #tables }

A `.csv` or `.tsv` file opens as a table. The machine that holds the file reads only the rows on screen, so a file of any size opens at once. While the machine counts the rows, the top bar shows **Reading...** and the count so far.

- Sort: click a column header. Click again for descending, and a third time for the file's order.
- Filter: type in **Filter rows**. The table keeps the rows that contain the text.
- Column width: drag the right edge of a header. Double-click the edge to reset it.
- Select: click a cell, then <kbd>Shift</kbd>+click or drag. Click a row number to select rows.
- Copy: <kbd>Cmd</kbd>+<kbd>C</kbd> copies the selection as tab-separated text, up to 10,000 rows.
- Scroll or move with the arrow keys: the table stops on whole rows and columns, so the top row and the first column always show whole.
- Read a long cell: double-click it, or press <kbd>Enter</kbd>. To close it, press <kbd>Esc</kbd>, press an arrow key, scroll, or click somewhere else.
- Move: arrow keys, <kbd>Page Up</kbd>, <kbd>Page Down</kbd>, <kbd>Home</kbd> and <kbd>End</kbd>. <kbd>Cmd</kbd>+arrow goes to the edge.

To see the raw file, click **Text** in the top bar. It shows the first 2 MiB. Click **Table** to go back.

The table reads comma, tab, semicolon and pipe files in UTF-8, with or without a BOM. Quoted fields can hold commas, quotes and line breaks.

Any other text file opens read-only in a code view.

## Open files from links and terminals { #file-links }

A file link opens any text file on any machine in a Drive reader tab:

```text
ktrlr://file/<machine>/<absolute path>
```

Use `local` for the computer that opens the link, or a machine's name, such as `ktrlr://file/box/home/demo/notes/plan.md`. Each path segment is %-encoded.

- In a terminal, click the link.
- On macOS and Linux, a link clicked in a browser or another app opens ktrlr.
- From a script, run `ktrlr do link.open '{"url": "ktrlr://file/local/tmp/notes.md"}'`.

The tab opens in the active session, so a session must be open. To edit a document instead, pick **Open in editor** in its menu. It opens in your editor (**Settings** `editor`). Zed and VS Code open a document on another machine through their ssh remote mode, and the terminal editor opens it in a new space on that machine.

## Send a document to an agent

1. Right-click the document, or open its **More actions** menu, and pick **Send to agent...**.
2. Pick a running agent. **Suggested** agents come first.
3. Press <kbd>Enter</kbd>.

ktrlr types `Read <absolute path>` into the agent. This works only for an agent on the document's machine. To send comments to an agent on any machine, see [Send to an agent](annotate.md#send-to-agent).

## Have agents write to Drive

Agents write plain files. In a checkout, `ktrl drive init` links a `.hive` folder to the repo's Drive project. A file written under `.hive/` then shows in Drive:

```sh
ktrl drive init
```

Run it once per checkout, or add `"setup": ["ktrl drive init"]` to a repo rule. To show a document to you, an agent runs `ktrl drive show`. It opens as a background tab, marked unseen:

```sh
ktrl drive show plans/rate-limit-bursts.md
```

See [Write documents to Drive](../agents/ktrl.md#write-documents-to-drive).

## From an agent or the CLI

| Command | What it does |
| --- | --- |
| `ktrl drive projects` | List projects with their ids and folders. |
| `ktrl drive list <project>` | List folders and files. |
| `ktrl drive read <project> <path>` | Read a document. |
| `ktrl drive table <project> <path>` | Read rows of a CSV or TSV file, sorted or filtered. |
| `ktrl drive search <words>` | Search documents by text. |
| `ktrl drive path` | Print a project's folder. Make it if missing. |
| `ktrl drive init` | Link a checkout's `.hive` to its project. |
| `ktrl drive show <path>` | Open a document beside a session. |
| `ktrl drive mkdir`, `move`, `delete`, `upload` | Change files on the project's machine. |
| `ktrl drive comment`, `comments`, `send_comments` | Comment on documents (see [Comment and annotate](annotate.md)). |

See the [protocol reference](../docs/ktrl-protocol.md#drive).

## Settings and files

| Setting or file | What it does |
| --- | --- |
| **Settings > Features > Drive** (`features.json` `drive`) | Shows the Drive page, pane and **Settings > Drive**. Off by default. |
| `drive.root` in `daemon.json` | The folder for the machine's Drive. Default: `drive` in the data folder. |
| `drive.reader` in `settings.json` | Text size, line spacing and line width (see [Markdown in Drive](drive-markdown.md#text-size)). |

## Related

- [Markdown in Drive](drive-markdown.md)
- [Comment and annotate](annotate.md)
- [Memories](memories.md)
- [Ktrlr Cloud](cloud.md)
