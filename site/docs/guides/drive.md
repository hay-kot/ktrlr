---
title: Drive
description: Read the plans, research and notes agents write, on every machine, in one tree with search, tags and comments.
---

# Drive

Drive holds the documents agents and you write while you work: plans, research, reports, screenshots and notes. Each machine keeps its own Drive folder, and the Drive page shows every machine's projects in one picker, with a tree, search and a reader for Markdown, HTML, images and code.

![The Drive page for acme/api: the project picker, Search documents, Memories, Recent and the Files tree on the left, and the plan rate-limit-bursts.md open on the right with its properties table and a bar chart.](../assets/shots/shot-drive-page.webp)

## Turn it on

Drive is off by default. Open **Settings > Features** and turn on **Drive**. The Drive page, the Drive pane and **Settings > Drive** show once it is on. The `ktrl drive` commands work without it.

## Projects

Drive groups documents into projects. Every machine has:

- one project per repo, named `<owner>/<repo>`, such as `acme/api`,
- **Shared**, for documents that belong to no repo,
- **Personal**, for your own notes,
- one project per agent workspace, under **Workspaces**.

The picker at the top left lists them grouped as **Repos**, **Workspaces**, **Shared** and **Personal**. When more than one machine has projects, each row names its machine. A project's id names its machine too, as in `local/drive/acme/api` or `box/drive/acme/api`, and every command on this page takes that id.

A project is a folder on its machine, under the Drive root (`drive` in the daemon's data folder unless `drive.root` in `daemon.json` moves it). `ktrl drive path` prints it:

```sh
ktrl drive path --project local/drive/acme/api
```

## Find a document

The left side of the Drive page has, from the top:

- **Search documents**: type to find documents in the shown project by their text. The hits take the place of the tree. <kbd>Up</kbd>, <kbd>Down</kbd> and <kbd>Enter</kbd> open one with the matches highlighted, and <kbd>Esc</kbd> clears the field.
- **Memories**: the project's memories, with their count (see [Memories](memories.md)).
- **Recent**: the project's 8 newest documents.
- **Files**: every folder and document, folders first. Click a folder to fold it.

Agents search the same text from a terminal, over every machine's projects when `--project` is left out:

```sh
ktrl drive search "token bucket" --project local/drive/acme/api
```

Drive also opens in a pane: click **+** in a session's tab row and pick **Drive**. The pane keeps its document across restarts.

## Organize files

Right-click a row of the tree or of **Recent**, or click the **...** at the row's end, to open its menu. The reader's **More actions** menu has the same items for the open document. The menu offers, as they apply:

- **New folder here...**
- **Rename** (<kbd>F2</kbd>)
- **Move to...**
- **Edit tags...**
- **Reveal in Finder** (**Show in folder** on Linux and Windows), for a project on this computer
- **Copy path**: the absolute path, with `<machine>:` in front for another machine
- **Copy as Markdown** and **Save as Markdown...**, for a Markdown document in the reader's menu
- **Copy share link**, for a Markdown or HTML document (see [Ktrlr Cloud](cloud.md))
- **Send to agent...**, for a document
- **Delete** or **Delete folder**

An item that cannot act now is faded with its reason, such as a machine that is offline. **Delete** asks first and is permanent: Drive has no trash. **Delete folder** works only on an empty folder.

To move a file or folder, drag its row onto a folder, or onto the **Files** heading for the project's top. The toast's **Undo** moves it back.

To add files, drag them from Finder or the desktop onto a folder or the **Files** heading. Folders come with their contents. Or copy files, or an image, and press <kbd>Cmd</kbd>+<kbd>V</kbd> (<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>V</kbd> on Linux and Windows): they land in the open document's folder. A pasted image becomes `screenshot-<UTC time>.png`. Files over 8 MB and hidden files stay behind, and a name that is taken gets a number (`plan 2.md`).

Tags you set with **Edit tags...** show in the Drive section of the Code page's sidebar, which lists the tagged documents and folders that the sidebar filter lets through.

## Read Markdown

A Markdown document opens rendered. Front matter shows as a **Properties** table above the body, and its `title` becomes the heading. The reader draws code with syntax colors, mermaid diagrams, charts, tables, GitHub alerts, wikilinks and ktrlr's own fences. [Markdown in Drive](drive-markdown.md) lists what it draws.

The open document reads again when it changes on disk, so an agent's edits show while you read. To comment on a document and send the comments to an agent, see [Comment and annotate](annotate.md).

## HTML documents

An HTML document renders as a page. On macOS it runs in a sandboxed web view: its scripts run, but it has no local files and no storage that outlives it. It can load https resources and files of its own project, such as images, styles and scripts next to it, up to 8 MiB each. A document on another machine renders the same way, because ktrlr reads those files through that machine's daemon.

A click on an https, http or mailto link opens your browser. A link to another Markdown or HTML document of the project opens it in the same pane. Every other navigation is refused. The page reloads when its own file changes.

On Linux and Windows an HTML document shows as source, with a note and **Open in browser**, which opens a copy in your browser without the sandbox. Files next to it do not come along.

## Images

A PNG, JPEG, GIF or WebP image opens fitted to the reader's width.

- To zoom around the pointer, pinch, or hold <kbd>Cmd</kbd> and scroll (<kbd>Ctrl</kbd> on Linux and Windows). <kbd>Cmd</kbd>+<kbd>+</kbd> and <kbd>Cmd</kbd>+<kbd>-</kbd> step it while the image is open.
- The top bar shows the zoom level with **Fit** and **100%**. With the reader focused, <kbd>0</kbd> fits and <kbd>1</kbd> shows 100%.
- To pan, hold <kbd>Space</kbd> and drag.

A plain drag on an image draws a box to comment on (see [Comment on an image](annotate.md#annotate-image)).

## Code and other text files

Any other text file opens read-only in a code view with line numbers and syntax colors, one size smaller than the reader's text.

## Open files from links and terminals { #file-links }

A file link opens any text file on any machine in a Drive reader tab, also outside Drive:

```text
ktrlr://file/<machine>/<absolute path>
```

Use `local` for the computer that opens the link, or a machine's name, such as `ktrlr://file/box/home/demo/notes/plan.md`. Each path segment is %-encoded. Markdown and HTML render as in Drive, and other text shows read-only.

- In a terminal, click the link to open it.
- On macOS and Linux, a link clicked in a browser or another app opens ktrlr.
- From a script, run `ktrlr do link.open '{"url": "ktrlr://file/local/tmp/notes.md"}'`.

The tab opens in the active session, so a session must be open. If a tab already shows the file, it comes forward instead. An open tab reads the file again when it changes on its machine.

Drive has no Open in editor action. To edit a document, use **Copy path** or **Reveal in Finder** and open it in your editor, or ask an agent to change it.

## Send a document to an agent

To hand a document to an agent:

1. Right-click the document, or open its **More actions** menu, and pick **Send to agent...**.
2. Pick a running agent. **Suggested** agents come first: the session whose space the reader is open in, then the sessions and chats of the document's repo or workspace.
3. Press <kbd>Enter</kbd>.

ktrlr types `Read <absolute path>` into the agent. The path exists only on the document's machine, so this works only for an agent on that machine. To send your comments on a document to an agent on any machine, see [Send to an agent](annotate.md#send-to-agent).

## Have agents write to Drive

Agents write to Drive as plain files. In a checkout, `ktrl drive init` links a `.hive` folder at the top of the checkout to the repo's Drive project, so a file an agent writes under `.hive/` shows in Drive:

```sh
ktrl drive init
```

Run it once per checkout, or add it to a repo rule's setup commands (`"setup": ["ktrl drive init"]`) so every session gets the link. Outside a checkout, `ktrl drive path` prints a project's folder:

```sh
cd "$(ktrl drive path --project local/drive/acme/api)"
```

To put a document in front of you, an agent runs `ktrl drive show`. It opens the document as a background tab in the agent's session, marked unseen:

```sh
ktrl drive show plans/rate-limit-bursts.md
```

[Write documents to Drive](../agents/ktrl.md#write-documents-to-drive) covers the agent side, with `ktrl drive read`, `list`, `move` and `upload`.

## From an agent or the CLI

| Command | What it does |
| --- | --- |
| `ktrl drive projects` | List every machine's projects with their ids and folders. |
| `ktrl drive list <project>` | List a project's folders and files. |
| `ktrl drive read <project> <path>` | Read one document: title, front matter and body. |
| `ktrl drive search <words>` | Search documents by their text. |
| `ktrl drive path` | Print a project's folder, and make it when it is missing. |
| `ktrl drive init` | Link a checkout's `.hive` to its Drive project. |
| `ktrl drive show <path>` | Open a document beside a session. |
| `ktrl drive mkdir`, `move`, `delete`, `upload` | Change files on the project's machine. |
| `ktrl drive comment`, `comments`, `send_comments` | Comment on documents (see [Comment and annotate](annotate.md)). |

The full input of each op is in the [protocol reference](../docs/ktrl-protocol.md#drive).

## Settings and files

| Setting or file | What it does |
| --- | --- |
| **Settings > Features > Drive** (`features.json` `drive`) | Shows the Drive page, the Drive pane and **Settings > Drive**. Off by default. |
| `drive.root` in `daemon.json` | The folder that holds the machine's Drive. Default: `drive` in the daemon's data folder. |
| `drive.reader` in `settings.json` | Text size, line spacing and line width of the reader (see [Markdown in Drive](drive-markdown.md#text-size)). |

## Related

- [Markdown in Drive](drive-markdown.md)
- [Comment and annotate](annotate.md)
- [Memories](memories.md)
- [Ktrlr Cloud](cloud.md)
- [Use ktrlr from an agent](../agents/ktrl.md#write-documents-to-drive)
